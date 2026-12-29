//! API handlers

use axum::{
    extract::{ConnectInfo, Extension, Path, State},
    http::HeaderMap,
    http::StatusCode,
    Json,
};
use ordo_core::prelude::*;
use ordo_core::rule::ExecutionOptions;
use ordo_core::signature::{strip_signature, SignatureAlgorithm, SignatureConfig};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use crate::capability_registry::emit_rule_execution_audit;
use crate::error::ApiError;
use crate::json::SimdJson;
use crate::metrics;
use crate::middleware::tenant::TenantContext;
use crate::store::ExecTarget;
use crate::AppState;

/// API Result type
type ApiResult<T> = std::result::Result<T, ApiError>;

const HEADER_SIGNATURE: &str = "x-ordo-signature";
const HEADER_PUBLIC_KEY: &str = "x-ordo-public-key";

/// Longest operator name kept in an audit record.
pub(crate) const MAX_OPERATOR_CHARS: usize = 128;

/// Who the request says it is from, for audit records: `X-Operator`, or else
/// `X-Forwarded-User`.
///
/// The caller writes these headers and nothing here verifies them. They are an
/// identity only behind a trusted proxy that overwrites both on every request.
pub(crate) fn operator_from_headers(headers: &HeaderMap) -> Option<String> {
    ["x-operator", "x-forwarded-user"].iter().find_map(|name| {
        let value = std::str::from_utf8(headers.get(*name)?.as_bytes()).ok()?;
        let value = value.trim();
        (!value.is_empty()).then(|| value.chars().take(MAX_OPERATOR_CHARS).collect())
    })
}

fn parse_header_signature(headers: &HeaderMap) -> ApiResult<Option<SignatureConfig>> {
    let signature_header = headers
        .get(HEADER_SIGNATURE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let Some(signature_header) = signature_header else {
        return Ok(None);
    };

    let public_key = headers
        .get(HEADER_PUBLIC_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .ok_or_else(|| ApiError::bad_request("Missing X-Ordo-Public-Key header"))?;

    let (algorithm, signature) = if let Some((algo, sig)) = signature_header.split_once(':') {
        (algo.trim(), sig.trim())
    } else {
        ("ed25519", signature_header)
    };

    let algorithm = match algorithm.to_lowercase().as_str() {
        "ed25519" => SignatureAlgorithm::Ed25519,
        _ => {
            return Err(ApiError::bad_request(format!(
                "Unsupported signature algorithm: {}",
                algorithm
            )))
        }
    };

    Ok(Some(SignatureConfig {
        algorithm,
        public_key: public_key.to_string(),
        signature: signature.to_string(),
        signed_at: None,
    }))
}

fn resolve_signature(
    header_signature: Option<SignatureConfig>,
    body_signature: Option<SignatureConfig>,
) -> ApiResult<Option<SignatureConfig>> {
    match (header_signature, body_signature) {
        (Some(header), Some(body)) => {
            if header.algorithm != body.algorithm
                || header.public_key != body.public_key
                || header.signature != body.signature
            {
                return Err(ApiError::bad_request(
                    "Signature mismatch between headers and body",
                ));
            }
            Ok(Some(header))
        }
        (Some(header), None) => Ok(Some(header)),
        (None, Some(body)) => Ok(Some(body)),
        (None, None) => Ok(None),
    }
}

// ==================== Request/Response types ====================

/// Execute request
#[derive(Deserialize)]
pub struct ExecuteRequest {
    /// Input data
    pub input: Value,
    /// Whether to include trace
    #[serde(default)]
    pub trace: bool,
}

/// Execute response
#[derive(Serialize)]
pub struct ExecuteResponse {
    /// Result code
    pub code: String,
    /// Result message
    pub message: String,
    /// Output data
    pub output: Value,
    /// Execution duration in microseconds
    pub duration_us: u64,
    /// Execution trace (if requested)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<TraceInfo>,
}

/// Trace info
#[derive(Serialize)]
pub struct TraceInfo {
    pub path: String,
    pub steps: Vec<StepInfo>,
}

/// Step info
#[derive(Serialize)]
pub struct StepInfo {
    pub id: String,
    pub name: String,
    pub duration_us: u64,
}

/// Expression evaluation request
#[derive(Deserialize)]
pub struct EvalRequest {
    /// Expression to evaluate
    pub expression: String,
    /// Context data
    #[serde(default)]
    pub context: Value,
}

/// Expression evaluation response
#[derive(Serialize)]
pub struct EvalResponse {
    /// Result value
    pub result: Value,
    /// Parsed expression (for debugging)
    pub parsed: String,
}

// ==================== Batch Execution Types ====================

/// Batch execution options
#[derive(Debug, Clone, Deserialize, Default)]
pub struct BatchExecuteOptions {
    /// Whether to execute in parallel (default: true)
    #[serde(default = "default_parallel")]
    pub parallel: bool,
    /// Whether to stop on first error (default: false)
    /// Note: This option is reserved for future implementation
    #[serde(default)]
    #[allow(dead_code)]
    pub stop_on_error: bool,
    /// Whether to include trace in results (default: false)
    #[serde(default)]
    pub trace: bool,
}

fn default_parallel() -> bool {
    true
}

/// Batch execute request
#[derive(Deserialize)]
pub struct BatchExecuteRequest {
    /// List of inputs to execute
    pub inputs: Vec<Value>,
    /// Execution options
    #[serde(default)]
    pub options: BatchExecuteOptions,
}

/// Single result in batch execution
#[derive(Serialize)]
pub struct BatchExecuteResultItem {
    /// Result code (or "error" if failed)
    pub code: String,
    /// Result message
    pub message: String,
    /// Output data
    pub output: Value,
    /// Execution duration in microseconds
    pub duration_us: u64,
    /// Execution trace (if requested)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<TraceInfo>,
    /// Error message (if failed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Batch execution summary
#[derive(Serialize)]
pub struct BatchExecuteSummary {
    /// Total number of inputs
    pub total: usize,
    /// Number of successful executions
    pub success: usize,
    /// Number of failed executions
    pub failed: usize,
    /// Total execution time in microseconds
    pub total_duration_us: u64,
}

/// Batch execute response
#[derive(Serialize)]
pub struct BatchExecuteResponse {
    /// Results for each input (in order)
    pub results: Vec<BatchExecuteResultItem>,
    /// Summary statistics
    pub summary: BatchExecuteSummary,
}

/// Maximum batch size limit
const MAX_BATCH_SIZE: usize = 1000;

// ==================== Helper Functions ====================

/// Build trace info from execution trace (extracted to avoid code duplication)
#[inline]
fn build_trace_info(trace: Option<&ExecutionTrace>, enabled: bool) -> Option<TraceInfo> {
    if !enabled {
        return None;
    }
    trace.map(|t| TraceInfo {
        path: t.path_string(),
        steps: t
            .steps
            .iter()
            .map(|s| StepInfo {
                id: s.step_id.clone(),
                name: s.step_name.clone(),
                duration_us: s.duration_us,
            })
            .collect(),
    })
}

// ==================== Handlers ====================

/// List all rulesets
pub async fn list_rulesets(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
) -> ApiResult<Json<Vec<crate::store::RuleSetInfo>>> {
    let store = state.store.read().await;
    Ok(Json(store.list_for_tenant(&tenant.id)))
}

/// Get a ruleset by name
///
/// Clones the Arc (cheap refcount bump) and releases the read lock
/// before serialization, so writers are not blocked during JSON encoding.
pub async fn get_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<axum::response::Response> {
    // Clone Arc and release lock immediately
    let ruleset = {
        let store = state.store.read().await;
        store
            .get_for_tenant(&tenant.id, &name)
            .ok_or_else(|| ApiError::not_found(format!("RuleSet '{}' not found", name)))?
        // read lock drops here
    };

    // Serialize outside the lock — no deep RuleSet clone needed, just the Arc
    let body = serde_json::to_vec(&*ruleset)
        .map_err(|e| ApiError::internal(format!("Serialization error: {}", e)))?;

    Ok(axum::response::Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body))
        .unwrap())
}

/// Create or update a ruleset
pub async fn create_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(mut payload): Json<serde_json::Value>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let header_signature = parse_header_signature(&headers)?;
    let body_signature =
        strip_signature(&mut payload).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let signature = resolve_signature(header_signature, body_signature)?;

    // Verify signature BEFORE consuming the payload to avoid cloning
    if let Some(verifier) = &state.signature_verifier {
        verifier
            .verify_json_value(&payload, signature.as_ref())
            .map_err(|e| ApiError::forbidden(format!("Signature verification failed: {}", e)))?;
    }

    let operator = operator_from_headers(&headers);

    // Now we can consume the payload without cloning. Studio-format rulesets
    // (what the CLI and rule packs write) are converted here.
    let mut ruleset = crate::store::ruleset_from_json(payload)
        .map_err(|e| ApiError::bad_request(format!("JSON error: {e}")))?;

    let mut store = state.store.write().await;
    let name = ruleset.config.name.clone();
    let new_version = ruleset.config.version.clone();
    let exists = store.exists_for_tenant(&tenant.id, &name);

    if let Some(config_tenant) = ruleset.config.tenant_id.as_deref() {
        if config_tenant != tenant.id {
            return Err(ApiError::bad_request(format!(
                "Tenant mismatch: payload tenant '{}' does not match request tenant '{}'",
                config_tenant, tenant.id
            )));
        }
    }
    ruleset.config.tenant_id = Some(tenant.id.clone());

    // Get old version before update
    let old_version = if exists {
        store
            .get_for_tenant(&tenant.id, &name)
            .map(|r| r.config.version.clone())
    } else {
        None
    };

    store
        .put_for_tenant(&tenant.id, ruleset)
        .map_err(|errors| ApiError::bad_request(format!("Validation errors: {:?}", errors)))?;

    metrics::set_tenant_rules_count(&tenant.id, store.list_for_tenant(&tenant.id).len() as i64);

    // Drop the write guard BEFORE the audit/webhook awaits so the store lock is
    // not held across `.await` points (C13).
    drop(store);

    // Log audit event + fire webhook
    let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
    if exists {
        let rule_id = format!("{}/{}", tenant.id, name);
        let from_ver = old_version.unwrap_or_default();
        state
            .audit_logger
            .log_rule_updated(&rule_id, &from_ver, &new_version, source_ip, operator);
        state
            .webhook_manager
            .fire(
                crate::webhook::WebhookEvent::RuleUpdated,
                Some(tenant.id.clone()),
                serde_json::json!({
                    "name": name,
                    "from_version": from_ver,
                    "to_version": new_version,
                }),
            )
            .await;
    } else {
        let rule_id = format!("{}/{}", tenant.id, name);
        state
            .audit_logger
            .log_rule_created(&rule_id, &new_version, source_ip, operator);
        state
            .webhook_manager
            .fire(
                crate::webhook::WebhookEvent::RuleCreated,
                Some(tenant.id.clone()),
                serde_json::json!({
                    "name": name,
                    "version": new_version,
                }),
            )
            .await;
    }

    let status = if exists {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };

    Ok((
        status,
        Json(serde_json::json!({
            "status": if exists { "updated" } else { "created" },
            "name": name,
        })),
    ))
}

/// Delete a ruleset
pub async fn delete_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    let mut store = state.store.write().await;
    let deleted = store
        .delete_for_tenant(&tenant.id, &name)
        .map_err(|e| ApiError::internal(format!("Failed to delete ruleset '{}': {}", name, e)))?;
    if deleted {
        metrics::set_tenant_rules_count(&tenant.id, store.list_for_tenant(&tenant.id).len() as i64);
        // Drop the write guard BEFORE the audit/webhook awaits (C13).
        drop(store);
        // Log audit event
        let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
        let rule_id = format!("{}/{}", tenant.id, name);
        let operator = operator_from_headers(&headers);
        state
            .audit_logger
            .log_rule_deleted(&rule_id, source_ip, operator);
        state
            .webhook_manager
            .fire(
                crate::webhook::WebhookEvent::RuleDeleted,
                Some(tenant.id.clone()),
                serde_json::json!({ "name": name }),
            )
            .await;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!("RuleSet '{}' not found", name)))
    }
}

/// Execute a ruleset
pub async fn execute_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(name): Path<String>,
    SimdJson(request): SimdJson<ExecuteRequest>,
) -> ApiResult<Json<ExecuteResponse>> {
    let start = Instant::now();

    // Track active executions
    metrics::inc_active_executions();

    // Get ruleset, external data and called rulesets with minimal lock hold time
    let target = {
        let store = state.store.read().await;
        store
            .exec_target_for_tenant(&tenant.id, &name)
            .ok_or_else(|| {
                metrics::dec_active_executions();
                ApiError::not_found(format!("RuleSet '{}' not found", name))
            })?
        // Lock is released here when store goes out of scope
    };

    // Inject external data as $data field in input
    let mut input = request.input;
    target.inject_data(&mut input);

    // Snapshot the input for replay capture — but only when capture is enabled
    // AND this request is sampled, so a disabled/unsampled request never clones
    // (the whole `Value`) on the hot path.
    let captured_input = state.capture.should_capture().then(|| input.clone());

    // Build execution options for tenant-specific overrides (avoids cloning RuleSet)
    let exec_options = if tenant.config.execution_timeout_ms > 0 || request.trace {
        Some(ExecutionOptions {
            timeout_ms: if tenant.config.execution_timeout_ms > 0 {
                Some(tenant.config.execution_timeout_ms)
            } else {
                None
            },
            enable_trace: if request.trace { Some(true) } else { None },
            max_depth: None,
        })
    } else {
        None
    };

    // Execute on a blocking thread so CPU-bound rule evaluation cannot block the
    // async runtime and starve health checks / shutdown (C5). A panic in the
    // executor surfaces as a clean 500 rather than aborting the worker (C12).
    let exec_executor = state.executor.clone();
    let exec_outcome = tokio::task::spawn_blocking(move || {
        target.run(&exec_executor, input, exec_options.as_ref())
    })
    .await;

    let exec_result = match exec_outcome {
        Ok(r) => r,
        Err(join_err) => {
            metrics::dec_active_executions();
            return Err(ApiError::internal(format!(
                "Execution task failed: {}",
                join_err
            )));
        }
    };

    let result = match exec_result {
        Ok(result) => {
            // Record success metrics
            let duration_secs = start.elapsed().as_secs_f64();
            metrics::record_execution_success(&name, duration_secs);
            metrics::record_tenant_execution_success(&tenant.id, &name, duration_secs);

            // Record terminal result distribution
            metrics::record_terminal_result(&name, &result.code);

            // Log audit event (with sampling)
            let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
            let rule_id = format!("{}/{}", tenant.id, name);

            // Capture full IO for replay (only when a clone was taken above).
            if let Some(ref inp) = captured_input {
                state.capture.capture(
                    &name,
                    &tenant.id,
                    inp,
                    &result.code,
                    &result.output,
                    result.duration_us,
                    source_ip.as_deref(),
                );
            }

            emit_rule_execution_audit(
                state.executor.capability_invoker(),
                &state.audit_logger,
                &rule_id,
                result.duration_us,
                &result.code,
                source_ip,
            );

            result
        }
        Err(e) => {
            // Record error metrics
            let duration_secs = start.elapsed().as_secs_f64();
            metrics::record_execution_error(&name, duration_secs);
            metrics::record_tenant_execution_error(&tenant.id, &name, duration_secs);

            // Record terminal result for errors
            metrics::record_terminal_result(&name, "error");

            // Log audit event for errors (with sampling)
            let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
            let rule_id = format!("{}/{}", tenant.id, name);
            emit_rule_execution_audit(
                state.executor.capability_invoker(),
                &state.audit_logger,
                &rule_id,
                start.elapsed().as_micros() as u64,
                "error",
                source_ip,
            );

            metrics::dec_active_executions();
            return Err(e.into());
        }
    };

    // Decrement active executions
    metrics::dec_active_executions();

    // Build response using helper function
    let trace = build_trace_info(result.trace.as_ref(), request.trace);

    // Fire webhook (non-blocking)
    state
        .webhook_manager
        .fire(
            crate::webhook::WebhookEvent::RuleExecuted,
            Some(tenant.id.clone()),
            serde_json::json!({
                "name": name,
                "code": &result.code,
                "duration_us": result.duration_us,
            }),
        )
        .await;

    Ok(Json(ExecuteResponse {
        code: result.code,
        message: result.message,
        output: result.output,
        duration_us: result.duration_us,
        trace,
    }))
}

/// Execute a ruleset with multiple inputs (batch execution)
///
/// This endpoint is more efficient than calling /execute/:name multiple times:
/// - Single HTTP request for all inputs
/// - Single lock acquisition for ruleset lookup
/// - Optional parallel execution
/// - No RuleSet cloning (uses ExecutionOptions for runtime overrides)
pub async fn execute_ruleset_batch(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
    SimdJson(request): SimdJson<BatchExecuteRequest>,
) -> ApiResult<Json<BatchExecuteResponse>> {
    let start = Instant::now();

    // Validate batch size
    if request.inputs.is_empty() {
        return Err(ApiError::bad_request(
            "inputs array cannot be empty".to_string(),
        ));
    }
    if request.inputs.len() > MAX_BATCH_SIZE {
        return Err(ApiError::bad_request(format!(
            "batch size {} exceeds maximum allowed size {}",
            request.inputs.len(),
            MAX_BATCH_SIZE
        )));
    }

    let batch_size = request.inputs.len();

    // Track active executions (count as batch_size concurrent executions)
    metrics::inc_active_executions();

    // Get ruleset with minimal lock hold time (only once for the entire batch)
    // No cloning needed - we use ExecutionOptions for runtime overrides
    let target = {
        let store = state.store.read().await;
        Arc::new(
            store
                .exec_target_for_tenant(&tenant.id, &name)
                .ok_or_else(|| {
                    metrics::dec_active_executions();
                    ApiError::not_found(format!("RuleSet '{}' not found", name))
                })?,
        )
    };

    // Build execution options for tenant-specific overrides (avoids cloning RuleSet)
    let exec_options = Arc::new(ExecutionOptions {
        timeout_ms: if tenant.config.execution_timeout_ms > 0 {
            Some(tenant.config.execution_timeout_ms)
        } else {
            None
        },
        enable_trace: if request.options.trace {
            Some(true)
        } else {
            None
        },
        max_depth: None,
    });

    let executor = state.executor.clone();
    let trace_enabled = request.options.trace;

    let run_one = |input: Value, exec_opts: &ExecutionOptions| {
        let start_one = Instant::now();
        match target.execute(&executor, input, Some(exec_opts)) {
            Ok(result) => {
                let trace = build_trace_info(result.trace.as_ref(), trace_enabled);
                BatchExecuteResultItem {
                    code: result.code,
                    message: result.message,
                    output: result.output,
                    duration_us: result.duration_us,
                    trace,
                    error: None,
                }
            }
            Err(err) => BatchExecuteResultItem {
                code: "error".to_string(),
                message: err.to_string(),
                output: Value::Null,
                duration_us: start_one.elapsed().as_micros() as u64,
                trace: None,
                error: Some(err.to_string()),
            },
        }
    };

    let results: Vec<BatchExecuteResultItem> = if request.options.parallel {
        // Use a single spawn_blocking + rayon par_iter instead of N spawn_blocking tasks.
        // This avoids 1000 task allocations for a 1000-item batch and uses rayon's
        // work-stealing thread pool for efficient CPU utilization.
        let inputs = request.inputs;
        let par_executor = executor.clone();
        let par_target = Arc::clone(&target);
        let par_exec_options = Arc::clone(&exec_options);
        tokio::task::spawn_blocking(move || {
            use rayon::prelude::*;
            inputs
                .into_par_iter()
                .map(|input| {
                    let start_one = Instant::now();
                    match par_target.execute(&par_executor, input, Some(&par_exec_options)) {
                        Ok(result) => {
                            let trace = build_trace_info(result.trace.as_ref(), trace_enabled);
                            BatchExecuteResultItem {
                                code: result.code,
                                message: result.message,
                                output: result.output,
                                duration_us: result.duration_us,
                                trace,
                                error: None,
                            }
                        }
                        Err(err) => BatchExecuteResultItem {
                            code: "error".to_string(),
                            message: err.to_string(),
                            output: Value::Null,
                            duration_us: start_one.elapsed().as_micros() as u64,
                            trace: None,
                            error: Some(err.to_string()),
                        },
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_else(|err| {
            vec![BatchExecuteResultItem {
                code: "error".to_string(),
                message: "batch task failed".to_string(),
                output: Value::Null,
                duration_us: 0,
                trace: None,
                error: Some(err.to_string()),
            }]
        })
    } else {
        request
            .inputs
            .into_iter()
            .map(|input| run_one(input, &exec_options))
            .collect()
    };

    let mut success = 0;
    let mut failed = 0;
    let mut total_duration_us = 0;
    for result in &results {
        total_duration_us += result.duration_us;
        if result.error.is_some() {
            failed += 1;
        } else {
            success += 1;
        }
        metrics::record_terminal_result(&name, &result.code);
    }

    // Record metrics
    let duration_secs = start.elapsed().as_secs_f64();
    metrics::record_batch_execution(&name, batch_size, success, failed, duration_secs);
    metrics::record_tenant_batch_results(&tenant.id, &name, success, failed);

    metrics::dec_active_executions();

    Ok(Json(BatchExecuteResponse {
        results,
        summary: BatchExecuteSummary {
            total: batch_size,
            success,
            failed,
            total_duration_us,
        },
    }))
}
/// Evaluate an expression (debug endpoint)
pub async fn eval_expression(
    SimdJson(request): SimdJson<EvalRequest>,
) -> ApiResult<Json<EvalResponse>> {
    let start = Instant::now();

    // Parse expression
    let expr = match ExprParser::parse(&request.expression) {
        Ok(expr) => expr,
        Err(e) => {
            let duration_secs = start.elapsed().as_secs_f64();
            metrics::record_eval_error(duration_secs);
            return Err(e.into());
        }
    };

    // Create context
    let ctx = Context::new(request.context);

    // Evaluate
    let evaluator = Evaluator::new();
    let result = match evaluator.eval(&expr, &ctx) {
        Ok(result) => {
            let duration_secs = start.elapsed().as_secs_f64();
            metrics::record_eval_success(duration_secs);
            result
        }
        Err(e) => {
            let duration_secs = start.elapsed().as_secs_f64();
            metrics::record_eval_error(duration_secs);
            return Err(e.into());
        }
    };

    Ok(Json(EvalResponse {
        result,
        parsed: format!("{:?}", expr),
    }))
}

// ==================== Version Management ====================

/// Rollback request
#[derive(Deserialize)]
pub struct RollbackRequest {
    /// Version sequence number to rollback to
    pub seq: u32,
}

/// Rollback response
#[derive(Serialize)]
pub struct RollbackResponse {
    /// Status
    pub status: String,
    /// Rule name
    pub name: String,
    /// Version before rollback
    pub from_version: String,
    /// Version after rollback
    pub to_version: String,
}

/// List versions of a ruleset
pub async fn list_versions(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<Json<crate::store::VersionListResponse>> {
    let store = state.store.read().await;

    // Check if ruleset exists
    if !store.exists_for_tenant(&tenant.id, &name) {
        return Err(ApiError::not_found(format!("RuleSet '{}' not found", name)));
    }

    // Check if persistence is enabled
    if !store.persistence_enabled() {
        // Return empty version list for in-memory mode
        return Ok(Json(crate::store::VersionListResponse {
            name: name.clone(),
            current_version: store
                .get_for_tenant(&tenant.id, &name)
                .map(|r| r.config.version.clone())
                .unwrap_or_default(),
            versions: vec![],
        }));
    }

    let versions = store
        .list_versions_for_tenant(&tenant.id, &name)
        .map_err(|e| ApiError::internal(format!("Failed to list versions: {}", e)))?;

    Ok(Json(versions))
}

/// Get a historical snapshot of a ruleset version.
pub async fn get_version_snapshot(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path((name, seq)): Path<(String, u32)>,
) -> ApiResult<axum::response::Response> {
    let store = state.store.read().await;

    if !store.exists_for_tenant(&tenant.id, &name) {
        return Err(ApiError::not_found(format!("RuleSet '{}' not found", name)));
    }

    if !store.persistence_enabled() {
        return Err(ApiError::bad_request(
            "Version snapshots not available in memory-only mode".to_string(),
        ));
    }

    let ruleset = store
        .get_version_for_tenant(&tenant.id, &name, seq)
        .map_err(|e| ApiError::internal(format!("Failed to load version: {}", e)))?
        .ok_or_else(|| {
            ApiError::not_found(format!("Version {} not found for rule '{}'", seq, name))
        })?;

    let body = serde_json::to_vec(&ruleset)
        .map_err(|e| ApiError::internal(format!("Serialization error: {}", e)))?;

    Ok(axum::response::Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body))
        .unwrap())
}

/// Rollback a ruleset to a specific version
pub async fn rollback_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(request): Json<RollbackRequest>,
) -> ApiResult<Json<RollbackResponse>> {
    // Perform the store mutation under the write guard, then drop the guard
    // BEFORE the audit/webhook awaits so the lock is not held across `.await`
    // (C13).
    let outcome = {
        let mut store = state.store.write().await;

        // Check if ruleset exists
        if !store.exists_for_tenant(&tenant.id, &name) {
            return Err(ApiError::not_found(format!("RuleSet '{}' not found", name)));
        }

        // Check if persistence is enabled
        if !store.persistence_enabled() {
            return Err(ApiError::bad_request(
                "Version rollback not available in memory-only mode".to_string(),
            ));
        }

        store.rollback_to_version_for_tenant(&tenant.id, &name, request.seq)
        // write guard dropped here
    };

    match outcome {
        Ok(Some((from_version, to_version))) => {
            // Log audit event
            let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
            let rule_id = format!("{}/{}", tenant.id, name);
            let operator = operator_from_headers(&headers);
            state.audit_logger.log_rule_rollback(
                &rule_id,
                &from_version,
                &to_version,
                request.seq,
                source_ip,
                operator,
            );
            state
                .webhook_manager
                .fire(
                    crate::webhook::WebhookEvent::RuleRollback,
                    Some(tenant.id.clone()),
                    serde_json::json!({
                        "name": &name,
                        "from_version": &from_version,
                        "to_version": &to_version,
                        "seq": request.seq,
                    }),
                )
                .await;

            Ok(Json(RollbackResponse {
                status: "rolled_back".to_string(),
                name,
                from_version,
                to_version,
            }))
        }
        Ok(None) => Err(ApiError::not_found(format!(
            "Version {} not found for rule '{}'",
            request.seq, name
        ))),
        Err(e) => Err(ApiError::internal(format!("Rollback failed: {}", e))),
    }
}

// ==================== Audit Configuration ====================

/// Sample rate request
#[derive(Deserialize)]
pub struct SampleRateRequest {
    /// New sample rate (0-100)
    pub sample_rate: u8,
}

/// Sample rate response
#[derive(Serialize)]
pub struct SampleRateResponse {
    /// Current sample rate
    pub sample_rate: u8,
    /// Previous sample rate (only in update response)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<u8>,
}

/// Get current audit sample rate
pub async fn get_audit_sample_rate(State(state): State<AppState>) -> Json<SampleRateResponse> {
    let rate = state.audit_logger.get_sample_rate();
    Json(SampleRateResponse {
        sample_rate: rate,
        previous: None,
    })
}

/// Update audit sample rate
pub async fn set_audit_sample_rate(
    State(state): State<AppState>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(request): Json<SampleRateRequest>,
) -> Json<SampleRateResponse> {
    let source_ip = connect_info.map(|ci| ci.0.ip().to_string());
    let operator = operator_from_headers(&headers);
    let previous = state.audit_logger.set_sample_rate(request.sample_rate);
    let current = state.audit_logger.get_sample_rate();

    // Log the change
    state
        .audit_logger
        .log_sample_rate_changed(previous, current, source_ip, operator);

    Json(SampleRateResponse {
        sample_rate: current,
        previous: Some(previous),
    })
}

// ==================== Tenant Management ====================

/// Create tenant request
#[derive(Deserialize)]
pub struct CreateTenantRequest {
    /// Tenant ID
    pub id: String,
    /// Tenant name
    pub name: String,
    /// Whether tenant is enabled
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// QPS limit (None = unlimited)
    #[serde(default)]
    pub qps_limit: Option<u32>,
    /// Burst limit (None = use qps_limit)
    #[serde(default)]
    pub burst_limit: Option<u32>,
    /// Execution timeout in milliseconds
    #[serde(default)]
    pub execution_timeout_ms: Option<u64>,
    /// Maximum number of rules (None = unlimited)
    #[serde(default)]
    pub max_rules: Option<usize>,
}

fn default_enabled() -> bool {
    true
}

/// Update tenant request
#[derive(Deserialize)]
pub struct UpdateTenantRequest {
    /// Tenant name
    #[serde(default)]
    pub name: Option<String>,
    /// Whether tenant is enabled
    #[serde(default)]
    pub enabled: Option<bool>,
    /// QPS limit (None = unlimited)
    #[serde(default)]
    pub qps_limit: Option<Option<u32>>,
    /// Burst limit (None = use qps_limit)
    #[serde(default)]
    pub burst_limit: Option<Option<u32>>,
    /// Execution timeout in milliseconds
    #[serde(default)]
    pub execution_timeout_ms: Option<u64>,
    /// Maximum number of rules (None = unlimited)
    #[serde(default)]
    pub max_rules: Option<Option<usize>>,
}

/// Tenant info response
#[derive(Serialize)]
pub struct TenantInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub qps_limit: Option<u32>,
    pub burst_limit: Option<u32>,
    pub execution_timeout_ms: u64,
    pub max_rules: Option<usize>,
    pub rules_count: usize,
}

/// List all tenants
pub async fn list_tenants(State(state): State<AppState>) -> ApiResult<Json<Vec<TenantInfo>>> {
    let tenants = state.tenant_manager.list().await;
    let store = state.store.read().await;

    let tenant_infos: Vec<TenantInfo> = tenants
        .into_iter()
        .map(|config| {
            let rules_count = store.list_for_tenant(&config.id).len();
            TenantInfo {
                id: config.id,
                name: config.name,
                enabled: config.enabled,
                qps_limit: config.qps_limit,
                burst_limit: config.burst_limit,
                execution_timeout_ms: config.execution_timeout_ms,
                max_rules: config.max_rules,
                rules_count,
            }
        })
        .collect();

    Ok(Json(tenant_infos))
}

/// Get tenant by ID
pub async fn get_tenant(
    State(state): State<AppState>,
    Path(tenant_id): Path<String>,
) -> ApiResult<Json<TenantInfo>> {
    let config = state
        .tenant_manager
        .get(&tenant_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("Tenant '{}' not found", tenant_id)))?;

    let store = state.store.read().await;
    let rules_count = store.list_for_tenant(&tenant_id).len();

    Ok(Json(TenantInfo {
        id: config.id,
        name: config.name,
        enabled: config.enabled,
        qps_limit: config.qps_limit,
        burst_limit: config.burst_limit,
        execution_timeout_ms: config.execution_timeout_ms,
        max_rules: config.max_rules,
        rules_count,
    }))
}

/// Create a new tenant
pub async fn create_tenant(
    State(state): State<AppState>,
    Json(request): Json<CreateTenantRequest>,
) -> ApiResult<(StatusCode, Json<TenantInfo>)> {
    // Validate tenant ID
    if request.id.is_empty() {
        return Err(ApiError::bad_request(
            "Tenant ID cannot be empty".to_string(),
        ));
    }

    // Check if tenant already exists
    if state.tenant_manager.get(&request.id).await.is_some() {
        return Err(ApiError::bad_request(format!(
            "Tenant '{}' already exists",
            request.id
        )));
    }

    let default_timeout_ms = state.tenant_manager.defaults().default_timeout_ms;
    let config = crate::tenant::TenantConfig {
        id: request.id.clone(),
        name: request.name,
        enabled: request.enabled,
        qps_limit: request.qps_limit,
        burst_limit: request.burst_limit,
        execution_timeout_ms: request.execution_timeout_ms.unwrap_or(default_timeout_ms),
        max_rules: request.max_rules,
        metadata: std::collections::HashMap::new(),
    };

    state
        .tenant_manager
        .upsert(config.clone())
        .await
        .map_err(|e| ApiError::internal(format!("Failed to create tenant: {}", e)))?;

    let store = state.store.read().await;
    let rules_count = store.list_for_tenant(&request.id).len();

    Ok((
        StatusCode::CREATED,
        Json(TenantInfo {
            id: config.id,
            name: config.name,
            enabled: config.enabled,
            qps_limit: config.qps_limit,
            burst_limit: config.burst_limit,
            execution_timeout_ms: config.execution_timeout_ms,
            max_rules: config.max_rules,
            rules_count,
        }),
    ))
}

/// Update tenant configuration
pub async fn update_tenant(
    State(state): State<AppState>,
    Path(tenant_id): Path<String>,
    Json(request): Json<UpdateTenantRequest>,
) -> ApiResult<Json<TenantInfo>> {
    let mut config = state
        .tenant_manager
        .get(&tenant_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("Tenant '{}' not found", tenant_id)))?;

    // Update fields if provided
    if let Some(name) = request.name {
        config.name = name;
    }
    if let Some(enabled) = request.enabled {
        config.enabled = enabled;
    }
    if let Some(qps_limit) = request.qps_limit {
        config.qps_limit = qps_limit;
    }
    if let Some(burst_limit) = request.burst_limit {
        config.burst_limit = burst_limit;
    }
    if let Some(timeout_ms) = request.execution_timeout_ms {
        config.execution_timeout_ms = timeout_ms;
    }
    if let Some(max_rules) = request.max_rules {
        config.max_rules = max_rules;
    }

    state
        .tenant_manager
        .upsert(config.clone())
        .await
        .map_err(|e| ApiError::internal(format!("Failed to update tenant: {}", e)))?;

    let store = state.store.read().await;
    let rules_count = store.list_for_tenant(&tenant_id).len();

    Ok(Json(TenantInfo {
        id: config.id,
        name: config.name,
        enabled: config.enabled,
        qps_limit: config.qps_limit,
        burst_limit: config.burst_limit,
        execution_timeout_ms: config.execution_timeout_ms,
        max_rules: config.max_rules,
        rules_count,
    }))
}

/// Delete a tenant
pub async fn delete_tenant(
    State(state): State<AppState>,
    Path(tenant_id): Path<String>,
) -> ApiResult<StatusCode> {
    // Check if tenant has rules
    let store = state.store.read().await;
    let rules_count = store.list_for_tenant(&tenant_id).len();
    if rules_count > 0 {
        return Err(ApiError::bad_request(format!(
            "Cannot delete tenant '{}' with {} rules. Delete all rules first.",
            tenant_id, rules_count
        )));
    }
    drop(store); // Release lock before deleting

    let deleted = state
        .tenant_manager
        .delete(&tenant_id)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to delete tenant: {}", e)))?;

    if deleted {
        // Clean up rate limiter cache for this tenant
        state.rate_limiter.remove_tenant(&tenant_id);
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!(
            "Tenant '{}' not found",
            tenant_id
        )))
    }
}

// ==================== Data Filter API ====================

/// Filter request (forwarded from ordo-core)
#[derive(Deserialize)]
pub struct FilterRequest {
    pub known_input: Value,
    pub target_results: Vec<String>,
    #[serde(default)]
    pub format: ordo_core::filter::FilterFormat,
    #[serde(default)]
    pub field_mapping: std::collections::HashMap<String, String>,
    #[serde(default = "default_max_paths")]
    pub max_paths: usize,
}

fn default_max_paths() -> usize {
    100
}

/// Filter response
#[derive(Serialize)]
pub struct FilterResponse {
    pub format: ordo_core::filter::FilterFormat,
    pub filter: serde_json::Value,
    pub always_matches: bool,
    pub never_matches: bool,
    pub unknown_fields: Vec<String>,
}

// ==================== External Data API ====================

/// List all external data names for a tenant
pub async fn list_data(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
) -> ApiResult<Json<Vec<String>>> {
    let store = state.store.read().await;
    Ok(Json(store.list_data_for_tenant(&tenant.id)))
}

/// Get external data by name
pub async fn get_data(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<Json<ordo_core::context::Value>> {
    let store = state.store.read().await;
    let data = store
        .get_data_for_tenant(&tenant.id, &name)
        .ok_or_else(|| ApiError::not_found(format!("Data '{}' not found", name)))?;
    Ok(Json(data.as_ref().clone()))
}

/// Put (create/update) external data
pub async fn put_data(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
    SimdJson(value): SimdJson<ordo_core::context::Value>,
) -> ApiResult<StatusCode> {
    let mut store = state.store.write().await;
    store
        .put_data_for_tenant(&tenant.id, &name, value)
        .map_err(|e| ApiError::internal(format!("Failed to store data: {}", e)))?;
    Ok(StatusCode::OK)
}

/// Delete external data
pub async fn delete_data(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    let mut store = state.store.write().await;
    if store.delete_data_for_tenant(&tenant.id, &name) {
        Ok(StatusCode::OK)
    } else {
        Err(ApiError::not_found(format!("Data '{}' not found", name)))
    }
}

/// Generate a database filter from a ruleset via partial evaluation.
pub async fn compile_filter(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
    SimdJson(request): SimdJson<FilterRequest>,
) -> ApiResult<Json<FilterResponse>> {
    if request.target_results.is_empty() {
        return Err(ApiError::bad_request(
            "target_results cannot be empty".to_string(),
        ));
    }

    let ruleset = {
        let store = state.store.read().await;
        store
            .get_for_tenant(&tenant.id, &name)
            .ok_or_else(|| ApiError::not_found(format!("RuleSet '{}' not found", name)))?
    };

    let core_request = ordo_core::filter::FilterRequest {
        known_input: request.known_input,
        target_results: request.target_results,
        format: request.format,
        field_mapping: request.field_mapping,
        max_paths: request.max_paths,
    };

    let compiler = ordo_core::filter::FilterCompiler::new();
    let result = compiler
        .compile(&ruleset, core_request)
        .map_err(|e| ApiError::internal(format!("Filter compilation failed: {}", e)))?;

    Ok(Json(FilterResponse {
        format: result.format,
        filter: result.filter,
        always_matches: result.always_matches,
        never_matches: result.never_matches,
        unknown_fields: result.unknown_fields,
    }))
}

// ==================== Rule Composition / Pipeline API ====================

/// Pipeline execution request
#[derive(Deserialize)]
pub struct PipelineRequest {
    /// Ordered list of ruleset names to execute
    pub rulesets: Vec<String>,
    /// Initial input
    pub input: ordo_core::context::Value,
    /// Enable trace
    #[serde(default)]
    pub trace: bool,
}

/// Pipeline execution response
#[derive(Serialize)]
pub struct PipelineResponse {
    /// Results from each stage
    pub stages: Vec<PipelineStageResult>,
    /// Final merged output
    pub output: ordo_core::context::Value,
    /// Total duration in microseconds
    pub duration_us: u64,
}

/// Result of a single pipeline stage
#[derive(Serialize)]
pub struct PipelineStageResult {
    pub ruleset: String,
    pub code: String,
    pub message: String,
    pub output: ordo_core::context::Value,
    pub duration_us: u64,
}

/// Execute a pipeline of rulesets sequentially
pub async fn execute_pipeline(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    SimdJson(request): SimdJson<PipelineRequest>,
) -> ApiResult<Json<PipelineResponse>> {
    let start = Instant::now();

    if request.rulesets.is_empty() {
        return Err(ApiError::bad_request("rulesets list cannot be empty"));
    }
    if request.rulesets.len() > 20 {
        return Err(ApiError::bad_request("pipeline limited to 20 stages"));
    }

    // Resolve all rulesets upfront (single lock acquisition)
    let resolved: Vec<(String, ExecTarget)> = {
        let store = state.store.read().await;
        let mut result = Vec::with_capacity(request.rulesets.len());
        for name in &request.rulesets {
            let target = store
                .exec_target_for_tenant(&tenant.id, name)
                .ok_or_else(|| ApiError::not_found(format!("RuleSet '{}' not found", name)))?;
            result.push((name.clone(), target));
        }
        result
    };

    let exec_options = if request.trace {
        Some(ExecutionOptions::default().trace(true))
    } else {
        None
    };

    let mut pipeline_executor =
        RuleExecutor::with_trace_and_metrics(TraceConfig::minimal(), state.metric_sink.clone());
    if let Some(capability_invoker) = state.executor.capability_invoker() {
        pipeline_executor.set_capability_invoker(capability_invoker);
    }

    let mut current_input = request.input;
    let mut stages = Vec::with_capacity(resolved.len());

    for (name, target) in &resolved {
        let result = target
            .execute(
                &pipeline_executor,
                current_input.clone(),
                exec_options.as_ref(),
            )
            .map_err(|e| ApiError::internal(format!("Pipeline stage '{}' failed: {}", name, e)))?;

        stages.push(PipelineStageResult {
            ruleset: name.clone(),
            code: result.code.clone(),
            message: result.message.clone(),
            output: result.output.clone(),
            duration_us: result.duration_us,
        });

        // Merge output into input for next stage
        if let ordo_core::context::Value::Object(ref output_map) = result.output {
            if let ordo_core::context::Value::Object(ref mut input_map) = current_input {
                for (k, v) in output_map {
                    input_map.insert(k.clone(), v.clone());
                }
            }
        }
    }

    // Build final merged output from all stages
    let mut final_output = std::collections::HashMap::new();
    for stage in &stages {
        if let ordo_core::context::Value::Object(ref map) = stage.output {
            for (k, v) in map {
                final_output.insert(k.as_ref().to_string(), v.clone());
            }
        }
    }

    Ok(Json(PipelineResponse {
        stages,
        output: ordo_core::context::Value::object(final_output),
        duration_us: start.elapsed().as_micros() as u64,
    }))
}

// ==================== Webhook Management ====================

/// Create webhook request
#[derive(Deserialize)]
pub struct CreateWebhookRequest {
    /// Target URL
    pub url: String,
    /// Events to listen for (empty = all)
    #[serde(default)]
    pub events: Vec<crate::webhook::WebhookEvent>,
    /// HMAC secret for signature verification
    #[serde(default)]
    pub secret: Option<String>,
    /// Optional description
    #[serde(default)]
    pub description: String,
    /// Max retries (default: 3)
    #[serde(default = "default_webhook_retries")]
    pub max_retries: u8,
}

fn default_webhook_retries() -> u8 {
    3
}

/// Update webhook request
#[derive(Deserialize)]
pub struct UpdateWebhookRequest {
    /// Target URL
    #[serde(default)]
    pub url: Option<String>,
    /// Events to listen for
    #[serde(default)]
    pub events: Option<Vec<crate::webhook::WebhookEvent>>,
    /// HMAC secret
    #[serde(default)]
    pub secret: Option<Option<String>>,
    /// Active flag
    #[serde(default)]
    pub active: Option<bool>,
    /// Description
    #[serde(default)]
    pub description: Option<String>,
    /// Max retries
    #[serde(default)]
    pub max_retries: Option<u8>,
}

/// List all webhooks
pub async fn list_webhooks(
    State(state): State<AppState>,
) -> Json<Vec<crate::webhook::WebhookConfig>> {
    Json(state.webhook_manager.list().await)
}

/// Get a webhook by ID
pub async fn get_webhook(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<crate::webhook::WebhookConfig>> {
    state
        .webhook_manager
        .get(&id)
        .await
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("Webhook '{}' not found", id)))
}

/// Create a new webhook
pub async fn create_webhook(
    State(state): State<AppState>,
    Json(request): Json<CreateWebhookRequest>,
) -> ApiResult<(StatusCode, Json<crate::webhook::WebhookConfig>)> {
    if request.url.is_empty() {
        return Err(ApiError::bad_request("url cannot be empty"));
    }

    let config = crate::webhook::WebhookConfig {
        id: String::new(), // auto-generated
        url: request.url,
        events: request.events,
        secret: request.secret,
        active: true,
        max_retries: request.max_retries,
        description: request.description,
    };

    let id = state.webhook_manager.register(config.clone()).await;

    // Return the config with the assigned ID
    let registered = state.webhook_manager.get(&id).await.unwrap();
    Ok((StatusCode::CREATED, Json(registered)))
}

/// Update a webhook
pub async fn update_webhook(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<UpdateWebhookRequest>,
) -> ApiResult<Json<crate::webhook::WebhookConfig>> {
    let mut config = state
        .webhook_manager
        .get(&id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("Webhook '{}' not found", id)))?;

    if let Some(url) = request.url {
        config.url = url;
    }
    if let Some(events) = request.events {
        config.events = events;
    }
    if let Some(secret) = request.secret {
        config.secret = secret;
    }
    if let Some(active) = request.active {
        config.active = active;
    }
    if let Some(description) = request.description {
        config.description = description;
    }
    if let Some(max_retries) = request.max_retries {
        config.max_retries = max_retries;
    }

    state.webhook_manager.update(config.clone()).await;

    Ok(Json(config))
}

/// Delete a webhook
pub async fn delete_webhook(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if state.webhook_manager.unregister(&id).await {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!("Webhook '{}' not found", id)))
    }
}

// ==================== Admin API ====================

/// Manually trigger a full reload of all rules from disk.
///
/// This is useful when files are deployed externally (e.g. via CI/CD or
/// config management) and you want immediate reload without waiting for
/// the file watcher debounce or polling interval.
///
/// Files that cannot be loaded do not stop the others. They make the status
/// `partial` and are listed under `failed`; their rules keep the old content.
pub async fn admin_reload(State(state): State<AppState>) -> ApiResult<Json<serde_json::Value>> {
    let start = Instant::now();

    if state.config.rules_dir.is_none() {
        return Err(ApiError::bad_request(
            "Reload requires --rules-dir to be configured".to_string(),
        ));
    }

    let mut store = state.store.write().await;

    // Full sync: load/update rules from disk AND remove rules deleted from disk.
    let (rules_loaded, rules_removed) = store.sync_from_dir().map_err(|e| {
        metrics::record_hot_reload("admin_full", false);
        ApiError::internal(format!("Reload failed: {}", e))
    })?;
    let mut failed: Vec<serde_json::Value> = store
        .reload_errors()
        .list()
        .iter()
        .map(|e| e.to_json())
        .collect();

    // Full sync for external data as well.
    let (data_loaded, data_removed) = store.sync_data_from_dir().unwrap_or_else(|e| {
        tracing::warn!("External data reload failed during admin reload: {}", e);
        failed.push(
            serde_json::json!({ "kind": "data", "source": "data", "message": e.to_string() }),
        );
        (0, 0)
    });

    drop(store);

    // Reload tenant config
    let tenants = state.tenant_manager.reload().await;
    metrics::record_hot_reload("tenant_config", tenants.is_ok());
    if let Err(e) = tenants {
        tracing::warn!("Tenant config reload failed during admin reload: {}", e);
    }

    let tenant_errors = state.tenant_manager.reload_errors().list();
    failed.extend(tenant_errors.iter().map(|e| e.to_json()));

    metrics::record_hot_reload("admin_full", failed.is_empty());
    let duration_ms = start.elapsed().as_millis() as u64;

    tracing::info!(
        rules_loaded,
        rules_removed,
        data_loaded,
        data_removed,
        duration_ms = duration_ms,
        "Admin reload completed"
    );

    Ok(Json(serde_json::json!({
        "status": if failed.is_empty() { "reloaded" } else { "partial" },
        "failed": failed,
        "rules_loaded": rules_loaded,
        "rules_removed": rules_removed,
        "data_loaded": data_loaded,
        "data_removed": data_removed,
        "duration_ms": duration_ms,
    })))
}

// ==================== Rule Testing API ====================

/// Run a test suite against a named ruleset.
pub async fn test_ruleset(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(suite): Json<ordo_core::testing::TestSuite>,
) -> ApiResult<Json<ordo_core::testing::TestSuiteResult>> {
    let store = state.store.read().await;
    let ruleset = store
        .get_for_tenant(&tenant.id, &name)
        .ok_or_else(|| ApiError::not_found(format!("RuleSet '{}' not found", name)))?;

    let result = ordo_core::testing::run_test_suite(&state.executor, &ruleset, &suite);
    Ok(Json(result))
}
