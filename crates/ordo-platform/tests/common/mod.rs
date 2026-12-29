// Every test file uses its own part of this.
#![allow(dead_code)]

use chrono::Utc;
use clap::Parser;
use ordo_platform::{
    build_app_state, config::PlatformConfig, connect_platform_store, models::*, AppState,
};
use serde_json::json;
use sqlx::{Connection, PgConnection};
use std::{future::Future, sync::Arc};
use uuid::Uuid;

/// Runs a test on a database of its own, on the server that `ORDO_TEST_DATABASE_URL`
/// names. Without it the test is skipped.
pub async fn with_database<F: Future<Output = ()>>(test: impl FnOnce(String) -> F) {
    let Ok(server) = std::env::var("ORDO_TEST_DATABASE_URL") else {
        eprintln!("skipped: ORDO_TEST_DATABASE_URL is not set");
        return;
    };
    let name = format!("ordo_test_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&server).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(&server).unwrap();
    url.set_path(&name);

    test(url.to_string()).await;

    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&mut admin)
        .await
        .unwrap();
}

pub const ORG: &str = "org";
pub const PROJECT: &str = "project";
pub const USER: &str = "owner";

pub fn policy(env: &str) -> String {
    format!("{env}-policy")
}

/// A project whose owner may do everything, with the environments `prod` and `staging`
/// on the same servers. `nats` is a server URL and the subject prefix of both.
pub async fn project_state(
    url: &str,
    servers: &[&str],
    nats: Option<(&str, &str)>,
    strategy: RolloutStrategy,
) -> AppState {
    let mut args = vec![
        "ordo-platform",
        "--database-url",
        url,
        "--jwt-secret",
        "a-secret-that-is-only-used-by-this-test",
    ];
    if let Some((server, _)) = nats {
        args.extend(["--nats-url", server]);
    }
    let config = Arc::new(PlatformConfig::parse_from(args));
    let store = connect_platform_store(&config).await.unwrap();
    let now = Utc::now();
    store
        .save_user(&User {
            id: USER.into(),
            email: "owner@example.test".into(),
            password_hash: String::new(),
            display_name: "Owner".into(),
            created_at: now,
            last_login: None,
        })
        .await
        .unwrap();
    store
        .save_org(&Organization {
            id: ORG.into(),
            name: ORG.into(),
            description: None,
            created_at: now,
            created_by: USER.into(),
            members: vec![Member {
                user_id: USER.into(),
                email: "owner@example.test".into(),
                display_name: "Owner".into(),
                role: Role::Owner,
                invited_at: now,
                invited_by: USER.into(),
            }],
            parent_org_id: None,
            depth: 0,
        })
        .await
        .unwrap();
    store.seed_system_roles(ORG).await.unwrap();
    store
        .sync_member_system_role(ORG, USER, &Role::Owner, USER)
        .await
        .unwrap();
    store
        .save_project(&Project {
            id: PROJECT.into(),
            name: PROJECT.into(),
            description: None,
            org_id: ORG.into(),
            created_at: now,
            created_by: USER.into(),
            server_id: None,
        })
        .await
        .unwrap();
    for server in servers {
        store
            .upsert_server(&ServerNode {
                id: server.to_string(),
                name: server.to_string(),
                url: "http://127.0.0.1:1".into(),
                token: format!("token-{server}"),
                org_id: Some(ORG.into()),
                labels: json!({}),
                version: None,
                status: ServerStatus::Online,
                last_seen: None,
                registered_at: now,
                capabilities: json!({}),
            })
            .await
            .unwrap();
    }
    for env in ["prod", "staging"] {
        store
            .create_environment(
                env,
                PROJECT,
                &CreateEnvironmentRequest {
                    name: env.into(),
                    server_ids: servers.iter().map(|id| id.to_string()).collect(),
                    nats_subject_prefix: nats.map(|(_, prefix)| prefix.to_string()),
                },
                false,
            )
            .await
            .unwrap();
        store
            .create_release_policy(
                &policy(env),
                ORG,
                Some(PROJECT),
                &CreateReleasePolicyRequest {
                    name: env.into(),
                    scope: ReleasePolicyScope::Project,
                    target_type: ReleasePolicyTargetType::Environment,
                    target_id: env.into(),
                    description: None,
                    min_approvals: 1,
                    allow_self_approval: true,
                    approver_ids: vec![USER.into()],
                    rollout_strategy: strategy.clone(),
                    rollback_policy: RollbackPolicy::default(),
                },
            )
            .await
            .unwrap();
    }
    build_app_state(config, store, false).await.unwrap()
}
