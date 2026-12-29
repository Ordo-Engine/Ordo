use chrono::{DateTime, Utc};

use super::Role;

#[derive(Debug, Clone)]
pub struct Invitation {
    pub id: String,
    pub org_id: String,
    pub org_name: String,
    /// Lower case
    pub email: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    pub expires_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// The role the inviter has in the organization now.
    pub inviter_role: Option<Role>,
}

/// Why an invitation can't be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationProblem {
    Unknown,
    Used,
    Revoked,
    Expired,
    OtherEmail,
    /// Asked for a new account, but the email has one.
    HasAccount,
}

impl Invitation {
    pub fn problem(&self) -> Option<InvitationProblem> {
        // It gives what its inviter could give now, not what they once could.
        let backed = self
            .inviter_role
            .is_some_and(|role| role.can_manage_members() && role >= self.role);
        if self.accepted_at.is_some() {
            Some(InvitationProblem::Used)
        } else if self.revoked_at.is_some() || !backed {
            Some(InvitationProblem::Revoked)
        } else if self.expires_at <= Utc::now() {
            Some(InvitationProblem::Expired)
        } else {
            None
        }
    }
}
