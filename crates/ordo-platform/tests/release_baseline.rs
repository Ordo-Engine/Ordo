//! What a release is compared with and what a rollback restores, against a real
//! PostgreSQL. Set `ORDO_TEST_DATABASE_URL` to a server on which the tests may create
//! databases; without it they are skipped.

use axum::{
    extract::{Path, State},
    Extension, Json,
};
use chrono::{DateTime, Duration, Utc};
use clap::Parser;
use ordo_platform::{
    build_app_state, config::PlatformConfig, connect_platform_store, error::PlatformError,
    models::*, release, store::FinishedDeployment, AppState,
};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};
use std::{future::Future, sync::Arc};
use uuid::Uuid;

const ORG: &str = "org";
const PROJECT: &str = "project";
const RULESET: &str = "refund";
const USER: &str = "owner";

struct World {
    state: AppState,
    pool: PgPool,
}

/// Runs a test in a database of its own.
async fn with_world<F: Future<Output = ()>>(test: impl FnOnce(Arc<World>) -> F) {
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

    let world = Arc::new(World::new(url.as_str()).await);
    test(world.clone()).await;

    world.pool.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&mut admin)
        .await
        .unwrap();
}

fn rule(version: &str, limit: i64) -> serde_json::Value {
    let ruleset: ordo_studio_format::StudioRuleSet = serde_json::from_value(json!({
        "config": { "name": RULESET, "version": version },
        "startStepId": "check",
        "steps": [
            { "id": "check", "name": format!("limit {limit}"), "type": "decision",
              "branches": [], "defaultNextStepId": "done" },
            { "id": "done", "name": "done", "type": "terminal", "code": "OK" }
        ]
    }))
    .unwrap();
    // As releases store it, with every field written out.
    serde_json::to_value(ruleset).unwrap()
}

impl World {
    async fn new(url: &str) -> Self {
        let config = Arc::new(PlatformConfig::parse_from([
            "ordo-platform",
            "--database-url",
            url,
            "--jwt-secret",
            "a-secret-that-is-only-used-by-this-test",
        ]));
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
        store
            .upsert_server(&ServerNode {
                id: "server".into(),
                name: "server".into(),
                url: "http://127.0.0.1:1".into(),
                token: "token".into(),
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
        for env in ["prod", "staging"] {
            store
                .create_environment(
                    env,
                    PROJECT,
                    &CreateEnvironmentRequest {
                        name: env.into(),
                        server_ids: vec!["server".into()],
                        nats_subject_prefix: None,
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
                        rollout_strategy: RolloutStrategy::default(),
                        rollback_policy: RollbackPolicy::default(),
                    },
                )
                .await
                .unwrap();
        }
        Self {
            state: build_app_state(config, store, false).await.unwrap(),
            pool: PgPool::connect(url).await.unwrap(),
        }
    }

    fn claims(&self) -> Extension<Claims> {
        Extension(Claims {
            sub: USER.into(),
            email: "owner@example.test".into(),
            exp: 0,
            iat: 0,
        })
    }

    async fn deployed(&self, env: &str, version: &str, limit: i64, at: DateTime<Utc>) -> String {
        let deployment = deployment(env, version, limit, at);
        self.state
            .store
            .create_deployment(&deployment)
            .await
            .unwrap();
        deployment.id
    }

    /// Submit a request that is already approved.
    async fn approved(&self, env: &str, version: &str, limit: i64) -> ReleaseRequest {
        sqlx::query(
            "INSERT INTO project_rulesets (id, project_id, name, draft, published_version)
             VALUES ('draft', $1, $2, $3, '9.9.9')
             ON CONFLICT (id) DO UPDATE SET draft = EXCLUDED.draft",
        )
        .bind(PROJECT)
        .bind(RULESET)
        .bind(rule(version, limit))
        .execute(&self.pool)
        .await
        .unwrap();
        let Json(request) = release::create_release_request(
            State(self.state.clone()),
            self.claims(),
            Path((ORG.into(), PROJECT.into())),
            Json(CreateReleaseRequest {
                ruleset_name: RULESET.into(),
                version: version.into(),
                environment_id: env.into(),
                policy_id: Some(policy(env)),
                title: version.into(),
                change_summary: version.into(),
                release_note: None,
                rollback_version: None,
                affected_instance_count: None,
            }),
        )
        .await
        .unwrap();
        self.set_status(&request, ReleaseRequestStatus::Approved)
            .await;
        request
    }

    async fn set_status(&self, request: &ReleaseRequest, status: ReleaseRequestStatus) {
        self.state
            .store
            .set_release_request_status(&request.id, status)
            .await
            .unwrap();
    }

    fn path(&self, request: &ReleaseRequest) -> Path<(String, String, String)> {
        Path((ORG.into(), PROJECT.into(), request.id.clone()))
    }

    async fn execute(&self, request: &ReleaseRequest) -> Result<ReleaseExecution, PlatformError> {
        release::execute_release_request(
            State(self.state.clone()),
            self.claims(),
            self.path(request),
        )
        .await
        .map(|Json(execution)| execution)
    }

    async fn roll_back(&self, request: &ReleaseRequest) -> Result<ReleaseExecution, PlatformError> {
        release::rollback_release_execution(
            State(self.state.clone()),
            self.claims(),
            self.path(request),
        )
        .await
        .map(|Json(execution)| execution)
    }

    async fn reload(&self, request: &ReleaseRequest) -> ReleaseRequest {
        self.state
            .store
            .get_release_request_by_id(&request.id)
            .await
            .unwrap()
            .unwrap()
    }

    /// What the worker does when every server has the new version.
    async fn complete(&self, request: &ReleaseRequest, execution: &ReleaseExecution, limit: i64) {
        let done = deployment(&request.environment_id, &request.version, limit, Utc::now());
        self.state
            .store
            .complete_release_execution(
                &execution.id,
                &ReleaseExecutionStatus::RollingOut,
                1,
                FinishedDeployment::New(&done),
            )
            .await
            .unwrap();
        self.set_status(request, ReleaseRequestStatus::Completed)
            .await;
    }

    async fn fail(&self, request: &ReleaseRequest, execution: &ReleaseExecution) {
        self.state
            .store
            .update_release_execution_status(&execution.id, ReleaseExecutionStatus::Failed, None)
            .await
            .unwrap();
        self.set_status(request, ReleaseRequestStatus::Failed).await;
    }

    async fn restored(&self, request: &ReleaseRequest, execution: &ReleaseExecution) -> String {
        self.state
            .store
            .find_rollback_deployment(&self.reload(request).await, execution)
            .await
            .unwrap()
            .expect("something to roll back to")
            .id
    }
}

fn policy(env: &str) -> String {
    format!("{env}-policy")
}

fn deployment(env: &str, version: &str, limit: i64, at: DateTime<Utc>) -> RulesetDeployment {
    RulesetDeployment {
        id: Uuid::new_v4().to_string(),
        project_id: PROJECT.into(),
        environment_id: env.into(),
        environment_name: None,
        ruleset_name: RULESET.into(),
        version: version.into(),
        release_note: None,
        snapshot: rule(version, limit),
        deployed_at: at,
        deployed_by: Some(USER.into()),
        status: DeploymentStatus::Success,
    }
}

fn ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}

#[tokio::test]
async fn first_release_to_an_environment_is_all_new() {
    with_world(|w| async move {
        w.deployed("prod", "1.0.0", 100, ago(9)).await;
        let mut failed = deployment("staging", "1.0.0", 100, ago(5));
        failed.status = DeploymentStatus::Failed;
        w.state.store.create_deployment(&failed).await.unwrap();

        let request = w.approved("staging", "1.0.1", 100).await;
        assert_eq!(request.version_diff.from_version, None);
        assert_eq!(request.version_diff.rollback_version, None);
        assert_eq!(request.rollback_version, None);
        assert_eq!(request.content_diff.baseline_version, None);
        assert_eq!(request.content_diff.step_count_before, 0);
        assert_eq!(request.content_diff.added_steps.len(), 2);

        let execution = w.execute(&request).await.unwrap();
        assert_eq!(execution.instances[0].current_version, "unreleased");
        w.complete(&request, &execution, 100).await;
        assert!(matches!(
            w.roll_back(&request).await,
            Err(PlatformError::BadRequest(_))
        ));
    })
    .await;
}

#[tokio::test]
async fn a_reused_version_number_means_its_latest_content() {
    with_world(|w| async move {
        w.deployed("prod", "1.0.0", 100, ago(9)).await;
        w.deployed("prod", "1.0.1", 200, ago(8)).await;
        let live = w.deployed("prod", "1.0.0", 300, ago(7)).await;

        let request = w.approved("prod", "1.0.2", 300).await;
        assert_eq!(request.version_diff.from_version.as_deref(), Some("1.0.0"));
        assert!(request.content_diff.modified_steps.is_empty());

        let execution = w.execute(&request).await.unwrap();
        assert_eq!(w.restored(&request, &execution).await, live);
    })
    .await;
}

#[tokio::test]
async fn deployments_of_other_environments_do_not_crowd_out_the_baseline() {
    with_world(|w| async move {
        let live = w.deployed("prod", "1.0.0", 100, ago(500)).await;
        for minute in 0..120 {
            w.deployed("staging", "1.0.1", 200, ago(minute)).await;
        }
        let request = w.approved("prod", "1.0.2", 300).await;
        assert_eq!(request.version_diff.from_version.as_deref(), Some("1.0.0"));

        let execution = w.execute(&request).await.unwrap();
        w.complete(&request, &execution, 300).await;
        w.roll_back(&request).await.unwrap();
        assert_eq!(w.restored(&request, &execution).await, live);
    })
    .await;
}

#[tokio::test]
async fn rollback_goes_to_what_was_live_when_the_release_started() {
    with_world(|w| async move {
        w.deployed("prod", "1.0.1", 100, ago(9)).await;
        let request = w.approved("prod", "1.0.5", 500).await;
        assert_eq!(request.rollback_version.as_deref(), Some("1.0.1"));
        let live = w.deployed("prod", "1.0.4", 400, ago(1)).await;

        let execution = w.execute(&request).await.unwrap();
        assert_eq!(execution.instances[0].current_version, "1.0.4");
        let started = w.reload(&request).await;
        assert_eq!(started.status, ReleaseRequestStatus::Executing);
        assert_eq!(started.rollback_version.as_deref(), Some("1.0.4"));
        assert_eq!(started.rollback_version(), Some("1.0.4"));
        // What the approvers saw stays on record.
        assert_eq!(started.version_diff.from_version.as_deref(), Some("1.0.1"));

        w.complete(&request, &execution, 500).await;
        let rollback = w.roll_back(&request).await.unwrap();
        assert_eq!(rollback.instances[0].target_version, "1.0.4");
        assert_eq!(w.restored(&request, &execution).await, live);
    })
    .await;
}

#[tokio::test]
async fn a_release_is_never_rolled_back_to_itself() {
    with_world(|w| async move {
        let live = w.deployed("prod", "1.0.0", 100, ago(9)).await;
        let request = w.approved("prod", "1.0.0", 150).await;
        let execution = w.execute(&request).await.unwrap();
        w.complete(&request, &execution, 150).await;
        assert_eq!(w.restored(&request, &execution).await, live);

        // The same for a release that started before the deployment was noted.
        sqlx::query(
            "UPDATE release_requests SET request_snapshot = request_snapshot - 'rollback_deployment_id'",
        )
        .execute(&w.pool)
        .await
        .unwrap();
        assert_eq!(w.restored(&request, &execution).await, live);
    })
    .await;
}

#[tokio::test]
async fn every_attempt_looks_up_the_live_version_again() {
    with_world(|w| async move {
        let first = w.deployed("prod", "1.0.1", 100, ago(9)).await;
        let request = w.approved("prod", "1.0.5", 500).await;

        let attempt = w.execute(&request).await.unwrap();
        assert_eq!(w.restored(&request, &attempt).await, first);
        w.fail(&request, &attempt).await;

        // A failed attempt changes nothing about what to go back to.
        let attempt = w.execute(&request).await.unwrap();
        assert_eq!(w.restored(&request, &attempt).await, first);
        w.fail(&request, &attempt).await;

        let between = w.deployed("prod", "1.0.4", 400, Utc::now()).await;
        let attempt = w.execute(&request).await.unwrap();
        assert_eq!(w.restored(&request, &attempt).await, between);
    })
    .await;
}

#[tokio::test]
async fn releases_to_one_environment_start_one_at_a_time() {
    with_world(|w| async move {
        w.deployed("prod", "1.0.0", 100, ago(9)).await;
        let mut requests = Vec::new();
        for i in 1..=4 {
            requests.push(w.approved("prod", &format!("1.0.{i}"), 100 + i).await);
        }
        let results =
            futures::future::join_all(requests.iter().map(|request| w.execute(request))).await;
        let winner = results.iter().position(Result::is_ok).expect("one starts");
        for (i, result) in results.iter().enumerate().filter(|(i, _)| *i != winner) {
            assert!(matches!(result, Err(PlatformError::Conflict(_))));
            let waiting = w.reload(&requests[i]).await;
            assert_eq!(waiting.status, ReleaseRequestStatus::Approved);
        }

        // Once the winner is done, the next one replaces the winner.
        w.complete(&requests[winner], results[winner].as_ref().unwrap(), 1)
            .await;
        let next = &requests[(winner + 1) % 4];
        w.execute(next).await.unwrap();
        assert_eq!(
            w.reload(next).await.rollback_version,
            Some(requests[winner].version.clone())
        );
    })
    .await;
}

#[tokio::test]
async fn missing_rollback_deployments_are_added_once() {
    with_world(|w| async move {
        let old = w.deployed("prod", "1.0.0", 100, ago(9)).await;
        let request = w.approved("prod", "1.0.1", 200).await;
        let execution = w.execute(&request).await.unwrap();
        w.complete(&request, &execution, 200).await;
        // A rollback as earlier versions left it: in the history, without a deployment.
        sqlx::query(
            "INSERT INTO release_request_history
             (id, release_request_id, release_execution_id, scope, action, actor_type, detail)
             VALUES ('h', $1, $2, 'rollback', 'rollback_completed', 'system', $3)",
        )
        .bind(&request.id)
        .bind(&execution.id)
        .bind(json!({ "rollback_version": "1.0.0" }))
        .execute(&w.pool)
        .await
        .unwrap();

        let store = &w.state.store;
        assert_eq!(store.backfill_rollback_deployments().await.unwrap(), 1);
        assert_eq!(store.backfill_rollback_deployments().await.unwrap(), 0);
        let live = store
            .find_live_deployment(PROJECT, RULESET, "prod")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(live.id, old);
        assert_eq!(live.version, "1.0.0");
        assert_eq!(live.snapshot, rule("1.0.0", 100));
    })
    .await;
}

#[tokio::test]
async fn a_finished_claim_lets_the_next_one_in() {
    with_world(|w| async move {
        let store = &w.state.store;
        let claim = store.try_lock_release_execution("e").await.unwrap();
        assert!(claim.is_some());
        assert!(store
            .try_lock_release_execution("e")
            .await
            .unwrap()
            .is_none());
        drop(claim);
        // Closing the connection happens in the background. Another session has to get
        // the lock, whichever connection the pool hands out.
        for _ in 0..50 {
            let free: bool = sqlx::query_scalar(
                "SELECT pg_try_advisory_xact_lock(hashtext('ordo-platform:release-execution:e'), 0)",
            )
            .fetch_one(&w.pool)
            .await
            .unwrap();
            if free {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the lock outlived its claim");
    })
    .await;
}
