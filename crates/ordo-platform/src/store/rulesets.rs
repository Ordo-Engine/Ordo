use super::*;
use crate::release::ReleaseContent;

/// Decide whether an optimistic-locked draft save must be rejected as a
/// `conflict`.
///
/// A save conflicts when the sequence the client based its edit on
/// (`expected_seq`) no longer matches the sequence currently stored
/// (`current_seq`) — i.e. someone else saved in the meantime. This is the exact
/// predicate guarding the conditional `UPDATE ... AND draft_seq = $expected_seq`
/// in [`PlatformStore::save_draft_ruleset`]; the database also enforces it
/// atomically via the row lock + guarded update.
fn draft_save_conflicts(current_seq: i64, expected_seq: i64) -> bool {
    current_seq != expected_seq
}

pub(super) async fn lock_release_target(
    executor: impl PgExecutor<'_>,
    project: &str,
    name: &str,
    environment: &str,
) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "ordo-platform:release-target:{project}:{environment}:{name}"
        ))
        .execute(executor)
        .await?;
    Ok(())
}

/// The content released to an environment under one version number: every
/// deployment, and every release request that was not turned down. With `releasing`,
/// the request about to start, only what other releases already sent counts.
pub(super) async fn version_taken_by_other_content(
    executor: impl PgExecutor<'_>,
    project_id: &str,
    ruleset_name: &str,
    environment_id: &str,
    version: &str,
    releasing: Option<&str>,
    content: &ReleaseContent,
) -> Result<bool> {
    let rows = sqlx::query(
        "SELECT d.snapshot, d.concepts
             FROM ruleset_deployments d
             WHERE d.project_id = $1 AND d.ruleset_name = $2 AND d.environment_id = $3
               AND d.version = $4
               AND NOT EXISTS (
                   SELECT 1 FROM release_requests own
                   WHERE own.id = $5
                     AND own.request_snapshot->>'publish_deployment_id' = d.id
               )
             UNION
             SELECT r.request_snapshot->'target_ruleset_snapshot',
                    NULLIF(r.request_snapshot->'concepts', 'null'::jsonb)
             FROM release_requests r
             WHERE r.project_id = $1 AND r.ruleset_name = $2 AND r.environment_id = $3
               AND r.version = $4
               AND r.status NOT IN ('rejected', 'cancelled')
               AND jsonb_typeof(r.request_snapshot->'target_ruleset_snapshot') = 'object'
               AND ($5::text IS NULL OR (r.id <> $5 AND EXISTS (
                   SELECT 1 FROM release_executions e WHERE e.release_request_id = r.id
               )))",
    )
    .bind(project_id)
    .bind(ruleset_name)
    .bind(environment_id)
    .bind(version)
    .bind(releasing)
    .fetch_all(executor)
    .await?;
    for row in rows {
        let snapshot: sqlx::types::Json<JsonValue> = row.try_get(0)?;
        let concepts: Option<sqlx::types::Json<Vec<ReleaseConcept>>> = row.try_get(1)?;
        if !content.is_same_as(&snapshot.0, concepts.as_ref().map(|value| &value.0)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn insert_deployment(
    executor: impl PgExecutor<'_>,
    dep: &RulesetDeployment,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO ruleset_deployments
         (id, project_id, environment_id, ruleset_name, version, release_note, snapshot,
          deployed_at, deployed_by, status, concepts)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&dep.id)
    .bind(&dep.project_id)
    .bind(&dep.environment_id)
    .bind(&dep.ruleset_name)
    .bind(&dep.version)
    .bind(&dep.release_note)
    .bind(sqlx::types::Json(&dep.snapshot))
    .bind(dep.deployed_at)
    .bind(&dep.deployed_by)
    .bind(dep.status.to_string())
    .bind(dep.concepts.as_ref().map(sqlx::types::Json))
    .execute(executor)
    .await?;
    Ok(())
}

/// The latest successful deployment of a ruleset to one environment, optionally only of
/// one version or from before a point in time.
pub(super) async fn find_successful_deployment(
    executor: impl PgExecutor<'_>,
    project_id: &str,
    ruleset_name: &str,
    environment_id: &str,
    version: Option<&str>,
    before: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<Option<RulesetDeployment>> {
    let row = sqlx::query(
        "SELECT d.id, d.project_id, d.environment_id, e.name AS environment_name,
                d.ruleset_name, d.version, d.release_note, d.snapshot, d.concepts,
                d.deployed_at, d.deployed_by, d.status
         FROM ruleset_deployments d
         LEFT JOIN project_environments e ON e.id = d.environment_id
         WHERE d.project_id = $1 AND d.ruleset_name = $2 AND d.environment_id = $3
           AND d.status = 'success'
           AND ($4::text IS NULL OR d.version = $4)
           AND ($5::timestamptz IS NULL OR d.deployed_at < $5)
         ORDER BY d.deployed_at DESC
         LIMIT 1",
    )
    .bind(project_id)
    .bind(ruleset_name)
    .bind(environment_id)
    .bind(version)
    .bind(before)
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(row_to_deployment).transpose()
}

fn extract_ruleset_version(draft: &serde_json::Value) -> Option<String> {
    draft
        .get("config")
        .and_then(|config| config.get("version"))
        .and_then(|version| version.as_str())
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned)
}

impl PlatformStore {
    pub async fn get_ruleset_history(
        &self,
        _org_id: &str,
        project_id: &str,
        ruleset_name: &str,
    ) -> Result<Vec<RulesetHistoryEntry>> {
        let rows = sqlx::query(
            // Cap the read: ruleset_history grows monotonically (a row per edit/
            // publish) and each row carries a full snapshot. Most-recent-first, so
            // the cap returns the newest entries a UI actually shows.
            "SELECT id, ruleset_name, action, source, created_at, author_id, author_email, author_display_name, snapshot
             FROM ruleset_history
             WHERE project_id = $1 AND ruleset_name = $2
             ORDER BY created_at DESC
             LIMIT 500",
        )
        .bind(project_id)
        .bind(ruleset_name)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|r| {
                let source_str: String = r.get("source");
                let snapshot: sqlx::types::Json<JsonValue> = r.get("snapshot");
                Ok(RulesetHistoryEntry {
                    id: r.get("id"),
                    ruleset_name: r.get("ruleset_name"),
                    action: r.get("action"),
                    source: str_to_history_source(&source_str)?,
                    created_at: r.get("created_at"),
                    author_id: r.get("author_id"),
                    author_email: r.get("author_email"),
                    author_display_name: r.get("author_display_name"),
                    snapshot: snapshot.0,
                })
            })
            .collect()
    }

    pub async fn append_ruleset_history(
        &self,
        org_id: &str,
        project_id: &str,
        ruleset_name: &str,
        entries: &[RulesetHistoryEntry],
    ) -> Result<Vec<RulesetHistoryEntry>> {
        for entry in entries {
            sqlx::query(
                "INSERT INTO ruleset_history
                 (id, project_id, ruleset_name, action, source, created_at, author_id, author_email, author_display_name, snapshot)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(&entry.id)
            .bind(project_id)
            .bind(ruleset_name)
            .bind(&entry.action)
            .bind(history_source_to_str(&entry.source))
            .bind(entry.created_at)
            .bind(&entry.author_id)
            .bind(&entry.author_email)
            .bind(&entry.author_display_name)
            .bind(sqlx::types::Json(&entry.snapshot))
            .execute(&self.pool)
            .await?;
        }
        self.get_ruleset_history(org_id, project_id, ruleset_name)
            .await
    }

    pub async fn get_latest_ruleset_history_snapshot(
        &self,
        project_id: &str,
        ruleset_name: &str,
    ) -> Result<Option<(JsonValue, chrono::DateTime<chrono::Utc>, Option<String>)>> {
        let row = sqlx::query(
            "SELECT snapshot, created_at, author_id
             FROM ruleset_history
             WHERE project_id = $1 AND ruleset_name = $2
             ORDER BY created_at DESC
             LIMIT 1",
        )
        .bind(project_id)
        .bind(ruleset_name)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| {
            let snapshot: sqlx::types::Json<JsonValue> = r.get("snapshot");
            (snapshot.0, r.get("created_at"), r.get("author_id"))
        }))
    }

    pub async fn backfill_project_rulesets_from_history(&self) -> Result<u64> {
        let result = sqlx::query(
            "WITH latest_history AS (
                SELECT DISTINCT ON (project_id, ruleset_name)
                    project_id,
                    ruleset_name,
                    snapshot,
                    created_at,
                    author_id
                FROM ruleset_history
                ORDER BY project_id, ruleset_name, created_at DESC
            ),
            latest_publish AS (
                SELECT DISTINCT ON (project_id, ruleset_name)
                    project_id,
                    ruleset_name,
                    created_at,
                    snapshot #>> '{config,version}' AS published_version
                FROM ruleset_history
                WHERE source = 'publish'
                ORDER BY project_id, ruleset_name, created_at DESC
            )
            INSERT INTO project_rulesets (
                id, project_id, name, draft, draft_seq, draft_updated_at, draft_updated_by,
                published_version, published_at, created_at
            )
            SELECT
                gen_random_uuid()::text,
                lh.project_id,
                lh.ruleset_name,
                lh.snapshot,
                1,
                lh.created_at,
                lh.author_id,
                lp.published_version,
                lp.created_at,
                lh.created_at
            FROM latest_history lh
            LEFT JOIN latest_publish lp
              ON lp.project_id = lh.project_id AND lp.ruleset_name = lh.ruleset_name
            WHERE NOT EXISTS (
                SELECT 1 FROM project_rulesets pr
                WHERE pr.project_id = lh.project_id AND pr.name = lh.ruleset_name
            )",
        )
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }

    pub async fn list_draft_rulesets(&self, project_id: &str) -> Result<Vec<ProjectRulesetMeta>> {
        let rows = sqlx::query(
            "SELECT id, project_id, name, draft_seq, draft_updated_at, draft_updated_by,
                    draft #>> '{config,version}' AS draft_version,
                    published_version, published_at, created_at
             FROM project_rulesets WHERE project_id = $1 ORDER BY name",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_ruleset_meta).collect())
    }

    pub async fn get_draft_ruleset(
        &self,
        project_id: &str,
        name: &str,
    ) -> Result<Option<ProjectRuleset>> {
        let row = sqlx::query(
            "SELECT id, project_id, name, draft, draft_seq, draft_updated_at, draft_updated_by,
                    draft #>> '{config,version}' AS draft_version,
                    published_version, published_at, created_at
             FROM project_rulesets WHERE project_id = $1 AND name = $2",
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.as_ref().map(row_to_ruleset))
    }

    pub async fn save_draft_ruleset(
        &self,
        id: &str,
        project_id: &str,
        name: &str,
        draft: &serde_json::Value,
        expected_seq: i64,
        user_id: &str,
    ) -> Result<ProjectRuleset> {
        let incoming_version = extract_ruleset_version(draft);

        // Run the read and the write inside one transaction so the optimistic
        // lock cannot silently lose concurrent edits. `SELECT ... FOR UPDATE`
        // locks the existing row for the lifetime of the transaction, and the
        // UPDATE is additionally guarded by `draft_seq = $expected_seq` so a
        // stale `expected_seq` is rejected atomically (rows affected == 0 ->
        // "conflict", matched by the handler in `ruleset_draft.rs`).
        let mut tx = self.pool.begin().await?;

        let existing = sqlx::query(
            "SELECT id, project_id, name, draft, draft_seq, draft_updated_at, draft_updated_by,
                    draft #>> '{config,version}' AS draft_version,
                    published_version, published_at, created_at
             FROM project_rulesets WHERE project_id = $1 AND name = $2 FOR UPDATE",
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .as_ref()
        .map(row_to_ruleset);

        if let Some(ref existing) = existing {
            if draft_save_conflicts(existing.meta.draft_seq, expected_seq) {
                return Err(anyhow::anyhow!("conflict"));
            }
            if existing.meta.published_version.is_some()
                && incoming_version == existing.meta.published_version
            {
                return Err(anyhow::anyhow!(super::RULESET_VERSION_BUMP_REQUIRED));
            }
            let result = sqlx::query(
                "UPDATE project_rulesets SET
                   draft = $1, draft_seq = draft_seq + 1,
                   draft_updated_at = NOW(), draft_updated_by = $2
                 WHERE project_id = $3 AND name = $4 AND draft_seq = $5",
            )
            .bind(sqlx::types::Json(draft))
            .bind(user_id)
            .bind(project_id)
            .bind(name)
            .bind(expected_seq)
            .execute(&mut *tx)
            .await?;
            if result.rows_affected() == 0 {
                return Err(anyhow::anyhow!("conflict"));
            }
        } else {
            sqlx::query(
                "INSERT INTO project_rulesets
                 (id, project_id, name, draft, draft_seq, draft_updated_at, draft_updated_by, created_at)
                 VALUES ($1, $2, $3, $4, 1, NOW(), $5, NOW())",
            )
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(sqlx::types::Json(draft))
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        Ok(self
            .get_draft_ruleset(project_id, name)
            .await?
            .expect("just upserted"))
    }

    pub async fn delete_draft_ruleset(&self, project_id: &str, name: &str) -> Result<bool> {
        let result =
            sqlx::query("DELETE FROM project_rulesets WHERE project_id = $1 AND name = $2")
                .bind(project_id)
                .bind(name)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mark_ruleset_published(
        &self,
        project_id: &str,
        name: &str,
        version: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE project_rulesets SET published_version = $1, published_at = NOW()
             WHERE project_id = $2 AND name = $3",
        )
        .bind(version)
        .bind(project_id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn version_taken(
        &self,
        project: &str,
        name: &str,
        env: &str,
        version: &str,
        content: &ReleaseContent,
    ) -> Result<bool> {
        version_taken_by_other_content(&self.pool, project, name, env, version, None, content).await
    }

    /// Reserve the number before publishing, including broadcasts without a worker.
    pub(crate) async fn reserve_deployment(
        &self,
        dep: &RulesetDeployment,
        content: &ReleaseContent,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        lock_release_target(
            &mut *tx,
            &dep.project_id,
            &dep.ruleset_name,
            &dep.environment_id,
        )
        .await?;
        if version_taken_by_other_content(
            &mut *tx,
            &dep.project_id,
            &dep.ruleset_name,
            &dep.environment_id,
            &dep.version,
            None,
            content,
        )
        .await?
        {
            return Err(RolloutConflict::Version.into());
        }
        insert_deployment(&mut *tx, dep).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every version number a ruleset was saved, submitted or released with.
    pub async fn list_used_versions(
        &self,
        project_id: &str,
        ruleset_name: &str,
    ) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT version FROM ruleset_deployments WHERE project_id = $1 AND ruleset_name = $2
             UNION
             SELECT version FROM release_requests WHERE project_id = $1 AND ruleset_name = $2
             UNION
             SELECT snapshot #>> '{config,version}' FROM ruleset_history
             WHERE project_id = $1 AND ruleset_name = $2
               AND source IN ('create', 'save', 'restore', 'publish')
               AND snapshot #>> '{config,version}' IS NOT NULL",
        )
        .bind(project_id)
        .bind(ruleset_name)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Give a draft the number its content is released under, unless it was edited since
    /// it was read. Nothing else changes, so editors that have it open stay valid.
    pub async fn renumber_draft(&self, draft: &ProjectRuleset, version: &str) -> Result<()> {
        sqlx::query(
            "UPDATE project_rulesets
             SET draft = jsonb_set(draft, '{config,version}', to_jsonb($4::text))
             WHERE project_id = $1 AND name = $2 AND draft_seq = $3",
        )
        .bind(&draft.meta.project_id)
        .bind(&draft.meta.name)
        .bind(draft.meta.draft_seq)
        .bind(version)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Added at startup and not as a numbered migration, so that the previous release
    /// still starts on this database: sqlx refuses migrations it doesn't know.
    pub(crate) async fn add_deployment_concepts(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        // The API and the worker start at the same time.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('ruleset_deployments.concepts'))")
            .execute(&mut *tx)
            .await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM pg_attribute
                 WHERE attrelid = 'ruleset_deployments'::regclass AND attname = 'concepts'
                   AND NOT attisdropped
             )",
        )
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            sqlx::query("ALTER TABLE ruleset_deployments ADD COLUMN concepts JSONB")
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_deployment(&self, dep: &RulesetDeployment) -> Result<()> {
        insert_deployment(&self.pool, dep).await
    }

    /// What an environment runs: its latest successful deployment of the ruleset.
    pub async fn find_live_deployment(
        &self,
        project_id: &str,
        ruleset_name: &str,
        environment_id: &str,
    ) -> Result<Option<RulesetDeployment>> {
        find_successful_deployment(
            &self.pool,
            project_id,
            ruleset_name,
            environment_id,
            None,
            None,
        )
        .await
    }

    /// The deployment a rollback of `execution` restores.
    pub async fn find_rollback_deployment(
        &self,
        release: &ReleaseRequest,
        execution: &ReleaseExecution,
    ) -> Result<Option<RulesetDeployment>> {
        if let Some(id) = &release.request_snapshot.rollback_deployment_id {
            return self.get_deployment(&release.project_id, id).await;
        }
        // Started before the deployment was noted: look the version up. Only what was
        // deployed before the start counts, or a release that reused the number of the
        // version it replaced would be rolled back to itself.
        let Some(version) = release.rollback_version() else {
            return Ok(None);
        };
        find_successful_deployment(
            &self.pool,
            &release.project_id,
            &release.ruleset_name,
            &release.environment_id,
            Some(version),
            Some(execution.started_at),
        )
        .await
    }

    /// Add the deployment of every finished rollback that has none. Rollbacks used to
    /// lose it: it named the worker as `deployed_by`, which has to be a user, so the
    /// insert failed and the environment still seemed to run the version that had been
    /// rolled back. The id is that of the execution, as for new rollbacks, so this can
    /// run any number of times.
    pub async fn backfill_rollback_deployments(&self) -> Result<u64> {
        let result = sqlx::query(
            "INSERT INTO ruleset_deployments
             (id, project_id, environment_id, ruleset_name, version, release_note, snapshot,
              deployed_at, deployed_by, status, concepts)
             SELECT h.release_execution_id, r.project_id, r.environment_id, r.ruleset_name,
                    restored.version, 'Rollback for release ' || r.id, restored.snapshot,
                    h.created_at, NULL, 'success', restored.concepts
             FROM release_request_history h
             JOIN release_requests r ON r.id = h.release_request_id
             CROSS JOIN LATERAL (
                 SELECT d.version, d.snapshot, d.concepts
                 FROM ruleset_deployments d
                 WHERE d.project_id = r.project_id
                   AND d.ruleset_name = r.ruleset_name
                   AND d.environment_id = r.environment_id
                   AND d.version = h.detail->>'rollback_version'
                   AND d.status = 'success'
                   AND d.deployed_at < h.created_at
                 ORDER BY d.deployed_at DESC
                 LIMIT 1
             ) restored
             WHERE h.action = 'rollback_completed'
               AND h.release_execution_id IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM ruleset_deployments d WHERE d.id = h.release_execution_id
               )
             ON CONFLICT (id) DO NOTHING",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn update_deployment_status(
        &self,
        deployment_id: &str,
        status: DeploymentStatus,
    ) -> Result<()> {
        sqlx::query("UPDATE ruleset_deployments SET status = $1 WHERE id = $2")
            .bind(status.to_string())
            .bind(deployment_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// On startup, mark any deployment that was stuck in 'queued' as 'failed'.
    /// A queued deployment means the platform crashed after persisting the record
    /// but before publishing to NATS.
    pub async fn fail_stuck_queued_deployments(&self) -> Result<u64> {
        let result =
            sqlx::query("UPDATE ruleset_deployments SET status = 'failed' WHERE status = 'queued'")
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected())
    }

    pub async fn list_deployments(
        &self,
        project_id: &str,
        ruleset_name: Option<&str>,
        limit: i64,
    ) -> Result<Vec<RulesetDeployment>> {
        let rows = if let Some(name) = ruleset_name {
            sqlx::query(
                "SELECT d.id, d.project_id, d.environment_id, e.name AS environment_name,
                        d.ruleset_name, d.version, d.release_note, d.snapshot, d.concepts,
                        d.deployed_at, d.deployed_by, d.status
                 FROM ruleset_deployments d
                 LEFT JOIN project_environments e ON e.id = d.environment_id
                 WHERE d.project_id = $1 AND d.ruleset_name = $2
                 ORDER BY d.deployed_at DESC LIMIT $3",
            )
            .bind(project_id)
            .bind(name)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT d.id, d.project_id, d.environment_id, e.name AS environment_name,
                        d.ruleset_name, d.version, d.release_note, d.snapshot, d.concepts,
                        d.deployed_at, d.deployed_by, d.status
                 FROM ruleset_deployments d
                 LEFT JOIN project_environments e ON e.id = d.environment_id
                 WHERE d.project_id = $1
                 ORDER BY d.deployed_at DESC LIMIT $2",
            )
            .bind(project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        rows.into_iter().map(|r| row_to_deployment(&r)).collect()
    }

    pub async fn get_deployment(
        &self,
        project_id: &str,
        deployment_id: &str,
    ) -> Result<Option<RulesetDeployment>> {
        let row = sqlx::query(
            "SELECT d.id, d.project_id, d.environment_id, e.name AS environment_name,
                    d.ruleset_name, d.version, d.release_note, d.snapshot, d.concepts,
                    d.deployed_at, d.deployed_by, d.status
             FROM ruleset_deployments d
             LEFT JOIN project_environments e ON e.id = d.environment_id
             WHERE d.id = $1 AND d.project_id = $2",
        )
        .bind(deployment_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_deployment).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::ReleaseContent;

    #[test]
    fn stale_expected_seq_is_a_conflict() {
        // Client edited based on seq 4 but the row has since advanced to 5:
        // the save must be rejected so the concurrent edit is not lost.
        assert!(draft_save_conflicts(5, 4));
        // Client somehow ahead of the stored row -> also a conflict.
        assert!(draft_save_conflicts(5, 6));
    }

    #[test]
    fn matching_expected_seq_is_not_a_conflict() {
        assert!(!draft_save_conflicts(5, 5));
        assert!(!draft_save_conflicts(0, 0));
    }

    #[test]
    fn extract_ruleset_version_reads_config_version() {
        let draft = serde_json::json!({ "config": { "version": "1.2.3" } });
        assert_eq!(extract_ruleset_version(&draft), Some("1.2.3".to_string()));

        let blank = serde_json::json!({ "config": { "version": "   " } });
        assert_eq!(extract_ruleset_version(&blank), None);

        let missing = serde_json::json!({ "config": {} });
        assert_eq!(extract_ruleset_version(&missing), None);
    }

    #[test]
    fn version_bump_required_message_round_trips_through_anyhow() {
        // save_draft_ruleset raises this via anyhow::anyhow!(...), and the
        // ruleset_draft.rs handler routes it to a 409 by matching the error's
        // rendered text against this exact constant (see its doc comment for
        // why: that match used to be a hand-typed string literal that had
        // already drifted out of sync once, silently downgrading the 409 into
        // a generic 500). Pin the round trip so a refactor can't reintroduce
        // the drift without a test failing here first.
        let err = anyhow::anyhow!(crate::store::RULESET_VERSION_BUMP_REQUIRED);
        assert_eq!(err.to_string(), crate::store::RULESET_VERSION_BUMP_REQUIRED);
    }
}
