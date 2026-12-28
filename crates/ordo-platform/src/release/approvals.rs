//! Who may review a release request, and what one review does to it.
//!
//! `release_approvals` holds one row per *required* approval, not one per
//! approver: a policy with three approvers and `min_approvals = 2` stores two
//! rows. Each row is a slot that any listed approver can fill, so the request is
//! approved when no slot is left. The rows name the first approvers on the list
//! until somebody else fills them.
//!
//! Requests submitted before every approver could review have the same rows, so
//! they follow these rules without a data migration, and an older platform
//! binary can still read what this one writes.

use std::collections::HashSet;

use crate::models::{ReleaseApprovalDecision, ReleaseApprovalRecord, ReleaseRequestStatus};

/// A listed approver as shown in the API.
#[derive(Debug, Clone)]
pub(crate) struct Approver {
    pub id: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

/// The listed approvers who may approve this request: each person once, without
/// the requester when the policy does not allow self-approval.
pub(crate) fn eligible_approver_ids(
    listed: &[String],
    requester_id: &str,
    allow_self_approval: bool,
) -> Vec<String> {
    let mut seen = HashSet::new();
    listed
        .iter()
        .filter(|id| allow_self_approval || id.as_str() != requester_id)
        .filter(|id| seen.insert(id.as_str()))
        .cloned()
        .collect()
}

/// The slot this reviewer fills: the one that names them, else the first open
/// one. `None` when they already reviewed the request or no slot is open.
pub(crate) fn open_slot_for<'a>(
    slots: &'a [ReleaseApprovalRecord],
    reviewer_id: &str,
) -> Option<&'a ReleaseApprovalRecord> {
    if slots
        .iter()
        .any(|slot| slot.reviewer_id == reviewer_id && !is_pending(slot))
    {
        return None;
    }
    let mut open = slots.iter().filter(|slot| is_pending(slot));
    open.clone()
        .find(|slot| slot.reviewer_id == reviewer_id)
        .or_else(|| open.next())
}

/// The request status once `decision` has filled one of `open_slots` open slots.
/// One rejection ends the request.
pub(crate) fn status_after_review(
    decision: &ReleaseApprovalDecision,
    open_slots: usize,
) -> ReleaseRequestStatus {
    match decision {
        ReleaseApprovalDecision::Rejected => ReleaseRequestStatus::Rejected,
        ReleaseApprovalDecision::Approved if open_slots <= 1 => ReleaseRequestStatus::Approved,
        _ => ReleaseRequestStatus::PendingApproval,
    }
}

/// The approvals to show for a request: the reviews made so far, then, while the
/// request is still waiting, one pending entry for everyone who can still act.
pub(crate) fn visible_approvals(
    slots: Vec<ReleaseApprovalRecord>,
    status: &ReleaseRequestStatus,
    eligible: Vec<Approver>,
) -> Vec<ReleaseApprovalRecord> {
    let Some(first) = slots.first().cloned() else {
        return slots;
    };
    let (mut visible, open): (Vec<_>, Vec<_>) =
        slots.into_iter().partition(|slot| !is_pending(slot));
    visible.sort_by_key(|slot| slot.decided_at);

    if *status == ReleaseRequestStatus::PendingApproval {
        for approver in eligible {
            if visible.iter().any(|slot| slot.reviewer_id == approver.id) {
                continue;
            }
            let id = open
                .iter()
                .find(|slot| slot.reviewer_id == approver.id)
                .map(|slot| slot.id.clone())
                .unwrap_or_else(|| format!("{}:{}", first.release_request_id, approver.id));
            visible.push(ReleaseApprovalRecord {
                id,
                release_request_id: first.release_request_id.clone(),
                stage: 0,
                reviewer_id: approver.id,
                reviewer_name: approver.name,
                reviewer_email: approver.email,
                decision: ReleaseApprovalDecision::Pending,
                comment: None,
                decided_at: None,
                created_at: first.created_at,
            });
        }
    }

    for (index, slot) in visible.iter_mut().enumerate() {
        slot.stage = index as i32 + 1;
    }
    visible
}

fn is_pending(slot: &ReleaseApprovalRecord) -> bool {
    slot.decision == ReleaseApprovalDecision::Pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn slot(
        stage: i32,
        reviewer: &str,
        decision: ReleaseApprovalDecision,
    ) -> ReleaseApprovalRecord {
        let decided = decision != ReleaseApprovalDecision::Pending;
        ReleaseApprovalRecord {
            id: format!("slot-{stage}"),
            release_request_id: "release".into(),
            stage,
            reviewer_id: reviewer.into(),
            reviewer_name: None,
            reviewer_email: None,
            decision,
            comment: None,
            decided_at: decided.then(|| Utc.timestamp_opt(100 + stage as i64, 0).unwrap()),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        }
    }

    fn approvers(values: &[&str]) -> Vec<Approver> {
        values
            .iter()
            .map(|id| Approver {
                id: id.to_string(),
                name: Some(id.to_uppercase()),
                email: None,
            })
            .collect()
    }

    use ReleaseApprovalDecision::{Approved, Pending, Rejected};

    #[test]
    fn every_listed_approver_is_eligible_once() {
        assert_eq!(
            eligible_approver_ids(&ids(&["a", "b", "a", "c"]), "a", true),
            ids(&["a", "b", "c"])
        );
    }

    #[test]
    fn requester_is_not_eligible_when_self_approval_is_off() {
        assert_eq!(
            eligible_approver_ids(&ids(&["a", "b", "c"]), "a", false),
            ids(&["b", "c"])
        );
    }

    #[test]
    fn an_approver_beyond_the_first_n_can_fill_a_slot() {
        let slots = [slot(1, "a", Pending)];
        assert_eq!(open_slot_for(&slots, "b").unwrap().id, "slot-1");
    }

    #[test]
    fn an_approver_fills_their_own_slot_first() {
        let slots = [slot(1, "a", Pending), slot(2, "b", Pending)];
        assert_eq!(open_slot_for(&slots, "b").unwrap().id, "slot-2");
    }

    #[test]
    fn a_second_review_by_the_same_person_fills_nothing() {
        // Also when an old request holds the same person twice.
        let slots = [slot(1, "a", Approved), slot(2, "a", Pending)];
        assert!(open_slot_for(&slots, "a").is_none());
        assert_eq!(open_slot_for(&slots, "b").unwrap().id, "slot-2");
    }

    #[test]
    fn request_is_approved_when_the_last_slot_is_filled() {
        assert_eq!(
            status_after_review(&Approved, 2),
            ReleaseRequestStatus::PendingApproval
        );
        assert_eq!(
            status_after_review(&Approved, 1),
            ReleaseRequestStatus::Approved
        );
    }

    #[test]
    fn one_rejection_ends_the_request() {
        assert_eq!(
            status_after_review(&Rejected, 3),
            ReleaseRequestStatus::Rejected
        );
    }

    #[test]
    fn a_waiting_request_lists_everyone_who_can_still_approve() {
        let visible = visible_approvals(
            vec![slot(1, "c", Approved), slot(2, "b", Pending)],
            &ReleaseRequestStatus::PendingApproval,
            approvers(&["a", "b", "c"]),
        );
        let summary: Vec<_> = visible
            .iter()
            .map(|item| (item.stage, item.reviewer_id.as_str(), item.id.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (1, "c", "slot-1"),
                (2, "a", "release:a"),
                (3, "b", "slot-2"),
            ]
        );
        assert!(visible[1..].iter().all(is_pending));
    }

    #[test]
    fn a_finished_request_has_no_pending_approvals() {
        for (status, decision) in [
            (ReleaseRequestStatus::Approved, Approved),
            (ReleaseRequestStatus::Rejected, Rejected),
        ] {
            let visible = visible_approvals(
                vec![slot(1, "b", decision), slot(2, "a", Pending)],
                &status,
                approvers(&["a", "b", "c"]),
            );
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].reviewer_id, "b");
        }
    }
}
