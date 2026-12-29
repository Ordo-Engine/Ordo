//! NATS JetStream-based sync for distributed Ordo deployments.
//!
//! **Writer** instances publish [`SyncEvent`]s to a JetStream stream after
//! successful mutations.  **Reader** instances create a durable pull consumer
//! and apply events to their local [`RuleStore`] / [`TenantManager`].
//!
//! Key design points:
//! - Publish failures are logged but never block the write path (graceful degradation).
//! - Readers use a durable consumer so they can resume from the last acked sequence
//!   after a restart or network blip.
//! - Echo suppression: each message carries an `instance_id`; the subscriber does not
//!   apply messages from its own instance again.
//! - Messages can be delivered again and out of order; [`SyncApplier`] goes by their
//!   place in the stream, so the newest content stays.

use crate::metrics;
use crate::sync::apply::{Delivery, Handled, SyncApplier};
use crate::sync::event::{SyncEvent, SyncMessage};
use crate::sync::positions::StreamState;
use async_nats::jetstream::{self, consumer::PullConsumer, stream::RetentionPolicy};
use std::io;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tracing::{debug, error, info, warn};
use url::Url;

/// Default NATS subject prefix for rule sync events.
#[cfg(test)]
pub const DEFAULT_SUBJECT_PREFIX: &str = "ordo.rules";

/// Default JetStream stream name.
const STREAM_NAME: &str = "ordo-rules";

/// How many messages to fetch in a single pull batch.
const PULL_BATCH_SIZE: usize = 100;

/// Max wait time for a pull batch before returning what's available.
const PULL_BATCH_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait before a message that could not be handled is delivered again.
const RETRY_DELAY: Duration = Duration::from_secs(1);

// ─── Publisher (Writer side) ──────────────────────────────────────────────────

/// Publisher that sends sync events to NATS JetStream.
///
/// Runs as a background task, reading from an internal mpsc channel.
/// The channel sender is handed to `RuleStore` so it can enqueue events
/// without doing async I/O in the sync `put_for_tenant` / `delete_for_tenant` paths.
pub struct NatsPublisher {
    jetstream: jetstream::Context,
    subject_prefix: String,
    instance_id: String,
}

impl NatsPublisher {
    pub fn new(jetstream: jetstream::Context, subject_prefix: String, instance_id: String) -> Self {
        Self {
            jetstream,
            subject_prefix,
            instance_id,
        }
    }

    /// Start the publisher loop.  Returns the sender for enqueuing events.
    ///
    /// The loop runs until the channel is closed (all senders dropped) or
    /// `shutdown_rx` fires.
    pub fn start(self, mut shutdown_rx: watch::Receiver<bool>) -> mpsc::UnboundedSender<SyncEvent> {
        let (tx, mut rx) = mpsc::unbounded_channel::<SyncEvent>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        info!("NATS publisher: shutdown signal received");
                        break;
                    }
                    event = rx.recv() => {
                        match event {
                            Some(evt) => self.publish(evt).await,
                            None => {
                                info!("NATS publisher: channel closed");
                                break;
                            }
                        }
                    }
                }
            }
            // Drain remaining events
            while let Ok(evt) = rx.try_recv() {
                self.publish(evt).await;
            }
            info!("NATS publisher stopped");
        });

        tx
    }

    async fn publish(&self, event: SyncEvent) {
        let event_type = event.event_type();
        let msg = SyncMessage::new(self.instance_id.clone(), event);
        let subject = msg.subject(&self.subject_prefix);

        let payload = match serde_json::to_vec(&msg) {
            Ok(p) => p,
            Err(e) => {
                error!("Failed to serialize sync event: {}", e);
                metrics::record_sync_failed(event_type, "publish");
                return;
            }
        };

        match self
            .jetstream
            .publish(subject.clone(), payload.into())
            .await
        {
            Ok(ack_future) => {
                // Wait for JetStream ack (ensures durable storage).
                match ack_future.await {
                    Ok(_ack) => {
                        debug!("Published sync event to {}", subject);
                        metrics::record_sync_published(event_type);
                    }
                    Err(e) => {
                        warn!("NATS JetStream ack failed for {}: {}", subject, e);
                        metrics::record_sync_failed(event_type, "publish");
                    }
                }
            }
            Err(e) => {
                warn!("Failed to publish sync event to {}: {}", subject, e);
                metrics::record_sync_failed(event_type, "publish");
            }
        }
    }
}

// ─── Subscriber (Reader side) ─────────────────────────────────────────────────

/// Subscriber that applies sync events from NATS JetStream to the local store.
pub struct NatsSubscriber {
    consumer: PullConsumer,
    jetstream: jetstream::Context,
    subject_prefix: String,
    instance_id: String,
    applier: SyncApplier,
}

impl NatsSubscriber {
    pub fn new(
        consumer: PullConsumer,
        jetstream: jetstream::Context,
        subject_prefix: String,
        instance_id: String,
        applier: SyncApplier,
    ) -> Self {
        Self {
            consumer,
            jetstream,
            subject_prefix,
            instance_id,
            applier,
        }
    }

    /// Start the subscriber loop as a background task.
    ///
    /// Returns a `JoinHandle` that runs until shutdown.
    pub fn start(self, mut shutdown_rx: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            info!(
                "NATS subscriber started (consumer for instance '{}')",
                self.instance_id
            );

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        info!("NATS subscriber: shutdown signal received");
                        break;
                    }
                    result = self.pull_batch() => {
                        if let Err(e) = result {
                            warn!("NATS subscriber pull error: {} — retrying in 1s", e);
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            }

            info!("NATS subscriber stopped");
        })
    }

    async fn pull_batch(&self) -> Result<(), async_nats::Error> {
        use futures::StreamExt;

        let mut messages = self
            .consumer
            .fetch()
            .max_messages(PULL_BATCH_SIZE)
            .expires(PULL_BATCH_TIMEOUT)
            .messages()
            .await?;

        while let Some(msg_result) = messages.next().await {
            let msg = match msg_result {
                Ok(m) => m,
                Err(e) => {
                    warn!("NATS message receive error: {}", e);
                    continue;
                }
            };

            let sync_msg: SyncMessage = match serde_json::from_slice(&msg.payload) {
                Ok(m) => m,
                Err(e) => {
                    error!("Failed to deserialize sync message: {}", e);
                    // Ack to avoid redelivery of permanently bad messages.
                    if let Err(e) = msg.ack().await {
                        warn!("Failed to ack bad message: {}", e);
                    }
                    continue;
                }
            };

            let delivery = match msg.info() {
                Ok(info) => Delivery {
                    sequence: info.stream_sequence,
                    age: Duration::from_secs(
                        chrono::Utc::now()
                            .timestamp()
                            .saturating_sub(info.published.unix_timestamp())
                            .max(0) as u64,
                    ),
                },
                Err(e) => {
                    warn!("NATS message without JetStream metadata: {}", e);
                    continue;
                }
            };
            let own = sync_msg.instance_id == self.instance_id;

            if self.process(&sync_msg.event, own, delivery).await {
                if let Err(e) = msg.ack().await {
                    warn!("Failed to ack sync message: {}", e);
                }
            } else if let Err(e) = msg
                .ack_with(jetstream::AckKind::Nak(Some(RETRY_DELAY)))
                .await
            {
                warn!("Failed to nack sync message: {}", e);
            }
        }

        Ok(())
    }

    /// Returns `false` when the message has to be delivered again.
    async fn process(&self, event: &SyncEvent, own: bool, delivery: Delivery) -> bool {
        let handled = if own {
            self.applier.handle_own(event, delivery).await
        } else {
            self.applier.handle(event, delivery).await
        };
        match handled {
            Handled::Done => true,
            Handled::Retry => false,
            Handled::Report { feedback, due } => {
                if let Err(e) = publish_immediate(
                    &self.jetstream,
                    &self.subject_prefix,
                    &self.instance_id,
                    feedback,
                )
                .await
                {
                    warn!("Failed to publish release feedback: {}", e);
                    return false;
                }
                if let Some((key, sequence)) = due {
                    self.applier.feedback_sent(&key, sequence);
                }
                true
            }
        }
    }
}

// ─── Setup helpers ────────────────────────────────────────────────────────────

/// Ensure the JetStream stream exists with the right subjects.
pub async fn ensure_stream(
    jetstream: &jetstream::Context,
    subject_prefix: &str,
) -> Result<(), async_nats::Error> {
    let subjects = vec![format!("{}.>", subject_prefix)];

    jetstream
        .get_or_create_stream(jetstream::stream::Config {
            name: STREAM_NAME.to_string(),
            subjects,
            retention: RetentionPolicy::Limits,
            storage: jetstream::stream::StorageType::File,
            max_age: Duration::from_secs(7 * 24 * 3600), // 7 days
            ..Default::default()
        })
        .await?;

    info!(
        "JetStream stream '{}' ready (subjects: {}.>)",
        STREAM_NAME, subject_prefix
    );
    Ok(())
}

/// What the stream holds, to tell which kept positions still apply to it.
pub async fn stream_state(
    jetstream: &jetstream::Context,
) -> Result<StreamState, async_nats::Error> {
    let mut stream = jetstream.get_stream(STREAM_NAME).await?;
    let info = stream.info().await?;
    Ok(StreamState {
        id: info.created.unix_timestamp_nanos().to_string(),
        first_sequence: info.state.first_sequence,
        last_sequence: info.state.last_sequence,
    })
}

/// Create a durable pull consumer for a reader instance.
///
/// `subject_prefix` is used to create a `filter_subjects` filter so this
/// instance only receives messages published to its own environment prefix.
/// This enables multi-environment isolation: each ordo-server consumes only
/// the events targeted at its NATS prefix.
pub async fn create_consumer(
    jetstream: &jetstream::Context,
    instance_id: &str,
    subject_prefix: &str,
) -> Result<PullConsumer, async_nats::Error> {
    let stream = jetstream.get_stream(STREAM_NAME).await?;

    let consumer_name = format!("ordo-{}", instance_id);
    let filter = format!("{}.>", subject_prefix);

    let consumer = stream
        .get_or_create_consumer(
            &consumer_name,
            jetstream::consumer::pull::Config {
                durable_name: Some(consumer_name.clone()),
                ack_policy: jetstream::consumer::AckPolicy::Explicit,
                deliver_policy: jetstream::consumer::DeliverPolicy::All,
                ack_wait: Duration::from_secs(30),
                max_deliver: 20,
                max_ack_pending: 1_000,
                filter_subject: filter.clone(),
                ..Default::default()
            },
        )
        .await?;

    info!(
        "JetStream consumer '{}' ready (filter: {}, replay from last acked)",
        consumer_name, filter
    );
    Ok(consumer)
}

/// Connect to NATS and set up JetStream.
///
/// Returns the JetStream context for creating publishers/subscribers.
fn connect_options_and_addr(
    nats_url: &str,
) -> Result<(async_nats::ConnectOptions, String), async_nats::Error> {
    let mut url = Url::parse(nats_url).map_err(async_nats::Error::from)?;
    let username = if url.username().is_empty() {
        None
    } else {
        Some(url.username().to_string())
    };
    let password = url.password().map(str::to_string);

    url.set_username("")
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid username in NATS url"))?;
    url.set_password(None)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid password in NATS url"))?;

    let options = match (username, password) {
        (Some(user), Some(pass)) => async_nats::ConnectOptions::with_user_and_password(user, pass),
        (Some(token), None) => async_nats::ConnectOptions::with_token(token),
        (None, None) => async_nats::ConnectOptions::new(),
        (None, Some(_)) => async_nats::ConnectOptions::new(),
    };

    Ok((options, url.to_string()))
}

pub async fn connect_client(nats_url: &str) -> Result<async_nats::Client, async_nats::Error> {
    let (options, server_addr) = connect_options_and_addr(nats_url)?;
    let client = options.connect(server_addr.as_str()).await?;
    info!("Connected to NATS at {}", server_addr);
    Ok(client)
}

/// A NATS URL without its credentials, for logs and error messages.
pub fn display_url(nats_url: &str) -> String {
    connect_options_and_addr(nats_url)
        .map(|(_, addr)| addr)
        .unwrap_or_else(|_| "<invalid NATS URL>".to_string())
}

fn rpc_prefix(subject_prefix: &str) -> String {
    let safe_prefix = subject_prefix
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if safe_prefix.is_empty() {
        "_ORDO_RPC.default".to_string()
    } else {
        format!("_ORDO_RPC.{}", safe_prefix)
    }
}

pub fn server_rpc_wildcard_subject(subject_prefix: &str, server_id: &str) -> String {
    format!("{}.servers.{}.*", rpc_prefix(subject_prefix), server_id)
}

pub async fn publish_immediate(
    jetstream: &jetstream::Context,
    subject_prefix: &str,
    instance_id: &str,
    event: SyncEvent,
) -> anyhow::Result<()> {
    let msg = SyncMessage::new(instance_id.to_string(), event);
    let subject = msg.subject(subject_prefix);
    let payload = serde_json::to_vec(&msg)?;

    let ack = jetstream.publish(subject, payload.into()).await?;
    ack.await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::event::SyncEvent;

    #[test]
    fn display_url_hides_credentials() {
        for (url, shown) in [
            ("nats://nats:4222", "nats://nats:4222"),
            ("nats://user:s3cret@nats:4222", "nats://nats:4222"),
            ("nats://s3cret@nats:4222", "nats://nats:4222"),
            ("user:s3cret@nats:4222", "<invalid NATS URL>"),
        ] {
            assert_eq!(display_url(url), shown);
        }
    }

    #[test]
    fn test_default_subject_prefix() {
        assert_eq!(DEFAULT_SUBJECT_PREFIX, "ordo.rules");
    }

    #[test]
    fn test_sync_message_subject_routing() {
        let msg = SyncMessage::new(
            "inst-1".into(),
            SyncEvent::RulePut {
                tenant_id: "acme".into(),
                name: "fraud".into(),
                ruleset_json: "{}".into(),
                version: "1".into(),
                release_execution_id: None,
                target_server_ids: None,
            },
        );
        assert_eq!(msg.subject(DEFAULT_SUBJECT_PREFIX), "ordo.rules.acme.fraud");
    }

    #[test]
    fn test_stream_name_constant() {
        assert_eq!(STREAM_NAME, "ordo-rules");
    }

    #[test]
    fn test_server_rpc_wildcard_uses_non_stream_prefix() {
        assert_eq!(
            server_rpc_wildcard_subject(DEFAULT_SUBJECT_PREFIX, "srv_abc"),
            "_ORDO_RPC.ordo_rules.servers.srv_abc.*"
        );
    }
}
