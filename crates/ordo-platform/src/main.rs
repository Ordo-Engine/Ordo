//! Ordo Platform Server.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get, post, put},
    Json, Router,
};
use clap::Parser;
use tower_http::{
    catch_panic::CatchPanicLayer,
    cors::{Any, CorsLayer},
    trace::TraceLayer,
};
use tracing::info;

use ordo_platform::{
    ai, analytics, auth, bootstrap_platform_store, build_app_state, catalog,
    config::PlatformConfig, connect_platform_store, contract, environment, github, i18n,
    init_tracing, invitation, member, metrics, middleware::require_auth, notification, org,
    project, proxy, publish_existing_tenants, release, ruleset_draft, ruleset_history,
    server_registry, start_server_registry_maintenance, sub_org_member, sub_rules, sync,
    templates_api, testing, AppState,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Arc::new(PlatformConfig::parse());

    init_tracing(&config)?;

    if let Err(e) = config.validate() {
        return Err(anyhow::anyhow!("Configuration error: {}", e));
    }

    info!("Starting ordo-platform on {}", config.listen_addr);
    info!("Engine URL: {}", config.engine_url);
    if let Some(nats_url) = config.nats_url.as_deref() {
        info!(
            "NATS sync enabled (url={}, prefix={})",
            sync::display_url(nats_url),
            config.nats_subject_prefix
        );
    }

    let store = connect_platform_store(&config).await?;
    bootstrap_platform_store(&store).await?;
    start_server_registry_maintenance(store.clone());

    let state = build_app_state(config.clone(), store, false).await?;
    publish_existing_tenants(&state).await;

    metrics::init();

    // CORS
    let cors = {
        let origins = &config.cors_allowed_origins;
        if origins.iter().any(|o| o == "*") {
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any)
        } else {
            let parsed: Vec<axum::http::HeaderValue> =
                origins.iter().filter_map(|o| o.parse().ok()).collect();
            CorsLayer::new()
                .allow_origin(parsed)
                .allow_methods(Any)
                .allow_headers(Any)
        }
    };

    // Routes that don't require authentication
    let public_routes = Router::new()
        .route("/api/v1/system/config", get(auth::system_config))
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        // Invitation links, for people without an account
        .route(
            "/api/v1/invitations/preview",
            post(invitation::preview_invitation),
        )
        .route(
            "/api/v1/invitations/register",
            post(invitation::register_invited),
        )
        // GitHub OAuth callback (public — GitHub redirects here)
        .route("/api/v1/github/callback", get(github::github_callback))
        // Internal: called by ordo-server (token auth inside handler)
        .route(
            "/api/v1/internal/register",
            post(server_registry::register_server),
        )
        .route(
            "/api/v1/internal/heartbeat",
            post(server_registry::server_heartbeat),
        );

    // Routes that require authentication
    let protected_routes = Router::new()
        // Auth
        .route("/api/v1/auth/me", get(auth::me).put(auth::update_profile))
        .route("/api/v1/auth/refresh", post(auth::refresh))
        .route("/api/v1/auth/change-password", post(auth::change_password))
        // AI assistant (multi-provider server-side LLM proxy)
        .route("/api/v1/ai/chat", post(ai::chat))
        .route("/api/v1/ai/models", get(ai::list_models))
        // Organizations
        .route("/api/v1/orgs", post(org::create_org).get(org::list_orgs))
        .route(
            "/api/v1/orgs/:id",
            get(org::get_org)
                .put(org::update_org)
                .delete(org::delete_org),
        )
        .route("/api/v1/orgs/:id/sub-orgs", get(org::list_sub_orgs))
        // Cross-org sub-org member management (auth based on parent org role)
        .route(
            "/api/v1/orgs/:parent_id/sub-orgs/:sub_id/members",
            get(sub_org_member::list_sub_org_members).post(sub_org_member::add_sub_org_member),
        )
        .route(
            "/api/v1/orgs/:parent_id/sub-orgs/:sub_id/members/:uid",
            axum::routing::delete(sub_org_member::remove_sub_org_member),
        )
        // Members
        .route(
            "/api/v1/orgs/:id/members",
            get(member::list_members).post(member::invite_member),
        )
        .route(
            "/api/v1/orgs/:id/members/:uid",
            put(member::update_member_role).delete(member::remove_member),
        )
        // Invitation links
        .route(
            "/api/v1/orgs/:id/invitations",
            get(invitation::list_invitations).post(invitation::create_invitation),
        )
        .route(
            "/api/v1/orgs/:id/invitations/:iid",
            axum::routing::delete(invitation::revoke_invitation),
        )
        .route(
            "/api/v1/orgs/:id/invitations/:iid/renew",
            post(invitation::renew_invitation),
        )
        .route(
            "/api/v1/invitations/accept",
            post(invitation::accept_invitation),
        )
        // Projects (decision domains)
        .route(
            "/api/v1/orgs/:oid/projects",
            post(project::create_project).get(project::list_projects),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid",
            get(project::get_project)
                .put(project::update_project)
                .delete(project::delete_project),
        )
        // Rule templates (M1.1)
        .route("/api/v1/templates", get(templates_api::list_templates))
        .route("/api/v1/templates/:id", get(templates_api::get_template))
        .route(
            "/api/v1/orgs/:oid/projects/from-template",
            post(templates_api::create_from_template),
        )
        // Fact Catalog (project-scoped)
        .route(
            "/api/v1/projects/:pid/facts",
            get(catalog::list_facts).post(catalog::upsert_fact),
        )
        .route(
            "/api/v1/projects/:pid/facts/:name",
            axum::routing::delete(catalog::delete_fact),
        )
        // Concept Registry (project-scoped)
        .route(
            "/api/v1/projects/:pid/concepts",
            get(catalog::list_concepts).post(catalog::upsert_concept),
        )
        .route(
            "/api/v1/projects/:pid/concepts/:name",
            axum::routing::delete(catalog::delete_concept),
        )
        // Decision Contracts (project-scoped)
        .route(
            "/api/v1/projects/:pid/contracts",
            get(contract::list_contracts),
        )
        .route(
            "/api/v1/projects/:pid/contracts/:name",
            put(contract::upsert_contract).delete(contract::delete_contract),
        )
        // Ruleset history (project-scoped)
        .route(
            "/api/v1/projects/:pid/rulesets/:name/history",
            get(ruleset_history::list_ruleset_history)
                .post(ruleset_history::append_ruleset_history),
        )
        // Test cases (M1.2)
        .route(
            "/api/v1/projects/:pid/rulesets/:name/tests",
            get(testing::list_tests).post(testing::create_test),
        )
        .route(
            "/api/v1/projects/:pid/rulesets/:name/tests/run",
            post(testing::run_ruleset_tests),
        )
        .route(
            "/api/v1/projects/:pid/rulesets/:name/tests/export",
            get(testing::export_tests),
        )
        .route(
            "/api/v1/projects/:pid/rulesets/:name/tests/:tid",
            put(testing::update_test).delete(testing::delete_test),
        )
        .route(
            "/api/v1/projects/:pid/rulesets/:name/tests/:tid/run",
            post(testing::run_one_test),
        )
        .route(
            "/api/v1/projects/:pid/tests/run-ad-hoc",
            post(testing::run_ad_hoc_test),
        )
        .route(
            "/api/v1/projects/:pid/tests/run",
            get(testing::run_project_tests).post(testing::run_project_tests),
        )
        // Server registry
        .route("/api/v1/servers", get(server_registry::list_servers))
        .route(
            "/api/v1/servers/:id",
            get(server_registry::get_server).delete(server_registry::delete_server),
        )
        .route(
            "/api/v1/servers/:id/metrics",
            get(server_registry::get_server_metrics),
        )
        .route(
            "/api/v1/servers/:id/health",
            get(server_registry::get_server_health),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/server",
            axum::routing::put(server_registry::bind_project_server),
        )
        // Rule-execution analytics (call volume, decision distribution, latency)
        .route(
            "/api/v1/orgs/:oid/projects/:pid/analytics",
            get(analytics::get_project_analytics),
        )
        // Org connect tokens (engines register with one to scope to the org)
        .route(
            "/api/v1/orgs/:oid/connect-tokens",
            get(server_registry::list_connect_tokens).post(server_registry::create_connect_token),
        )
        .route(
            "/api/v1/orgs/:oid/connect-tokens/:id",
            axum::routing::delete(server_registry::delete_connect_token),
        )
        // GitHub OAuth (protected)
        .route("/api/v1/github/connect", get(github::get_connect_url))
        .route("/api/v1/github/status", get(github::get_status))
        .route(
            "/api/v1/github/disconnect",
            axum::routing::delete(github::disconnect),
        )
        // GitHub Marketplace
        .route(
            "/api/v1/marketplace/search",
            get(github::search_marketplace),
        )
        .route(
            "/api/v1/marketplace/repos/:owner/:repo",
            get(github::get_marketplace_item),
        )
        .route(
            "/api/v1/marketplace/install/:owner/:repo",
            post(github::install_marketplace_item),
        )
        // RBAC: org roles
        .route(
            "/api/v1/orgs/:oid/roles",
            get(org::list_roles).post(org::create_role),
        )
        .route(
            "/api/v1/orgs/:oid/roles/:rid",
            put(org::update_role).delete(org::delete_role),
        )
        // RBAC: member role assignments
        .route(
            "/api/v1/orgs/:oid/members/:uid/roles",
            get(org::list_member_roles).post(org::assign_member_role),
        )
        .route(
            "/api/v1/orgs/:oid/members/:uid/roles/:rid",
            axum::routing::delete(org::revoke_member_role),
        )
        // Environments
        .route(
            "/api/v1/orgs/:oid/projects/:pid/environments",
            get(environment::list_environments).post(environment::create_environment),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/environments/:eid",
            put(environment::update_environment).delete(environment::delete_environment),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/environments/:eid/canary",
            put(environment::set_canary),
        )
        // Release center
        .route(
            "/api/v1/orgs/:oid/projects/:pid/release-policies",
            get(release::list_release_policies).post(release::create_release_policy),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/release-policies/:rid",
            put(release::update_release_policy).delete(release::delete_release_policy),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases",
            get(release::list_release_requests).post(release::create_release_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/preview",
            get(release::preview_release_target),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid",
            get(release::get_release_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/history",
            get(release::list_release_request_history),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/approve",
            post(release::approve_release_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/reject",
            post(release::reject_release_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/execute",
            post(release::execute_release_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/pause",
            post(release::pause_release_execution),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/resume",
            post(release::resume_release_execution),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/rollback",
            post(release::rollback_release_execution),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/execution",
            get(release::get_release_execution_for_request),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/releases/:rid/executions/:eid/events",
            get(release::list_release_execution_events),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/release-executions/current",
            get(release::get_current_release_execution),
        )
        // Notifications
        .route(
            "/api/v1/orgs/:oid/notifications",
            get(notification::list_notifications),
        )
        .route(
            "/api/v1/orgs/:oid/notifications/count",
            get(notification::get_notification_count),
        )
        .route(
            "/api/v1/orgs/:oid/notifications/read-all",
            post(notification::mark_all_notifications_read),
        )
        .route(
            "/api/v1/orgs/:oid/notifications/:nid/read",
            post(notification::mark_notification_read),
        )
        .route(
            "/api/v1/orgs/:oid/releases/pending-for-me",
            get(notification::list_pending_approvals_for_me),
        )
        // Managed SubRule assets
        .route(
            "/api/v1/orgs/:oid/sub-rules",
            get(sub_rules::list_org_sub_rules),
        )
        .route(
            "/api/v1/orgs/:oid/sub-rules/:name",
            get(sub_rules::get_org_sub_rule)
                .put(sub_rules::save_org_sub_rule)
                .delete(sub_rules::delete_org_sub_rule),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/sub-rules",
            get(sub_rules::list_project_sub_rules),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/sub-rules/:name",
            get(sub_rules::get_project_sub_rule)
                .put(sub_rules::save_project_sub_rule)
                .delete(sub_rules::delete_project_sub_rule),
        )
        // Draft rulesets
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets",
            get(ruleset_draft::list_drafts),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name",
            get(ruleset_draft::get_draft)
                .put(ruleset_draft::save_draft)
                .delete(ruleset_draft::delete_draft),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name/publish",
            post(ruleset_draft::publish_draft),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name/trace",
            post(ruleset_draft::trace_draft),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name/convert",
            post(ruleset_draft::convert_draft_ruleset),
        )
        // Deployment history
        .route(
            "/api/v1/orgs/:oid/projects/:pid/deployments",
            get(ruleset_draft::list_project_deployments),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name/deployments",
            get(ruleset_draft::list_ruleset_deployments),
        )
        .route(
            "/api/v1/orgs/:oid/projects/:pid/rulesets/:name/deployments/:did/redeploy",
            post(ruleset_draft::redeploy),
        )
        // Engine proxy: /api/v1/engine/:project_id/*path → ordo-server
        .route("/api/v1/engine/:project_id/*path", any(proxy::proxy_engine))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ));

    // Health checks + Prometheus metrics.
    //   /health, /health/ready -> readiness (verifies Postgres + NATS), 503 on failure
    //   /health/live           -> liveness (process is up)
    //   /metrics               -> Prometheus exposition format
    let ops = Router::new()
        .route("/health", get(readiness))
        .route("/health/ready", get(readiness))
        .route("/health/live", get(liveness))
        .route("/metrics", get(metrics_handler));

    let app = public_routes
        .merge(protected_routes)
        .merge(ops)
        .layer(axum::middleware::from_fn(i18n::with_request_locale))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .layer(CatchPanicLayer::new())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(config.listen_addr).await?;
    info!("ordo-platform listening on {}", config.listen_addr);
    axum::serve(listener, app).await?;

    Ok(())
}

/// Liveness probe: returns `200 ok` as long as the process is serving requests.
async fn liveness() -> &'static str {
    "ok"
}

/// Readiness probe: verifies Postgres connectivity and, when a NATS connection
/// handle is available, that it is currently connected. Returns `503` on any
/// failure so load balancers stop routing traffic to an unhealthy instance.
async fn readiness(State(state): State<AppState>) -> Response {
    if let Err(e) = state.store.ping().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "status": "unavailable",
                "postgres": "error",
                "error": e.to_string(),
            })),
        )
            .into_response();
    }

    if let Some(client) = &state.nats_client {
        if !matches!(
            client.connection_state(),
            async_nats::connection::State::Connected
        ) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status": "unavailable",
                    "postgres": "ok",
                    "nats": "disconnected",
                })),
            )
                .into_response();
        }
    }

    (StatusCode::OK, Json(serde_json::json!({ "status": "ok" }))).into_response()
}

/// Prometheus metrics endpoint.
async fn metrics_handler(State(state): State<AppState>) -> Response {
    metrics::set_db_pool_stats(state.store.pool_size(), state.store.pool_idle());
    let body = metrics::encode();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
        .into_response()
}
