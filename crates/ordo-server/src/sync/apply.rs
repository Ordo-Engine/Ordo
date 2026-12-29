//! Applies sync events to the local store and works out what to tell the platform.
//!
//! A release is reported as applied only once its content is what this engine runs.
//! The same version does not mean the same content, so rulesets are compared by
//! content. The version check that used to stand here also kept redelivered messages
//! from doing harm; [`SyncPositions`] does that now, for every message.

use crate::audit::AuditLogger;
use crate::metrics;
use crate::store::{parse_synced_ruleset, RuleStore, SyncPut};
use crate::sync::event::SyncEvent;
use crate::sync::positions::{Position, SyncPositions};
use crate::tenant::TenantManager;
use ordo_core::prelude::RuleSet;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

/// The platform waits 30 seconds for an engine to report. An older release that turns
/// out to be overtaken, as in a replay of the whole stream, has nobody waiting for it.
const RELEASE_STILL_WAITED_FOR: Duration = Duration::from_secs(60);

/// Position of the last event that touched any tenant.
const ANY_TENANT: &str = "tenants";
/// Position of the last event that replaced all tenants at once.
const ALL_TENANTS: &str = "tenants/all";

fn rule_key(tenant_id: &str, name: &str) -> String {
    format!("rule/{tenant_id}/{name}")
}

fn tenant_key(tenant_id: &str) -> String {
    format!("tenant/{tenant_id}")
}

fn tenant_deleted_key(tenant_id: &str) -> String {
    format!("tenant-deleted/{tenant_id}")
}

/// Where a message stands in the stream.
#[derive(Debug, Clone, Copy)]
pub struct Delivery {
    pub sequence: u64,
    /// Time since the stream stored it.
    pub age: Duration,
}

/// What is left to do for a message after it was handled.
#[derive(Debug)]
pub enum Handled {
    /// Nothing, it can be acknowledged.
    Done,
    /// Tell the platform, then call [`SyncApplier::feedback_sent`] and acknowledge.
    Report {
        feedback: SyncEvent,
        /// The rule and sequence that wait for the feedback.
        due: Option<(String, u64)>,
    },
    /// It could not be applied and should be delivered again.
    Retry,
}

pub struct SyncApplier {
    server_id: String,
    store: Arc<RwLock<RuleStore>>,
    tenant_manager: Arc<TenantManager>,
    audit_logger: Arc<AuditLogger>,
    positions: Mutex<SyncPositions>,
    /// The rulesets as sync put them into the store. While the store still holds the
    /// same one, nobody changed it locally since.
    applied: Mutex<HashMap<String, Arc<RuleSet>>>,
}

impl SyncApplier {
    pub fn new(
        server_id: String,
        store: Arc<RwLock<RuleStore>>,
        tenant_manager: Arc<TenantManager>,
        audit_logger: Arc<AuditLogger>,
        positions: SyncPositions,
    ) -> Self {
        Self {
            server_id,
            store,
            tenant_manager,
            audit_logger,
            positions: Mutex::new(positions),
            applied: Mutex::new(HashMap::new()),
        }
    }

    fn positions(&self) -> MutexGuard<'_, SyncPositions> {
        self.positions.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn applied(&self) -> MutexGuard<'_, HashMap<String, Arc<RuleSet>>> {
        self.applied.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a message at `sequence` is older than what was handled for `keys`.
    fn is_overtaken(&self, sequence: u64, keys: &[&str]) -> bool {
        let positions = self.positions();
        keys.iter().any(|key| positions.sequence(key) >= sequence)
    }

    fn advance(&self, sequence: u64, keys: &[&str]) {
        self.positions().advance(
            keys,
            Position {
                sequence,
                execution_id: None,
                feedback_due: false,
            },
        );
    }

    /// Handle an event from another instance.
    pub async fn handle(&self, event: &SyncEvent, delivery: Delivery) -> Handled {
        let sequence = delivery.sequence;
        let applied = match event {
            SyncEvent::RulePut { .. } => return self.rule_put(event, delivery).await,
            SyncEvent::RuleDeleted { tenant_id, name } => {
                self.rule_deleted(tenant_id, name, sequence).await
            }
            SyncEvent::TenantUpsert {
                tenant_id,
                name,
                enabled,
            } => {
                self.tenant_upsert(tenant_id, name, *enabled, sequence)
                    .await
            }
            SyncEvent::TenantDeleted { tenant_id } => {
                self.tenant_deleted(tenant_id, sequence).await
            }
            SyncEvent::TenantConfigChanged { config_json } => {
                self.tenant_config_changed(config_json, sequence).await
            }
            SyncEvent::ServerRegistered { .. }
            | SyncEvent::ServerHeartbeat { .. }
            | SyncEvent::ServerExecutionStats { .. }
            | SyncEvent::ReleaseExecutionAck { .. }
            | SyncEvent::ReleaseExecutionFailed { .. } => return Handled::Done,
        };
        match applied {
            Ok(()) => Handled::Done,
            Err(e) => {
                error!("Failed to apply sync {}: {}", event.event_type(), e);
                metrics::record_sync_failed(event.event_type(), "apply");
                Handled::Retry
            }
        }
    }

    /// Handle an event this instance published itself, after a local change.
    ///
    /// The change is already in the store, so only its place in the stream matters.
    /// The exception: another instance's message was applied over it, though it comes
    /// earlier in the stream. Everybody else ends up with our change, so do we.
    pub async fn handle_own(&self, event: &SyncEvent, delivery: Delivery) -> Handled {
        match event {
            SyncEvent::RulePut {
                tenant_id, name, ..
            }
            | SyncEvent::RuleDeleted { tenant_id, name } => {
                let key = rule_key(tenant_id, name);
                let current = self.store.read().await.get_for_tenant(tenant_id, name);
                let overwritten = current.is_some_and(|current| {
                    self.applied()
                        .get(&key)
                        .is_some_and(|applied| Arc::ptr_eq(applied, &current))
                });
                if overwritten {
                    return self.handle(event, delivery).await;
                }
                if !self.is_overtaken(delivery.sequence, &[&key]) {
                    self.advance(delivery.sequence, &[&key]);
                }
            }
            SyncEvent::TenantConfigChanged { .. } => {
                self.advance(delivery.sequence, &[ALL_TENANTS, ANY_TENANT]);
            }
            _ => {}
        }
        Handled::Done
    }

    /// The platform has been told about the message at `sequence`.
    pub fn feedback_sent(&self, key: &str, sequence: u64) {
        let mut positions = self.positions();
        if let Some(position) = positions.get(key).cloned() {
            if position.sequence == sequence && position.feedback_due {
                positions.advance(
                    &[key],
                    Position {
                        feedback_due: false,
                        ..position
                    },
                );
            }
        }
    }

    async fn rule_put(&self, event: &SyncEvent, delivery: Delivery) -> Handled {
        let SyncEvent::RulePut {
            tenant_id,
            name,
            ruleset_json,
            version,
            release_execution_id,
            target_server_ids,
        } = event
        else {
            return Handled::Done;
        };
        let sequence = delivery.sequence;
        let execution_id = release_execution_id.as_deref();

        if target_server_ids
            .as_ref()
            .is_some_and(|targets| !targets.contains(&self.server_id))
        {
            debug!(
                "Skipping targeted RulePut for '{}' because this server is not in the rollout batch",
                name
            );
            return Handled::Done;
        }

        let key = rule_key(tenant_id, name);
        if self.is_overtaken(sequence, &[&tenant_deleted_key(tenant_id)]) {
            debug!("Skipping RulePut for '{}': the tenant was deleted", name);
            return self.not_applied(execution_id, delivery, "the project was deleted since");
        }
        let position = self.positions().get(&key).cloned();
        if let Some(position) = position.filter(|p| p.sequence >= sequence) {
            if position.sequence > sequence {
                debug!(
                    "Skipping RulePut for '{}' v{}: a newer message was handled already",
                    name, version
                );
                // Within one release, a rollback that overtook the rollout speaks for both.
                if execution_id.is_some() && position.execution_id.as_deref() == execution_id {
                    return Handled::Done;
                }
                return self.not_applied(
                    execution_id,
                    delivery,
                    "a newer change to this ruleset arrived first",
                );
            }
            let missing = self
                .store
                .read()
                .await
                .get_for_tenant(tenant_id, name)
                .is_none();
            if !position.feedback_due && !missing {
                debug!("Skipping redelivered RulePut for '{}' v{}", name, version);
                return Handled::Done;
            }
            // Either the platform could not be told, or somebody cleared the rules
            // directory. Make sure that the content is there.
        }

        let applied = self
            .apply_put(tenant_id, name, ruleset_json, execution_id.is_some())
            .await;
        let feedback = match applied {
            Ok(outcome) => {
                let message = if outcome == SyncPut::Unchanged {
                    debug!("RulePut for '{}' v{}: content unchanged", name, version);
                    "Ruleset content already present on target server"
                } else {
                    info!(
                        "Applied sync RulePut: '{}' (tenant '{}') v{}",
                        name, tenant_id, version
                    );
                    metrics::record_sync_applied("RulePut");
                    "Ruleset applied successfully"
                };
                execution_id.map(|execution_id| SyncEvent::ReleaseExecutionAck {
                    execution_id: execution_id.to_string(),
                    server_id: self.server_id.clone(),
                    message: Some(message.to_string()),
                })
            }
            Err(e) => {
                error!(
                    "Failed to apply sync RulePut for '{}' (tenant '{}'): {}",
                    name, tenant_id, e
                );
                metrics::record_sync_failed("RulePut", "apply");
                // A release that failed is over. The platform decides what comes next.
                let Some(execution_id) = execution_id else {
                    return Handled::Retry;
                };
                Some(self.failed(execution_id, e.to_string()))
            }
        };

        self.positions().advance(
            &[&key],
            Position {
                sequence,
                execution_id: release_execution_id.clone(),
                feedback_due: feedback.is_some(),
            },
        );
        match feedback {
            Some(feedback) => Handled::Report {
                feedback,
                due: Some((key, sequence)),
            },
            None => Handled::Done,
        }
    }

    /// Put the ruleset into the store. `Ok` means that the store holds its content now.
    async fn apply_put(
        &self,
        tenant_id: &str,
        name: &str,
        ruleset_json: &str,
        is_release: bool,
    ) -> io::Result<SyncPut> {
        let ruleset = parse_synced_ruleset(ruleset_json)?;
        let stored_name = ruleset.config.name.clone();
        let version = ruleset.config.version.clone();
        if stored_name != name {
            // It would run as `stored_name`, and `name` would keep its old content.
            let mismatch = format!(
                "the ruleset is released as '{name}' but its config.name is '{stored_name}'; \
                 set config.name to '{name}'"
            );
            if is_release {
                return Err(io::Error::new(io::ErrorKind::InvalidData, mismatch));
            }
            warn!("Sync RulePut: {}", mismatch);
        }

        let mut store = self.store.write().await;
        let outcome = store.apply_sync_put(tenant_id, ruleset)?;
        if outcome != SyncPut::Unchanged {
            if let Some(current) = store.get_for_tenant(tenant_id, &stored_name) {
                self.applied()
                    .insert(rule_key(tenant_id, &stored_name), current);
            }
        }
        drop(store);

        let rule_id = format!("{tenant_id}/{stored_name}");
        match &outcome {
            SyncPut::Unchanged => {}
            SyncPut::Created => self
                .audit_logger
                .log_rule_created(&rule_id, &version, None, None),
            SyncPut::Updated { from_version } => {
                self.audit_logger
                    .log_rule_updated(&rule_id, from_version, &version, None, None)
            }
        }
        Ok(outcome)
    }

    fn failed(&self, execution_id: &str, error: String) -> SyncEvent {
        SyncEvent::ReleaseExecutionFailed {
            execution_id: execution_id.to_string(),
            server_id: self.server_id.clone(),
            error,
        }
    }

    /// The message came too late to be applied. A release that is still waited for
    /// has to know.
    fn not_applied(&self, execution_id: Option<&str>, delivery: Delivery, reason: &str) -> Handled {
        match execution_id {
            Some(execution_id) if delivery.age < RELEASE_STILL_WAITED_FOR => Handled::Report {
                feedback: self.failed(execution_id, format!("Not applied: {reason}")),
                due: None,
            },
            _ => Handled::Done,
        }
    }

    async fn rule_deleted(&self, tenant_id: &str, name: &str, sequence: u64) -> io::Result<()> {
        let key = rule_key(tenant_id, name);
        if self.is_overtaken(sequence, &[&key]) {
            debug!("Skipping overtaken RuleDeleted for '{}'", name);
            return Ok(());
        }
        let existed = self
            .store
            .write()
            .await
            .apply_sync_delete(tenant_id, name)?;
        self.applied().remove(&key);
        self.advance(sequence, &[&key]);
        if existed {
            info!(
                "Applied sync RuleDeleted: '{}' (tenant '{}')",
                name, tenant_id
            );
            metrics::record_sync_applied("RuleDeleted");
            self.audit_logger
                .log_rule_deleted(&format!("{tenant_id}/{name}"), None, None);
        }
        Ok(())
    }

    async fn tenant_upsert(
        &self,
        tenant_id: &str,
        name: &str,
        enabled: bool,
        sequence: u64,
    ) -> io::Result<()> {
        let key = tenant_key(tenant_id);
        if self.is_overtaken(sequence, &[&key, ALL_TENANTS]) {
            debug!("Skipping overtaken TenantUpsert for '{}'", tenant_id);
            return Ok(());
        }
        self.tenant_manager
            .apply_sync_upsert(tenant_id, name, enabled)
            .await?;
        self.advance(sequence, &[&key, ANY_TENANT]);
        info!("Applied sync TenantUpsert: '{}' ({})", tenant_id, name);
        metrics::record_sync_applied("TenantUpsert");
        Ok(())
    }

    async fn tenant_deleted(&self, tenant_id: &str, sequence: u64) -> io::Result<()> {
        let key = tenant_key(tenant_id);
        if self.is_overtaken(sequence, &[&key, ALL_TENANTS]) {
            debug!("Skipping overtaken TenantDeleted for '{}'", tenant_id);
            return Ok(());
        }
        let removed_rules = self
            .store
            .write()
            .await
            .apply_sync_delete_tenant(tenant_id)?;
        self.tenant_manager.apply_sync_delete(tenant_id).await?;
        self.advance(
            sequence,
            &[&key, &tenant_deleted_key(tenant_id), ANY_TENANT],
        );
        info!(
            "Applied sync TenantDeleted: '{}' (removed {} rulesets)",
            tenant_id, removed_rules
        );
        metrics::record_sync_applied("TenantDeleted");
        Ok(())
    }

    async fn tenant_config_changed(&self, config_json: &str, sequence: u64) -> io::Result<()> {
        if self.is_overtaken(sequence, &[ANY_TENANT]) {
            debug!("Skipping overtaken TenantConfigChanged");
            return Ok(());
        }
        self.tenant_manager.apply_sync_config(config_json).await?;
        self.advance(sequence, &[ALL_TENANTS, ANY_TENANT]);
        info!("Applied sync TenantConfigChanged");
        metrics::record_sync_applied("TenantConfigChanged");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::positions::StreamState;
    use crate::tenant::{TenantDefaults, TenantStore};
    use serde_json::{json, Value};
    use std::path::Path;
    use tempfile::TempDir;

    const SERVER: &str = "srv_a";
    const TENANT: &str = "shop";
    const NOW: Duration = Duration::ZERO;

    /// An engine with its rules on disk. Opening the same directory again is a restart.
    struct Engine {
        applier: SyncApplier,
        store: Arc<RwLock<RuleStore>>,
        tenants: Arc<TenantManager>,
        dir: std::path::PathBuf,
    }

    impl Engine {
        async fn open(dir: &Path) -> Self {
            let rules_dir = dir.join("rules");
            let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
            store.enable_multi_tenancy("default".to_string());
            store.load_from_dir().unwrap();
            let store = Arc::new(RwLock::new(store));
            let defaults = TenantDefaults {
                default_qps_limit: None,
                default_burst_limit: None,
                default_timeout_ms: 100,
            };
            let tenant_store = TenantStore::new(dir.join("tenants.json"));
            let tenants = Arc::new(
                TenantManager::new(Some(tenant_store), defaults)
                    .await
                    .unwrap(),
            );
            let stream = StreamState {
                id: "stream".into(),
                first_sequence: 1,
                last_sequence: 1000,
            };
            let applier = SyncApplier::new(
                SERVER.into(),
                store.clone(),
                tenants.clone(),
                Arc::new(AuditLogger::new(Some(dir.join("audit")), 100)),
                SyncPositions::open(Some(&rules_dir), &stream),
            );
            Self {
                applier,
                store,
                tenants,
                dir: dir.to_path_buf(),
            }
        }

        async fn receive(&self, sequence: u64, event: &SyncEvent) -> Handled {
            self.applier
                .handle(event, Delivery { sequence, age: NOW })
                .await
        }

        /// Handle a message and tell the platform, as the subscriber does.
        async fn receive_and_report(&self, sequence: u64, event: &SyncEvent) -> Option<SyncEvent> {
            match self.receive(sequence, event).await {
                Handled::Report { feedback, due } => {
                    if let Some((key, sequence)) = due {
                        self.applier.feedback_sent(&key, sequence);
                    }
                    Some(feedback)
                }
                Handled::Done => None,
                Handled::Retry => panic!("not applied"),
            }
        }

        async fn running(&self) -> Option<String> {
            let store = self.store.read().await;
            let ruleset = store.get_for_tenant(TENANT, "refund")?;
            let value = serde_json::to_value(&*ruleset).unwrap();
            Some(value["steps"]["done"]["result"]["code"].as_str()?.into())
        }

        async fn history(&self) -> Vec<String> {
            let store = self.store.read().await;
            let versions = store.list_versions_for_tenant(TENANT, "refund").unwrap();
            versions.versions.into_iter().map(|v| v.version).collect()
        }

        fn audit(&self) -> Vec<Value> {
            let Ok(files) = std::fs::read_dir(self.dir.join("audit")) else {
                return vec![];
            };
            files
                .flat_map(|file| {
                    let content = std::fs::read_to_string(file.unwrap().path()).unwrap();
                    content
                        .lines()
                        .map(|line| serde_json::from_str(line).unwrap())
                        .collect::<Vec<Value>>()
                })
                .collect()
        }
    }

    fn rule(version: &str, code: &str) -> Value {
        json!({
            "config": { "name": "refund", "version": version, "entry_step": "check" },
            "steps": {
                "check": { "id": "check", "name": "Check", "type": "decision",
                    "branches": [{ "condition": "amount > 100", "next_step": "done" }],
                    "default_next": "done" },
                "done": { "id": "done", "name": "Done", "type": "terminal",
                    "result": { "code": code } }
            }
        })
    }

    fn put(ruleset: &Value, execution_id: Option<&str>) -> SyncEvent {
        SyncEvent::RulePut {
            tenant_id: TENANT.into(),
            name: "refund".into(),
            ruleset_json: ruleset.to_string(),
            version: ruleset["config"]["version"].as_str().unwrap().into(),
            release_execution_id: execution_id.map(Into::into),
            target_server_ids: None,
        }
    }

    fn assert_applied(feedback: Option<SyncEvent>, execution: &str) {
        match feedback {
            Some(SyncEvent::ReleaseExecutionAck {
                execution_id,
                server_id,
                ..
            }) => {
                assert_eq!(execution_id, execution);
                assert_eq!(server_id, SERVER);
            }
            other => panic!("expected an ack, got {other:?}"),
        }
    }

    fn assert_failed(feedback: Option<SyncEvent>, execution: &str, reason: &str) {
        match feedback {
            Some(SyncEvent::ReleaseExecutionFailed {
                execution_id,
                error,
                ..
            }) => {
                assert_eq!(execution_id, execution);
                assert!(error.contains(reason), "{error}");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn same_version_with_the_same_content_is_not_applied_again() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        engine
            .receive_and_report(1, &put(&rule("1.0.0", "A"), None))
            .await;

        let feedback = engine
            .receive_and_report(2, &put(&rule("1.0.0", "A"), Some("release")))
            .await;

        assert_applied(feedback, "release");
        assert!(engine.history().await.is_empty());
        assert_eq!(engine.audit().len(), 1);
    }

    #[tokio::test]
    async fn same_version_with_other_content_replaces_it() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        engine
            .receive_and_report(1, &put(&rule("1.0.0", "A"), None))
            .await;

        let feedback = engine
            .receive_and_report(2, &put(&rule("1.0.0", "B"), Some("release")))
            .await;

        assert_applied(feedback, "release");
        assert_eq!(engine.running().await.unwrap(), "B");
        assert_eq!(engine.history().await, ["1.0.0"]);
        let audit = engine.audit();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[1]["event"], "rule_updated");
        assert_eq!(audit[1]["rule_name"], "shop/refund");

        let restarted = Engine::open(dir.path()).await;
        assert_eq!(restarted.running().await.unwrap(), "B");
    }

    #[tokio::test]
    async fn a_ruleset_that_cannot_run_is_reported_as_failed() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        engine
            .receive_and_report(1, &put(&rule("1.0.0", "A"), None))
            .await;

        // It would be accepted, and then not load on the next start.
        let mut dangling = rule("1.0.0", "B");
        dangling["steps"]["check"]["default_next"] = json!("nowhere");
        let feedback = engine
            .receive_and_report(2, &put(&dangling, Some("release-1")))
            .await;
        assert_failed(feedback, "release-1", "nowhere");

        // It would run under another name, and `refund` would stay as it is.
        let mut renamed = rule("1.0.0", "B");
        renamed["config"]["name"] = json!("refunds");
        let feedback = engine
            .receive_and_report(3, &put(&renamed, Some("release-2")))
            .await;
        assert_failed(feedback, "release-2", "config.name is 'refunds'");

        assert_eq!(engine.running().await.unwrap(), "A");
        assert_eq!(engine.store.read().await.len(), 1);
    }

    #[tokio::test]
    async fn a_ruleset_that_cannot_be_saved_is_reported_as_failed() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        // Something in the way of the rule file.
        std::fs::create_dir_all(dir.path().join("rules/shop/refund.json")).unwrap();

        let feedback = engine
            .receive_and_report(1, &put(&rule("1.0.0", "A"), Some("release")))
            .await;

        assert_failed(feedback, "release", "Failed to persist");
        assert_eq!(engine.running().await, None);
    }

    #[tokio::test]
    async fn a_redelivered_message_does_not_bring_old_content_back() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let old = put(&rule("1.0.0", "A"), Some("release-1"));
        let new = put(&rule("1.0.0", "B"), Some("release-2"));
        engine.receive_and_report(1, &old).await;
        engine.receive_and_report(2, &new).await;

        // Whoever still waits for the old release is told that it does not run.
        let feedback = engine.receive_and_report(1, &old).await;
        assert_failed(feedback, "release-1", "newer change");
        assert!(engine.receive_and_report(2, &new).await.is_none());
        assert_eq!(engine.running().await.unwrap(), "B");
    }

    #[tokio::test]
    async fn replaying_the_whole_stream_after_a_restart_changes_nothing() {
        let dir = TempDir::new().unwrap();
        let stream = [
            put(&rule("1.0.0", "A"), Some("release-1")),
            put(&rule("1.0.1", "B"), Some("release-2")),
            put(&rule("1.0.1", "C"), Some("release-3")),
        ];
        let engine = Engine::open(dir.path()).await;
        for (i, event) in stream.iter().enumerate() {
            engine.receive_and_report(i as u64 + 1, event).await;
        }
        let history = engine.history().await;

        let restarted = Engine::open(dir.path()).await;
        for (i, event) in stream.iter().enumerate() {
            let delivery = Delivery {
                sequence: i as u64 + 1,
                age: RELEASE_STILL_WAITED_FOR,
            };
            let handled = restarted.applier.handle(event, delivery).await;
            assert!(matches!(handled, Handled::Done), "{handled:?}");
            assert_eq!(restarted.running().await.unwrap(), "C");
        }
        assert_eq!(restarted.history().await, history);
    }

    #[tokio::test]
    async fn a_replay_restores_rules_that_were_cleared_from_disk() {
        let dir = TempDir::new().unwrap();
        let old = put(&rule("1.0.0", "A"), None);
        let new = put(&rule("1.0.0", "B"), None);
        let engine = Engine::open(dir.path()).await;
        engine.receive_and_report(1, &old).await;
        engine.receive_and_report(2, &new).await;
        std::fs::remove_dir_all(dir.path().join("rules/shop")).unwrap();

        let restarted = Engine::open(dir.path()).await;
        assert_eq!(restarted.running().await, None);
        restarted.receive_and_report(1, &old).await;
        restarted.receive_and_report(2, &new).await;
        assert_eq!(restarted.running().await.unwrap(), "B");
    }

    #[tokio::test]
    async fn a_deleted_ruleset_stays_deleted() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let created = put(&rule("1.0.0", "A"), None);
        let deleted = SyncEvent::RuleDeleted {
            tenant_id: TENANT.into(),
            name: "refund".into(),
        };
        engine.receive_and_report(1, &created).await;
        engine.receive_and_report(2, &deleted).await;
        engine.receive_and_report(1, &created).await;
        assert_eq!(engine.running().await, None);

        // And a redelivered delete does not take its successor away.
        engine.receive_and_report(3, &created).await;
        engine.receive_and_report(2, &deleted).await;
        assert_eq!(engine.running().await.unwrap(), "A");
    }

    #[tokio::test]
    async fn feedback_that_got_lost_is_sent_again() {
        let dir = TempDir::new().unwrap();
        let release = put(&rule("1.0.0", "A"), Some("release"));
        // Applied, but the engine stops before the platform is told.
        let engine = Engine::open(dir.path()).await;
        engine.receive(1, &release).await;

        let restarted = Engine::open(dir.path()).await;
        assert_applied(restarted.receive_and_report(1, &release).await, "release");
        assert!(restarted.receive_and_report(1, &release).await.is_none());
    }

    #[tokio::test]
    async fn a_rollback_speaks_for_the_rollout_it_overtook() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let rollout = put(&rule("1.0.1", "B"), Some("release"));
        let rollback = put(&rule("1.0.0", "A"), Some("release"));

        assert_applied(engine.receive_and_report(2, &rollback).await, "release");
        // Saying "failed" here would fail the rollback.
        assert!(engine.receive_and_report(1, &rollout).await.is_none());
        assert_eq!(engine.running().await.unwrap(), "A");
    }

    #[tokio::test]
    async fn a_batch_for_other_servers_is_left_alone() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let batch = |code: &str, server: &str| {
            let mut event = put(&rule("1.0.0", code), Some("release"));
            if let SyncEvent::RulePut {
                target_server_ids, ..
            } = &mut event
            {
                *target_server_ids = Some(vec![server.to_string()]);
            }
            event
        };
        let theirs = engine.receive_and_report(2, &batch("B", "srv_b")).await;
        assert!(theirs.is_none());
        assert_eq!(engine.running().await, None);
        // It says nothing about where this engine is.
        assert_applied(
            engine.receive_and_report(1, &batch("A", SERVER)).await,
            "release",
        );
        assert_eq!(engine.running().await.unwrap(), "A");
    }

    #[tokio::test]
    async fn overtaken_tenant_events_change_nothing() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let upsert = |enabled| SyncEvent::TenantUpsert {
            tenant_id: TENANT.into(),
            name: "Shop".into(),
            enabled,
        };
        engine.receive_and_report(1, &upsert(true)).await;
        engine.receive_and_report(2, &upsert(false)).await;
        engine.receive_and_report(1, &upsert(true)).await;
        assert!(!engine.tenants.get(TENANT).await.unwrap().enabled);

        // Rules of a deleted tenant do not come back either.
        let created = put(&rule("1.0.0", "A"), None);
        let deleted = SyncEvent::TenantDeleted {
            tenant_id: TENANT.into(),
        };
        engine.receive_and_report(4, &deleted).await;
        engine.receive_and_report(3, &created).await;
        engine.receive_and_report(2, &upsert(false)).await;
        assert_eq!(engine.running().await, None);
        assert!(engine.tenants.get(TENANT).await.is_none());

        let emptied = SyncEvent::TenantConfigChanged {
            config_json: "{}".into(),
        };
        engine.receive_and_report(6, &upsert(true)).await;
        engine.receive_and_report(5, &emptied).await;
        assert!(engine.tenants.get(TENANT).await.is_some());

        // A newer one is kept over a restart.
        engine.receive_and_report(7, &emptied).await;
        let restarted = Engine::open(dir.path()).await;
        assert!(restarted.tenants.get(TENANT).await.is_none());
    }

    #[tokio::test]
    async fn own_events_only_apply_over_older_foreign_ones() {
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path()).await;
        let local = |code: &str| {
            let ruleset = parse_synced_ruleset(&rule("1.0.0", code).to_string()).unwrap();
            let store = engine.store.clone();
            async move {
                let mut store = store.write().await;
                store.put_for_tenant(TENANT, ruleset).unwrap();
            }
        };
        let own = |sequence, code: &str| {
            let event = put(&rule("1.0.0", code), None);
            let applier = &engine.applier;
            async move {
                let delivery = Delivery { sequence, age: NOW };
                applier.handle_own(&event, delivery).await;
            }
        };

        // Two local changes; the echo of the first must not undo the second.
        local("A").await;
        local("B").await;
        own(1, "A").await;
        assert_eq!(engine.running().await.unwrap(), "B");
        own(2, "B").await;
        // Nor may anything that is older than the change.
        engine
            .receive_and_report(1, &put(&rule("1.0.0", "X"), None))
            .await;
        assert_eq!(engine.running().await.unwrap(), "B");

        // A local change whose echo comes after a foreign message: the change is last
        // in the stream, so everybody else ends up with it.
        local("C").await;
        engine
            .receive_and_report(3, &put(&rule("1.0.0", "X"), None))
            .await;
        own(4, "C").await;
        assert_eq!(engine.running().await.unwrap(), "C");
    }
}
