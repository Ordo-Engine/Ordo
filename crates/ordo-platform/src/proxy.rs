//! Authenticated proxy to ordo-server engine API.
//!
//! All requests to `/api/v1/engine/*` are:
//!   1. JWT-authenticated (via require_auth middleware)
//!   2. Role-checked against the project's org membership
//!   3. Forwarded to ordo-server with X-Tenant-ID set to the project ID
//!
//! Only calls that run rules may be written through it. What engines run changes by
//! publishing or by an approved release, and nothing here checks either.
//!
//! URL mapping:
//!   /api/v1/engine/{project_id}/{rest...} → {engine_url}/api/v1/{rest...}
//!   with X-Tenant-ID: {project_id}

use crate::{
    error::{ApiResult, PlatformError},
    models::{Claims, Role},
    AppState,
};
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::Response,
    Extension,
};
use std::str::FromStr;

/// Handler for ANY /api/v1/engine/:project_id/*path
///
/// Validates:
/// - Caller is a member of an org that owns the project
/// - For anything but reading: the call runs a rule, and caller has editor+ role
pub async fn proxy_engine(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path((project_id, rest)): Path<(String, String)>,
    req: Request<Body>,
) -> Result<Response, PlatformError> {
    // Find the org that owns this project and verify membership
    let (role, org_id) = find_project_membership(&state, &project_id, &claims.sub).await?;

    // Write operations require editor+
    let method = req.method().clone();
    if is_write_method(&method) && role < Role::Editor {
        return Err(PlatformError::forbidden(
            "Editor role required for write operations",
        ));
    }

    // Resolve engine base URL: use project-bound server if set, else default
    let base_url = resolve_engine_url(&state, &project_id, &org_id).await;
    let engine_url = format!("{}/api/v1/{}", base_url, rest);
    let engine_url = if let Some(query) = req.uri().query() {
        format!("{}?{}", engine_url, query)
    } else {
        engine_url
    };
    if !is_read_or_run(&method, &engine_url, &base_url) {
        return Err(PlatformError::forbidden(
            "Rules on engines cannot be changed through this proxy. Publish the rule or submit a release request",
        ));
    }

    // Forward request headers (excluding host), add X-Tenant-ID
    let mut forward_headers = HeaderMap::new();
    for (name, value) in req.headers() {
        let name_str = name.as_str().to_lowercase();
        if name_str != "host" && name_str != "authorization" {
            forward_headers.insert(name.clone(), value.clone());
        }
    }
    forward_headers.insert(
        HeaderName::from_static("x-tenant-id"),
        HeaderValue::from_str(&project_id)
            .map_err(|_| PlatformError::internal("Invalid project ID"))?,
    );

    // Read body
    let body_bytes = axum::body::to_bytes(req.into_body(), 10 * 1024 * 1024)
        .await
        .map_err(|e| PlatformError::internal(format!("Failed to read body: {}", e)))?;

    // Forward to engine
    let upstream = state
        .http_client
        .request(
            reqwest::Method::from_str(method.as_str())
                .map_err(|_| PlatformError::internal("Invalid HTTP method"))?,
            &engine_url,
        )
        .headers(to_reqwest_headers(&forward_headers))
        .body(body_bytes.to_vec())
        .send()
        .await
        .map_err(|e| PlatformError::internal(format!("Engine unreachable: {}", e)))?;

    // Stream response back
    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response_headers = HeaderMap::new();
    for (name, value) in upstream.headers() {
        response_headers.insert(name.clone(), value.clone());
    }

    let body = upstream
        .bytes()
        .await
        .map_err(|e| PlatformError::internal(format!("Failed to read engine response: {}", e)))?;

    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = status;
    *resp.headers_mut() = response_headers;
    Ok(resp)
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Find which org owns the project and return the caller's role in that org.
pub async fn find_project_membership(
    state: &AppState,
    project_id: &str,
    user_id: &str,
) -> ApiResult<(Role, String)> {
    let orgs = state
        .store
        .list_user_orgs(user_id)
        .await
        .map_err(PlatformError::Internal)?;

    for org in &orgs {
        if state
            .store
            .get_project(&org.id, project_id)
            .await
            .map_err(PlatformError::Internal)?
            .is_some()
        {
            let role = org
                .members
                .iter()
                .find(|m| m.user_id == user_id)
                .map(|m| m.role)
                .unwrap_or(Role::Viewer);
            return Ok((role, org.id.clone()));
        }
    }

    Err(PlatformError::not_found(
        "Project not found or you are not a member of its organization",
    ))
}

fn is_write_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    )
}

/// Resolve the engine base URL for a project, applying canary traffic splitting.
///
/// Resolution order:
/// 1. Look up the project's default environment.
/// 2. If the default env has a canary config and `rand < canary_percentage`, route to the canary env.
/// 3. Otherwise route to the default env's server.
/// 4. Fall back to the platform's configured `engine_url`.
pub(crate) async fn resolve_engine_url(state: &AppState, project_id: &str, org_id: &str) -> String {
    let Ok(Some(prod_env)) = state.store.get_default_environment(project_id).await else {
        return resolve_fallback_engine_url(state, org_id).await;
    };

    // Canary check
    if prod_env.canary_percentage > 0 {
        if let Some(ref canary_env_id) = prod_env.canary_target_env_id {
            let roll = (rand::random::<u8>() % 100) as i32;
            if roll < prod_env.canary_percentage {
                if let Ok(Some(canary_env)) =
                    state.store.get_environment(project_id, canary_env_id).await
                {
                    if let Some(url) = resolve_server_url(state, &canary_env).await {
                        tracing::debug!(
                            project = %project_id,
                            canary_env = %canary_env.name,
                            roll,
                            "Canary: routing to canary environment"
                        );
                        return url;
                    }
                }
            }
        }
    }

    if let Some(url) = resolve_server_url(state, &prod_env).await {
        return url;
    }

    resolve_fallback_engine_url(state, org_id).await
}

/// Pick a fallback engine when a project's environment has no usable bound server.
/// The candidate pool is restricted to this org's own servers plus deliberately
/// global (unowned) ones — never another org's engine. Otherwise, since the
/// auto-created `production` env has no server and thus commonly hits this path,
/// org A's eval traffic (its tenant id and, for ruleset writes, the full payload)
/// could be shipped to whichever engine registered most recently anywhere — e.g.
/// org B's. The platform's configured `engine_url` remains the final fallback.
async fn resolve_fallback_engine_url(state: &AppState, org_id: &str) -> String {
    if let Ok(servers) = state.store.list_servers(None).await {
        if let Some(server) = servers.into_iter().find(|server| {
            let same_org_or_global =
                server.org_id.as_deref() == Some(org_id) || server.org_id.is_none();
            same_org_or_global
                && matches!(
                    server.status,
                    crate::models::ServerStatus::Online | crate::models::ServerStatus::Degraded
                )
        }) {
            return server.url;
        }
    }
    state.config.engine_url.clone()
}

async fn resolve_server_url(
    state: &AppState,
    env: &crate::models::ProjectEnvironment,
) -> Option<String> {
    for server_id in &env.server_ids {
        if let Ok(Some(server)) = state.store.get_server(server_id).await {
            if matches!(
                server.status,
                crate::models::ServerStatus::Online | crate::models::ServerStatus::Degraded
            ) {
                return Some(server.url);
            }
        }
    }
    None
}

/// Whether a request reads or runs rules and leaves the engine as it is. Judged by the
/// URL that is sent, after dot segments and backslashes in it were resolved.
fn is_read_or_run(method: &Method, engine_url: &str, base_url: &str) -> bool {
    if !is_write_method(method) {
        return matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    }
    let (Ok(url), Ok(base)) = (
        reqwest::Url::parse(engine_url),
        reqwest::Url::parse(&format!("{base_url}/api/v1/")),
    ) else {
        return false;
    };
    let Some(path) = url.path().strip_prefix(base.path()) else {
        return false;
    };
    *method == Method::POST
        && matches!(
            path.split('/').collect::<Vec<_>>()[..],
            ["execute", _]
                | ["execute", _, "batch"]
                | ["execute-pipeline"]
                | ["eval"]
                | ["rulesets", _, "filter" | "test"]
        )
}

fn to_reqwest_headers(headers: &HeaderMap) -> reqwest::header::HeaderMap {
    let mut map = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_str(name.as_str()),
            reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            map.insert(name, value);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(method: Method, rest: &str) -> bool {
        let base = "http://engine:8080";
        is_read_or_run(&method, &format!("{base}/api/v1/{rest}"), base)
    }

    #[test]
    fn rules_can_be_read_and_run() {
        assert!(allowed(Method::GET, "rulesets/coupon/versions"));
        for path in [
            "execute/coupon",
            "execute/coupon?trace=true",
            "execute/coupon/batch",
            "execute-pipeline",
            "eval",
            "rulesets/coupon/filter",
            "rulesets/coupon/test",
        ] {
            assert!(allowed(Method::POST, path), "{path}");
        }
    }

    #[test]
    fn engines_cannot_be_changed() {
        for (method, path) in [
            (Method::POST, "rulesets"),
            (Method::POST, "rulesets/"),
            (Method::POST, "rulesets/coupon/rollback"),
            (Method::DELETE, "rulesets/coupon"),
            (Method::PUT, "data/limits"),
            (Method::PUT, "config/audit-sample-rate"),
            (Method::POST, "webhooks"),
            (Method::POST, "tenants"),
            (Method::POST, "admin/reload"),
            // Not what they look like.
            (Method::POST, "execute/../rulesets"),
            (Method::POST, "execute/..\\rulesets"),
            (Method::POST, "execute/%2e%2e/rulesets"),
            (Method::POST, "rulesets?/test"),
            (Method::POST, "../../execute/coupon"),
            (Method::CONNECT, "execute/coupon"),
        ] {
            assert!(!allowed(method.clone(), path), "{method} {path}");
        }
    }
}
