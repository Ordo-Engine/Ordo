//! Prometheus metrics for Ordo Server
//!
//! This module defines all metrics collected by the server for monitoring and observability.
//! It also provides a `PrometheusMetricSink` implementation for recording custom metrics
//! from rule actions.

use lazy_static::lazy_static;
use ordo_core::prelude::MetricSink;
use parking_lot::{Mutex, RwLock};
use prometheus::{
    register_counter_vec, register_gauge, register_gauge_vec, register_histogram_vec,
    register_int_gauge, Counter, CounterVec, Encoder, Gauge, GaugeVec, HistogramVec, IntGauge,
    Opts, Registry, TextEncoder,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

lazy_static! {
    /// Server start time for uptime calculation
    pub static ref START_TIME: Instant = Instant::now();

    // ==================== Engine Metrics ====================

    /// Server info gauge (always 1, used for version label)
    pub static ref INFO: GaugeVec = register_gauge_vec!(
        "ordo_info",
        "Ordo server info",
        &["version"]
    ).unwrap();

    /// Server uptime in seconds
    pub static ref UPTIME_SECONDS: Gauge = register_gauge!(
        "ordo_uptime_seconds",
        "Server uptime in seconds"
    ).unwrap();

    // ==================== Rule Metrics ====================

    /// Total number of loaded rules
    pub static ref RULES_TOTAL: IntGauge = register_int_gauge!(
        "ordo_rules_total",
        "Total number of loaded rules"
    ).unwrap();

    // ==================== Execution Metrics ====================

    /// Total rule executions counter
    pub static ref EXECUTIONS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_executions_total",
        "Total number of rule executions",
        &["ruleset", "result"]
    ).unwrap();

    /// Rule execution duration histogram
    pub static ref EXECUTION_DURATION: HistogramVec = register_histogram_vec!(
        "ordo_execution_duration_seconds",
        "Rule execution duration in seconds",
        &["ruleset"],
        // Buckets optimized for microsecond-level latency
        vec![0.00001, 0.00005, 0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0]
    ).unwrap();

    /// Tenant rule executions counter
    pub static ref TENANT_EXECUTIONS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_tenant_executions_total",
        "Tenant rule executions",
        &["tenant_id", "ruleset", "result"]
    ).unwrap();

    /// Tenant execution duration histogram
    pub static ref TENANT_EXECUTION_DURATION: HistogramVec = register_histogram_vec!(
        "ordo_tenant_execution_duration_seconds",
        "Tenant rule execution duration in seconds",
        &["tenant_id", "ruleset"],
        vec![0.00001, 0.00005, 0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0]
    ).unwrap();

    // ==================== Expression Evaluation Metrics ====================

    /// Total expression evaluations counter
    pub static ref EVALS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_evals_total",
        "Total number of expression evaluations",
        &["result"]
    ).unwrap();

    /// Expression evaluation duration histogram
    pub static ref EVAL_DURATION: HistogramVec = register_histogram_vec!(
        "ordo_eval_duration_seconds",
        "Expression evaluation duration in seconds",
        &[],
        // Buckets for nanosecond to microsecond level
        vec![0.000001, 0.000005, 0.00001, 0.00005, 0.0001, 0.0005, 0.001, 0.01]
    ).unwrap();

    // ==================== HTTP Request Metrics ====================

    /// Total HTTP requests counter
    pub static ref HTTP_REQUESTS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_http_requests_total",
        "Total number of HTTP requests",
        &["method", "endpoint", "status"]
    ).unwrap();

    // ==================== Concurrency Metrics ====================

    /// Number of currently active rule executions
    pub static ref ACTIVE_EXECUTIONS: IntGauge = register_int_gauge!(
        "ordo_active_executions",
        "Number of currently active rule executions"
    ).unwrap();

    // ==================== Terminal Result Metrics ====================

    /// Terminal result distribution by ruleset and result code
    pub static ref TERMINAL_RESULTS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_terminal_results_total",
        "Distribution of terminal result codes by ruleset",
        &["ruleset", "result_code"]
    ).unwrap();

    // ==================== Store Operation Metrics ====================

    /// Total store operations (get, put, delete, list)
    pub static ref STORE_OPERATIONS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_store_operations_total",
        "Total number of store operations",
        &["operation"]
    ).unwrap();
    /// Tenant rule count
    pub static ref TENANT_RULES_TOTAL: GaugeVec = register_gauge_vec!(
        "ordo_tenant_rules_total",
        "Total number of rules per tenant",
        &["tenant_id"]
    ).unwrap();

    /// Tenant rate limit counter
    pub static ref TENANT_RATE_LIMITED_TOTAL: CounterVec = register_counter_vec!(
        "ordo_tenant_rate_limited_total",
        "Total number of tenant rate limited requests",
        &["tenant_id"]
    ).unwrap();

    // ==================== Sync Metrics ====================

    /// Total sync events published (writer side)
    pub static ref SYNC_EVENTS_PUBLISHED_TOTAL: CounterVec = register_counter_vec!(
        "ordo_sync_events_published_total",
        "Total sync events published to NATS",
        &["event_type"]
    ).unwrap();

    /// Total sync events successfully applied (reader side)
    pub static ref SYNC_EVENTS_APPLIED_TOTAL: CounterVec = register_counter_vec!(
        "ordo_sync_events_applied_total",
        "Total sync events applied from NATS",
        &["event_type"]
    ).unwrap();

    /// Total sync event failures (publish or apply)
    pub static ref SYNC_EVENTS_FAILED_TOTAL: CounterVec = register_counter_vec!(
        "ordo_sync_events_failed_total",
        "Total sync event failures",
        &["event_type", "stage"]
    ).unwrap();

    /// Timestamp of the last successful sync event (epoch seconds)
    pub static ref LAST_SYNC_TIMESTAMP: Gauge = register_gauge!(
        "ordo_last_sync_timestamp_seconds",
        "Unix timestamp of the last successful sync event"
    ).unwrap();

    // ==================== Hot Reload Metrics ====================

    /// Total hot reload operations
    pub static ref HOT_RELOADS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_hot_reloads_total",
        "Total hot reload operations triggered by file watcher or admin API",
        &["kind", "result"]
    ).unwrap();

    /// Timestamp of the last successful hot reload (epoch seconds)
    pub static ref LAST_RELOAD_TIMESTAMP: Gauge = register_gauge!(
        "ordo_last_reload_timestamp_seconds",
        "Unix timestamp of the last successful hot reload"
    ).unwrap();

    /// Timestamp of the most recent failed reload or rule load (epoch seconds)
    pub static ref LAST_RELOAD_ERROR_TIMESTAMP: Gauge = register_gauge!(
        "ordo_last_reload_error_timestamp_seconds",
        "Unix timestamp of the most recent failed hot reload or rule load"
    ).unwrap();

    /// Most recent reload / rule load failure: (kind, message, epoch seconds)
    static ref LAST_RELOAD_ERROR: Mutex<Option<(String, String, u64)>> = Mutex::new(None);

    // ==================== Batch Execution Metrics ====================

    /// Total batch executions counter
    pub static ref BATCH_EXECUTIONS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_batch_executions_total",
        "Total number of batch executions",
        &["ruleset"]
    ).unwrap();

    /// Batch size histogram
    pub static ref BATCH_SIZE: HistogramVec = register_histogram_vec!(
        "ordo_batch_size",
        "Distribution of batch sizes",
        &["ruleset"],
        // Buckets for batch sizes
        vec![1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0]
    ).unwrap();

    /// Batch execution duration histogram
    pub static ref BATCH_DURATION: HistogramVec = register_histogram_vec!(
        "ordo_batch_duration_seconds",
        "Batch execution duration in seconds",
        &["ruleset"],
        // Buckets optimized for batch latency (longer than single execution)
        vec![0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 30.0]
    ).unwrap();

    /// Batch success/failure counter
    pub static ref BATCH_RESULTS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_batch_results_total",
        "Total number of individual results in batch executions",
        &["ruleset", "result"]
    ).unwrap();

    // ==================== WAL Metrics ====================

    /// Total size of all WAL segment files in bytes
    pub static ref WAL_SIZE_BYTES: Gauge = register_gauge!(
        "ordo_wal_size_bytes",
        "Total size of WAL segment files in bytes"
    ).unwrap();

    /// Number of WAL segment files on disk
    pub static ref WAL_SEGMENTS_TOTAL: IntGauge = register_int_gauge!(
        "ordo_wal_segments_total",
        "Number of WAL segment files on disk"
    ).unwrap();

    /// WAL entries that are prepared but not yet committed
    pub static ref WAL_PENDING_ENTRIES: IntGauge = register_int_gauge!(
        "ordo_wal_pending_entries",
        "WAL entries that are prepared but not yet committed"
    ).unwrap();

    /// Total WAL write operations (labels: op=put|delete, state=prepared|committed)
    pub static ref WAL_WRITES_TOTAL: CounterVec = register_counter_vec!(
        "ordo_wal_writes_total",
        "Total WAL write operations",
        &["op", "state"]
    ).unwrap();

    /// Total WAL entries replayed at startup (labels: op=put|delete, result=recovered|skipped|error)
    pub static ref WAL_REPLAYS_TOTAL: CounterVec = register_counter_vec!(
        "ordo_wal_replays_total",
        "Total WAL entries replayed at startup",
        &["op", "result"]
    ).unwrap();

    /// Total WAL segment rotation events
    pub static ref WAL_ROTATIONS_TOTAL: IntGauge = register_int_gauge!(
        "ordo_wal_rotations_total",
        "Total WAL segment rotation events"
    ).unwrap();
}

// ── WAL metric helpers ────────────────────────────────────────────────────

/// Record a WAL write (prepare or commit).
pub fn record_wal_write(op: &str, state: &str) {
    WAL_WRITES_TOTAL.with_label_values(&[op, state]).inc();
}

/// Record a WAL replay outcome at startup.
pub fn record_wal_replay(op: &str, result: &str) {
    WAL_REPLAYS_TOTAL.with_label_values(&[op, result]).inc();
}

/// Update total WAL size metric.
pub fn set_wal_size_bytes(bytes: u64) {
    WAL_SIZE_BYTES.set(bytes as f64);
}

/// Update WAL pending entries metric.
pub fn set_wal_pending_entries(count: i64) {
    WAL_PENDING_ENTRIES.set(count);
}

/// Update WAL segment count metric.
pub fn set_wal_segments_total(count: i64) {
    WAL_SEGMENTS_TOTAL.set(count);
}

/// Increment the WAL rotation counter.
pub fn inc_wal_rotations() {
    WAL_ROTATIONS_TOTAL.inc();
}

// ── General helpers ───────────────────────────────────────────────────────

/// Initialize metrics (call once at startup)
pub fn init() {
    // Set version info
    INFO.with_label_values(&[ordo_core::VERSION]).set(1.0);

    // Initialize counters to ensure they appear in /metrics even with 0 value
    RULES_TOTAL.set(0);
    ACTIVE_EXECUTIONS.set(0);
}

/// Update uptime metric
pub fn update_uptime() {
    UPTIME_SECONDS.set(START_TIME.elapsed().as_secs_f64());
}

/// Update rules count metric
pub fn set_rules_count(count: i64) {
    RULES_TOTAL.set(count);
}

/// Record a successful rule execution
pub fn record_execution_success(ruleset: &str, duration_secs: f64) {
    EXECUTIONS_TOTAL
        .with_label_values(&[ruleset, "success"])
        .inc();
    EXECUTION_DURATION
        .with_label_values(&[ruleset])
        .observe(duration_secs);
}

/// Record a successful tenant rule execution
pub fn record_tenant_execution_success(tenant_id: &str, ruleset: &str, duration_secs: f64) {
    TENANT_EXECUTIONS_TOTAL
        .with_label_values(&[tenant_id, ruleset, "success"])
        .inc();
    TENANT_EXECUTION_DURATION
        .with_label_values(&[tenant_id, ruleset])
        .observe(duration_secs);
}

/// Record a failed rule execution
pub fn record_execution_error(ruleset: &str, duration_secs: f64) {
    EXECUTIONS_TOTAL
        .with_label_values(&[ruleset, "error"])
        .inc();
    EXECUTION_DURATION
        .with_label_values(&[ruleset])
        .observe(duration_secs);
}

/// Record a failed tenant rule execution
pub fn record_tenant_execution_error(tenant_id: &str, ruleset: &str, duration_secs: f64) {
    TENANT_EXECUTIONS_TOTAL
        .with_label_values(&[tenant_id, ruleset, "error"])
        .inc();
    TENANT_EXECUTION_DURATION
        .with_label_values(&[tenant_id, ruleset])
        .observe(duration_secs);
}

/// Record tenant batch results without duration aggregation
pub fn record_tenant_batch_results(tenant_id: &str, ruleset: &str, success: usize, failed: usize) {
    if success > 0 {
        TENANT_EXECUTIONS_TOTAL
            .with_label_values(&[tenant_id, ruleset, "success"])
            .inc_by(success as f64);
    }
    if failed > 0 {
        TENANT_EXECUTIONS_TOTAL
            .with_label_values(&[tenant_id, ruleset, "error"])
            .inc_by(failed as f64);
    }
}

/// Record a successful expression evaluation
pub fn record_eval_success(duration_secs: f64) {
    EVALS_TOTAL.with_label_values(&["success"]).inc();
    EVAL_DURATION.with_label_values(&[]).observe(duration_secs);
}

/// Record a failed expression evaluation
pub fn record_eval_error(duration_secs: f64) {
    EVALS_TOTAL.with_label_values(&["error"]).inc();
    EVAL_DURATION.with_label_values(&[]).observe(duration_secs);
}

/// Increment active executions counter (call at start of execution)
pub fn inc_active_executions() {
    ACTIVE_EXECUTIONS.inc();
}

/// Decrement active executions counter (call at end of execution)
pub fn dec_active_executions() {
    ACTIVE_EXECUTIONS.dec();
}

/// Record terminal result code
pub fn record_terminal_result(ruleset: &str, result_code: &str) {
    TERMINAL_RESULTS_TOTAL
        .with_label_values(&[ruleset, result_code])
        .inc();
}

/// Record HTTP request
///
/// Note: This function is available for use with HTTP middleware.
/// Currently not used but kept for future integration.
#[allow(dead_code)]
pub fn record_http_request(method: &str, endpoint: &str, status: u16) {
    HTTP_REQUESTS_TOTAL
        .with_label_values(&[method, endpoint, &status.to_string()])
        .inc();
}

/// Record store operation
pub fn record_store_operation(operation: &str) {
    STORE_OPERATIONS_TOTAL.with_label_values(&[operation]).inc();
}

/// Record tenant rate limited request
pub fn record_tenant_rate_limited(tenant_id: &str) {
    TENANT_RATE_LIMITED_TOTAL
        .with_label_values(&[tenant_id])
        .inc();
}

/// Update tenant rule count metric
pub fn set_tenant_rules_count(tenant_id: &str, count: i64) {
    TENANT_RULES_TOTAL
        .with_label_values(&[tenant_id])
        .set(count as f64);
}
/// Record a hot reload operation (from file watcher or admin API)
pub fn record_hot_reload(kind: &str, success: bool) {
    let result = if success { "success" } else { "error" };
    HOT_RELOADS_TOTAL.with_label_values(&[kind, result]).inc();
    if success {
        LAST_RELOAD_TIMESTAMP.set(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        );
        *LAST_RELOAD_ERROR.lock() = None;
    }
}

/// Record a failed hot reload / rule load: counts the failure and remembers
/// the message for the readiness probe (`last_reload_error`).
pub fn record_hot_reload_failure(kind: &str, message: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    *LAST_RELOAD_ERROR.lock() = Some((kind.to_string(), message.to_string(), now));
    LAST_RELOAD_ERROR_TIMESTAMP.set(now as f64);
    record_hot_reload(kind, false);
}

/// The most recent reload failure as JSON (`{kind, message, timestamp_seconds}`),
/// or `null` when no failure is pending.
pub fn last_reload_error_json() -> serde_json::Value {
    match LAST_RELOAD_ERROR.lock().clone() {
        Some((kind, message, timestamp_seconds)) => serde_json::json!({
            "kind": kind,
            "message": message,
            "timestamp_seconds": timestamp_seconds,
        }),
        None => serde_json::Value::Null,
    }
}

/// Record batch execution metrics
pub fn record_batch_execution(
    ruleset: &str,
    batch_size: usize,
    success_count: usize,
    failed_count: usize,
    duration_secs: f64,
) {
    // Record batch execution count
    BATCH_EXECUTIONS_TOTAL.with_label_values(&[ruleset]).inc();

    // Record batch size distribution
    BATCH_SIZE
        .with_label_values(&[ruleset])
        .observe(batch_size as f64);

    // Record batch duration
    BATCH_DURATION
        .with_label_values(&[ruleset])
        .observe(duration_secs);

    // Record individual results
    BATCH_RESULTS_TOTAL
        .with_label_values(&[ruleset, "success"])
        .inc_by(success_count as f64);
    BATCH_RESULTS_TOTAL
        .with_label_values(&[ruleset, "failed"])
        .inc_by(failed_count as f64);
}
/// Record a successfully published sync event
#[cfg(feature = "nats-sync")]
pub fn record_sync_published(event_type: &str) {
    SYNC_EVENTS_PUBLISHED_TOTAL
        .with_label_values(&[event_type])
        .inc();
    LAST_SYNC_TIMESTAMP.set(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64(),
    );
}

/// Record a successfully applied sync event
#[cfg(feature = "nats-sync")]
pub fn record_sync_applied(event_type: &str) {
    SYNC_EVENTS_APPLIED_TOTAL
        .with_label_values(&[event_type])
        .inc();
    LAST_SYNC_TIMESTAMP.set(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64(),
    );
}

/// Record a failed sync event (stage: "publish" or "apply")
#[cfg(feature = "nats-sync")]
pub fn record_sync_failed(event_type: &str, stage: &str) {
    SYNC_EVENTS_FAILED_TOTAL
        .with_label_values(&[event_type, stage])
        .inc();
}

/// Encode all metrics to Prometheus text format
pub fn encode_metrics() -> String {
    // Update dynamic metrics before encoding
    update_uptime();

    let encoder = TextEncoder::new();
    let metric_families = prometheus::gather();
    let mut buffer = Vec::new();
    if let Err(e) = encoder.encode(&metric_families, &mut buffer) {
        tracing::error!("Failed to encode metrics: {}", e);
        return String::new();
    }
    String::from_utf8(buffer).unwrap_or_default()
}

// ==================== Custom Rule Metrics (PrometheusMetricSink) ====================

/// Prometheus implementation of MetricSink for recording custom metrics from rule actions.
///
/// This sink dynamically creates Prometheus gauges and counters based on the metric names
/// and tags provided by rule actions.
pub struct PrometheusMetricSink {
    /// Registry for custom rule metrics
    registry: Registry,
    /// Cache of gauge metrics by name
    gauges: RwLock<HashMap<String, GaugeVec>>,
    /// Cache of counter metrics by name
    counters: RwLock<HashMap<String, CounterVec>>,
}

impl PrometheusMetricSink {
    /// Create a new PrometheusMetricSink
    pub fn new() -> Self {
        Self {
            registry: Registry::new(),
            gauges: RwLock::new(HashMap::new()),
            counters: RwLock::new(HashMap::new()),
        }
    }

    /// Get or create a gauge metric
    fn get_or_create_gauge(&self, name: &str, tags: &[(String, String)]) -> Gauge {
        let label_names: Vec<&str> = tags.iter().map(|(k, _)| k.as_str()).collect();
        let label_values: Vec<&str> = tags.iter().map(|(_, v)| v.as_str()).collect();

        // Check if gauge exists
        {
            let gauges = self.gauges.read();
            if let Some(gauge_vec) = gauges.get(name) {
                return gauge_vec.with_label_values(&label_values);
            }
        }

        // Create new gauge
        let mut gauges = self.gauges.write();
        // Double-check after acquiring write lock
        if let Some(gauge_vec) = gauges.get(name) {
            return gauge_vec.with_label_values(&label_values);
        }

        let metric_name = format!("ordo_rule_{}", sanitize_metric_name(name));
        let opts = Opts::new(&metric_name, format!("Custom rule metric: {}", name));
        let gauge_vec = GaugeVec::new(opts, &label_names).unwrap();

        // Register with custom registry
        if let Err(e) = self.registry.register(Box::new(gauge_vec.clone())) {
            tracing::warn!(metric = %name, error = %e, "Failed to register gauge metric");
        }

        gauges.insert(name.to_string(), gauge_vec.clone());
        gauge_vec.with_label_values(&label_values)
    }

    /// Get or create a counter metric
    fn get_or_create_counter(&self, name: &str, tags: &[(String, String)]) -> Counter {
        let label_names: Vec<&str> = tags.iter().map(|(k, _)| k.as_str()).collect();
        let label_values: Vec<&str> = tags.iter().map(|(_, v)| v.as_str()).collect();

        // Check if counter exists
        {
            let counters = self.counters.read();
            if let Some(counter_vec) = counters.get(name) {
                return counter_vec.with_label_values(&label_values);
            }
        }

        // Create new counter
        let mut counters = self.counters.write();
        // Double-check after acquiring write lock
        if let Some(counter_vec) = counters.get(name) {
            return counter_vec.with_label_values(&label_values);
        }

        let metric_name = format!("ordo_rule_{}_total", sanitize_metric_name(name));
        let opts = Opts::new(&metric_name, format!("Custom rule counter: {}", name));
        let counter_vec = CounterVec::new(opts, &label_names).unwrap();

        // Register with custom registry
        if let Err(e) = self.registry.register(Box::new(counter_vec.clone())) {
            tracing::warn!(metric = %name, error = %e, "Failed to register counter metric");
        }

        counters.insert(name.to_string(), counter_vec.clone());
        counter_vec.with_label_values(&label_values)
    }

    /// Encode custom rule metrics to Prometheus format
    pub fn encode_custom_metrics(&self) -> String {
        let encoder = TextEncoder::new();
        let metric_families = self.registry.gather();
        let mut buffer = Vec::new();
        if let Err(e) = encoder.encode(&metric_families, &mut buffer) {
            tracing::error!("Failed to encode custom metrics: {}", e);
            return String::new();
        }
        String::from_utf8(buffer).unwrap_or_default()
    }
}

impl Default for PrometheusMetricSink {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricSink for PrometheusMetricSink {
    fn record_gauge(&self, name: &str, value: f64, tags: &[(String, String)]) {
        let gauge = self.get_or_create_gauge(name, tags);
        gauge.set(value);
        tracing::trace!(metric = %name, value = %value, "Gauge metric recorded");
    }

    fn record_counter(&self, name: &str, value: f64, tags: &[(String, String)]) {
        let counter = self.get_or_create_counter(name, tags);
        counter.inc_by(value);
        tracing::trace!(metric = %name, value = %value, "Counter metric recorded");
    }
}

/// Sanitize metric name for Prometheus compatibility
/// Prometheus metric names must match [a-zA-Z_:][a-zA-Z0-9_:]*
fn sanitize_metric_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == ':' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Create a new PrometheusMetricSink wrapped in Arc
#[allow(dead_code)]
pub fn create_prometheus_sink() -> Arc<PrometheusMetricSink> {
    Arc::new(PrometheusMetricSink::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_last_reload_error_is_reported_and_cleared_by_success() {
        record_hot_reload_failure("rule", "bad ruleset file");
        let v = last_reload_error_json();
        assert_eq!(v["kind"], "rule");
        assert_eq!(v["message"], "bad ruleset file");
        assert!(v["timestamp_seconds"].as_u64().unwrap() > 0);

        record_hot_reload("rule", true);
        assert_eq!(last_reload_error_json(), serde_json::Value::Null);
    }

    #[test]
    fn test_metrics_init() {
        init();
        // Verify version info is set
        let output = encode_metrics();
        assert!(output.contains("ordo_info"));
        assert!(output.contains(ordo_core::VERSION));
    }

    #[test]
    fn test_execution_metrics() {
        record_execution_success("test-rule", 0.001);
        record_execution_error("test-rule", 0.002);

        let output = encode_metrics();
        assert!(output.contains("ordo_executions_total"));
        assert!(output.contains("ordo_execution_duration_seconds"));
    }

    #[test]
    fn test_eval_metrics() {
        record_eval_success(0.0001);
        record_eval_error(0.0002);

        let output = encode_metrics();
        assert!(output.contains("ordo_evals_total"));
        assert!(output.contains("ordo_eval_duration_seconds"));
    }

    #[test]
    fn test_prometheus_metric_sink_gauge() {
        let sink = PrometheusMetricSink::new();

        // Record a gauge metric
        sink.record_gauge(
            "order_amount",
            150.0,
            &[("status".to_string(), "approved".to_string())],
        );

        let output = sink.encode_custom_metrics();
        assert!(output.contains("ordo_rule_order_amount"));
        assert!(output.contains("150"));
    }

    #[test]
    fn test_prometheus_metric_sink_counter() {
        let sink = PrometheusMetricSink::new();

        // Record a counter metric
        sink.record_counter(
            "orders_processed",
            1.0,
            &[("region".to_string(), "us-west".to_string())],
        );
        sink.record_counter(
            "orders_processed",
            1.0,
            &[("region".to_string(), "us-west".to_string())],
        );

        let output = sink.encode_custom_metrics();
        assert!(output.contains("ordo_rule_orders_processed_total"));
        assert!(output.contains("2")); // Counter should be 2
    }

    #[test]
    fn test_sanitize_metric_name() {
        assert_eq!(sanitize_metric_name("order-amount"), "order_amount");
        assert_eq!(sanitize_metric_name("order.total"), "order_total");
        assert_eq!(sanitize_metric_name("valid_name"), "valid_name");
        assert_eq!(sanitize_metric_name("name:with:colons"), "name:with:colons");
    }
}
