//! Invitation links: how people without an account get into an organization, also
//! while self-registration is closed.
//!
//! The token of a link travels in request bodies only, so that it stays out of
//! access logs, and is shown once, to whoever made the link.

use crate::{
    auth::{check_new_account, issue_token, new_user},
    error::{ApiResult, PlatformError},
    models::{Claims, Invitation, InvitationProblem, Role, UserInfo},
    org::load_org_and_check_role,
    store::NewInvitation,
    AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Extension, Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Duration, Utc};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const VALID_DAYS: i64 = 7;

// ── Request / Response types ─────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct CreateInvitationRequest {
    pub email: String,
    pub role: Role,
}

#[derive(Deserialize)]
pub struct TokenRequest {
    pub token: String,
}

#[derive(Deserialize)]
pub struct RegisterInvitedRequest {
    pub token: String,
    pub password: String,
    pub display_name: String,
}

#[derive(Serialize)]
pub struct InvitationResponse {
    pub id: String,
    pub email: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// False once it expired, or once its inviter may no longer give this role.
    pub usable: bool,
}

#[derive(Serialize)]
pub struct InvitationLinkResponse {
    pub invitation: InvitationResponse,
    /// Goes behind the `#` of the link. Can't be read again.
    pub token: String,
}

/// What somebody holding the link gets to see.
#[derive(Serialize)]
pub struct InvitationPreview {
    pub org_name: String,
    pub email: String,
    pub has_account: bool,
}

#[derive(Serialize)]
pub struct JoinedResponse {
    pub org_id: String,
}

#[derive(Serialize)]
pub struct RegisteredResponse {
    pub org_id: String,
    pub token: String,
    pub user: UserInfo,
}

impl From<&Invitation> for InvitationResponse {
    fn from(i: &Invitation) -> Self {
        Self {
            id: i.id.clone(),
            email: i.email.clone(),
            role: i.role,
            created_at: i.created_at,
            expires_at: i.expires_at,
            usable: i.problem().is_none(),
        }
    }
}

impl From<InvitationProblem> for PlatformError {
    fn from(problem: InvitationProblem) -> Self {
        match problem {
            InvitationProblem::Unknown => Self::not_found("Invitation link is not valid"),
            InvitationProblem::Used => Self::conflict("Invitation has already been used"),
            InvitationProblem::Revoked => Self::conflict("Invitation was withdrawn"),
            InvitationProblem::Expired => Self::conflict("Invitation has expired"),
            InvitationProblem::OtherEmail => {
                Self::forbidden("Invitation was sent to another email address")
            }
            InvitationProblem::HasAccount => Self::conflict("Email already registered"),
        }
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn normalize_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid = email
        .split_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !host.contains('@'))
        && !email.contains(char::is_whitespace);
    valid
        .then_some(email)
        .ok_or_else(|| PlatformError::bad_request("Invalid email address"))
}

async fn find_usable(state: &AppState, token: &str) -> ApiResult<Invitation> {
    let invitation = state
        .store
        .find_invitation(&hash(token))
        .await?
        .ok_or(InvitationProblem::Unknown)?;
    match invitation.problem() {
        Some(problem) => Err(problem.into()),
        None => Ok(invitation),
    }
}

// ── Handlers for administrators ──────────────────────────────────────────────

/// GET /api/v1/orgs/:id/invitations — not accepted yet (admin+)
pub async fn list_invitations(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(org_id): Path<String>,
) -> ApiResult<Json<Vec<InvitationResponse>>> {
    load_org_and_check_role(&state, &org_id, &claims.sub, Role::Admin).await?;
    let invitations = state.store.list_open_invitations(&org_id).await?;
    Ok(Json(invitations.iter().map(Into::into).collect()))
}

/// POST /api/v1/orgs/:id/invitations — make a link for an email address (admin+)
///
/// Says nothing about whether the address has an account.
pub async fn create_invitation(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(org_id): Path<String>,
    Json(req): Json<CreateInvitationRequest>,
) -> ApiResult<Json<InvitationLinkResponse>> {
    let org = load_org_and_check_role(&state, &org_id, &claims.sub, Role::Admin).await?;
    crate::member::check_assignable(&org, &claims.sub, req.role)?;
    let email = normalize_email(&req.email)?;
    if org.members.iter().any(|m| m.email.to_lowercase() == email) {
        return Err(PlatformError::conflict("User is already a member"));
    }

    let token = new_token();
    let invitation = state
        .store
        .create_invitation(&NewInvitation {
            org_id: &org_id,
            email: &email,
            role: req.role,
            token_hash: &hash(&token),
            created_by: &claims.sub,
            expires_at: Utc::now() + Duration::days(VALID_DAYS),
        })
        .await?
        .ok_or_else(|| PlatformError::conflict("Email already has a pending invitation"))?;
    Ok(Json(InvitationLinkResponse {
        invitation: (&invitation).into(),
        token,
    }))
}

/// POST /api/v1/orgs/:id/invitations/:iid/renew — replace the link (admin+)
pub async fn renew_invitation(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path((org_id, id)): Path<(String, String)>,
) -> ApiResult<Json<InvitationLinkResponse>> {
    let org = load_org_and_check_role(&state, &org_id, &claims.sub, Role::Admin).await?;
    let gone = || PlatformError::not_found("Invitation is no longer pending");
    let old = state
        .store
        .list_open_invitations(&org_id)
        .await?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(gone)?;
    crate::member::check_assignable(&org, &claims.sub, old.role)?;

    let token = new_token();
    let invitation = state
        .store
        .replace_invitation(
            &old.id,
            &NewInvitation {
                org_id: &org_id,
                email: &old.email,
                role: old.role,
                token_hash: &hash(&token),
                created_by: &claims.sub,
                expires_at: Utc::now() + Duration::days(VALID_DAYS),
            },
        )
        .await?
        .ok_or_else(gone)?;
    Ok(Json(InvitationLinkResponse {
        invitation: (&invitation).into(),
        token,
    }))
}

/// DELETE /api/v1/orgs/:id/invitations/:iid — withdraw the link (admin+)
pub async fn revoke_invitation(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path((org_id, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    load_org_and_check_role(&state, &org_id, &claims.sub, Role::Admin).await?;
    if !state.store.revoke_invitation(&org_id, &id).await? {
        return Err(PlatformError::not_found("Invitation is no longer pending"));
    }
    Ok(StatusCode::NO_CONTENT)
}

// ── Handlers for whoever holds the link ──────────────────────────────────────

/// POST /api/v1/invitations/preview — public
pub async fn preview_invitation(
    State(state): State<AppState>,
    Json(req): Json<TokenRequest>,
) -> ApiResult<Json<InvitationPreview>> {
    let invitation = find_usable(&state, &req.token).await?;
    let account = state.store.find_user_by_email(&invitation.email).await?;
    Ok(Json(InvitationPreview {
        org_name: invitation.org_name,
        email: invitation.email,
        has_account: account.is_some(),
    }))
}

/// POST /api/v1/invitations/register — public; creates the account and joins
pub async fn register_invited(
    State(state): State<AppState>,
    Json(req): Json<RegisterInvitedRequest>,
) -> ApiResult<Json<RegisteredResponse>> {
    // Hashing a password is slow. Only a working link gets that far.
    let invitation = find_usable(&state, &req.token).await?;
    check_new_account(&req.password, &req.display_name)?;
    let user = new_user(&invitation.email, &req.password, &req.display_name)?;
    let org_id = state
        .store
        .accept_invitation(&hash(&req.token), &user, true)
        .await??;
    let token = issue_token(
        &user,
        &state.config.jwt_secret,
        state.config.jwt_expiry_hours,
    )?;
    Ok(Json(RegisteredResponse {
        org_id,
        token,
        user: UserInfo::from(&user),
    }))
}

/// POST /api/v1/invitations/accept — join with the account that is signed in
pub async fn accept_invitation(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<TokenRequest>,
) -> ApiResult<Json<JoinedResponse>> {
    let user = state
        .store
        .get_user(&claims.sub)
        .await?
        .ok_or_else(|| PlatformError::not_found("User not found"))?;
    let org_id = state
        .store
        .accept_invitation(&hash(&req.token), &user, false)
        .await??;
    Ok(Json(JoinedResponse { org_id }))
}
