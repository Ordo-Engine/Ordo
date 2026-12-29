use super::rulesets::{
    find_successful_deployment, insert_deployment, lock_release_target,
    version_taken_by_other_content,
};
use super::*;
use crate::release::{
    eligible_approver_ids, open_slot_for, status_after_review, visible_approvals, Approver,
};

/// A release-history row to be written as part of a larger transaction.
///
/// Used by [`PlatformStore::start_release_execution`] so the
/// initial execution, its instances, and their history rows are persisted
/// atomically (all-or-nothing).
pub struct NewReleaseHistory {
    pub release_request_id: String,
    pub release_execution_id: Option<String>,
    pub instance_id: Option<String>,
    pub scope: ReleaseHistoryScope,
    pub action: String,
    pub actor: ReleaseHistoryActor,
    pub from_status: Option<String>,
    pub to_status: Option<String>,
    pub detail: serde_json::Value,
}

/// Why a release could not start. The loser of a race gets this, not a database error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolloutConflict {
    /// The request is no longer in the state it was read in: someone else started it.
    Request,
    /// Another release of the ruleset to the environment is running.
    Target,
    /// Other content went out to the environment under the same version number.
    Version,
}

impl std::fmt::Display for RolloutConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Request => "Release execution is already in progress",
            Self::Target => {
                "Another rollout of this ruleset to this environment is already in progress"
            }
            Self::Version => {
                "Other content was released under this version number in the meantime. Submit the release again to get a new number"
            }
        })
    }
}

impl std::error::Error for RolloutConflict {}

/// The deployment row that goes with a finished execution.
pub enum FinishedDeployment<'a> {
    New(&'a RulesetDeployment),
    /// A direct publish created its row up front.
    Dispatched(&'a str),
}

impl PlatformStore {
    pub async fn list_release_policies(
        &self,
        org_id: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<ReleasePolicy>> {
        let rows = sqlx::query(
            "SELECT id, org_id, project_id, name, scope, target_type, target_id, description,
                    min_approvals, allow_self_approval, approver_ids, rollout_strategy,
                    rollback_policy, created_at, updated_at
             FROM release_policies
             WHERE org_id = $1 AND ($2::text IS NULL OR project_id = $2 OR project_id IS NULL)
             ORDER BY project_id NULLS FIRST, name",
        )
        .bind(org_id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_release_policy).collect()
    }

    pub async fn get_release_policy(
        &self,
        org_id: &str,
        project_id: &str,
        policy_id: &str,
    ) -> Result<Option<ReleasePolicy>> {
        let row = sqlx::query(
            "SELECT id, org_id, project_id, name, scope, target_type, target_id, description,
                    min_approvals, allow_self_approval, approver_ids, rollout_strategy,
                    rollback_policy, created_at, updated_at
             FROM release_policies
             WHERE id = $1 AND org_id = $2 AND (project_id = $3 OR project_id IS NULL)",
        )
        .bind(policy_id)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_release_policy).transpose()
    }

    pub async fn create_release_policy(
        &self,
        id: &str,
        org_id: &str,
        project_id: Option<&str>,
        req: &CreateReleasePolicyRequest,
    ) -> Result<ReleasePolicy> {
        sqlx::query(
            "INSERT INTO release_policies
             (id, org_id, project_id, name, scope, target_type, target_id, description,
              min_approvals, allow_self_approval, approver_ids, rollout_strategy,
              rollback_policy, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NOW(), NOW())",
        )
        .bind(id)
        .bind(org_id)
        .bind(project_id)
        .bind(&req.name)
        .bind(req.scope.to_string())
        .bind(req.target_type.to_string())
        .bind(&req.target_id)
        .bind(&req.description)
        .bind(req.min_approvals)
        .bind(req.allow_self_approval)
        .bind(&req.approver_ids)
        .bind(sqlx::types::Json(req.rollout_strategy.clone()))
        .bind(sqlx::types::Json(req.rollback_policy.clone()))
        .execute(&self.pool)
        .await?;
        Ok(self
            .get_release_policy(org_id, project_id.unwrap_or_default(), id)
            .await?
            .expect("just inserted"))
    }

    pub async fn update_release_policy(
        &self,
        org_id: &str,
        project_id: &str,
        policy_id: &str,
        req: &UpdateReleasePolicyRequest,
    ) -> Result<bool> {
        let Some(current) = self
            .get_release_policy(org_id, project_id, policy_id)
            .await?
        else {
            return Ok(false);
        };
        let result = sqlx::query(
            "UPDATE release_policies SET
               name = $1,
               description = $2,
               min_approvals = $3,
               allow_self_approval = $4,
               approver_ids = $5,
               rollout_strategy = $6,
               rollback_policy = $7,
               updated_at = NOW()
             WHERE id = $8 AND org_id = $9 AND (project_id = $10 OR project_id IS NULL)",
        )
        .bind(req.name.as_deref().unwrap_or(&current.name))
        .bind(req.description.as_ref().or(current.description.as_ref()))
        .bind(req.min_approvals.unwrap_or(current.min_approvals))
        .bind(
            req.allow_self_approval
                .unwrap_or(current.allow_self_approval),
        )
        .bind(req.approver_ids.as_ref().unwrap_or(&current.approver_ids))
        .bind(sqlx::types::Json(
            req.rollout_strategy
                .clone()
                .unwrap_or_else(|| current.rollout_strategy.clone()),
        ))
        .bind(sqlx::types::Json(
            req.rollback_policy
                .clone()
                .unwrap_or_else(|| current.rollback_policy.clone()),
        ))
        .bind(policy_id)
        .bind(org_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn delete_release_policy(
        &self,
        org_id: &str,
        project_id: &str,
        policy_id: &str,
    ) -> Result<bool> {
        let result = sqlx::query(
            "DELETE FROM release_policies
             WHERE id = $1 AND org_id = $2 AND (project_id = $3 OR project_id IS NULL)",
        )
        .bind(policy_id)
        .bind(org_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn find_matching_release_policy(
        &self,
        org_id: &str,
        project_id: &str,
        environment_id: &str,
    ) -> Result<Option<ReleasePolicy>> {
        let row = sqlx::query(
            "SELECT id, org_id, project_id, name, scope, target_type, target_id, description,
                    min_approvals, allow_self_approval, approver_ids, rollout_strategy,
                    rollback_policy, created_at, updated_at
             FROM release_policies
             WHERE org_id = $1
               AND (project_id = $2 OR project_id IS NULL)
               AND (
                 (target_type = 'environment' AND target_id = $3)
                 OR (target_type = 'project' AND target_id = $2)
               )
             ORDER BY
               CASE WHEN target_type = 'environment' THEN 0 ELSE 1 END,
               CASE WHEN project_id IS NULL THEN 1 ELSE 0 END,
               updated_at DESC
             LIMIT 1",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(environment_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_release_policy).transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_release_request(
        &self,
        id: &str,
        org_id: &str,
        project_id: &str,
        created_by: &str,
        created_by_name: Option<&str>,
        created_by_email: Option<&str>,
        req: &CreateReleaseRequest,
        current_version: Option<&str>,
        version_diff: &ReleaseVersionDiff,
        content_diff: &ReleaseContentDiffSummary,
        request_snapshot: &ReleaseRequestSnapshot,
    ) -> Result<ReleaseRequest> {
        sqlx::query(
            "INSERT INTO release_requests
             (id, org_id, project_id, ruleset_name, version, environment_id, policy_id, status,
              title, change_summary, release_note, affected_instance_count, rollback_version,
              created_by, created_by_name, created_by_email, current_version, version_diff, content_diff,
              request_snapshot, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20, NOW(), NOW())",
        )
        .bind(id)
        .bind(org_id)
        .bind(project_id)
        .bind(&req.ruleset_name)
        .bind(&req.version)
        .bind(&req.environment_id)
        .bind(&req.policy_id)
        .bind(ReleaseRequestStatus::PendingApproval.to_string())
        .bind(&req.title)
        .bind(&req.change_summary)
        .bind(&req.release_note)
        .bind(req.affected_instance_count.unwrap_or_default())
        .bind(&req.rollback_version)
        .bind(created_by)
        .bind(created_by_name)
        .bind(created_by_email)
        .bind(current_version)
        .bind(sqlx::types::Json(version_diff))
        .bind(sqlx::types::Json(content_diff))
        .bind(sqlx::types::Json(request_snapshot))
        .execute(&self.pool)
        .await?;
        Ok(self
            .get_release_request(org_id, project_id, id)
            .await?
            .expect("just inserted"))
    }

    /// Insert a release_request row verbatim — no policy lookup, no approval seeding,
    /// no status gating. Used by the direct-publish path, which synthesizes an
    /// auto-approved, all-at-once internal release so the worker rolls it out through
    /// the same engine as governed releases. The caller sets the row's fields
    /// (including `status` and `request_snapshot`).
    pub async fn create_internal_release_request(
        &self,
        request: &ReleaseRequest,
        current_version: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO release_requests
             (id, org_id, project_id, ruleset_name, version, environment_id, policy_id, status,
              title, change_summary, release_note, affected_instance_count, rollback_version,
              created_by, created_by_name, created_by_email, current_version, version_diff, content_diff,
              request_snapshot, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20, NOW(), NOW())",
        )
        .bind(&request.id)
        .bind(&request.org_id)
        .bind(&request.project_id)
        .bind(&request.ruleset_name)
        .bind(&request.version)
        .bind(&request.environment_id)
        .bind(&request.policy_id)
        .bind(request.status.to_string())
        .bind(&request.title)
        .bind(&request.change_summary)
        .bind(&request.release_note)
        .bind(request.affected_instance_count)
        .bind(&request.rollback_version)
        .bind(&request.created_by)
        .bind(&request.created_by_name)
        .bind(&request.created_by_email)
        .bind(current_version)
        .bind(sqlx::types::Json(&request.version_diff))
        .bind(sqlx::types::Json(&request.content_diff))
        .bind(sqlx::types::Json(&request.request_snapshot))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_release_requests(
        &self,
        org_id: &str,
        project_id: &str,
    ) -> Result<Vec<ReleaseRequest>> {
        let rows = sqlx::query(
            "SELECT rr.id, rr.org_id, rr.project_id, rr.ruleset_name, rr.version, rr.environment_id,
                    env.name AS environment_name, rr.policy_id, rr.status, rr.title,
                    rr.change_summary, rr.release_note, rr.affected_instance_count,
                    rp.rollout_strategy, rp.approver_ids AS policy_approver_ids,
                    rp.allow_self_approval AS policy_allow_self_approval,
                    (SELECT COUNT(*)::int FROM release_executions re WHERE re.release_request_id = rr.id) AS execution_attempts,
                    rr.rollback_version, rr.created_by, COALESCE(rr.created_by_name, u.display_name) AS created_by_name,
                    rr.created_by_email, rr.version_diff, rr.content_diff, rr.request_snapshot,
                    rr.created_at, rr.updated_at
             FROM release_requests rr
             LEFT JOIN project_environments env ON env.id = rr.environment_id
             LEFT JOIN release_policies rp ON rp.id = rr.policy_id
             LEFT JOIN users u ON u.id = rr.created_by
             WHERE rr.org_id = $1 AND rr.project_id = $2
             ORDER BY rr.created_at DESC",
        )
        .bind(org_id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            items.push(self.release_request_with_approvals(&row).await?);
        }
        Ok(items)
    }

    pub async fn get_release_request(
        &self,
        org_id: &str,
        project_id: &str,
        release_id: &str,
    ) -> Result<Option<ReleaseRequest>> {
        let row = sqlx::query(
            "SELECT rr.id, rr.org_id, rr.project_id, rr.ruleset_name, rr.version, rr.environment_id,
                    env.name AS environment_name, rr.policy_id, rr.status, rr.title,
                    rr.change_summary, rr.release_note, rr.affected_instance_count,
                    rp.rollout_strategy, rp.approver_ids AS policy_approver_ids,
                    rp.allow_self_approval AS policy_allow_self_approval,
                    (SELECT COUNT(*)::int FROM release_executions re WHERE re.release_request_id = rr.id) AS execution_attempts,
                    rr.rollback_version, rr.created_by, COALESCE(rr.created_by_name, u.display_name) AS created_by_name,
                    rr.created_by_email, rr.version_diff, rr.content_diff, rr.request_snapshot,
                    rr.created_at, rr.updated_at
             FROM release_requests rr
             LEFT JOIN project_environments env ON env.id = rr.environment_id
             LEFT JOIN release_policies rp ON rp.id = rr.policy_id
             LEFT JOIN users u ON u.id = rr.created_by
             WHERE rr.id = $1 AND rr.org_id = $2 AND rr.project_id = $3",
        )
        .bind(release_id)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.release_request_with_approvals(&row).await?))
    }

    pub async fn get_release_request_by_id(
        &self,
        release_id: &str,
    ) -> Result<Option<ReleaseRequest>> {
        let row = sqlx::query(
            "SELECT rr.id, rr.org_id, rr.project_id, rr.ruleset_name, rr.version, rr.environment_id,
                    env.name AS environment_name, rr.policy_id, rr.status, rr.title,
                    rr.change_summary, rr.release_note, rr.affected_instance_count,
                    rp.rollout_strategy, rp.approver_ids AS policy_approver_ids,
                    rp.allow_self_approval AS policy_allow_self_approval,
                    (SELECT COUNT(*)::int FROM release_executions re WHERE re.release_request_id = rr.id) AS execution_attempts,
                    rr.rollback_version, rr.created_by, COALESCE(rr.created_by_name, u.display_name) AS created_by_name,
                    rr.created_by_email, rr.version_diff, rr.content_diff, rr.request_snapshot,
                    rr.created_at, rr.updated_at
             FROM release_requests rr
             LEFT JOIN project_environments env ON env.id = rr.environment_id
             LEFT JOIN release_policies rp ON rp.id = rr.policy_id
             LEFT JOIN users u ON u.id = rr.created_by
             WHERE rr.id = $1",
        )
        .bind(release_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.release_request_with_approvals(&row).await?))
    }

    /// Everyone on the approver list can review a waiting request. The list is the
    /// policy's current one, so editing a policy also applies to requests that are
    /// waiting; the list stored with the request is used once the policy is deleted.
    async fn release_request_with_approvals(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<ReleaseRequest> {
        let mut item = row_to_release_request(row)?;
        let slots = self.list_release_approvals(&item.id).await?;
        if !slots.is_empty() {
            item.request_snapshot.min_approvals = Some(slots.len() as i32);
        }
        let policy_allow_self: Option<bool> = row.get("policy_allow_self_approval");
        let allow_self = policy_allow_self
            .or(item.request_snapshot.allow_self_approval)
            .unwrap_or(true);
        item.request_snapshot.allow_self_approval = Some(allow_self);

        let mut eligible = Vec::new();
        if item.status == ReleaseRequestStatus::PendingApproval {
            let policy_list: Option<Vec<String>> = row.get("policy_approver_ids");
            let listed = policy_list.unwrap_or_else(|| item.request_snapshot.approver_ids.clone());
            let ids = eligible_approver_ids(&listed, &item.created_by, allow_self);
            eligible = self.approvers_by_id(&ids).await?;
        }
        item.approvals = visible_approvals(slots, &item.status, eligible);
        Ok(item)
    }

    /// Looks up approvers, keeping the order of `ids`.
    async fn approvers_by_id(&self, ids: &[String]) -> Result<Vec<Approver>> {
        let rows = sqlx::query(
            "SELECT id, display_name, email FROM users
             WHERE id = ANY($1) ORDER BY array_position($1, id)",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|row| Approver {
                id: row.get("id"),
                name: row.get("display_name"),
                email: row.get("email"),
            })
            .collect())
    }

    pub async fn create_release_approval(
        &self,
        id: &str,
        release_request_id: &str,
        stage: i32,
        reviewer_id: &str,
        reviewer_name: Option<&str>,
        reviewer_email: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO release_approvals
             (id, release_request_id, stage, reviewer_id, reviewer_name, reviewer_email, decision, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, NOW())",
        )
        .bind(id)
        .bind(release_request_id)
        .bind(stage)
        .bind(reviewer_id)
        .bind(reviewer_name)
        .bind(reviewer_email)
        .bind(ReleaseApprovalDecision::Pending.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_release_approvals(
        &self,
        release_request_id: &str,
    ) -> Result<Vec<ReleaseApprovalRecord>> {
        let rows = sqlx::query(
            "SELECT ra.id, ra.release_request_id, ra.stage, ra.reviewer_id,
                    COALESCE(ra.reviewer_name, u.display_name) AS reviewer_name,
                    COALESCE(ra.reviewer_email, u.email) AS reviewer_email,
                    ra.decision, ra.comment, ra.decided_at, ra.created_at
             FROM release_approvals ra
             LEFT JOIN users u ON u.id = ra.reviewer_id
             WHERE ra.release_request_id = $1
             ORDER BY ra.stage, ra.created_at",
        )
        .bind(release_request_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_release_approval).collect()
    }

    /// Records one review and moves the request on. Runs in one transaction with the
    /// request locked, so two approvers acting at once cannot fill the same slot or
    /// both miss that they were the last one. `None` when there is nothing left for
    /// this reviewer to do.
    pub async fn review_release_request(
        &self,
        release_request_id: &str,
        reviewer: &User,
        decision: ReleaseApprovalDecision,
        comment: Option<&str>,
    ) -> Result<Option<ReleaseRequestStatus>> {
        let mut tx = self.pool.begin().await?;
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM release_requests WHERE id = $1 FOR UPDATE")
                .bind(release_request_id)
                .fetch_optional(&mut *tx)
                .await?;
        if status != Some(ReleaseRequestStatus::PendingApproval.to_string()) {
            return Ok(None);
        }

        let slots = sqlx::query(
            "SELECT id, release_request_id, stage, reviewer_id, decision, comment, decided_at,
                    created_at
             FROM release_approvals WHERE release_request_id = $1 ORDER BY stage, created_at",
        )
        .bind(release_request_id)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(row_to_release_approval)
        .collect::<Result<Vec<_>>>()?;
        let Some(slot) = open_slot_for(&slots, &reviewer.id) else {
            return Ok(None);
        };

        sqlx::query(
            "UPDATE release_approvals
             SET reviewer_id = $1, reviewer_name = $2, reviewer_email = $3,
                 decision = $4, comment = $5, decided_at = NOW()
             WHERE id = $6",
        )
        .bind(&reviewer.id)
        .bind(&reviewer.display_name)
        .bind(&reviewer.email)
        .bind(decision.to_string())
        .bind(comment)
        .bind(&slot.id)
        .execute(&mut *tx)
        .await?;

        let open_slots = slots
            .iter()
            .filter(|slot| slot.decision == ReleaseApprovalDecision::Pending)
            .count();
        let next = status_after_review(&decision, open_slots);
        sqlx::query("UPDATE release_requests SET status = $1, updated_at = NOW() WHERE id = $2")
            .bind(next.to_string())
            .bind(release_request_id)
            .execute(&mut *tx)
            .await?;

        // The to-do is done for this reviewer, and for everyone once it is decided.
        sqlx::query(
            "UPDATE notifications SET read_at = NOW()
             WHERE ref_id = $1 AND type = 'release_review_requested' AND read_at IS NULL
               AND ($2 OR user_id = $3)",
        )
        .bind(release_request_id)
        .bind(next != ReleaseRequestStatus::PendingApproval)
        .bind(&reviewer.id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(next))
    }

    pub async fn set_release_request_status(
        &self,
        release_request_id: &str,
        status: ReleaseRequestStatus,
    ) -> Result<()> {
        sqlx::query("UPDATE release_requests SET status = $1, updated_at = NOW() WHERE id = $2")
            .bind(status.to_string())
            .bind(release_request_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_release_execution(
        &self,
        id: &str,
        release_request_id: &str,
        status: ReleaseExecutionStatus,
        current_batch: i32,
        total_batches: i32,
        strategy: &RolloutStrategy,
        triggered_by: Option<&str>,
    ) -> Result<ReleaseExecution> {
        sqlx::query(
            "INSERT INTO release_executions
             (id, release_request_id, status, current_batch, total_batches, next_batch_at, strategy_snapshot, started_at, triggered_by)
             VALUES ($1, $2, $3, $4, $5, NULL, $6, NOW(), $7)",
        )
        .bind(id)
        .bind(release_request_id)
        .bind(status.to_string())
        .bind(current_batch)
        .bind(total_batches)
        .bind(sqlx::types::Json(strategy.clone()))
        .bind(triggered_by)
        .execute(&self.pool)
        .await?;
        Ok(self
            .get_release_execution(id)
            .await?
            .expect("just inserted"))
    }

    /// Start a release: create its execution, instances and initial history, and mark
    /// the request `executing`, all in one transaction, so a crash partway through
    /// leaves nothing behind.
    ///
    /// Releases of one ruleset to one environment start one at a time and never while
    /// another is running. That makes the deployment that is live now the one this
    /// release replaces, so it is noted as the rollback target here. The version noted
    /// on submission may have been replaced while the request waited, or since an
    /// earlier attempt. A failed attempt has no successful deployment and a completed
    /// release can't start again, so a release never finds its own.
    ///
    /// `build` gets that deployment and returns the instances and history to write.
    pub async fn start_release_execution(
        &self,
        id: &str,
        request: &ReleaseRequest,
        total_batches: i32,
        strategy: &RolloutStrategy,
        triggered_by: Option<&str>,
        build: impl FnOnce(
            Option<&RulesetDeployment>,
        ) -> (Vec<ReleaseExecutionInstance>, Vec<NewReleaseHistory>),
    ) -> Result<ReleaseExecution> {
        let mut tx = self.pool.begin().await?;

        lock_release_target(
            &mut *tx,
            &request.project_id,
            &request.ruleset_name,
            &request.environment_id,
        )
        .await?;

        let claimed = sqlx::query(
            "UPDATE release_requests SET status = 'executing', updated_at = NOW()
             WHERE id = $1 AND status = $2",
        )
        .bind(&request.id)
        .bind(request.status.to_string())
        .execute(&mut *tx)
        .await?;
        if claimed.rows_affected() == 0 {
            return Err(RolloutConflict::Request.into());
        }
        if has_active_release_execution(
            &mut *tx,
            &request.project_id,
            &request.ruleset_name,
            &request.environment_id,
        )
        .await?
        {
            return Err(RolloutConflict::Target.into());
        }

        // Two submissions can race for the same number. Check under the target
        // lock, before recording this execution. Never change an approved number.
        let snapshot = &request.request_snapshot;
        if let (Some(rule), Some(concepts)) =
            (&snapshot.target_ruleset_snapshot, &snapshot.concepts)
        {
            let content = crate::release::ReleaseContent::new(
                &request.ruleset_name,
                rule.clone(),
                concepts.clone(),
            )?;
            if version_taken_by_other_content(
                &mut *tx,
                &request.project_id,
                &request.ruleset_name,
                &request.environment_id,
                &request.version,
                Some(&request.id),
                &content,
            )
            .await?
            {
                return Err(RolloutConflict::Version.into());
            }
        }

        // A direct publish is not a release that can be rolled back.
        let replaced = if request.request_snapshot.publish_deployment_id.is_some() {
            None
        } else {
            let live = find_successful_deployment(
                &mut *tx,
                &request.project_id,
                &request.ruleset_name,
                &request.environment_id,
                None,
                None,
            )
            .await?;
            sqlx::query(
                "UPDATE release_requests
                 SET rollback_version = $2,
                     version_diff = version_diff
                         || jsonb_build_object('rollback_version', $2::text),
                     request_snapshot = request_snapshot
                         || jsonb_build_object('rollback_deployment_id', $3::text)
                 WHERE id = $1",
            )
            .bind(&request.id)
            .bind(live.as_ref().map(|deployment| &deployment.version))
            .bind(live.as_ref().map(|deployment| &deployment.id))
            .execute(&mut *tx)
            .await?;
            live
        };
        let (instances, history) = build(replaced.as_ref());

        // The clock, not the start of the transaction: it may have waited for the lock.
        sqlx::query(
            "INSERT INTO release_executions
             (id, release_request_id, status, current_batch, total_batches, next_batch_at, strategy_snapshot, started_at, triggered_by)
             VALUES ($1, $2, $3, 0, $4, NULL, $5, clock_timestamp(), $6)",
        )
        .bind(id)
        .bind(&request.id)
        .bind(ReleaseExecutionStatus::RollingOut.to_string())
        .bind(total_batches)
        .bind(sqlx::types::Json(strategy.clone()))
        .bind(triggered_by)
        .execute(&mut *tx)
        .await?;

        for instance in &instances {
            sqlx::query(
                "INSERT INTO release_execution_instances
                 (id, release_execution_id, instance_id, instance_name, zone, batch_index, current_version, target_version,
                  status, scheduled_at, message, metric_summary, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, COALESCE($12::jsonb, '{}'::jsonb), $13)",
            )
            .bind(&instance.id)
            .bind(&instance.release_execution_id)
            .bind(&instance.instance_id)
            .bind(&instance.instance_name)
            .bind(&instance.zone)
            .bind(instance.batch_index)
            .bind(&instance.current_version)
            .bind(&instance.target_version)
            .bind(instance.status.to_string())
            .bind(instance.scheduled_at)
            .bind(&instance.message)
            .bind(instance.metric_summary.as_ref())
            .bind(instance.updated_at)
            .execute(&mut *tx)
            .await?;
        }

        for entry in &history {
            sqlx::query(
                "INSERT INTO release_request_history
                 (id, release_request_id, release_execution_id, instance_id, scope, action,
                  actor_type, actor_id, actor_name, actor_email, from_status, to_status, detail, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, clock_timestamp())",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(&entry.release_request_id)
            .bind(&entry.release_execution_id)
            .bind(&entry.instance_id)
            .bind(entry.scope.to_string())
            .bind(&entry.action)
            .bind(entry.actor.actor_type.to_string())
            .bind(&entry.actor.actor_id)
            .bind(&entry.actor.actor_name)
            .bind(&entry.actor.actor_email)
            .bind(&entry.from_status)
            .bind(&entry.to_status)
            .bind(&entry.detail)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        Ok(self
            .get_release_execution(id)
            .await?
            .expect("just inserted"))
    }

    /// Mark an execution completed and record what now runs in the environment. Both or
    /// neither: another release may start as soon as this one counts as completed, and
    /// it replaces the deployment recorded here.
    pub async fn complete_release_execution(
        &self,
        execution_id: &str,
        from_status: &ReleaseExecutionStatus,
        total_batches: i32,
        deployment: FinishedDeployment<'_>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE release_executions
             SET status = 'completed', current_batch = $3, finished_at = NOW()
             WHERE id = $1 AND status = $2",
        )
        .bind(execution_id)
        .bind(from_status.to_string())
        .bind(total_batches)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            anyhow::bail!("release execution is no longer {from_status}");
        }
        match deployment {
            FinishedDeployment::New(deployment) => insert_deployment(&mut *tx, deployment).await?,
            FinishedDeployment::Dispatched(id) => {
                sqlx::query("UPDATE ruleset_deployments SET status = 'success' WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn update_release_execution_status(
        &self,
        execution_id: &str,
        status: ReleaseExecutionStatus,
        current_batch: Option<i32>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_executions
             SET status = $1,
                 current_batch = COALESCE($2, current_batch),
                 finished_at = CASE
                   WHEN $1 IN ('completed', 'failed', 'rollback_failed') THEN NOW()
                   WHEN $1 IN ('preparing', 'waiting_start', 'rolling_out', 'paused', 'verifying', 'rollback_in_progress') THEN NULL
                   ELSE finished_at
                 END
             WHERE id = $3",
        )
        .bind(status.to_string())
        .bind(current_batch)
        .bind(execution_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_release_execution_next_batch_at(
        &self,
        execution_id: &str,
        next_batch_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_executions
             SET next_batch_at = $1
             WHERE id = $2",
        )
        .bind(next_batch_at)
        .bind(execution_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create_release_execution_event(
        &self,
        id: &str,
        execution_id: &str,
        instance_id: Option<&str>,
        event_type: &str,
        payload: serde_json::Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO release_execution_events
             (id, release_execution_id, instance_id, event_type, payload, created_at)
             VALUES ($1, $2, $3, $4, $5, NOW())",
        )
        .bind(id)
        .bind(execution_id)
        .bind(instance_id)
        .bind(event_type)
        .bind(payload)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_release_request_history(
        &self,
        id: &str,
        release_request_id: &str,
        release_execution_id: Option<&str>,
        instance_id: Option<&str>,
        scope: ReleaseHistoryScope,
        action: &str,
        actor: &ReleaseHistoryActor,
        from_status: Option<&str>,
        to_status: Option<&str>,
        detail: serde_json::Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO release_request_history
             (id, release_request_id, release_execution_id, instance_id, scope, action,
              actor_type, actor_id, actor_name, actor_email, from_status, to_status, detail, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NOW())",
        )
        .bind(id)
        .bind(release_request_id)
        .bind(release_execution_id)
        .bind(instance_id)
        .bind(scope.to_string())
        .bind(action)
        .bind(actor.actor_type.to_string())
        .bind(&actor.actor_id)
        .bind(&actor.actor_name)
        .bind(&actor.actor_email)
        .bind(from_status)
        .bind(to_status)
        .bind(detail)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create_release_execution_instance(
        &self,
        instance: &ReleaseExecutionInstance,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO release_execution_instances
             (id, release_execution_id, instance_id, instance_name, zone, batch_index, current_version, target_version,
              status, scheduled_at, message, metric_summary, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, COALESCE($12::jsonb, '{}'::jsonb), $13)",
        )
        .bind(&instance.id)
        .bind(&instance.release_execution_id)
        .bind(&instance.instance_id)
        .bind(&instance.instance_name)
        .bind(&instance.zone)
        .bind(instance.batch_index)
        .bind(&instance.current_version)
        .bind(&instance.target_version)
        .bind(instance.status.to_string())
        .bind(instance.scheduled_at)
        .bind(&instance.message)
        .bind(instance.metric_summary.as_ref())
        .bind(instance.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_release_execution_instance(
        &self,
        instance_id: &str,
        status: ReleaseInstanceStatus,
        message: Option<&str>,
        metric_summary: Option<&str>,
    ) -> Result<()> {
        let promote_current_version = matches!(
            status,
            ReleaseInstanceStatus::Success | ReleaseInstanceStatus::RolledBack
        );
        // The ACK consumer can finish between the worker's transition check
        // and its post-publish "waiting" note. Guard that write atomically.
        let updated = sqlx::query(
            "UPDATE release_execution_instances
             SET status = $1,
                 message = $2,
                 scheduled_at = NULL,
                 current_version = CASE WHEN $3 THEN target_version ELSE current_version END,
                 metric_summary = COALESCE($4::jsonb, metric_summary),
                 updated_at = NOW()
             WHERE id = $5
               AND ($1 <> 'updating' OR status IN ('pending', 'dispatching', 'updating'))",
        )
        .bind(status.to_string())
        .bind(message)
        .bind(promote_current_version)
        .bind(metric_summary.map(|value| serde_json::json!({ "event": value })))
        .bind(instance_id)
        .execute(&self.pool)
        .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "Instance no longer awaiting dispatch"
        );
        Ok(())
    }

    pub async fn update_release_execution_instance_plan(
        &self,
        instance_id: &str,
        target_version: &str,
        status: ReleaseInstanceStatus,
        scheduled_at: Option<chrono::DateTime<chrono::Utc>>,
        message: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_execution_instances
             SET target_version = $1,
                 status = $2,
                 scheduled_at = $3,
                 message = $4,
                 updated_at = NOW()
             WHERE id = $5",
        )
        .bind(target_version)
        .bind(status.to_string())
        .bind(scheduled_at)
        .bind(message)
        .bind(instance_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_release_execution_instance_schedule(
        &self,
        instance_id: &str,
        status: ReleaseInstanceStatus,
        scheduled_at: Option<chrono::DateTime<chrono::Utc>>,
        message: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_execution_instances
             SET status = $1,
                 scheduled_at = $2,
                 message = COALESCE($3, message),
                 updated_at = NOW()
             WHERE id = $4",
        )
        .bind(status.to_string())
        .bind(scheduled_at)
        .bind(message)
        .bind(instance_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_release_execution_batch_schedule(
        &self,
        execution_id: &str,
        batch_index: i32,
        status: ReleaseInstanceStatus,
        scheduled_at: Option<chrono::DateTime<chrono::Utc>>,
        message: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_execution_instances
             SET status = $1,
                 scheduled_at = $2,
                 message = $3,
                 updated_at = NOW()
             WHERE release_execution_id = $4
               AND batch_index = $5
               AND status NOT IN ('success', 'failed', 'rolled_back', 'skipped')",
        )
        .bind(status.to_string())
        .bind(scheduled_at)
        .bind(message)
        .bind(execution_id)
        .bind(batch_index)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn find_release_execution_instance_by_target(
        &self,
        execution_id: &str,
        target_instance_id: &str,
    ) -> Result<Option<ReleaseExecutionInstance>> {
        let row = sqlx::query(
            "SELECT id, release_execution_id, instance_id, instance_name, zone, batch_index, current_version,
                    target_version, status, scheduled_at, message, metric_summary, updated_at
             FROM release_execution_instances
             WHERE release_execution_id = $1 AND instance_id = $2
             LIMIT 1",
        )
        .bind(execution_id)
        .bind(target_instance_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| row_to_release_execution_instance(&r))
            .transpose()
    }

    pub async fn get_release_execution_instance(
        &self,
        instance_id: &str,
    ) -> Result<Option<ReleaseExecutionInstance>> {
        let row = sqlx::query(
            "SELECT id, release_execution_id, instance_id, instance_name, zone, batch_index, current_version,
                    target_version, status, scheduled_at, message, metric_summary, updated_at
             FROM release_execution_instances
             WHERE id = $1
             LIMIT 1",
        )
        .bind(instance_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| row_to_release_execution_instance(&r))
            .transpose()
    }

    pub async fn list_release_execution_instances(
        &self,
        execution_id: &str,
    ) -> Result<Vec<ReleaseExecutionInstance>> {
        let rows = sqlx::query(
            "SELECT id, release_execution_id, instance_id, instance_name, zone, batch_index, current_version,
                    target_version, status, scheduled_at, message, metric_summary, updated_at
             FROM release_execution_instances
             WHERE release_execution_id = $1
             ORDER BY batch_index ASC, instance_name ASC, updated_at DESC",
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_release_execution_instance).collect()
    }

    pub async fn get_release_execution(
        &self,
        execution_id: &str,
    ) -> Result<Option<ReleaseExecution>> {
        let row = sqlx::query(
            "SELECT id, release_request_id, status, current_batch, total_batches, next_batch_at, strategy_snapshot, started_at
             FROM release_executions
             WHERE id = $1",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut item = row_to_release_execution(&row)?;
        item.instances = self.list_release_execution_instances(&item.id).await?;
        item.summary = summarize_release_execution_instances(&item.instances);
        Ok(Some(item))
    }

    pub async fn find_release_execution_by_request_id(
        &self,
        request_id: &str,
    ) -> Result<Option<ReleaseExecution>> {
        let row = sqlx::query(
            "SELECT id, release_request_id, status, current_batch, total_batches, next_batch_at, strategy_snapshot, started_at
             FROM release_executions
             WHERE release_request_id = $1
             ORDER BY started_at DESC
             LIMIT 1",
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut item = row_to_release_execution(&row)?;
        item.instances = self.list_release_execution_instances(&item.id).await?;
        item.summary = summarize_release_execution_instances(&item.instances);
        Ok(Some(item))
    }

    /// True when any release execution targeting the same rollout target
    /// (project + ruleset + environment) is still active. The per-request unique
    /// index (`release_executions_one_active_per_request`) can't see across
    /// requests — each direct publish mints a fresh internal request — so this is
    /// the guard that refuses a second concurrent rollout of one ruleset onto one
    /// environment.
    pub async fn has_active_release_execution_for_target(
        &self,
        project_id: &str,
        ruleset_name: &str,
        environment_id: &str,
    ) -> Result<bool> {
        has_active_release_execution(&self.pool, project_id, ruleset_name, environment_id).await
    }

    pub async fn list_worker_claimable_release_executions(
        &self,
        limit: i64,
    ) -> Result<Vec<ReleaseExecution>> {
        let rows = sqlx::query(
            "SELECT id, release_request_id, status, current_batch, total_batches, next_batch_at, strategy_snapshot, started_at
             FROM release_executions
             WHERE status IN ('preparing', 'waiting_start', 'rolling_out', 'rollback_in_progress')
             ORDER BY started_at ASC
             LIMIT $1",
        )
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let mut item = row_to_release_execution(&row)?;
            item.instances = self.list_release_execution_instances(&item.id).await?;
            item.summary = summarize_release_execution_instances(&item.instances);
            items.push(item);
        }
        Ok(items)
    }

    pub async fn try_lock_release_execution(
        &self,
        execution_id: &str,
    ) -> Result<Option<sqlx::pool::PoolConnection<sqlx::Postgres>>> {
        let mut conn = self.pool.acquire().await?;
        let lock_key = format!("ordo-platform:release-execution:{execution_id}");
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1), 0)")
            .bind(lock_key)
            .fetch_one(&mut *conn)
            .await?;

        if locked {
            // The lock lives as long as the connection. Back in the pool it would keep
            // the next claim out, such as the rollback of this execution.
            conn.close_on_drop();
            Ok(Some(conn))
        } else {
            Ok(None)
        }
    }

    pub async fn count_release_executions_by_request(&self, request_id: &str) -> Result<i64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint
             FROM release_executions
             WHERE release_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Settle `dispatched` deployment rows whose backing release execution already
    /// reached a terminal status — the worker died between finishing the execution
    /// and flipping the deployment row, and a terminal execution is not claimable,
    /// so nothing else ever settles them. A completed rollout settles to `success`;
    /// a completed *rollback* (the execution's terminal history row transitioned
    /// from `rollback_in_progress`) means the publish did not stick, so it settles
    /// to `failed` like the other terminal states. Idempotent and race-free against
    /// the worker's own settle: both write the same value derived from the same
    /// execution status.
    pub async fn reconcile_dispatched_deployments(&self) -> Result<u64> {
        let result = sqlx::query(
            "UPDATE ruleset_deployments d
             SET status = CASE
                     WHEN latest.status = 'completed' AND NOT EXISTS (
                         SELECT 1 FROM release_request_history h
                         WHERE h.release_execution_id = latest.id
                           AND h.action = 'execution_status_changed'
                           AND h.from_status = 'rollback_in_progress'
                           AND h.to_status = 'completed'
                     ) THEN 'success'
                     ELSE 'failed'
                 END
             FROM release_requests r
             CROSS JOIN LATERAL (
                 SELECT e.id, e.status
                 FROM release_executions e
                 WHERE e.release_request_id = r.id
                 ORDER BY e.started_at DESC
                 LIMIT 1
             ) latest
             WHERE d.status = 'dispatched'
               AND r.request_snapshot->>'publish_deployment_id' = d.id
               AND latest.status IN ('completed', 'failed', 'rollback_failed')",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Repair `executing` release requests whose *latest* execution reached a
    /// terminal status more than a grace period ago (`finished_before`) — the
    /// worker died between settling the execution and updating the request. The
    /// request settles to the status the worker would have written, including
    /// `rolled_back` when the completed execution arrived via a rollback, and the
    /// transition is recorded in the request history.
    pub async fn reconcile_stranded_executing_requests(
        &self,
        finished_before: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64> {
        let result = sqlx::query(
            "WITH latest AS (
                 SELECT DISTINCT ON (e.release_request_id)
                        e.release_request_id AS request_id,
                        e.id AS execution_id,
                        e.status AS exec_status,
                        e.finished_at
                 FROM release_executions e
                 JOIN release_requests r ON r.id = e.release_request_id
                 WHERE r.status = 'executing'
                 ORDER BY e.release_request_id, e.started_at DESC
             ),
             repaired AS (
                 UPDATE release_requests r
                 SET status = CASE
                         WHEN l.exec_status = 'failed' THEN 'failed'
                         WHEN l.exec_status = 'rollback_failed' THEN 'rollback_failed'
                         WHEN EXISTS (
                             SELECT 1 FROM release_request_history h
                             WHERE h.release_execution_id = l.execution_id
                               AND h.action = 'execution_status_changed'
                               AND h.from_status = 'rollback_in_progress'
                               AND h.to_status = 'completed'
                         ) THEN 'rolled_back'
                         ELSE 'completed'
                     END,
                     updated_at = NOW()
                 FROM latest l
                 WHERE r.id = l.request_id
                   AND r.status = 'executing'
                   AND l.exec_status IN ('completed', 'failed', 'rollback_failed')
                   AND l.finished_at IS NOT NULL
                   AND l.finished_at < $1
                 RETURNING r.id, l.execution_id, r.status AS to_status
             )
             INSERT INTO release_request_history
                 (id, release_request_id, release_execution_id, instance_id, scope, action,
                  actor_type, actor_id, actor_name, actor_email, from_status, to_status,
                  detail, created_at)
             SELECT gen_random_uuid()::text, repaired.id, repaired.execution_id, NULL,
                    'request', 'request_status_changed',
                    'system', 'release_reconciler', 'release_reconciler', NULL,
                    'executing', repaired.to_status,
                    jsonb_build_object('reason', 'reconciled_stranded_request'), NOW()
             FROM repaired",
        )
        .bind(finished_before)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Fail `executing` release requests that still have no execution row after a
    /// grace period (`updated_before`) — the execute call flipped the request to
    /// `executing` and then died (or the execution insert itself failed), so no
    /// worker will ever pick it up. Failing it makes the request retryable.
    pub async fn fail_executionless_executing_requests(
        &self,
        updated_before: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64> {
        let result = sqlx::query(
            "WITH repaired AS (
                 UPDATE release_requests r
                 SET status = 'failed', updated_at = NOW()
                 WHERE r.status = 'executing'
                   AND r.updated_at < $1
                   AND NOT EXISTS (
                       SELECT 1 FROM release_executions e
                       WHERE e.release_request_id = r.id
                   )
                 RETURNING r.id
             )
             INSERT INTO release_request_history
                 (id, release_request_id, release_execution_id, instance_id, scope, action,
                  actor_type, actor_id, actor_name, actor_email, from_status, to_status,
                  detail, created_at)
             SELECT gen_random_uuid()::text, repaired.id, NULL, NULL,
                    'request', 'request_status_changed',
                    'system', 'release_reconciler', 'release_reconciler', NULL,
                    'executing', 'failed',
                    jsonb_build_object('reason', 'reconciled_executionless_request'), NOW()
             FROM repaired",
        )
        .bind(updated_before)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn find_latest_project_release_execution(
        &self,
        org_id: &str,
        project_id: &str,
    ) -> Result<Option<ReleaseExecution>> {
        let row = sqlx::query(
            "SELECT re.id, re.release_request_id, re.status, re.current_batch, re.total_batches,
                    re.next_batch_at, re.strategy_snapshot, re.started_at
             FROM release_executions re
             INNER JOIN release_requests rr ON rr.id = re.release_request_id
             WHERE rr.org_id = $1 AND rr.project_id = $2
             ORDER BY
               CASE WHEN re.status IN ('preparing', 'waiting_start', 'rolling_out', 'paused', 'verifying', 'rollback_in_progress') THEN 0 ELSE 1 END,
               re.started_at DESC
             LIMIT 1",
        )
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut item = row_to_release_execution(&row)?;
        item.instances = self.list_release_execution_instances(&item.id).await?;
        item.summary = summarize_release_execution_instances(&item.instances);
        Ok(Some(item))
    }

    pub async fn update_execution_instance_metric_summary(
        &self,
        instance_id: &str,
        summary: serde_json::Value,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE release_execution_instances
             SET metric_summary = $1, updated_at = NOW()
             WHERE id = $2",
        )
        .bind(summary)
        .bind(instance_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_release_execution_events(
        &self,
        execution_id: &str,
    ) -> Result<Vec<ReleaseExecutionEvent>> {
        let rows = sqlx::query(
            "SELECT id, release_execution_id, instance_id, event_type, payload, created_at
             FROM release_execution_events
             WHERE release_execution_id = $1
             ORDER BY created_at ASC",
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_release_execution_event).collect()
    }

    pub async fn list_release_request_history(
        &self,
        release_request_id: &str,
    ) -> Result<Vec<ReleaseRequestHistoryEntry>> {
        let rows = sqlx::query(
            "SELECT id, release_request_id, release_execution_id, instance_id, scope, action,
                    actor_type, actor_id, actor_name, actor_email, from_status, to_status,
                    detail, created_at
             FROM release_request_history
             WHERE release_request_id = $1
             ORDER BY created_at ASC, id ASC",
        )
        .bind(release_request_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_release_request_history).collect()
    }
}

async fn has_active_release_execution(
    executor: impl PgExecutor<'_>,
    project_id: &str,
    ruleset_name: &str,
    environment_id: &str,
) -> Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
             FROM release_executions e
             JOIN release_requests r ON r.id = e.release_request_id
             WHERE r.project_id = $1
               AND r.ruleset_name = $2
               AND r.environment_id = $3
               AND e.status IN ('preparing', 'waiting_start', 'rolling_out', 'paused',
                                'verifying', 'rollback_in_progress')
         )",
    )
    .bind(project_id)
    .bind(ruleset_name)
    .bind(environment_id)
    .fetch_one(executor)
    .await?;
    Ok(exists)
}
