//! What reviewers saw is what goes out, and what a rollback or redeployment brings
//! back, whatever happens to concepts and sub-rules in the meantime.
//!
//! Runs the release worker against a real PostgreSQL (`ORDO_TEST_DATABASE_URL`) and
//! NATS with JetStream (`ORDO_TEST_NATS_URL`); without them the tests are skipped. The
//! engines are played by the test, which executes what it receives.

mod common;

use axum::{
    extract::{Path, State},
    Extension, Json,
};
use chrono::Utc;
use common::{policy, ORG, PROJECT, USER};
use futures::StreamExt;
use ordo_core::rule::{RuleExecutor, RuleSet};
use ordo_platform::{
    connect_platform_store,
    error::PlatformError,
    models::*,
    release, ruleset_draft,
    sync::{SyncEvent, SyncMessage},
    AppState,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

const RULESET: &str = "refund";
const SERVERS: [&str; 2] = ["engine-1", "engine-2"];

type Result<T> = std::result::Result<T, PlatformError>;
type Hook = Box<dyn FnOnce(AppState) -> futures::future::BoxFuture<'static, bool> + Send>;

#[derive(Default)]
struct Engines {
    /// The last ruleset each server received.
    running: HashMap<String, Value>,
    /// Runs on the next delivery, before the engine answers; `false` reports a failure.
    on_delivery: Option<Hook>,
}

struct World {
    state: AppState,
    pool: PgPool,
    url: String,
    engines: Arc<Mutex<Engines>>,
}

async fn with_world<F: Future<Output = ()>>(test: impl FnOnce(Arc<World>) -> F) {
    let Ok(nats) = std::env::var("ORDO_TEST_NATS_URL") else {
        eprintln!("skipped: ORDO_TEST_NATS_URL is not set");
        return;
    };
    common::with_database(|url| async move {
        // Below the default prefix, which the stream covers.
        let prefix = format!("ordo.rules.t{}", Uuid::new_v4().simple());
        let one_by_one = RolloutStrategy {
            kind: Some(RolloutStrategyKind::FixedBatch),
            batch_size: Some(1),
            ..Default::default()
        };
        let state = common::project_state(&url, &SERVERS, Some((&nats, &prefix)), one_by_one).await;
        let engines = Arc::new(Mutex::new(Engines::default()));
        let messages = state
            .nats_client
            .as_ref()
            .unwrap()
            .subscribe(format!("{prefix}.>"))
            .await
            .unwrap();
        state.nats_client.as_ref().unwrap().flush().await.unwrap();
        let engine_task = tokio::spawn(run_engines(state.clone(), messages, engines.clone()));
        let world = Arc::new(World {
            pool: PgPool::connect(&url).await.unwrap(),
            state,
            url,
            engines,
        });
        world.set_concept("threshold", "200").await;
        world.set_concept("is_big", "amount > threshold").await;
        world.set_concept("unrelated", "amount * 2").await;
        world.set_sub_rule(50).await;
        world.save_draft("1.0.0").await;

        test(world.clone()).await;
        engine_task.abort();
        world.pool.close().await;
    })
    .await;
}

async fn run_engines(
    state: AppState,
    mut messages: async_nats::Subscriber,
    engines: Arc<Mutex<Engines>>,
) {
    while let Some(message) = messages.next().await {
        let message: SyncMessage = serde_json::from_slice(&message.payload).unwrap();
        let SyncEvent::RulePut {
            name,
            ruleset_json,
            version,
            release_execution_id,
            target_server_ids,
            ..
        } = message.event
        else {
            continue;
        };
        let ruleset: Value = serde_json::from_str(&ruleset_json).unwrap();
        assert_eq!(ruleset["config"]["name"], name);
        assert_eq!(ruleset["config"]["version"], version);
        let targets =
            target_server_ids.unwrap_or_else(|| SERVERS.iter().map(|s| s.to_string()).collect());
        let hook = engines.lock().unwrap().on_delivery.take();
        let works = match hook {
            Some(hook) => hook(state.clone()).await,
            None => true,
        };
        for server in targets {
            if works {
                engines
                    .lock()
                    .unwrap()
                    .running
                    .insert(server.clone(), ruleset.clone());
            }
            let Some(execution) = &release_execution_id else {
                continue;
            };
            let instance = state
                .store
                .find_release_execution_instance_by_target(execution, &server)
                .await
                .unwrap()
                .unwrap();
            let status = if works {
                ReleaseInstanceStatus::Success
            } else {
                ReleaseInstanceStatus::Failed
            };
            state
                .store
                .update_release_execution_instance(&instance.id, status, None, None)
                .await
                .unwrap();
        }
    }
}

/// Over `is_big` it is BIG, otherwise the sub-rule `gate` decides between MID and SMALL.
fn rule(version: &str) -> Value {
    json!({
        "config": { "name": "a name typed into a field", "version": version },
        "startStepId": "check",
        "steps": [
            { "id": "check", "name": "Check", "type": "decision",
              "branches": [{ "id": "b", "condition": "is_big == true", "nextStepId": "big" }],
              "defaultNextStepId": "gate" },
            { "id": "big", "name": "Big", "type": "terminal", "code": "BIG" },
            { "id": "gate", "name": "Gate", "type": "sub_rule", "refName": "gate",
              "bindings": [{ "field": "amount", "expr": { "type": "variable", "path": "$.amount" } }],
              "outputs": [], "returnPolicy": "propagate_terminal", "nextStepId": "" }
        ]
    })
}

fn gate(limit: i64) -> Value {
    json!({
        "config": { "name": "gate", "version": "0.1.0" },
        "startStepId": "g",
        "steps": [
            { "id": "g", "name": "G", "type": "decision",
              "branches": [{ "id": "b", "condition": format!("amount > {limit}"), "nextStepId": "mid" }],
              "defaultNextStepId": "small" },
            { "id": "mid", "name": "Mid", "type": "terminal", "code": "MID" },
            { "id": "small", "name": "Small", "type": "terminal", "code": "SMALL" }
        ]
    })
}

/// What an engine with this ruleset answers: 250 and 60 are on different sides once a
/// test has moved both limits, 1 never is.
fn answers(ruleset: &Value) -> [String; 3] {
    let mut ruleset: RuleSet = serde_json::from_value(ruleset.clone()).unwrap();
    ruleset.compile().unwrap();
    [250, 60, 1].map(|amount| {
        let input = serde_json::from_value(json!({ "amount": amount })).unwrap();
        RuleExecutor::new().execute(&ruleset, input).unwrap().code
    })
}

const SUBMITTED: [&str; 3] = ["BIG", "MID", "SMALL"];
const EDITED: [&str; 3] = ["MID", "SMALL", "SMALL"];

async fn set_concept(state: &AppState, name: &str, expression: &str) {
    let mut concepts = state.store.get_concepts(ORG, PROJECT).await.unwrap();
    concepts.retain(|concept| concept.name != name);
    concepts.push(ConceptDefinition {
        name: name.into(),
        data_type: FactDataType::Number,
        expression: expression.into(),
        dependencies: vec![],
        description: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    });
    state
        .store
        .save_concepts(ORG, PROJECT, &concepts)
        .await
        .unwrap();
}

async fn set_sub_rule(state: &AppState, draft: Value) {
    state
        .store
        .upsert_sub_rule_asset(
            &Uuid::new_v4().to_string(),
            ORG,
            Some(PROJECT),
            SubRuleScope::Project,
            "gate",
            None,
            None,
            &draft,
            &json!([]),
            &json!([]),
            None,
            USER,
        )
        .await
        .unwrap();
}

/// Move the limit of the concept and that of the sub-rule.
async fn edit(state: &AppState) {
    set_concept(state, "threshold", "300").await;
    set_sub_rule(state, gate(100)).await;
}

impl World {
    fn claims(&self) -> Extension<Claims> {
        Extension(Claims {
            sub: USER.into(),
            email: "owner@example.test".into(),
            exp: 0,
            iat: 0,
        })
    }

    async fn set_concept(&self, name: &str, expression: &str) {
        set_concept(&self.state, name, expression).await;
    }

    async fn set_sub_rule(&self, limit: i64) {
        set_sub_rule(&self.state, gate(limit)).await;
    }

    async fn edit(&self) {
        edit(&self.state).await;
    }

    fn on_next_delivery<F: Future<Output = bool> + Send + 'static>(
        &self,
        hook: impl FnOnce(AppState) -> F + Send + 'static,
    ) {
        self.engines.lock().unwrap().on_delivery =
            Some(Box::new(move |state| Box::pin(hook(state))));
    }

    async fn draft(&self) -> ProjectRuleset {
        self.state
            .store
            .get_draft_ruleset(PROJECT, RULESET)
            .await
            .unwrap()
            .unwrap()
    }

    async fn save_draft(&self, version: &str) {
        let expected_seq = self
            .state
            .store
            .get_draft_ruleset(PROJECT, RULESET)
            .await
            .unwrap()
            .map_or(0, |draft| draft.meta.draft_seq);
        let saved = ruleset_draft::save_draft(
            State(self.state.clone()),
            self.claims(),
            Path((ORG.into(), PROJECT.into(), RULESET.into())),
            Json(SaveDraftRequest {
                ruleset: serde_json::from_value(rule(version)).unwrap(),
                expected_seq,
            }),
        )
        .await;
        assert!(saved.is_ok(), "the draft is saved");
    }

    async fn submit_to(&self, env: &str, version: &str) -> Result<ReleaseRequest> {
        release::create_release_request(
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
        .map(|Json(request)| request)
    }

    /// Submit the draft for prod and approve it.
    async fn approved(&self) -> ReleaseRequest {
        let version = self.draft().await.meta.draft_version.unwrap();
        let request = self.submit_to("prod", &version).await.unwrap();
        let _ = release::approve_release_request(
            State(self.state.clone()),
            self.claims(),
            self.path(&request),
            Json(ReviewReleaseRequest { comment: None }),
        )
        .await
        .unwrap();
        self.read(&request).await
    }

    fn path(&self, request: &ReleaseRequest) -> Path<(String, String, String)> {
        Path((ORG.into(), PROJECT.into(), request.id.clone()))
    }

    async fn read(&self, request: &ReleaseRequest) -> ReleaseRequest {
        let Json(request) = release::get_release_request(
            State(self.state.clone()),
            self.claims(),
            self.path(request),
        )
        .await
        .unwrap();
        request
    }

    async fn execute(&self, request: &ReleaseRequest) -> Result<()> {
        release::execute_release_request(
            State(self.state.clone()),
            self.claims(),
            self.path(request),
        )
        .await
        .map(|_| ())
    }

    async fn roll_back(&self, request: &ReleaseRequest) {
        let _ = release::rollback_release_execution(
            State(self.state.clone()),
            self.claims(),
            self.path(request),
        )
        .await
        .unwrap();
        assert_eq!(self.work().await, "rolled_back");
    }

    /// Let the worker finish what was started; returns how the newest request ended.
    async fn work(&self) -> String {
        for _ in 0..300 {
            release::run_release_worker_once(self.state.clone())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let running: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM release_requests WHERE status = 'executing'",
            )
            .fetch_one(&self.pool)
            .await
            .unwrap();
            if running == 0 {
                return sqlx::query_scalar(
                    "SELECT status FROM release_requests ORDER BY updated_at DESC LIMIT 1",
                )
                .fetch_one(&self.pool)
                .await
                .unwrap();
            }
        }
        panic!("the worker did not finish");
    }

    async fn release(&self) -> ReleaseRequest {
        let request = self.approved().await;
        self.execute(&request).await.unwrap();
        assert_eq!(self.work().await, "completed");
        request
    }

    async fn publish(&self, env: &str) -> Result<RulesetDeployment> {
        ruleset_draft::publish_draft(
            State(self.state.clone()),
            self.claims(),
            Path((ORG.into(), PROJECT.into(), RULESET.into())),
            Json(PublishRequest {
                environment_id: env.into(),
                release_note: None,
            }),
        )
        .await
        .map(|Json(deployment)| deployment)
    }

    async fn redeploy(&self, deployment: &RulesetDeployment, env: &str) -> RulesetDeployment {
        let Json(deployment) = ruleset_draft::redeploy(
            State(self.state.clone()),
            self.claims(),
            Path((
                ORG.into(),
                PROJECT.into(),
                RULESET.into(),
                deployment.id.clone(),
            )),
            Json(RedeployRequest {
                environment_id: env.into(),
                release_note: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(self.work().await, "completed");
        deployment
    }

    async fn live(&self) -> RulesetDeployment {
        self.state
            .store
            .find_live_deployment(PROJECT, RULESET, "prod")
            .await
            .unwrap()
            .unwrap()
    }

    /// What the engines run, which has to be the same on all of them.
    fn running(&self) -> Value {
        let engines = self.engines.lock().unwrap();
        let first = engines.running[SERVERS[0]].clone();
        assert_eq!(first, engines.running[SERVERS[1]]);
        first
    }

    fn running_version(&self) -> String {
        self.running()["config"]["version"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Make everything stored so far look like the previous release had stored it.
    async fn age(&self) {
        for sql in [
            "UPDATE release_requests SET request_snapshot = request_snapshot - 'concepts'",
            "UPDATE ruleset_deployments SET concepts = NULL",
        ] {
            sqlx::query(sql).execute(&self.pool).await.unwrap();
        }
    }

    async fn has_history(&self, request: &ReleaseRequest, action: &str) -> bool {
        self.state
            .store
            .list_release_request_history(&request.id)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.action == action)
    }
}

fn names(concepts: &Option<Vec<ReleaseConcept>>) -> Vec<&str> {
    concepts
        .as_ref()
        .unwrap()
        .iter()
        .map(|concept| concept.name.as_str())
        .collect()
}

#[tokio::test]
async fn a_fast_ack_survives_the_workers_late_publish_note() {
    with_world(|w| async move {
        let request = w.approved().await;
        w.execute(&request).await.unwrap();
        let id: String = sqlx::query_scalar("SELECT id FROM release_execution_instances LIMIT 1")
            .fetch_one(&w.pool)
            .await
            .unwrap();
        let store = &w.state.store;
        use ReleaseInstanceStatus::{Failed, RolledBack, Success, Updating};
        for result in [Success, Failed, RolledBack] {
            // The worker has read Updating. The engine answers before the worker
            // writes its post-publish note. Force this order without a timer.
            sqlx::query("UPDATE release_execution_instances SET status = 'updating' WHERE id = $1")
                .bind(&id)
                .execute(&w.pool)
                .await
                .unwrap();
            store
                .update_release_execution_instance(&id, result.clone(), Some("engine"), None)
                .await
                .unwrap();
            let late = store
                .update_release_execution_instance(
                    &id,
                    Updating,
                    Some("waiting"),
                    Some("publish_sent"),
                )
                .await;
            let saved = store
                .get_release_execution_instance(&id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.status, result);
            assert_eq!(saved.message.as_deref(), Some("engine"));
            assert!(late.is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn edits_after_approval_are_not_released() {
    with_world(|w| async move {
        let request = w.approved().await;
        assert_eq!(request.status, ReleaseRequestStatus::Approved);
        assert_eq!(
            names(&request.request_snapshot.concepts),
            ["is_big", "threshold"]
        );
        w.edit().await;
        w.execute(&request).await.unwrap();
        assert_eq!(w.work().await, "completed");
        assert_eq!(answers(&w.running()), SUBMITTED);

        // The deployment is what went out.
        let live = w.live().await;
        assert_eq!(names(&live.concepts), ["is_big", "threshold"]);
        assert_eq!(
            Some(&live.snapshot),
            request.request_snapshot.target_ruleset_snapshot.as_ref()
        );
        assert!(!w.has_history(&request, "content_not_frozen").await);
        let history = w
            .state
            .store
            .get_ruleset_history(ORG, PROJECT, RULESET)
            .await
            .unwrap();
        assert!(history.iter().any(|entry| entry.id == live.id));
    })
    .await;
}

#[tokio::test]
async fn batches_and_retries_send_the_same_content() {
    with_world(|w| async move {
        let request = w.approved().await;
        // The first engine fails, and everything is edited before the second attempt.
        w.on_next_delivery(|state| async move {
            edit(&state).await;
            false
        });
        w.execute(&request).await.unwrap();
        assert_eq!(w.work().await, "failed");

        // Edited once more after the first batch of that attempt.
        w.on_next_delivery(|state| async move {
            set_concept(&state, "threshold", "400").await;
            true
        });
        w.execute(&request).await.unwrap();
        assert_eq!(w.work().await, "completed");
        assert_eq!(answers(&w.running()), SUBMITTED);
    })
    .await;
}

#[tokio::test]
async fn rollback_brings_back_the_old_concepts_and_sub_rules() {
    with_world(|w| async move {
        w.release().await;
        let before = w.running();
        w.edit().await;
        w.save_draft("1.0.1").await;
        let request = w.release().await;
        assert_eq!(answers(&w.running()), EDITED);

        w.roll_back(&request).await;
        assert_eq!(w.running(), before);
        let live = w.live().await;
        assert_eq!(live.version, "1.0.0");
        assert_eq!(names(&live.concepts), ["is_big", "threshold"]);

        // The record of the rollback is as good as any other.
        w.set_concept("threshold", "500").await;
        w.redeploy(&live, "prod").await;
        assert_eq!(w.running(), before);
    })
    .await;
}

#[tokio::test]
async fn direct_publishes_record_what_they_send() {
    with_world(|w| async move {
        let first = w.publish("prod").await.unwrap();
        // The worker comes to it after the edit.
        w.edit().await;
        assert_eq!(w.work().await, "completed");
        let before = w.running();
        assert_eq!(answers(&before), SUBMITTED);
        assert_eq!(names(&w.live().await.concepts), ["is_big", "threshold"]);

        w.save_draft("1.0.1").await;
        let request = w.release().await;
        assert_eq!(answers(&w.running()), EDITED);
        w.roll_back(&request).await;
        assert_eq!(w.running(), before);

        // Also after the sub-rule is gone, and to another environment.
        sqlx::query("DELETE FROM sub_rule_assets")
            .execute(&w.pool)
            .await
            .unwrap();
        for env in ["prod", "staging"] {
            assert_eq!(w.redeploy(&first, env).await.version, "1.0.0");
            assert_eq!(w.running(), before);
        }
    })
    .await;
}

#[tokio::test]
async fn publishing_without_servers_records_what_it_sends() {
    with_world(|w| async move {
        sqlx::query("DELETE FROM project_environment_servers")
            .execute(&w.pool)
            .await
            .unwrap();
        let deployment = w.publish("prod").await.unwrap();
        assert_eq!(names(&deployment.concepts), ["is_big", "threshold"]);
        for _ in 0..50 {
            if w.engines.lock().unwrap().running.len() == SERVERS.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(answers(&w.running()), SUBMITTED);
    })
    .await;
}

#[tokio::test]
async fn other_content_gets_another_version_number() {
    with_world(|w| async move {
        w.release().await;
        // The same content may go out again under its number.
        assert_eq!(w.release().await.version, "1.0.0");

        // 1.0.1 was used elsewhere.
        w.save_draft("1.0.1").await;
        w.publish("staging").await.unwrap();
        w.work().await;
        w.state
            .store
            .mark_ruleset_published(PROJECT, RULESET, "1.0.0")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE project_rulesets SET draft = jsonb_set(draft, '{config,version}', '\"1.0.0\"')",
        )
        .execute(&w.pool)
        .await
        .unwrap();

        // Only a concept changes, so the draft still says 1.0.0.
        w.set_concept("threshold", "300").await;
        let seq = w.draft().await.meta.draft_seq;
        let request = w.release().await;
        assert_eq!(request.version, "1.0.2");
        assert_eq!(request.version_diff.to_version, "1.0.2");
        assert_eq!(
            request.request_snapshot.renumbered_from.as_deref(),
            Some("1.0.0")
        );
        assert_eq!(w.running_version(), "1.0.2");
        assert_eq!(w.live().await.snapshot["config"]["version"], "1.0.2");
        // The draft follows, without getting in the way of an editor that has it open.
        let draft = w.draft().await;
        assert_eq!(draft.meta.draft_version.as_deref(), Some("1.0.2"));
        assert_eq!(draft.meta.draft_seq, seq);

        // Direct publishes and waiting requests count as well.
        w.set_sub_rule(100).await;
        assert_eq!(w.publish("prod").await.unwrap().version, "1.0.3");
        w.work().await;
        w.set_sub_rule(110).await;
        assert_eq!(w.approved().await.version, "1.0.4");
        w.set_sub_rule(120).await;
        assert_eq!(w.approved().await.version, "1.0.5");

        // Another environment hasn't seen this number, so the content keeps it.
        let staging = w.submit_to("staging", "1.0.5").await.unwrap();
        assert_eq!(staging.version, "1.0.5");
        assert_eq!(staging.request_snapshot.renumbered_from, None);
    })
    .await;
}

#[tokio::test]
async fn a_version_that_cannot_be_counted_up_is_refused() {
    with_world(|w| async move {
        w.save_draft("stable").await;
        w.release().await;
        w.edit().await;
        let refused = w.submit_to("prod", "stable").await;
        assert!(matches!(refused, Err(PlatformError::Conflict(_))));
        assert!(matches!(
            w.publish("prod").await,
            Err(PlatformError::Conflict(_))
        ));
        assert_eq!(answers(&w.running()), SUBMITTED);
    })
    .await;
}

#[tokio::test]
async fn a_number_taken_since_submission_stops_the_release() {
    with_world(|w| async move {
        // As two submissions at the same moment could leave it.
        let first = w.approved().await;
        w.edit().await;
        let second = w.approved().await;
        assert_eq!(second.version, "1.0.1");
        sqlx::query("UPDATE release_requests SET version = '1.0.0'")
            .execute(&w.pool)
            .await
            .unwrap();

        w.execute(&first).await.unwrap();
        assert_eq!(w.work().await, "completed");
        assert!(matches!(
            w.execute(&second).await,
            Err(PlatformError::Conflict(_))
        ));
        assert_eq!(w.read(&second).await.status, ReleaseRequestStatus::Approved);
        assert_eq!(answers(&w.running()), SUBMITTED);
    })
    .await;
}

#[tokio::test]
async fn reviewers_see_concept_changes_and_later_edits() {
    with_world(|w| async move {
        w.release().await;
        w.set_concept("threshold", "250").await;
        w.set_concept("unrelated", "amount * 3").await;
        w.save_draft("1.0.1").await;
        let request = w.approved().await;
        assert_eq!(
            request.content_diff.concept_changes,
            Some(vec![ReleaseConceptDiffItem {
                name: "threshold".into(),
                before: Some("200".into()),
                after: Some("250".into()),
            }])
        );
        assert!(request.updates_since_submission.is_empty());

        // Moving a step on the canvas or editing other concepts is none of its business.
        let mut moved = gate(50);
        moved["steps"][0]["position"] = json!({ "x": 10, "y": 20 });
        set_sub_rule(&w.state, moved).await;
        w.set_concept("unrelated", "amount * 4").await;
        assert!(w.read(&request).await.updates_since_submission.is_empty());

        let update = |kind, name: &str| ReleaseContentUpdate {
            kind,
            name: name.into(),
        };
        w.edit().await;
        assert_eq!(
            w.read(&request).await.updates_since_submission,
            [
                update(ReleaseContentKind::Concept, "threshold"),
                update(ReleaseContentKind::SubRule, "gate"),
            ]
        );
        // A concept that now depends on itself doesn't keep the page from opening.
        w.set_concept("threshold", "is_big").await;
        assert_eq!(w.read(&request).await.updates_since_submission.len(), 2);

        w.edit().await;
        w.execute(&request).await.unwrap();
        w.work().await;
        assert!(w.read(&request).await.updates_since_submission.is_empty());
        w.set_concept("threshold", "250").await;
        assert_eq!(answers(&w.running()), ["MID", "MID", "SMALL"]);
    })
    .await;
}

#[tokio::test]
async fn releases_from_before_the_upgrade_still_work() {
    with_world(|w| async move {
        let request = w.approved().await;
        w.age().await;
        assert!(w.read(&request).await.request_snapshot.concepts.is_none());
        w.edit().await;
        w.execute(&request).await.unwrap();
        assert_eq!(w.work().await, "completed");
        // As before: the rule and its sub-rules as submitted, the concepts of today.
        assert_eq!(answers(&w.running()), ["MID", "MID", "SMALL"]);
        assert!(w.has_history(&request, "content_not_frozen").await);
        // What went out is known from here on.
        let live = w.live().await;
        assert_eq!(live.concepts.unwrap()[1].expression, "300");
    })
    .await;
}

#[tokio::test]
async fn deployments_from_before_the_upgrade_can_be_restored() {
    with_world(|w| async move {
        let old = w.publish("prod").await.unwrap();
        w.work().await;
        // Direct publishes used to store the draft without its sub-rules.
        w.age().await;
        sqlx::query("UPDATE ruleset_deployments SET snapshot = snapshot - 'subRules'")
            .execute(&w.pool)
            .await
            .unwrap();
        assert!(w.live().await.concepts.is_none());

        w.save_draft("1.0.1").await;
        let request = w.release().await;
        assert_eq!(request.content_diff.concept_changes, None);
        w.edit().await;
        w.roll_back(&request).await;
        assert_eq!(answers(&w.running()), EDITED);
        assert_eq!(w.running_version(), "1.0.0");
        assert!(w.has_history(&request, "content_not_frozen").await);

        // Nobody can tell whether this is the 1.0.0 of then, so it gets a new number.
        let redeployed = w.redeploy(&old, "prod").await;
        assert_eq!(redeployed.version, "1.0.2");
        assert_eq!(names(&redeployed.concepts), ["is_big", "threshold"]);
        assert_eq!(answers(&w.running()), EDITED);
    })
    .await;
}

#[tokio::test]
async fn the_previous_release_can_use_the_same_database() {
    with_world(|w| async move {
        // Starting again changes nothing, also when the API and the worker do it at once.
        let config = w.state.config.clone();
        let (a, b) = tokio::join!(
            connect_platform_store(&config),
            connect_platform_store(&config)
        );
        a.unwrap();
        b.unwrap();
        // The numbered migrations are what the previous release checks.
        let latest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
            .fetch_one(&w.pool)
            .await
            .unwrap();
        assert_eq!(latest, 22, "{}", w.url);
        // It writes deployments without the new column.
        sqlx::query(
            "INSERT INTO ruleset_deployments
             (id, project_id, environment_id, ruleset_name, version, release_note, snapshot,
              deployed_at, deployed_by, status)
             VALUES ('old', $1, 'prod', $2, '0.9.0', NULL, $3, NOW(), $4, 'success')",
        )
        .bind(PROJECT)
        .bind(RULESET)
        .bind(rule("0.9.0"))
        .bind(USER)
        .execute(&w.pool)
        .await
        .unwrap();
        assert!(w.live().await.concepts.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_rule_keeps_one_name() {
    with_world(|w| async move {
        assert_eq!(w.draft().await.draft["config"]["name"], RULESET);
        // Also for drafts that were saved with another one before.
        sqlx::query(
            "UPDATE project_rulesets SET draft = jsonb_set(draft, '{config,name}', '\"other\"')",
        )
        .execute(&w.pool)
        .await
        .unwrap();
        w.release().await;
        assert_eq!(w.running()["config"]["name"], RULESET);
    })
    .await;
}
