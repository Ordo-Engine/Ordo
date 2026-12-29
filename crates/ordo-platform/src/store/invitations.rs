use super::*;
use sqlx::PgConnection;

const SELECT: &str = "SELECT i.*, o.name AS org_name, m.role AS inviter_role
     FROM member_invitations i
     JOIN organizations o ON o.id = i.org_id
     LEFT JOIN members m ON m.org_id = i.org_id AND m.user_id = i.created_by";
const OPEN: &str = "i.accepted_at IS NULL AND i.revoked_at IS NULL";

/// An invitation about to be stored.
pub struct NewInvitation<'a> {
    pub org_id: &'a str,
    pub email: &'a str,
    pub role: Role,
    pub token_hash: &'a str,
    pub created_by: &'a str,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

impl PlatformStore {
    pub(crate) async fn create_invitations_table(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        // The API and the worker start at the same time.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('member_invitations'))")
            .execute(&mut *tx)
            .await?;
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('member_invitations') IS NOT NULL")
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            sqlx::raw_sql(include_str!("../../schema/member_invitations.sql"))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Neither accepted nor revoked. Includes those that no longer work.
    pub async fn list_open_invitations(&self, org_id: &str) -> Result<Vec<Invitation>> {
        let rows = sqlx::query(&format!(
            "{SELECT} WHERE i.org_id = $1 AND {OPEN} ORDER BY i.created_at"
        ))
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_invitation).collect()
    }

    pub async fn find_invitation(&self, token_hash: &str) -> Result<Option<Invitation>> {
        let row = sqlx::query(&format!("{SELECT} WHERE i.token_hash = $1"))
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_invitation).transpose()
    }

    /// `None` when the email already has a working invitation. One that no longer
    /// works makes way.
    pub async fn create_invitation(&self, new: &NewInvitation<'_>) -> Result<Option<Invitation>> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!(
            "{SELECT} WHERE i.org_id = $1 AND i.email = $2 AND {OPEN} FOR UPDATE OF i"
        ))
        .bind(new.org_id)
        .bind(new.email)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(existing) = row.as_ref().map(row_to_invitation).transpose()? {
            if existing.problem().is_none() {
                return Ok(None);
            }
            revoke(&mut tx, new.org_id, &existing.id).await?;
        }
        if !insert(&mut tx, new).await? {
            return Ok(None);
        }
        tx.commit().await?;
        self.find_invitation(new.token_hash).await
    }

    /// Replaces an open invitation, whose link stops working. `None` when it isn't
    /// open any more.
    pub async fn replace_invitation(
        &self,
        id: &str,
        new: &NewInvitation<'_>,
    ) -> Result<Option<Invitation>> {
        let mut tx = self.pool.begin().await?;
        if !revoke(&mut tx, new.org_id, id).await? || !insert(&mut tx, new).await? {
            return Ok(None);
        }
        tx.commit().await?;
        self.find_invitation(new.token_hash).await
    }

    pub async fn revoke_invitation(&self, org_id: &str, id: &str) -> Result<bool> {
        revoke(&mut *self.pool.acquire().await?, org_id, id).await
    }

    /// Uses up the invitation and makes `user` a member, creating the account too
    /// when it is `new`. Whoever comes second finds the invitation used.
    pub async fn accept_invitation(
        &self,
        token_hash: &str,
        user: &User,
        new: bool,
    ) -> Result<std::result::Result<String, InvitationProblem>> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!("{SELECT} WHERE i.token_hash = $1 FOR UPDATE OF i"))
            .bind(token_hash)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(invitation) = row.as_ref().map(row_to_invitation).transpose()? else {
            return Ok(Err(InvitationProblem::Unknown));
        };
        if let Some(problem) = invitation.problem() {
            return Ok(Err(problem));
        }
        if user.email.to_lowercase() != invitation.email {
            return Ok(Err(InvitationProblem::OtherEmail));
        }

        if new {
            let created = sqlx::query(
                "INSERT INTO users (id, email, password_hash, display_name, created_at)
                 SELECT $1, $2, $3, $4, $5
                 WHERE NOT EXISTS (SELECT 1 FROM users WHERE LOWER(email) = $2)
                 ON CONFLICT (email) DO NOTHING",
            )
            .bind(&user.id)
            .bind(&invitation.email)
            .bind(&user.password_hash)
            .bind(&user.display_name)
            .bind(user.created_at)
            .execute(&mut *tx)
            .await?;
            if created.rows_affected() == 0 {
                return Ok(Err(InvitationProblem::HasAccount));
            }
        }

        let now = chrono::Utc::now();
        // Somebody who got in another way keeps the role they have.
        let joined = sqlx::query(
            "INSERT INTO members (org_id, user_id, email, display_name, role, invited_at, invited_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (org_id, user_id) DO NOTHING",
        )
        .bind(&invitation.org_id)
        .bind(&user.id)
        .bind(&user.email)
        .bind(&user.display_name)
        .bind(role_to_str(&invitation.role))
        .bind(now)
        .bind(&invitation.created_by)
        .execute(&mut *tx)
        .await?;
        if joined.rows_affected() > 0 {
            super::rbac::set_system_role(
                &mut tx,
                &invitation.org_id,
                &user.id,
                &invitation.role,
                &invitation.created_by,
            )
            .await?;
        }

        sqlx::query(
            "UPDATE member_invitations SET accepted_at = $2, accepted_by = $3 WHERE id = $1",
        )
        .bind(&invitation.id)
        .bind(now)
        .bind(&user.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Ok(invitation.org_id))
    }
}

async fn revoke(conn: &mut PgConnection, org_id: &str, id: &str) -> Result<bool> {
    let result = sqlx::query(&format!(
        "UPDATE member_invitations i SET revoked_at = NOW()
         WHERE i.org_id = $1 AND i.id = $2 AND {OPEN}"
    ))
    .bind(org_id)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn insert(conn: &mut PgConnection, new: &NewInvitation<'_>) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO member_invitations
           (id, org_id, email, role, token_hash, created_at, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, NOW(), $6, $7)
         ON CONFLICT DO NOTHING",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(new.org_id)
    .bind(new.email)
    .bind(role_to_str(&new.role))
    .bind(new.token_hash)
    .bind(new.created_by)
    .bind(new.expires_at)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

fn row_to_invitation(r: &sqlx::postgres::PgRow) -> Result<Invitation> {
    let inviter_role: Option<String> = r.get("inviter_role");
    Ok(Invitation {
        id: r.get("id"),
        org_id: r.get("org_id"),
        org_name: r.get("org_name"),
        email: r.get("email"),
        role: str_to_role(r.get("role"))?,
        created_at: r.get("created_at"),
        created_by: r.get("created_by"),
        expires_at: r.get("expires_at"),
        accepted_at: r.get("accepted_at"),
        revoked_at: r.get("revoked_at"),
        inviter_role: inviter_role.as_deref().map(str_to_role).transpose()?,
    })
}
