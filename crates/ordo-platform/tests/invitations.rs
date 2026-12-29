//! Invitation links, against a real PostgreSQL. See `common` for how to run them.

mod common;

use axum::{
    body::to_bytes,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Extension, Json,
};
use chrono::Utc;
use clap::Parser;
use ordo_platform::{
    auth::{self, LoginRequest, RegisterRequest},
    build_app_state,
    config::PlatformConfig,
    connect_platform_store,
    error::PlatformError,
    invitation::*,
    member::{self, InviteMemberRequest, UpdateRoleRequest},
    models::*,
    AppState,
};
use sqlx::PgPool;
use std::{future::Future, sync::Arc};

const ORG: &str = "org";
const NEW: &str = "new@example.test";

struct World {
    state: AppState,
    pool: PgPool,
}

async fn with_world<F: Future<Output = ()>>(test: impl FnOnce(Arc<World>) -> F) {
    common::with_database(|url| async move {
        let world = Arc::new(World::new(&url).await);
        test(world.clone()).await;
        world.pool.close().await;
    })
    .await;
}

fn claims(id: &str) -> Extension<Claims> {
    Extension(Claims {
        sub: id.into(),
        email: format!("{id}@example.test"),
        exp: 0,
        iat: 0,
    })
}

async fn code(error: PlatformError) -> (StatusCode, String) {
    let response = error.into_response();
    let status = response.status();
    let body = to_bytes(response.into_body(), 10_000).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    (status, body["code"].as_str().unwrap().to_string())
}

macro_rules! refused {
    ($result:expr, $status:ident, $code:expr) => {
        assert_eq!(
            code($result.err().expect("should be refused")).await,
            (StatusCode::$status, $code.to_string())
        )
    };
}

impl World {
    /// An organization with one member per role, on a platform closed for registration.
    async fn new(url: &str) -> Self {
        let config = Arc::new(PlatformConfig::parse_from([
            "ordo-platform",
            "--database-url",
            url,
            "--jwt-secret",
            "a-secret-that-is-only-used-by-this-test",
        ]));
        assert!(!config.allow_registration);
        let store = connect_platform_store(&config).await.unwrap();
        let world = Self {
            state: build_app_state(config, store, false).await.unwrap(),
            pool: PgPool::connect(url).await.unwrap(),
        };
        for id in ["owner", "admin", "editor", "viewer", "outsider"] {
            world.add_user(id).await;
        }
        world.add_org(ORG, None).await;
        world
    }

    async fn add_user(&self, id: &str) {
        self.state
            .store
            .save_user(&User {
                id: id.into(),
                email: format!("{id}@example.test"),
                password_hash: String::new(),
                display_name: id.into(),
                created_at: Utc::now(),
                last_login: None,
            })
            .await
            .unwrap();
    }

    async fn add_org(&self, id: &str, parent: Option<&str>) {
        let member = |id: &str, role| Member {
            user_id: id.into(),
            email: format!("{id}@example.test"),
            display_name: id.into(),
            role,
            invited_at: Utc::now(),
            invited_by: "owner".into(),
        };
        let store = &self.state.store;
        store
            .save_org(&Organization {
                id: id.into(),
                name: format!("{id} name"),
                description: None,
                created_at: Utc::now(),
                created_by: "owner".into(),
                members: vec![
                    member("owner", Role::Owner),
                    member("admin", Role::Admin),
                    member("editor", Role::Editor),
                    member("viewer", Role::Viewer),
                ],
                parent_org_id: parent.map(Into::into),
                depth: parent.is_some() as i32,
            })
            .await
            .unwrap();
        store.seed_system_roles(id).await.unwrap();
    }

    fn state(&self) -> State<AppState> {
        State(self.state.clone())
    }

    async fn try_invite(
        &self,
        by: &str,
        email: &str,
        role: Role,
    ) -> Result<InvitationLinkResponse, PlatformError> {
        let req = CreateInvitationRequest {
            email: email.into(),
            role,
        };
        create_invitation(self.state(), claims(by), Path(ORG.into()), Json(req))
            .await
            .map(|json| json.0)
    }

    async fn invite(&self, email: &str, role: Role) -> InvitationLinkResponse {
        self.try_invite("admin", email, role).await.unwrap()
    }

    async fn renew(&self, by: &str, id: &str) -> Result<InvitationLinkResponse, PlatformError> {
        renew_invitation(self.state(), claims(by), Path((ORG.into(), id.into())))
            .await
            .map(|json| json.0)
    }

    async fn revoke(&self, by: &str, id: &str) -> Result<StatusCode, PlatformError> {
        revoke_invitation(self.state(), claims(by), Path((ORG.into(), id.into()))).await
    }

    async fn pending(&self) -> Vec<InvitationResponse> {
        list_invitations(self.state(), claims("admin"), Path(ORG.into()))
            .await
            .unwrap()
            .0
    }

    async fn preview(&self, token: &str) -> Result<InvitationPreview, PlatformError> {
        let req = TokenRequest {
            token: token.into(),
        };
        preview_invitation(self.state(), Json(req))
            .await
            .map(|j| j.0)
    }

    async fn register(&self, token: &str) -> Result<RegisteredResponse, PlatformError> {
        let req = RegisterInvitedRequest {
            token: token.into(),
            password: "password".into(),
            display_name: " New ".into(),
        };
        register_invited(self.state(), Json(req)).await.map(|j| j.0)
    }

    async fn accept(&self, user: &str, token: &str) -> Result<JoinedResponse, PlatformError> {
        let req = TokenRequest {
            token: token.into(),
        };
        accept_invitation(self.state(), claims(user), Json(req))
            .await
            .map(|j| j.0)
    }

    async fn role(&self, org: &str, user: &str) -> Option<Role> {
        let org = self.state.store.get_org(org).await.unwrap().unwrap();
        org.members
            .iter()
            .find(|m| m.user_id == user)
            .map(|m| m.role)
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }

    async fn expire_all(&self) {
        sqlx::query("UPDATE member_invitations SET expires_at = NOW() - INTERVAL '1 second'")
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_new_person_gets_in_while_registration_is_closed() {
    with_world(|w| async move {
        let register = |email: &str| {
            let req = RegisterRequest {
                email: email.into(),
                password: "password".into(),
                display_name: "New".into(),
            };
            auth::register(w.state(), Json(req))
        };
        refused!(register(NEW).await, FORBIDDEN, "auth.registration_disabled");

        let link = w.invite(" New@Example.test ", Role::Editor).await;
        assert_eq!(link.invitation.email, NEW);
        let days = (link.invitation.expires_at - Utc::now()).num_minutes() as f64 / 1440.0;
        assert!((6.9..=7.0).contains(&days));

        let preview = w.preview(&link.token).await.unwrap();
        assert_eq!(preview.org_name, "org name");
        assert_eq!(preview.email, NEW);
        assert!(!preview.has_account);

        let joined = w.register(&link.token).await.unwrap();
        assert_eq!(joined.org_id, ORG);
        assert_eq!(joined.user.display_name, "New");
        let secret = &w.state.config.jwt_secret;
        assert_eq!(
            auth::verify_token(&joined.token, secret).unwrap().sub,
            joined.user.id
        );
        assert_eq!(w.role(ORG, &joined.user.id).await, Some(Role::Editor));
        let can = w
            .state
            .store
            .get_user_permissions(ORG, &joined.user.id)
            .await;
        assert!(can.unwrap().contains("ruleset:edit"));
        assert!(w.pending().await.is_empty());

        let login = LoginRequest {
            email: NEW.into(),
            password: "password".into(),
        };
        let _ = auth::login(w.state(), Json(login)).await.unwrap();

        // The invitation let one person in, nobody else.
        refused!(
            register("x@example.test").await,
            FORBIDDEN,
            "auth.registration_disabled"
        );
    })
    .await;
}

#[tokio::test]
async fn only_administrators_invite_and_up_to_their_own_role() {
    with_world(|w| async move {
        let id = w.invite(NEW, Role::Viewer).await.invitation.id;
        for (who, expected) in [
            ("editor", "auth.role_insufficient"),
            ("viewer", "auth.role_insufficient"),
            ("outsider", "auth.org_membership_required"),
        ] {
            // The same answer whether the address has an account, an invitation or nothing.
            for email in ["outsider@example.test", NEW, "nobody@example.test"] {
                refused!(
                    w.try_invite(who, email, Role::Viewer).await,
                    FORBIDDEN,
                    expected
                );
            }
            let list = list_invitations(w.state(), claims(who), Path(ORG.into())).await;
            refused!(list, FORBIDDEN, expected);
            refused!(w.renew(who, &id).await, FORBIDDEN, expected);
            refused!(w.revoke(who, &id).await, FORBIDDEN, expected);
        }

        let to_owner = w.try_invite("admin", "b@example.test", Role::Owner).await;
        refused!(to_owner, FORBIDDEN, "common.forbidden");
        let owner = w
            .try_invite("owner", "b@example.test", Role::Owner)
            .await
            .unwrap();
        refused!(
            w.renew("admin", &owner.invitation.id).await,
            FORBIDDEN,
            "common.forbidden"
        );
        assert_eq!(w.pending().await.len(), 2);

        // An administrator can't reach into another organization by naming its invitation.
        w.add_org("other", None).await;
        let path = Path(("other".to_string(), id));
        let elsewhere = revoke_invitation(w.state(), claims("owner"), path).await;
        refused!(elsewhere, NOT_FOUND, "invitation.not_pending");
    })
    .await;
}

#[tokio::test]
async fn a_link_gives_only_what_its_inviter_still_could() {
    with_world(|w| async move {
        let editor = w.invite(NEW, Role::Editor).await;
        let admin = w.invite("b@example.test", Role::Admin).await;
        let path = Path((ORG.to_string(), "admin".to_string()));
        let role = Json(UpdateRoleRequest { role: Role::Editor });
        let _ = member::update_member_role(w.state(), claims("owner"), path, role)
            .await
            .unwrap();
        for link in [&editor, &admin] {
            refused!(
                w.register(&link.token).await,
                CONFLICT,
                "invitation.revoked"
            );
        }

        // Somebody else can stand in for them.
        let renewed = w.renew("owner", &editor.invitation.id).await.unwrap();
        w.register(&renewed.token).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn links_stop_working() {
    with_world(|w| async move {
        for token in ["", "nonsense", &"A".repeat(43)] {
            refused!(w.preview(token).await, NOT_FOUND, "invitation.unknown");
            refused!(w.register(token).await, NOT_FOUND, "invitation.unknown");
            refused!(
                w.accept("outsider", token).await,
                NOT_FOUND,
                "invitation.unknown"
            );
        }

        let used = w.invite("used@example.test", Role::Viewer).await;
        w.register(&used.token).await.unwrap();
        let revoked = w.invite("revoked@example.test", Role::Viewer).await;
        w.revoke("admin", &revoked.invitation.id).await.unwrap();
        let again = w.revoke("admin", &revoked.invitation.id).await;
        refused!(again, NOT_FOUND, "invitation.not_pending");
        let expired = w.invite("expired@example.test", Role::Viewer).await;
        w.expire_all().await;

        let users = w.count("SELECT COUNT(*) FROM users").await;
        for (link, expected) in [
            (&used, "invitation.used"),
            (&revoked, "invitation.revoked"),
            (&expired, "invitation.expired"),
        ] {
            refused!(w.preview(&link.token).await, CONFLICT, expected);
            refused!(w.register(&link.token).await, CONFLICT, expected);
            refused!(w.accept("outsider", &link.token).await, CONFLICT, expected);
        }
        assert_eq!(w.count("SELECT COUNT(*) FROM users").await, users);

        // An expired one stays listed, and makes way for a new one.
        assert!(!w.pending().await[0].usable);
        let fresh = w.invite("expired@example.test", Role::Editor).await;
        assert_eq!(w.pending().await.len(), 1);
        w.register(&fresh.token).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_new_link_replaces_the_old_one() {
    with_world(|w| async move {
        let old = w.invite(NEW, Role::Editor).await;
        let twice = w.try_invite("owner", NEW, Role::Viewer).await;
        refused!(twice, CONFLICT, "invitation.already_pending");

        let new = w.renew("admin", &old.invitation.id).await.unwrap();
        assert_ne!(old.token, new.token);
        assert_eq!(new.invitation.role, Role::Editor);
        refused!(w.preview(&old.token).await, CONFLICT, "invitation.revoked");
        let gone = w.renew("admin", &old.invitation.id).await;
        refused!(gone, NOT_FOUND, "invitation.not_pending");
        assert_eq!(w.pending().await.len(), 1);
        w.register(&new.token).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn one_of_many_at_the_same_time_gets_in() {
    with_world(|w| async move {
        let link = w.invite(NEW, Role::Viewer).await;
        let token = &link.token;
        let results = tokio::join!(
            w.register(token),
            w.register(token),
            w.register(token),
            w.register(token)
        );
        let results = [results.0, results.1, results.2, results.3];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        for error in results.into_iter().filter_map(Result::err) {
            assert_eq!(code(error).await.1, "invitation.used");
        }
        let accounts = "SELECT COUNT(*) FROM users WHERE email = 'new@example.test'";
        assert_eq!(w.count(accounts).await, 1);

        // Inviting the same address twice at once makes one link.
        let email = "b@example.test";
        let (a, b) = tokio::join!(
            w.try_invite("admin", email, Role::Viewer),
            w.try_invite("owner", email, Role::Viewer)
        );
        assert!(a.is_ok() != b.is_ok());
        assert_eq!(w.pending().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn accepting_or_withdrawing_wins_but_not_both() {
    with_world(|w| async move {
        for i in 0..8 {
            let link = w.invite(&format!("p{i}@example.test"), Role::Viewer).await;
            let (joined, revoked) = tokio::join!(
                w.register(&link.token),
                w.revoke("admin", &link.invitation.id)
            );
            assert!(joined.is_ok() != revoked.is_ok());
        }
    })
    .await;
}

#[tokio::test]
async fn people_with_an_account_join_with_it() {
    with_world(|w| async move {
        let link = w.invite("Outsider@example.test", Role::Editor).await;
        assert!(w.preview(&link.token).await.unwrap().has_account);
        let second_account = w.register(&link.token).await;
        refused!(second_account, CONFLICT, "auth.email_already_registered");
        for other in ["viewer", "owner"] {
            refused!(
                w.accept(other, &link.token).await,
                FORBIDDEN,
                "invitation.other_email"
            );
        }
        // None of that used it up.
        assert_eq!(w.accept("outsider", &link.token).await.unwrap().org_id, ORG);
        assert_eq!(w.role(ORG, "outsider").await, Some(Role::Editor));
        refused!(
            w.accept("outsider", &link.token).await,
            CONFLICT,
            "invitation.used"
        );
        let again = w
            .try_invite("admin", "outsider@example.test", Role::Viewer)
            .await;
        refused!(again, CONFLICT, "member.already_exists");
    })
    .await;
}

#[tokio::test]
async fn adding_somebody_directly_still_works_and_settles_their_link() {
    with_world(|w| async move {
        let add = |email: &str| {
            let req = InviteMemberRequest {
                email: email.into(),
                role: Role::Viewer,
            };
            member::invite_member(w.state(), claims("admin"), Path(ORG.into()), Json(req))
        };
        // Studio makes a link when it gets this answer.
        refused!(add(NEW).await, NOT_FOUND, "member.user_email_not_found");

        let link = w.invite("outsider@example.test", Role::Admin).await;
        let _ = add("outsider@example.test").await.unwrap();
        assert!(w.pending().await.is_empty());
        refused!(
            w.accept("outsider", &link.token).await,
            CONFLICT,
            "invitation.used"
        );
        assert_eq!(w.role(ORG, "outsider").await, Some(Role::Viewer));

        // Both at once: they get in, one way or the other.
        for i in 0..8 {
            let id = format!("p{i}");
            w.add_user(&id).await;
            let email = format!("{id}@example.test");
            let link = w.invite(&email, Role::Viewer).await;
            let (added, accepted) = tokio::join!(add(&email), w.accept(&id, &link.token));
            assert!(added.is_ok() || accepted.is_ok());
            for error in [added.err(), accepted.err()].into_iter().flatten() {
                assert_eq!(code(error).await.0, StatusCode::CONFLICT);
            }
            assert!(w.role(ORG, &id).await.is_some());
        }
    })
    .await;
}

#[tokio::test]
async fn a_link_to_a_sub_organization_leads_only_there() {
    with_world(|w| async move {
        w.add_org("sub", Some(ORG)).await;
        let req = CreateInvitationRequest {
            email: NEW.into(),
            role: Role::Editor,
        };
        let link = create_invitation(w.state(), claims("admin"), Path("sub".into()), Json(req))
            .await
            .unwrap()
            .0;
        let joined = w.register(&link.token).await.unwrap();
        assert_eq!(joined.org_id, "sub");
        assert_eq!(w.role("sub", &joined.user.id).await, Some(Role::Editor));
        assert_eq!(w.role(ORG, &joined.user.id).await, None);
    })
    .await;
}

#[tokio::test]
async fn the_token_is_long_and_never_stored() {
    with_world(|w| async move {
        let link = w.invite(NEW, Role::Viewer).await;
        assert_eq!(link.token.len(), 43); // 32 bytes
        let row: String =
            sqlx::query_scalar("SELECT row_to_json(i)::text FROM member_invitations i")
                .fetch_one(&w.pool)
                .await
                .unwrap();
        assert!(!row.contains(&link.token));
    })
    .await;
}

/// The API and the worker do, on a database of the release before.
#[tokio::test]
async fn two_processes_can_start_at_once() {
    with_world(|w| async move {
        sqlx::query("DROP TABLE member_invitations")
            .execute(&w.pool)
            .await
            .unwrap();
        let config = &w.state.config;
        let (a, b) = tokio::join!(
            connect_platform_store(config),
            connect_platform_store(config)
        );
        a.and(b).unwrap();
        w.invite(NEW, Role::Viewer).await;
    })
    .await;
}
