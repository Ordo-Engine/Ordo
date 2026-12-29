//! Ordo Rule Engine Server
//!
//! Provides HTTP, gRPC, and Unix Domain Socket APIs for rule execution.
//!
//! # Usage
//!
//! ```bash
//! # Start with default settings (HTTP on 8080, gRPC on 50051)
//! ordo-server
//!
//! # Start with UDS support
//! ordo-server --uds-path /tmp/ordo.sock
//!
//! # Disable HTTP, only gRPC
//! ordo-server --disable-http
//!
//! # Custom ports
//! ordo-server --http-addr 0.0.0.0:9090 --grpc-addr 0.0.0.0:9091
//!
//! # Enable audit logging with 10% sampling
//! ordo-server --audit-dir ./audit --audit-sample-rate 10
//!
//! # Enable debug mode (for development/testing only!)
//! ordo-server --debug-mode
//!
//! # Using environment variables
//! ORDO_HTTP_ADDR=0.0.0.0:9090 ORDO_DEBUG_MODE=true ordo-server
//! ```

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::State,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use clap::Parser;
use ordo_grpc::ordo_service_server::OrdoServiceServer;
use tokio::sync::{watch, RwLock};
use tonic::transport::Server as TonicServer;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::{Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use tracing::{info, warn};

mod api;
mod audit;
mod capability_registry;
mod capture;
mod config;
pub mod debug;
mod decide;
mod error;
mod grpc;
mod json;
mod metrics;
mod middleware;
mod rate_limiter;
mod reload_errors;
mod store;
mod sync;
mod telemetry;
mod tenant;
#[cfg(unix)]
mod uds;
pub mod wal;
pub mod webhook;

use audit::AuditLogger;
use capability_registry::{build_rule_executor, build_server_capability_invoker, invoke_http_json};
use config::ServerConfig;
use grpc::OrdoGrpcService;
use metrics::PrometheusMetricSink;
use ordo_core::prelude::RuleExecutor;
use ordo_core::signature::ed25519::decode_public_key;
use ordo_core::signature::RuleVerifier;
use rate_limiter::RateLimiter;
use std::fs;
use store::RuleStore;
use sync::file_watcher::RecentWrites;
use tenant::{default_tenant_store_path, TenantDefaults, TenantManager, TenantStore};
use wal::WalManager;

/// Application state shared between HTTP handlers
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<RwLock<RuleStore>>,
    pub audit_logger: Arc<AuditLogger>,
    /// Opt-in IO capture logger (no-op unless --capture-io-path is set)
    pub capture: Arc<capture::CaptureLogger>,
    pub metric_sink: Arc<PrometheusMetricSink>,
    /// Shared executor for rule execution (avoids holding lock during execution)
    pub executor: Arc<RuleExecutor>,
    /// Server configuration
    pub config: Arc<ServerConfig>,
    /// Signature verifier (if enabled)
    pub signature_verifier: Option<RuleVerifier>,
    /// Debug session manager (only active in debug mode)
    pub debug_sessions: Arc<debug::DebugSessionManager>,
    /// Tenant manager
    pub tenant_manager: Arc<TenantManager>,
    /// Tenant rate limiter
    pub rate_limiter: Arc<RateLimiter>,
    /// Webhook manager
    pub webhook_manager: Arc<webhook::WebhookManager>,
    /// Decision model gateway (only with --decide-upstream)
    pub decide: Option<Arc<decide::DecideGateway>>,
}

/// Startup error for a data path the server user cannot write, such as a
/// read-only volume or a host folder mounted into the container.
fn unwritable(what: &str, path: &std::path::Path, err: std::io::Error) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        anyhow::anyhow!(
            "{what} at {path:?}: {err}. The server user cannot write there. Make the \
             rules directory writable, or point --wal-dir (ORDO_WAL_DIR) and \
             --tenants-dir (ORDO_TENANTS_DIR, a file path) at a writable location."
        )
    } else {
        anyhow::anyhow!("{what} at {path:?}: {err}")
    }
}

fn build_signature_verifier(config: &ServerConfig) -> anyhow::Result<Option<RuleVerifier>> {
    if !config.signature_enabled {
        return Ok(None);
    }

    let mut keys = Vec::new();
    for encoded in &config.signature_trusted_keys {
        keys.push(decode_public_key(encoded).map_err(|e| anyhow::anyhow!(e))?);
    }

    if let Some(path) = &config.signature_trusted_keys_file {
        let content = fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("Failed to read trusted keys file {:?}: {}", path, e))?;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            keys.push(decode_public_key(trimmed).map_err(|e| anyhow::anyhow!(e))?);
        }
    }

    Ok(Some(RuleVerifier::new(keys, config.signature_require)))
}

/// Build TLS config for the gRPC server from CLI/env settings.
fn build_grpc_tls_config(
    config: &ServerConfig,
) -> anyhow::Result<Option<tonic::transport::ServerTlsConfig>> {
    if !config.grpc_tls_active() {
        return Ok(None);
    }

    let cert_path = config
        .grpc_tls_cert
        .as_ref()
        .expect("validated by ServerConfig::validate");
    let key_path = config
        .grpc_tls_key
        .as_ref()
        .expect("validated by ServerConfig::validate");

    let cert_pem = std::fs::read(cert_path)
        .map_err(|e| anyhow::anyhow!("Failed to read gRPC TLS cert {:?}: {}", cert_path, e))?;
    let key_pem = std::fs::read(key_path)
        .map_err(|e| anyhow::anyhow!("Failed to read gRPC TLS key {:?}: {}", key_path, e))?;

    let identity = tonic::transport::Identity::from_pem(cert_pem, key_pem);
    let mut tls = tonic::transport::ServerTlsConfig::new().identity(identity);

    if config.grpc_mtls_enabled {
        let ca_path = config
            .grpc_tls_client_ca
            .as_ref()
            .expect("validated by ServerConfig::validate");
        let ca_pem = std::fs::read(ca_path).map_err(|e| {
            anyhow::anyhow!("Failed to read gRPC client CA cert {:?}: {}", ca_path, e)
        })?;
        let ca_cert = tonic::transport::Certificate::from_pem(ca_pem);
        tls = tls.client_ca_root(ca_cert);
        info!("gRPC mTLS enabled (client certificate required)");
    } else {
        info!("gRPC TLS enabled");
    }

    Ok(Some(tls))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Install panic hook first — before any other setup — so panics are always logged.
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("Box<dyn Any>");
        // Use both tracing (may not be initialized yet) and stderr as fallback.
        tracing::error!(location = %location, "PANIC: {}", payload);
        eprintln!("PANIC at {location}: {payload}");
    }));

    // Parse command line arguments (also reads from environment variables)
    let config = Arc::new(ServerConfig::parse());

    // Initialize structured logging (+ optional OTLP tracing)
    let otel_provider = telemetry::init(
        &config.service_name,
        &config.log_level,
        &config.log_format,
        config.otlp_endpoint.as_deref(),
    );

    // Validate configuration
    if let Err(e) = config.validate() {
        return Err(anyhow::anyhow!("Configuration error: {}", e));
    }

    // Log instance role
    info!("Instance role: {}", config.role);
    if config.is_read_only() {
        info!(
            "Read-only mode — write requests will be rejected (writer: {})",
            config.writer_addr.as_deref().unwrap_or("not configured")
        );
    }

    // Log debug mode warning
    if config.debug_enabled() {
        warn!("╔════════════════════════════════════════════════════════════╗");
        warn!("║  DEBUG MODE ENABLED - DO NOT USE IN PRODUCTION!            ║");
        warn!("║  Debug API endpoints are exposed and may impact performance║");
        warn!("╚════════════════════════════════════════════════════════════╝");
    }

    // Initialize Prometheus metric sink for custom rule metrics
    let metric_sink = Arc::new(PrometheusMetricSink::new());
    info!("Initialized Prometheus metric sink for custom rule metrics");

    let signature_verifier = build_signature_verifier(&config)?;

    // Initialize audit logger
    let audit_logger = Arc::new(AuditLogger::new(
        config.audit_dir.clone(),
        config.audit_sample_rate,
    ));

    // Initialize IO capture logger (disabled unless a capture path is configured)
    let capture = Arc::new(capture::CaptureLogger::new(
        config.capture_io_path.clone(),
        config.capture_io_sample_rate,
    ));
    if capture.is_enabled() {
        info!(
            "IO capture enabled: dir={:?}, sample_rate={}% — captured inputs may contain PII",
            config.capture_io_path, config.capture_io_sample_rate
        );
    }

    // Log audit configuration
    if config.audit_dir.is_some() {
        info!(
            "Audit logging enabled: dir={:?}, sample_rate={}%",
            config.audit_dir, config.audit_sample_rate
        );
    } else {
        info!(
            "Audit logging to stdout only, sample_rate={}%",
            config.audit_sample_rate
        );
    }

    let capability_invoker =
        build_server_capability_invoker(metric_sink.clone(), Some(audit_logger.clone()));

    // Initialize shared store (with or without persistence)
    let store = if let Some(ref rules_dir) = config.rules_dir {
        let store_dir = if config.multi_tenancy_enabled {
            rules_dir.join("tenants")
        } else {
            rules_dir.clone()
        };
        info!(
            "Initializing store with persistence at {:?} (max {} versions)",
            store_dir, config.max_versions
        );
        let mut store = RuleStore::new_with_persistence_and_metrics_and_capabilities(
            store_dir,
            config.max_versions,
            metric_sink.clone(),
            Some(capability_invoker.clone()),
        );
        if let Some(verifier) = signature_verifier.clone() {
            store.set_signature_verifier(verifier, config.effective_allow_unsigned_local());
        }
        if config.multi_tenancy_enabled {
            store.enable_multi_tenancy(config.default_tenant.clone());
        }
        store.set_resource_limits(config.max_rules_per_tenant, config.max_total_rules);

        // ── WAL: open, replay uncommitted entries, then load rules ───
        let store_dir_for_wal = if config.multi_tenancy_enabled {
            rules_dir.join("tenants")
        } else {
            rules_dir.clone()
        };
        let wal_opt: Option<Arc<WalManager>> = if !config.wal_disabled {
            let wal_dir = config
                .wal_dir
                .clone()
                .unwrap_or_else(|| store_dir_for_wal.join("wal"));
            match WalManager::open(
                wal_dir.clone(),
                config.wal_max_segment_bytes,
                config.wal_max_closed_segments,
            ) {
                Ok(wal) => {
                    info!("WAL opened at {:?}", wal_dir);
                    let wal = Arc::new(wal);
                    // Replay any uncommitted entries before loading rules from disk
                    replay_wal(&mut store, &wal);
                    Some(wal)
                }
                Err(e) => return Err(unwritable("Failed to open WAL", &wal_dir, e)),
            }
        } else {
            warn!("WAL is disabled; crash-safe persistence is not guaranteed");
            None
        };

        // Load existing rules from directory
        match store.load_from_dir() {
            Ok(count) => {
                if count > 0 {
                    info!("Loaded {} rules from {:?}", count, rules_dir);
                } else {
                    info!(
                        "No rules found in {:?}, starting with empty store",
                        rules_dir
                    );
                }
            }
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "Failed to load rules from {:?}: {}",
                    rules_dir,
                    e
                ));
            }
        }

        // Load external data from data/ subdirectory
        match store.load_data_from_dir() {
            Ok(count) => {
                if count > 0 {
                    info!("Loaded {} external data entries", count);
                }
            }
            Err(e) => {
                warn!("Failed to load external data: {}", e);
            }
        }

        // Attach WAL for ongoing writes (after load_from_dir so replay is clean)
        if let Some(ref wal) = wal_opt {
            store.set_wal(wal.clone());
            info!("WAL attached; crash-safe persistence enabled");
        }

        Arc::new(RwLock::new(store))
    } else {
        info!("Initializing in-memory store (no persistence)");
        let mut store = RuleStore::new_with_metrics_and_capabilities(
            metric_sink.clone(),
            Some(capability_invoker.clone()),
        );
        if let Some(verifier) = signature_verifier.clone() {
            store.set_signature_verifier(verifier, config.effective_allow_unsigned_local());
        }
        if config.multi_tenancy_enabled {
            store.enable_multi_tenancy(config.default_tenant.clone());
        }
        store.set_resource_limits(config.max_rules_per_tenant, config.max_total_rules);
        Arc::new(RwLock::new(store))
    };

    // Initialize metrics
    metrics::init();
    {
        let store_guard = store.read().await;
        metrics::set_rules_count(store_guard.len() as i64);
        metrics::set_tenant_rules_count(
            &config.default_tenant,
            store_guard.list_for_tenant(&config.default_tenant).len() as i64,
        );
    }

    // Initialize shared executor (moved out of RuleStore for lock-free execution)
    let metric_sink_trait: Arc<dyn ordo_core::prelude::MetricSink> = metric_sink.clone();
    let executor = Arc::new(build_rule_executor(
        metric_sink_trait,
        Some(capability_invoker.clone()),
    ));

    // Initialize debug session manager
    let debug_sessions = Arc::new(debug::DebugSessionManager::new());
    // Initialize tenant manager
    let tenant_defaults = TenantDefaults {
        default_qps_limit: config.default_tenant_qps,
        default_burst_limit: config.default_tenant_burst,
        default_timeout_ms: config.default_tenant_timeout_ms,
    };
    let tenant_store = config.tenants_dir.clone().or_else(|| {
        config
            .rules_dir
            .as_ref()
            .map(|dir| default_tenant_store_path(dir))
    });
    let tenant_store_path = tenant_store.clone().unwrap_or_default();
    let tenant_store = tenant_store.map(TenantStore::new);
    let tenant_manager = Arc::new(
        TenantManager::new(tenant_store, tenant_defaults)
            .await
            .map_err(|e| unwritable("Failed to load tenant settings", &tenant_store_path, e))?,
    );
    tenant_manager
        .ensure_default(&config.default_tenant)
        .await
        .map_err(|e| unwritable("Failed to save tenant settings", &tenant_store_path, e))?;

    let rate_limiter = Arc::new(RateLimiter::new());
    let recent_writes = Arc::new(RecentWrites::new());

    // Wire up self-write suppression so file watcher skips files this process persisted
    {
        let mut store_guard = store.write().await;
        store_guard.set_recent_writes(recent_writes.clone());
    }

    // Shutdown broadcast channel — signal handlers and servers share this.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let webhook_manager = webhook::WebhookManager::new_with_capabilities(
        shutdown_rx.clone(),
        Some(capability_invoker.clone()),
    );

    // Log server started event
    {
        let store_guard = store.read().await;
        audit_logger.log_server_started(ordo_core::VERSION, store_guard.len());
    }

    // Optional global in-flight concurrency limiter, shared across the HTTP and
    // gRPC transports (C5). `0` = unlimited, preserving historical behaviour.
    let exec_semaphore: Option<Arc<tokio::sync::Semaphore>> =
        if config.max_concurrent_executions > 0 {
            info!(
                "Global concurrency limit enabled: {} in-flight data requests",
                config.max_concurrent_executions
            );
            Some(Arc::new(tokio::sync::Semaphore::new(
                config.max_concurrent_executions,
            )))
        } else {
            None
        };

    // Create tasks for each enabled protocol
    let mut tasks = Vec::new();

    // HTTP Server
    if config.http_enabled() {
        let http_store = store.clone();
        let http_audit_logger = audit_logger.clone();
        let http_capture = capture.clone();
        let http_metric_sink = metric_sink.clone();
        let http_executor = executor.clone();
        let http_config = config.clone();
        let http_signature_verifier = signature_verifier.clone();
        let http_debug_sessions = debug_sessions.clone();
        let http_tenant_manager = tenant_manager.clone();
        let http_rate_limiter = rate_limiter.clone();
        let http_webhook_manager = webhook_manager.clone();
        let http_addr = config.http_addr();
        let http_shutdown_rx = shutdown_rx.clone();
        let http_exec_semaphore = exec_semaphore.clone();
        tasks.push(tokio::spawn(async move {
            start_http_server(
                http_addr,
                http_store,
                http_audit_logger,
                http_capture,
                http_metric_sink,
                http_executor,
                http_config,
                http_signature_verifier,
                http_debug_sessions,
                http_tenant_manager,
                http_rate_limiter,
                http_webhook_manager,
                http_exec_semaphore,
                http_shutdown_rx,
            )
            .await
        }));
    }

    // gRPC Server
    if config.grpc_enabled() {
        let grpc_tls_config = build_grpc_tls_config(&config)?;
        let grpc_store = store.clone();
        let grpc_executor = executor.clone();
        let grpc_addr = config.grpc_addr();
        let default_tenant = config.default_tenant.clone();
        let grpc_tenant_manager = tenant_manager.clone();
        let grpc_rate_limiter = rate_limiter.clone();
        let grpc_multi_tenancy_enabled = config.multi_tenancy_enabled;
        let grpc_max_body = config.max_request_body_bytes;
        let grpc_role = config.role;
        let grpc_writer_addr = config.writer_addr.clone();
        let grpc_shutdown_rx = shutdown_rx.clone();
        let grpc_exec_semaphore = exec_semaphore.clone();
        tasks.push(tokio::spawn(async move {
            start_grpc_server(
                grpc_addr,
                grpc_store,
                grpc_executor,
                default_tenant,
                grpc_tenant_manager,
                grpc_rate_limiter,
                grpc_multi_tenancy_enabled,
                grpc_max_body,
                grpc_role,
                grpc_writer_addr,
                grpc_tls_config,
                grpc_exec_semaphore,
                grpc_shutdown_rx,
            )
            .await
        }));
    }

    // UDS Server (Unix only)
    #[cfg(unix)]
    if config.uds_enabled() {
        let uds_store = store.clone();
        let uds_executor = executor.clone();
        let uds_path = config.uds_path.clone().unwrap();
        let default_tenant = config.default_tenant.clone();
        let uds_tenant_manager = tenant_manager.clone();
        let uds_rate_limiter = rate_limiter.clone();
        let uds_multi_tenancy_enabled = config.multi_tenancy_enabled;
        let uds_max_body = config.max_request_body_bytes;
        let uds_shutdown_rx = shutdown_rx.clone();
        tasks.push(tokio::spawn(async move {
            uds::start_uds_server(
                &uds_path,
                uds_store,
                uds_executor,
                default_tenant,
                uds_tenant_manager,
                uds_rate_limiter,
                uds_multi_tenancy_enabled,
                uds_max_body,
                uds_shutdown_rx,
            )
            .await
            .map_err(|e| anyhow::anyhow!("UDS server error: {}", e))
        }));
    }

    // File watcher (if --watch-rules is set and --rules-dir is configured)
    let mut watcher_handle: Option<tokio::task::JoinHandle<()>> = None;
    if config.watch_rules {
        if let Some(ref rules_dir) = config.rules_dir {
            let watch_dir = if config.multi_tenancy_enabled {
                rules_dir.join("tenants")
            } else {
                rules_dir.clone()
            };
            let handle = sync::file_watcher::start_file_watcher(
                watch_dir,
                store.clone(),
                tenant_manager.clone(),
                recent_writes.clone(),
                shutdown_rx.clone(),
            )
            .await;
            watcher_handle = Some(handle);
            info!("File watcher enabled for {:?}", rules_dir);
        } else {
            warn!("--watch-rules requires --rules-dir; file watching disabled");
        }
    }

    // NATS sync (if configured and `nats-sync` feature is enabled)
    #[cfg(feature = "nats-sync")]
    let mut nats_subscriber_handle: Option<tokio::task::JoinHandle<()>> = None;
    #[cfg(feature = "nats-sync")]
    let mut nats_rpc_handle: Option<tokio::task::JoinHandle<()>> = None;
    #[cfg(feature = "nats-sync")]
    let mut nats_jetstream: Option<async_nats::jetstream::Context> = None;
    #[cfg(feature = "nats-sync")]
    if let Some(ref nats_url) = config.nats_url {
        let instance_id = config.resolve_instance_id();
        let server_id = config.resolve_server_id()?;
        info!(
            "Initializing NATS sync (url={}, instance={}, prefix={})",
            sync::nats_sync::display_url(nats_url),
            instance_id,
            config.nats_subject_prefix
        );

        match sync::nats_sync::connect_client(nats_url).await {
            Ok(nats_client) => {
                let jetstream = async_nats::jetstream::new(nats_client.clone());
                if let Err(e) =
                    sync::nats_sync::ensure_stream(&jetstream, &config.nats_subject_prefix).await
                {
                    warn!("Failed to ensure NATS stream: {} — NATS sync disabled", e);
                } else {
                    // Writer: set up publisher → channel → store/tenant_manager
                    if !config.is_read_only() {
                        let publisher = sync::nats_sync::NatsPublisher::new(
                            jetstream.clone(),
                            config.nats_subject_prefix.clone(),
                            instance_id.clone(),
                        );
                        let sync_tx = publisher.start(shutdown_rx.clone());
                        {
                            let mut store_guard = store.write().await;
                            store_guard.set_sync_tx(sync_tx.clone());
                        }
                        tenant_manager.set_sync_tx(sync_tx).await;
                        info!("NATS publisher started (writer mode)");
                    }

                    // All NATS-enabled instances subscribe so platform-published
                    // events reach standalone, writer, and reader nodes uniformly.
                    let subscription = async {
                        let consumer = sync::nats_sync::create_consumer(
                            &jetstream,
                            &instance_id,
                            &config.nats_subject_prefix,
                        )
                        .await?;
                        let stream = sync::nats_sync::stream_state(&jetstream).await?;
                        Ok::<_, async_nats::Error>((consumer, stream))
                    };
                    match subscription.await {
                        Ok((consumer, stream)) => {
                            let positions = sync::positions::SyncPositions::open(
                                store.read().await.rules_dir(),
                                &stream,
                            );
                            let applier = sync::apply::SyncApplier::new(
                                server_id.clone(),
                                store.clone(),
                                tenant_manager.clone(),
                                audit_logger.clone(),
                                positions,
                            );
                            let subscriber = sync::nats_sync::NatsSubscriber::new(
                                consumer,
                                jetstream.clone(),
                                config.nats_subject_prefix.clone(),
                                instance_id.clone(),
                                applier,
                            );
                            nats_subscriber_handle = Some(subscriber.start(shutdown_rx.clone()));
                            info!("NATS subscriber started");
                        }
                        Err(e) => {
                            warn!(
                                "Failed to create NATS consumer: {} — sync subscriber disabled",
                                e
                            );
                        }
                    }

                    let rpc_state = AppState {
                        store: store.clone(),
                        audit_logger: audit_logger.clone(),
                        capture: capture.clone(),
                        metric_sink: metric_sink.clone(),
                        executor: executor.clone(),
                        config: config.clone(),
                        signature_verifier: signature_verifier.clone(),
                        debug_sessions: debug_sessions.clone(),
                        tenant_manager: tenant_manager.clone(),
                        rate_limiter: rate_limiter.clone(),
                        webhook_manager: webhook_manager.clone(),
                        decide: None,
                    };
                    match start_server_control_rpc_responder(
                        nats_client.clone(),
                        config.nats_subject_prefix.clone(),
                        server_id.clone(),
                        rpc_state,
                        shutdown_rx.clone(),
                    )
                    .await
                    {
                        Ok(handle) => {
                            nats_rpc_handle = Some(handle);
                            info!("NATS server control RPC responder started");
                        }
                        Err(e) => {
                            warn!("Failed to start NATS server control RPC responder: {}", e);
                        }
                    }

                    nats_jetstream = Some(jetstream.clone());
                }
            }
            Err(e) => {
                warn!(
                    "Failed to connect to NATS at {}: {} — NATS sync disabled",
                    sync::nats_sync::display_url(nats_url),
                    e
                );
            }
        }
    }

    // Platform/server registry announcements.
    if let Some(token) = config.server_token.clone() {
        let server_id = config.resolve_server_id()?;
        let server_name = config.server_name.clone();
        let server_url = config.resolved_server_url();
        let version = env!("CARGO_PKG_VERSION").to_string();
        let reg_secret = config.platform_registration_secret.clone();
        let connect_token = config.platform_connect_token.clone();

        // NATS, when configured, is the primary liveness/heartbeat channel. HTTP then
        // only bootstraps registration (delivers the token) + self-heals the row on a
        // slow cadence; the frequent HTTP heartbeat is a fallback for NATS-less
        // deployments. This removes the dual 30s heartbeat both channels used to send.
        #[cfg(feature = "nats-sync")]
        let nats_enabled = nats_jetstream.is_some();
        #[cfg(not(feature = "nats-sync"))]
        let nats_enabled = false;

        if let Some(platform_url) = config.platform_url.clone() {
            let http_server_id = server_id.clone();
            let http_server_name = server_name.clone();
            let http_server_url = server_url.clone();
            let http_version = version.clone();
            let http_token = token.clone();
            let http_reg_secret = reg_secret.clone();
            let http_connect_token = connect_token.clone();
            let http_capability_invoker = capability_invoker.clone();
            let log_url = platform_url.clone();
            let log_name = http_server_name.clone();
            let http_nats_enabled = nats_enabled;

            let http_capabilities_json =
                serde_json::to_value(http_capability_invoker.list_capabilities())
                    .unwrap_or(serde_json::json!([]));

            tokio::spawn(async move {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap_or_default();

                let reg_url = format!("{}/api/v1/internal/register", platform_url);
                let hb_url = format!("{}/api/v1/internal/heartbeat", platform_url);
                let payload = serde_json::json!({
                    "server_id": http_server_id,
                    "name": http_server_name,
                    "url": http_server_url,
                    "token": http_token,
                    "version": http_version,
                    "capabilities": http_capabilities_json,
                });
                let hb_payload = serde_json::json!({ "server_id": http_server_id });

                // When NATS handles heartbeats, HTTP only needs to self-heal the
                // registration row occasionally; otherwise it is the sole channel.
                let period = if http_nats_enabled { 300 } else { 30 };
                let mut interval = tokio::time::interval(Duration::from_secs(period));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                loop {
                    let mut headers = std::collections::HashMap::new();
                    if let Some(ref secret) = http_reg_secret {
                        headers.insert("x-registration-secret".to_string(), secret.to_string());
                    }
                    if let Some(ref tok) = http_connect_token {
                        headers.insert("x-connect-token".to_string(), tok.to_string());
                    }
                    // Register (delivers the token + creates/refreshes the row).
                    match invoke_http_json(
                        Some(http_capability_invoker.clone()),
                        "post",
                        &reg_url,
                        headers.clone(),
                        &payload,
                        Some(5_000),
                    ) {
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => {
                            let mut r = client.post(&reg_url).json(&payload);
                            if let Some(ref secret) = http_reg_secret {
                                r = r.header("x-registration-secret", secret.as_str());
                            }
                            if let Some(ref tok) = http_connect_token {
                                r = r.header("x-connect-token", tok.as_str());
                            }
                            let _ = r.send().await;
                        }
                    }
                    // HTTP heartbeat is only the fallback when NATS is unavailable.
                    if !http_nats_enabled {
                        match invoke_http_json(
                            Some(http_capability_invoker.clone()),
                            "post",
                            &hb_url,
                            headers.clone(),
                            &hb_payload,
                            Some(5_000),
                        ) {
                            Ok(Some(_)) => {}
                            Ok(None) | Err(_) => {
                                let mut r = client.post(&hb_url).json(&hb_payload);
                                if let Some(ref secret) = http_reg_secret {
                                    r = r.header("x-registration-secret", secret.as_str());
                                }
                                let _ = r.send().await;
                            }
                        }
                    }
                    interval.tick().await;
                }
            });

            info!(platform_url = %log_url, server_name = %log_name, "HTTP-based platform registration enabled");
        }

        #[cfg(feature = "nats-sync")]
        if let Some(jetstream) = nats_jetstream.clone() {
            let subject_prefix = config.nats_subject_prefix.clone();
            let instance_id = config.resolve_instance_id();
            let nats_server_id = server_id.clone();
            let nats_server_name = server_name.clone();
            let nats_server_url = server_url.clone();
            let nats_version = version.clone();
            let nats_capabilities = capability_invoker.list_capabilities();
            let stats_interval = config.stats_interval_secs.max(1);
            let log_name2 = nats_server_name.clone();
            let log_url2 = nats_server_url.clone();

            tokio::spawn(async move {
                // Announce presence without token — token is delivered via HTTP only.
                let presence = sync::event::SyncEvent::ServerRegistered {
                    server_id: nats_server_id.clone(),
                    name: nats_server_name.clone(),
                    url: nats_server_url.clone(),
                    token: String::new(),
                    version: Some(nats_version.clone()),
                    org_id: None,
                    capabilities: nats_capabilities,
                };

                // Announce presence once at startup (the authoritative row + token
                // come from HTTP register; this lets NATS-only consumers discover the
                // server). Steady-state liveness is the heartbeat below — no repeated
                // ServerRegistered.
                let _ = sync::nats_sync::publish_immediate(
                    &jetstream,
                    &subject_prefix,
                    &instance_id,
                    presence,
                )
                .await;

                // Tick at the (fine) stats interval; send a heartbeat every ~30s
                // worth of ticks so liveness cadence is unchanged.
                let mut interval = tokio::time::interval(Duration::from_secs(stats_interval));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let heartbeat_every = (30 / stats_interval).max(1);
                let mut tick: u64 = 0;
                let mut last_stats: Vec<sync::event::RulesetExecStat> = Vec::new();

                loop {
                    interval.tick().await;
                    tick += 1;

                    if tick % heartbeat_every == 1 {
                        let _ = sync::nats_sync::publish_immediate(
                            &jetstream,
                            &subject_prefix,
                            &instance_id,
                            sync::event::SyncEvent::ServerHeartbeat {
                                server_id: nats_server_id.clone(),
                            },
                        )
                        .await;
                    }

                    // Report a cumulative execution-counter snapshot for the
                    // analytics pipeline — but only when the counters actually
                    // changed since the last report, so idle periods cost nothing
                    // even at a fine interval.
                    let rulesets = sync::exec_stats::build_execution_stats();
                    if !rulesets.is_empty() && rulesets != last_stats {
                        last_stats = rulesets.clone();
                        let _ = sync::nats_sync::publish_immediate(
                            &jetstream,
                            &subject_prefix,
                            &instance_id,
                            sync::event::SyncEvent::ServerExecutionStats {
                                server_id: nats_server_id.clone(),
                                rulesets,
                            },
                        )
                        .await;
                    }
                }
            });

            info!(server_name = %log_name2, server_url = %log_url2, "NATS-based server presence enabled (token registered via HTTP)");
        }
    }

    // Wait for shutdown signal or unexpected server exit, then drain gracefully.
    let shutdown_timeout = Duration::from_secs(config.shutdown_timeout_secs);

    if !tasks.is_empty() {
        // Build the shutdown signal future.
        let shutdown_signal = async {
            let ctrl_c = tokio::signal::ctrl_c();
            #[cfg(unix)]
            {
                let mut sigterm =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                        .unwrap();
                tokio::select! {
                    _ = ctrl_c => {},
                    _ = sigterm.recv() => {},
                }
            }
            #[cfg(not(unix))]
            ctrl_c.await.ok();
        };

        let all_tasks = futures::future::join_all(tasks);
        tokio::pin!(all_tasks);

        // Phase 1: Run until a signal arrives OR all servers exit on their own.
        tokio::select! {
            _ = shutdown_signal => {
                let uptime = metrics::START_TIME.elapsed().as_secs();
                audit_logger.log_server_stopped(uptime);
                info!(
                    uptime_secs = uptime,
                    timeout_secs = shutdown_timeout.as_secs(),
                    "Shutdown signal received — draining connections"
                );

                // Notify all servers to begin graceful shutdown.
                shutdown_tx.send(true).ok();

                // Phase 2: Wait for servers to finish, with a timeout.
                match tokio::time::timeout(shutdown_timeout, &mut all_tasks).await {
                    Ok(results) => {
                        for r in results {
                            r??;
                        }
                    }
                    Err(_) => {
                        warn!(
                            timeout_secs = shutdown_timeout.as_secs(),
                            "Graceful shutdown timed out — forcing exit"
                        );
                    }
                }
            }
            results = &mut all_tasks => {
                // Servers exited on their own (crash or error).
                for r in results {
                    r??;
                }
            }
        }
    } else {
        info!("No servers enabled. Exiting.");
    }

    // Stop the file watcher (it listens on shutdown_rx too, but abort for certainty).
    if let Some(handle) = watcher_handle {
        handle.abort();
        let _ = handle.await;
    }

    // Stop the NATS subscriber.
    #[cfg(feature = "nats-sync")]
    if let Some(handle) = nats_subscriber_handle {
        handle.abort();
        let _ = handle.await;
    }

    #[cfg(feature = "nats-sync")]
    if let Some(handle) = nats_rpc_handle {
        handle.abort();
        let _ = handle.await;
    }

    // Flush and shut down OpenTelemetry spans before process exit.
    if let Some(provider) = otel_provider {
        telemetry::shutdown(provider);
    }

    Ok(())
}

/// Start the HTTP server
#[allow(clippy::too_many_arguments)]
async fn start_http_server(
    addr: std::net::SocketAddr,
    store: Arc<RwLock<RuleStore>>,
    audit_logger: Arc<AuditLogger>,
    capture: Arc<capture::CaptureLogger>,
    metric_sink: Arc<PrometheusMetricSink>,
    executor: Arc<RuleExecutor>,
    config: Arc<ServerConfig>,
    signature_verifier: Option<RuleVerifier>,
    debug_sessions: Arc<debug::DebugSessionManager>,
    tenant_manager: Arc<TenantManager>,
    rate_limiter: Arc<RateLimiter>,
    webhook_manager: Arc<webhook::WebhookManager>,
    exec_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let debug_enabled = config.debug_enabled();
    let decide = decide::DecideGateway::from_config(&config)?.map(Arc::new);

    let state = AppState {
        store,
        audit_logger,
        capture,
        metric_sink,
        executor,
        config,
        signature_verifier,
        debug_sessions,
        tenant_manager,
        rate_limiter,
        webhook_manager,
        decide,
    };

    // Build the data router. Health/metrics live in a separate, un-gated router
    // (see `public_routes` below) so that the optional auth (C7) and concurrency
    // limit (C5) layers never apply to probes or metrics scraping.
    let mut app = Router::new()
        // Rule management (Admin API)
        .route(
            "/api/v1/rulesets",
            get(api::list_rulesets).post(api::create_ruleset),
        )
        .route(
            "/api/v1/rulesets/:name",
            get(api::get_ruleset).delete(api::delete_ruleset),
        )
        // Version management
        .route("/api/v1/rulesets/:name/versions", get(api::list_versions))
        .route(
            "/api/v1/rulesets/:name/versions/:seq",
            get(api::get_version_snapshot),
        )
        .route(
            "/api/v1/rulesets/:name/rollback",
            post(api::rollback_ruleset),
        )
        // Rule execution
        .route("/api/v1/execute/:name", post(api::execute_ruleset))
        // Batch execution
        .route(
            "/api/v1/execute/:name/batch",
            post(api::execute_ruleset_batch),
        )
        // Pipeline execution (rule composition)
        .route("/api/v1/execute-pipeline", post(api::execute_pipeline))
        // Data Filter API (partial evaluation → SQL/JSON predicate)
        .route("/api/v1/rulesets/:name/filter", post(api::compile_filter))
        // Rule testing
        .route("/api/v1/rulesets/:name/test", post(api::test_ruleset))
        // Expression evaluation (debug)
        .route("/api/v1/eval", post(api::eval_expression))
        // Audit configuration
        .route(
            "/api/v1/config/audit-sample-rate",
            get(api::get_audit_sample_rate).put(api::set_audit_sample_rate),
        )
        // External data management
        .route("/api/v1/data", get(api::list_data))
        .route(
            "/api/v1/data/:name",
            get(api::get_data)
                .put(api::put_data)
                .delete(api::delete_data),
        )
        // Webhook management
        .route(
            "/api/v1/webhooks",
            get(api::list_webhooks).post(api::create_webhook),
        )
        .route(
            "/api/v1/webhooks/:id",
            get(api::get_webhook)
                .put(api::update_webhook)
                .delete(api::delete_webhook),
        )
        // Admin API
        .route("/api/v1/admin/reload", post(api::admin_reload))
        // Tenant management
        .route(
            "/api/v1/tenants",
            get(api::list_tenants).post(api::create_tenant),
        )
        .route(
            "/api/v1/tenants/:id",
            get(api::get_tenant)
                .put(api::update_tenant)
                .delete(api::delete_tenant),
        );

    // Decision model gateway: SDKs use http://<ordo>/systemone as their base URL.
    if state.decide.is_some() {
        info!(
            "Decision model gateway enabled at /systemone/v1/systemone (upstream {})",
            state.config.decide_upstream.as_deref().unwrap_or_default()
        );
        app = app
            .route("/systemone/v1/systemone", post(decide::systemone))
            .route("/systemone/v1/models", get(decide::models))
            // Base URL http://<ordo>/systemone/rulesets/<name>: rules with no code change.
            .route(
                "/systemone/rulesets/:ruleset/v1/systemone",
                post(decide::systemone_for_ruleset),
            )
            .route(
                "/systemone/rulesets/:ruleset/v1/models",
                get(decide::models),
            );
    }

    // Register debug routes only in debug mode
    if debug_enabled {
        info!("Registering debug API endpoints");
        app = app
            // Debug execution with full trace (existing ruleset by name)
            .route(
                "/api/v1/debug/execute/:name",
                post(debug::api::debug_execute_ruleset),
            )
            // Debug execution with inline ruleset (no upload required)
            .route(
                "/api/v1/debug/execute-inline",
                post(debug::api::debug_execute_inline),
            )
            // Debug expression evaluation
            .route(
                "/api/v1/debug/eval",
                post(debug::api::debug_eval_expression),
            )
            // Debug session management
            .route(
                "/api/v1/debug/sessions",
                get(debug::api::list_debug_sessions).post(debug::api::create_debug_session),
            )
            .route(
                "/api/v1/debug/sessions/:session_id",
                get(debug::api::get_debug_session).delete(debug::api::delete_debug_session),
            )
            // SSE stream for debug events
            .route(
                "/api/v1/debug/stream/:session_id",
                get(debug::api::debug_stream),
            )
            // Debug control commands
            .route(
                "/api/v1/debug/control/:session_id",
                post(debug::api::debug_control),
            );
    }

    // C5(b): optional global concurrency limit — applied to data routes only.
    if let Some(sem) = exec_semaphore.clone() {
        app = app.layer(axum::middleware::from_fn_with_state(
            sem,
            middleware::limit::concurrency_limit_middleware,
        ));
    }

    // C7: optional bearer-token auth — applied to data routes only.
    if state.config.api_token.is_some() {
        info!("HTTP API token auth enabled for data routes");
        app = app.layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::auth::auth_middleware,
        ));
    }

    // Health/probe + metrics routes — never gated by auth or the concurrency
    // limit, so liveness/readiness and Prometheus scraping stay responsive even
    // when the data path is saturated or auth-protected.
    let public_routes = Router::new()
        .route("/health", get(readiness_check))
        .route("/healthz/live", get(liveness_check))
        .route("/healthz/ready", get(readiness_check))
        .route("/metrics", get(prometheus_metrics));

    let app = app.merge(public_routes);

    // CORS configuration - permissive for debug mode, configurable otherwise
    let cors = if debug_enabled {
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any)
    } else {
        let allow_headers = [
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderName::from_static("x-tenant-id"),
            axum::http::HeaderName::from_static("x-ordo-signature"),
            axum::http::HeaderName::from_static("x-ordo-public-key"),
        ];
        let methods = [
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PUT,
            axum::http::Method::DELETE,
        ];
        let origins = &state.config.cors_allowed_origins;
        if origins.iter().any(|o| o == "*") {
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(methods)
                .allow_headers(allow_headers)
        } else if !origins.is_empty() {
            let parsed: Vec<axum::http::HeaderValue> =
                origins.iter().filter_map(|o| o.parse().ok()).collect();
            CorsLayer::new()
                .allow_origin(parsed)
                .allow_methods(methods)
                .allow_headers(allow_headers)
        } else {
            CorsLayer::new()
                .allow_methods(methods)
                .allow_headers([axum::http::header::CONTENT_TYPE])
        }
    };

    let request_timeout = Duration::from_secs(state.config.request_timeout_secs);
    let max_body = state.config.max_request_body_bytes;

    let app = app
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::role::read_only_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::tenant::tenant_middleware,
        ))
        .layer(TimeoutLayer::new(request_timeout))
        .layer(RequestBodyLimitLayer::new(max_body))
        .layer(CatchPanicLayer::new())
        .with_state(state);

    info!("HTTP server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_rx.changed().await.ok();
            info!("HTTP server: draining in-flight requests");
        })
        .await?;

    info!("HTTP server stopped");
    Ok(())
}

/// Start the gRPC server
#[allow(clippy::too_many_arguments)]
async fn start_grpc_server(
    addr: std::net::SocketAddr,
    store: Arc<RwLock<RuleStore>>,
    executor: Arc<RuleExecutor>,
    default_tenant: String,
    tenant_manager: Arc<TenantManager>,
    rate_limiter: Arc<RateLimiter>,
    multi_tenancy_enabled: bool,
    max_request_body_bytes: usize,
    role: config::InstanceRole,
    writer_addr: Option<String>,
    tls_config: Option<tonic::transport::ServerTlsConfig>,
    exec_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let grpc_service = OrdoGrpcService::new(
        store,
        executor,
        default_tenant,
        tenant_manager,
        rate_limiter,
        multi_tenancy_enabled,
    )
    .with_role(role, writer_addr)
    .with_concurrency_limit(exec_semaphore);

    let mut builder = TonicServer::builder()
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .http2_keepalive_interval(Some(Duration::from_secs(30)))
        .http2_keepalive_timeout(Some(Duration::from_secs(20)));

    if let Some(tls) = tls_config {
        builder = builder.tls_config(tls)?;
        info!("gRPC server listening on {} (TLS)", addr);
    } else {
        info!("gRPC server listening on {}", addr);
    }

    // C12: panics are caught at the RPC handler boundary inside `OrdoGrpcService`
    // (tower-http's `CatchPanicLayer` is built against a different `http` major
    // version than tonic 0.10 and cannot wrap the gRPC service directly).
    builder
        .add_service(
            OrdoServiceServer::new(grpc_service).max_decoding_message_size(max_request_body_bytes),
        )
        .serve_with_shutdown(addr, async move {
            shutdown_rx.changed().await.ok();
            info!("gRPC server: draining in-flight requests");
        })
        .await?;

    info!("gRPC server stopped");
    Ok(())
}

#[cfg(feature = "nats-sync")]
#[derive(serde::Serialize)]
struct ServerControlRpcResponse {
    status: u16,
    content_type: &'static str,
    body: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[cfg(feature = "nats-sync")]
async fn start_server_control_rpc_responder(
    client: async_nats::Client,
    subject_prefix: String,
    server_id: String,
    state: AppState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let subject = sync::nats_sync::server_rpc_wildcard_subject(&subject_prefix, &server_id);
    let mut subscriber = client.subscribe(subject.clone()).await?;
    Ok(tokio::spawn(async move {
        use futures::StreamExt;

        info!(
            subject = %subject,
            "NATS server control RPC responder listening"
        );

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    info!("NATS server control RPC responder: shutdown signal received");
                    break;
                }
                message = subscriber.next() => {
                    let Some(message) = message else {
                        warn!("NATS server control RPC responder subscription ended");
                        break;
                    };
                    let Some(reply) = message.reply else {
                        continue;
                    };

                    let endpoint = message.subject.as_str().rsplit('.').next().unwrap_or("");
                    let rpc_response = match endpoint {
                        "health" => {
                            let (status_code, body) = build_readiness_payload(&state).await;
                            ServerControlRpcResponse {
                                status: status_code.as_u16(),
                                content_type: "application/json",
                                body,
                                error: None,
                            }
                        }
                        "metrics" => ServerControlRpcResponse {
                            status: axum::http::StatusCode::OK.as_u16(),
                            content_type: PROMETHEUS_CONTENT_TYPE,
                            body: serde_json::Value::String(build_prometheus_metrics_text(&state).await),
                            error: None,
                        },
                        other => ServerControlRpcResponse {
                            status: axum::http::StatusCode::NOT_FOUND.as_u16(),
                            content_type: "text/plain; charset=utf-8",
                            body: serde_json::Value::String(String::new()),
                            error: Some(format!("unknown server control RPC endpoint: {}", other)),
                        },
                    };

                    match serde_json::to_vec(&rpc_response) {
                        Ok(payload) => {
                            if let Err(e) = client.publish(reply, payload.into()).await {
                                warn!("Failed to publish NATS server control RPC response: {}", e);
                            }
                        }
                        Err(e) => {
                            warn!("Failed to serialize NATS server control RPC response: {}", e);
                        }
                    }
                }
            }
        }
    }))
}

const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Liveness probe — confirms the process is running.
/// Always returns 200; use for Kubernetes liveness probes.
async fn liveness_check() -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "alive",
        "version": ordo_core::VERSION,
        "uptime_seconds": metrics::START_TIME.elapsed().as_secs(),
    }))
}

/// Readiness probe — confirms the service can handle requests.
/// Checks store lock acquisition (with timeout) and disk writability.
/// Returns 503 if any check fails. Use for Kubernetes readiness probes
/// and load balancer health checks.
async fn readiness_check(State(state): State<AppState>) -> impl IntoResponse {
    let (status_code, payload) = build_readiness_payload(&state).await;
    (status_code, Json(payload))
}

async fn build_readiness_payload(state: &AppState) -> (axum::http::StatusCode, serde_json::Value) {
    let store_result = tokio::time::timeout(Duration::from_secs(2), state.store.read()).await;

    let mut reload_errors = state.tenant_manager.reload_errors().list();
    let (store_lock_ok, rules_count, storage_mode) = match store_result {
        Ok(guard) => {
            metrics::set_rules_count(guard.len() as i64);
            reload_errors.extend(guard.reload_errors().list());
            let mode = if guard.persistence_enabled() {
                "persistent"
            } else {
                "memory"
            };
            (true, guard.len(), mode)
        }
        Err(_) => (false, 0, "unknown"),
    };

    let disk_ok = if let Some(ref rules_dir) = state.config.rules_dir {
        let probe = rules_dir.join(".health_probe");
        match tokio::fs::write(&probe, b"ok").await {
            Ok(_) => {
                let _ = tokio::fs::remove_file(&probe).await;
                true
            }
            Err(_) => false,
        }
    } else {
        true
    };

    // A failed reload keeps the previous rules running, so it is reported but
    // does not take the instance out of rotation.
    let last_reload_error = reload_errors.iter().max_by_key(|e| e.timestamp_seconds);

    let is_ready = store_lock_ok && disk_ok;
    let status_code = if is_ready {
        axum::http::StatusCode::OK
    } else {
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    };

    (
        status_code,
        serde_json::json!({
            "status": if is_ready { "ready" } else { "not_ready" },
            "version": ordo_core::VERSION,
            "role": state.config.role.to_string(),
            "uptime_seconds": metrics::START_TIME.elapsed().as_secs(),
            "checks": {
                "store_lock": store_lock_ok,
                "disk_writable": disk_ok,
            },
            "storage": {
                "mode": storage_mode,
                "rules_count": rules_count,
            },
            "sync": {
                "nats_configured": state.config.nats_enabled(),
                "watch_rules": state.config.watch_rules,
                "last_reload_timestamp": metrics::LAST_RELOAD_TIMESTAMP.get(),
                "last_reload_error": last_reload_error.map(|e| e.to_json()),
                "reload_error_count": reload_errors.len(),
            },
            "debug_mode": state.config.debug_enabled()
        }),
    )
}

/// Prometheus metrics endpoint
async fn prometheus_metrics(State(state): State<AppState>) -> impl IntoResponse {
    let metrics = build_prometheus_metrics_text(&state).await;
    (
        [(axum::http::header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)],
        metrics,
    )
}

async fn build_prometheus_metrics_text(state: &AppState) -> String {
    // Update rules count and open reload errors before encoding
    let store = state.store.read().await;
    metrics::set_rules_count(store.len() as i64);
    let rule_errors = store.reload_errors().list().len();
    drop(store);
    let tenant_errors = state.tenant_manager.reload_errors().list().len();
    metrics::RELOAD_ERRORS.set((rule_errors + tenant_errors) as i64);

    // Combine standard metrics with custom rule metrics
    let standard_metrics = metrics::encode_metrics();
    let custom_metrics = state.metric_sink.encode_custom_metrics();

    format!("{}\n{}", standard_metrics, custom_metrics)
}

/// Replay uncommitted WAL entries into the store before `load_from_dir`.
///
/// For each `Prepared` entry without a matching `Committed`:
/// - **Put**: verify CRC32, deserialize RuleSet, re-run `persist_ruleset`.
/// - **Delete**: re-run `delete_file` (idempotent — no error if already gone).
///
/// After replaying, a `Committed` marker is written so the entry is not
/// replayed again on the next startup.
fn replay_wal(store: &mut store::RuleStore, wal_mgr: &WalManager) {
    use ordo_core::prelude::RuleSet;

    let pending = match wal::scan_pending(wal_mgr) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("Failed to scan WAL for pending entries: {}", e);
            return;
        }
    };

    if pending.puts.is_empty() && pending.deletes.is_empty() {
        tracing::debug!("WAL: no uncommitted entries to replay");
        return;
    }

    tracing::info!(
        puts = pending.puts.len(),
        deletes = pending.deletes.len(),
        "WAL: replaying uncommitted entries"
    );

    for put in pending.puts {
        // Verify CRC32 before applying
        let actual_crc = wal::crc32(put.ruleset_json.as_bytes());
        if actual_crc != put.crc32 {
            tracing::warn!(
                seq = put.seq,
                tenant_id = %put.tenant_id,
                name = %put.name,
                "WAL replay: CRC32 mismatch — skipping corrupted entry"
            );
            metrics::record_wal_replay("put", "error");
            continue;
        }

        match serde_json::from_str::<RuleSet>(&put.ruleset_json) {
            Ok(ruleset) => match store.persist_ruleset(&put.tenant_id, &put.name, &ruleset) {
                Ok(()) => {
                    tracing::info!(
                        seq = put.seq,
                        tenant_id = %put.tenant_id,
                        name = %put.name,
                        "WAL replay: recovered uncommitted put"
                    );
                    metrics::record_wal_replay("put", "recovered");
                    if let Err(e) =
                        wal_mgr.commit(put.seq, &wal::WalOpKind::Put, &put.tenant_id, &put.name)
                    {
                        tracing::warn!(seq = put.seq, error = %e, "WAL: failed to write commit marker after replay");
                    }
                }
                Err(e) => {
                    tracing::error!(
                        seq = put.seq,
                        tenant_id = %put.tenant_id,
                        name = %put.name,
                        error = %e,
                        "WAL replay: failed to re-persist rule"
                    );
                    metrics::record_wal_replay("put", "error");
                }
            },
            Err(e) => {
                tracing::error!(
                    seq = put.seq,
                    tenant_id = %put.tenant_id,
                    name = %put.name,
                    error = %e,
                    "WAL replay: failed to deserialize ruleset JSON"
                );
                metrics::record_wal_replay("put", "error");
            }
        }
    }

    for del in pending.deletes {
        // delete_file is idempotent — ignore "not found" errors
        let _ = store.delete_file(&del.tenant_id, &del.name);
        tracing::info!(
            seq = del.seq,
            tenant_id = %del.tenant_id,
            name = %del.name,
            "WAL replay: recovered uncommitted delete"
        );
        metrics::record_wal_replay("delete", "recovered");
        if let Err(e) = wal_mgr.commit(del.seq, &wal::WalOpKind::Delete, &del.tenant_id, &del.name)
        {
            tracing::warn!(seq = del.seq, error = %e, "WAL: failed to write commit marker after replay");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = ServerConfig::default();
        assert!(config.http_enabled());
        assert!(config.grpc_enabled());
        assert!(!config.uds_enabled());
        assert!(!config.debug_enabled());
    }
}

#[cfg(test)]
mod api_tests;

#[cfg(test)]
mod api_integration_tests;

#[cfg(test)]
mod decide_tests;
