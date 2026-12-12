use super::*;

use vp_protocol::types::PlanTask;

impl Engine {
    pub async fn plan_revisions(&self, session_id: &str) -> Result<Vec<PlanRevisionInfo>> {
        let store = self.store.clone();
        let session_id = session_id.to_string();
        let events =
            tokio::task::spawn_blocking(move || store.plan_lifecycle_events(&session_id)).await??;
        Ok(crate::orchestration::revisions_from_events(&events))
    }

    pub async fn revise_team_plan(
        &self,
        session_id: &str,
        plan: TeamPlan,
        reason: &str,
        author: &str,
        expected_revision: Option<u32>,
        max_managers: usize,
    ) -> Result<ReviseTeamPlanResult> {
        self.revise_team_plan_inner(
            session_id,
            plan,
            reason,
            author,
            expected_revision,
            max_managers,
            true,
        )
        .await
    }

    /// Leader in-run revision: append new tasks to the stored plan without
    /// requiring quiescence. Active/completed tasks are never rewritten; the
    /// new tasks enter the normal scheduler/Worker/Verifier/Integrator path.
    pub async fn append_plan_tasks_in_run(
        &self,
        session_id: &str,
        tasks: Vec<PlanTask>,
        reason: &str,
        expected_revision: Option<u32>,
        max_managers: usize,
    ) -> Result<ReviseTeamPlanResult> {
        if tasks.is_empty() || tasks.len() > 5 {
            anyhow::bail!("a run revision may add 1-5 tasks");
        }
        let current = self
            .get_team_plan(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("session has no TeamPlan to revise"))?;
        let queued = self.task_queue(None, Some(session_id.to_string())).await?;
        let terminal =
            |status: &str| matches!(status, "completed" | "failed" | "cancelled" | "skipped");
        let mut new_ids = std::collections::HashSet::new();
        for task in &tasks {
            let id = task.id.trim();
            if id.is_empty() || !new_ids.insert(id.to_string()) {
                anyhow::bail!("new task ids must be non-empty and unique");
            }
            if current.tasks.iter().any(|existing| existing.id == id) {
                anyhow::bail!("task id already exists in the plan: {id}");
            }
            if task.write_scope.is_empty() {
                anyhow::bail!("new task {id} must declare a non-empty write scope");
            }
            let scope = task
                .write_scope
                .iter()
                .map(|scope| crate::agent::normalize_scope(scope))
                .collect::<Vec<_>>();
            for existing in &current.tasks {
                let status = queued
                    .tasks
                    .iter()
                    .find(|row| row.task_id == existing.id)
                    .map(|row| row.status.as_str())
                    .unwrap_or("pending");
                if terminal(status) {
                    continue;
                }
                if crate::agent::scopes_overlap(&scope, &existing.write_scope) {
                    anyhow::bail!(
                        "new task {id} overlaps the non-terminal task {} write scope",
                        existing.id
                    );
                }
            }
        }
        let mut plan = current;
        plan.tasks.extend(tasks);
        self.revise_team_plan_inner(
            session_id,
            plan,
            reason,
            "leader",
            expected_revision,
            max_managers,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn revise_team_plan_inner(
        &self,
        session_id: &str,
        plan: TeamPlan,
        reason: &str,
        author: &str,
        expected_revision: Option<u32>,
        max_managers: usize,
        require_quiescent: bool,
    ) -> Result<ReviseTeamPlanResult> {
        let reason = reason.trim();
        if reason.is_empty()
            || reason.chars().count() > vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS
        {
            anyhow::bail!("revision reason must be 1-1000000 chars");
        }
        let author = author.trim();
        if author.is_empty() || author.chars().count() > 80 {
            anyhow::bail!("revision author must be 1-80 chars");
        }
        let session_id = session_id.to_string();
        let store = self.store.clone();
        let session = tokio::task::spawn_blocking({
            let store = store.clone();
            let session_id = session_id.clone();
            move || store.get_session(&session_id)
        })
        .await??
        .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        if require_quiescent {
            crate::ensure_session_quiescent(&session, "revise the team plan")?;
        } else if matches!(session.status.as_str(), "imported" | "landed") {
            anyhow::bail!("cannot revise {} sessions", session.status);
        }
        let current_raw = tokio::task::spawn_blocking({
            let store = store.clone();
            let session_id = session_id.clone();
            move || store.get_team_plan(&session_id)
        })
        .await??;
        let current: TeamPlan = current_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .ok_or_else(|| anyhow::anyhow!("session has no TeamPlan to revise"))?;
        let tasks = tokio::task::spawn_blocking({
            let store = store.clone();
            let session_id = session_id.clone();
            move || store.list_plan_tasks(None, Some(&session_id))
        })
        .await??;
        let events = self.recent_events(&session_id, 5_000).await?;
        // The store count is authoritative; the recent-event window is only a
        // bounded status fallback and must never number revisions.
        let current_revision = self.current_plan_revision(&session_id).await?;
        if let Some(expected) = expected_revision
            && expected != current_revision
        {
            anyhow::bail!(
                "PLAN_REVISION_CONFLICT: plan revision conflict: expected {expected}, current {current_revision}"
            );
        }
        crate::agent::validate_team_plan(&plan, max_managers)?;
        let statuses = crate::orchestration::status_map(&current, &tasks, &events);
        crate::orchestration::ensure_revision_safe(&current, &plan, &statuses)?;
        let diff = crate::orchestration::diff_plan(&current, &plan);
        let revision = current_revision.saturating_add(1);
        let snapshot = self.pin_plan_snapshot(&session, &plan, revision).await?;
        let snapshot_json = serde_json::to_string(&snapshot)?;
        let payload = serde_json::json!({
            "plan": plan,
            "revision": revision,
            "reason": reason,
            "author": author,
            "task_count": plan.tasks.len(),
            "added": diff.added,
            "removed": diff.removed,
            "changed": diff.changed,
            "runtime_snapshot": snapshot,
        });
        let plan_json = serde_json::to_string(&plan)?;
        let expected_at_write = current_revision;
        let event = tokio::task::spawn_blocking({
            let store = store.clone();
            let session_id = session_id.clone();
            let plan_json = plan_json.clone();
            let payload = payload.clone();
            let snapshot_json = snapshot_json.clone();
            move || {
                store.compare_and_set_team_plan_revision_with_runtime_snapshot_and_event(
                    &session_id,
                    &plan_json,
                    "team_plan.revised",
                    payload,
                    Some(&snapshot_json),
                    expected_at_write,
                )
            }
        })
        .await??
        .ok_or_else(|| {
            anyhow::anyhow!(
                "PLAN_REVISION_CONFLICT: plan revision conflict: revision {current_revision} was written concurrently"
            )
        })?;
        let _ = self.events.send(event.clone());
        self.scheduler.sync_plan(&session, &plan).await?;
        Ok(ReviseTeamPlanResult {
            revision: PlanRevisionInfo {
                revision,
                seq: event.seq,
                kind: event.kind,
                reason: Some(reason.to_string()),
                author: author.to_string(),
                task_count: plan.tasks.len(),
                added: diff.added,
                removed: diff.removed,
                changed: diff.changed,
                created_at: event.created_at,
            },
            plan,
        })
    }

    pub async fn plan_revision_detail(
        &self,
        session_id: &str,
        revision: u32,
    ) -> Result<PlanRevisionDetailResult> {
        let store = self.store.clone();
        let session_id_owned = session_id.to_string();
        let events =
            tokio::task::spawn_blocking(move || store.plan_lifecycle_events(&session_id_owned))
                .await??;
        let revisions = crate::orchestration::revisions_from_events(&events);
        let info = revisions
            .iter()
            .find(|candidate| candidate.revision == revision)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("plan revision {revision} not found"))?;
        let plan = events
            .iter()
            .filter(|event| {
                matches!(
                    event.kind.as_str(),
                    "team_plan.submitted" | "team_plan.revised"
                )
            })
            .filter(|event| {
                event
                    .payload
                    .get("revision")
                    .and_then(serde_json::Value::as_u64)
                    .map(|value| value as u32)
                    .unwrap_or_else(|| {
                        revisions
                            .iter()
                            .find(|candidate| candidate.seq == event.seq)
                            .map(|candidate| candidate.revision)
                            .unwrap_or(0)
                    })
                    == revision
            })
            .find_map(crate::orchestration::plan::plan_from_event)
            .ok_or_else(|| anyhow::anyhow!("plan revision {revision} has no stored plan"))?;
        Ok(PlanRevisionDetailResult {
            revision: info,
            plan,
        })
    }

    pub async fn restore_team_plan_revision(
        &self,
        session_id: &str,
        revision: u32,
        reason: &str,
        expected_revision: Option<u32>,
        max_managers: usize,
    ) -> Result<ReviseTeamPlanResult> {
        let detail = self.plan_revision_detail(session_id, revision).await?;
        self.revise_team_plan(
            session_id,
            detail.plan,
            reason,
            "user",
            expected_revision,
            max_managers,
        )
        .await
    }

    pub async fn edit_plan_task(
        &self,
        session_id: &str,
        task: vp_protocol::types::PlanTask,
        reason: &str,
        expected_revision: Option<u32>,
        max_managers: usize,
    ) -> Result<ReviseTeamPlanResult> {
        let current = self
            .get_team_plan(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("session has no TeamPlan to edit"))?;
        let mut plan = current.clone();
        let index = plan
            .tasks
            .iter()
            .position(|candidate| candidate.id == task.id)
            .ok_or_else(|| anyhow::anyhow!("task not found in plan: {}", task.id))?;
        plan.tasks[index] = task;
        self.revise_team_plan(
            session_id,
            plan,
            reason,
            "user",
            expected_revision,
            max_managers,
        )
        .await
    }

    /// Operator/internal plan write. It intentionally replaces the stored
    /// plan; the Leader tool surface uses [`Engine::submit_team_plan`] and the
    /// explicit revision path instead.
    pub async fn set_team_plan(&self, session_id: &str, plan: &TeamPlan) -> Result<()> {
        self.persist_team_plan(session_id, plan, false).await
    }

    /// First Leader submission for a session. A session has exactly one
    /// baseline `team_plan.submitted`; a second submission is rejected with a
    /// typed error so the task projection (attempts/completed rows) cannot be
    /// silently reset. Changing a plan requires the explicit revision path.
    pub async fn submit_team_plan(&self, session_id: &str, plan: &TeamPlan) -> Result<()> {
        self.persist_team_plan(session_id, plan, true).await
    }

    async fn persist_team_plan(
        &self,
        session_id: &str,
        plan: &TeamPlan,
        require_absent: bool,
    ) -> Result<()> {
        if require_absent && self.get_team_plan(session_id).await?.is_some() {
            anyhow::bail!(
                "PLAN_REVISION_REQUIRED: session {session_id} already has a TeamPlan; submit_team_plan cannot replace it without an explicit revision"
            );
        }
        let store = self.store.clone();
        let id = session_id.to_string();
        let json = serde_json::to_string(plan)?;
        let loaded = {
            let store = store.clone();
            let id = id.clone();
            tokio::task::spawn_blocking(move || store.get_session(&id)).await??
        }
        .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        if loaded.status == "imported" {
            anyhow::bail!("imported sessions are read-only archives");
        }
        let revision = self
            .current_plan_revision(session_id)
            .await?
            .saturating_add(1);
        let snapshot = self.pin_plan_snapshot(&loaded, plan, revision).await?;
        let snapshot_json = serde_json::to_string(&snapshot)?;
        let event = if require_absent {
            tokio::task::spawn_blocking({
                let store = store.clone();
                let id = id.clone();
                let json = json.clone();
                let snapshot_json = snapshot_json.clone();
                move || {
                    store.set_team_plan_if_absent_with_runtime_snapshot_and_event(
                        &id,
                        &json,
                        Some(&snapshot_json),
                    )
                }
            })
            .await??
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "PLAN_REVISION_REQUIRED: session {session_id} already has a TeamPlan; submit_team_plan cannot replace it without an explicit revision"
                )
            })?
        } else {
            tokio::task::spawn_blocking(move || {
                store.set_team_plan_with_runtime_snapshot_and_event(
                    &id,
                    &json,
                    Some(&snapshot_json),
                )
            })
            .await??
        };
        let _ = self.events.send(event);
        let store = self.store.clone();
        let id = session_id.to_string();
        let session = tokio::task::spawn_blocking(move || store.get_session(&id))
            .await??
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        self.scheduler.sync_plan(&session, plan).await?;
        Ok(())
    }

    pub async fn get_team_plan(&self, session_id: &str) -> Result<Option<TeamPlan>> {
        let store = self.store.clone();
        let id = session_id.to_string();
        let raw = tokio::task::spawn_blocking(move || store.get_team_plan(&id)).await??;
        Ok(raw.and_then(|json| serde_json::from_str(&json).ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use vp_protocol::types::{PlanDepartment, PlanTask};

    fn task(id: &str, deps: Vec<String>) -> PlanTask {
        PlanTask {
            id: id.into(),
            department: "impl".into(),
            title: id.into(),
            kind: "coding".into(),
            priority: 0,
            profile: None,
            deps,
            write_scope: vec![format!("src/{id}")],
            acceptance: vec!["done".into()],
            token_budget: None,
            cost_budget_usd: None,
            parent_task_id: None,
            fanout_key: None,
            fanout_join_for: None,
        }
    }

    fn plan() -> TeamPlan {
        TeamPlan {
            goal: "plan revision".into(),
            departments: vec![PlanDepartment {
                name: "impl".into(),
                manager_title: "Implementation".into(),
                profile: "coding".into(),
                objective: "build".into(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![task("T1", vec![])],
        }
    }

    #[tokio::test]
    async fn resubmission_requires_revision_and_revision_preserves_completed_tasks() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("plans"))
            .unwrap();
        let session = store.create_session(&project.id, "resubmit").unwrap();
        let engine = Engine::new(store.clone());

        let original = plan();
        engine
            .submit_team_plan(&session.id, &original)
            .await
            .unwrap();
        let plan_seq = store
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        store
            .claim_plan_tasks_with_events(&session.id, plan_seq, &["T1".into()])
            .unwrap();
        store
            .finish_plan_task(&session.id, plan_seq, "T1", "completed", None)
            .unwrap()
            .unwrap();
        store
            .append_event(
                &session.id,
                "plan_task.finished",
                serde_json::json!({
                    "task_id": "T1",
                    "task_status": "completed",
                    "summary": "done",
                }),
            )
            .unwrap();
        let lifecycle_before = store.plan_lifecycle_events(&session.id).unwrap().len();
        assert_eq!(lifecycle_before, 1);

        let error = engine
            .submit_team_plan(&session.id, &original)
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("PLAN_REVISION_REQUIRED"),
            "{error}"
        );
        assert_eq!(
            store.plan_lifecycle_events(&session.id).unwrap().len(),
            lifecycle_before,
            "a rejected submission must not append team_plan.submitted"
        );
        let t1 = store
            .list_plan_tasks(None, Some(&session.id))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == "T1")
            .unwrap();
        assert_eq!(t1.status, "completed");
        assert_eq!(t1.attempts, 1);

        let mut revised = original.clone();
        revised.goal = "plan revision with follow-up".into();
        revised.tasks.push(task("T2", vec!["T1".into()]));
        let result = engine
            .revise_team_plan(&session.id, revised, "add a follow-up", "user", Some(1), 4)
            .await
            .unwrap();
        assert_eq!(result.revision.revision, 2);
        assert_eq!(engine.plan_revisions(&session.id).await.unwrap().len(), 2);

        let tasks = store.list_plan_tasks(None, Some(&session.id)).unwrap();
        let t1 = tasks.iter().find(|task| task.task_id == "T1").unwrap();
        assert_eq!(t1.status, "completed");
        assert_eq!(t1.attempts, 1);
        let t2 = tasks.iter().find(|task| task.task_id == "T2").unwrap();
        assert_eq!(t2.status, "pending");

        let error = engine
            .submit_team_plan(&session.id, &original)
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("PLAN_REVISION_REQUIRED"),
            "{error}"
        );
        assert_eq!(store.plan_lifecycle_events(&session.id).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn readding_a_removed_task_starts_a_fresh_projection() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("plans"))
            .unwrap();
        let session = store.create_session(&project.id, "re-add").unwrap();
        let engine = Engine::new(store.clone());
        let original = plan();
        engine
            .submit_team_plan(&session.id, &original)
            .await
            .unwrap();
        let plan_seq = store
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        store
            .claim_plan_tasks_with_events(&session.id, plan_seq, &["T1".into()])
            .unwrap();
        store
            .finish_plan_task(&session.id, plan_seq, "T1", "failed", Some("first attempt"))
            .unwrap()
            .unwrap();
        store
            .append_event(
                &session.id,
                "plan_task.finished",
                serde_json::json!({
                    "task_id": "T1",
                    "task_status": "failed",
                    "summary": "first attempt",
                }),
            )
            .unwrap();

        let without_t1 = TeamPlan {
            goal: original.goal.clone(),
            departments: original.departments.clone(),
            tasks: vec![task("T2", vec![])],
        };
        engine
            .revise_team_plan(&session.id, without_t1, "remove T1", "user", Some(1), 4)
            .await
            .unwrap();
        engine
            .revise_team_plan(
                &session.id,
                original.clone(),
                "re-add T1",
                "user",
                Some(2),
                4,
            )
            .await
            .unwrap();

        let t1 = store
            .list_plan_tasks(None, Some(&session.id))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == "T1")
            .expect("re-added T1");
        assert_eq!(
            t1.status, "pending",
            "a re-added task must not inherit its old failed/cancelled terminal status"
        );
        assert_eq!(t1.attempts, 0);
        assert!(t1.last_error.is_none());
    }
}

#[cfg(test)]
mod in_run_revision_tests {
    use super::*;
    use tempfile::TempDir;
    use vp_protocol::types::{PlanDepartment, TeamPlan};

    async fn fixture() -> (TempDir, Engine, vp_protocol::types::Session) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        std::fs::write(repo.path().join("README.md"), "revision\n").unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "README.md"],
            vec![
                "-c",
                "user.name=Revision Test",
                "-c",
                "user.email=revision@example.test",
                "commit",
                "-q",
                "-m",
                "initial",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(repo.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .store()
            .add_project(repo.path().to_str().unwrap(), Some("revision"))
            .unwrap();
        let session = engine
            .create_session(project.id, "revision".into(), None)
            .await
            .unwrap();
        let plan = TeamPlan {
            goal: "revision".into(),
            departments: vec![PlanDepartment {
                name: "Core".into(),
                manager_title: "Core Manager".into(),
                profile: "coding".into(),
                objective: "implement".into(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![PlanTask {
                id: "T1".into(),
                department: "Core".into(),
                title: "First".into(),
                kind: "coding".into(),
                priority: 0,
                profile: None,
                deps: Vec::new(),
                write_scope: vec!["src/a.rs".into()],
                acceptance: vec!["tests pass".into()],
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        };
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        engine
            .update_session_status(&session.id, "running")
            .await
            .unwrap();
        (data, engine, session)
    }

    fn new_task(id: &str, path: &str) -> PlanTask {
        PlanTask {
            id: id.into(),
            department: "Core".into(),
            title: format!("Follow-up {id}"),
            kind: "coding".into(),
            priority: 0,
            profile: None,
            deps: Vec::new(),
            write_scope: vec![path.into()],
            acceptance: vec!["tests pass".into()],
            token_budget: None,
            cost_budget_usd: None,
            parent_task_id: None,
            fanout_key: None,
            fanout_join_for: None,
        }
    }

    #[tokio::test]
    async fn appends_tasks_while_running_without_touching_existing_tasks() {
        let (_data, engine, session) = fixture().await;
        let result = engine
            .append_plan_tasks_in_run(
                &session.id,
                vec![new_task("T2", "src/b.rs")],
                "discovered a follow-up",
                Some(1),
                5,
            )
            .await
            .unwrap();
        assert_eq!(result.revision.revision, 2);
        assert_eq!(result.revision.added, vec!["T2"]);
        assert_eq!(result.plan.tasks.len(), 2);
        assert_eq!(result.plan.tasks[0].id, "T1");
        assert_eq!(result.plan.tasks[1].id, "T2");
        assert!(
            engine
                .list_events(session.id, 0, 200)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == "team_plan.revised"
                    && event.payload["author"] == "leader")
        );
    }

    #[tokio::test]
    async fn plan_completion_requires_every_task_to_be_successful_or_skipped() {
        let (_data, engine, session) = fixture().await;
        assert!(!engine.plan_is_complete(&session.id).await.unwrap());
        engine
            .update_session_status(&session.id, "idle")
            .await
            .unwrap();
        engine.skip_plan_task(&session.id, "T1").await.unwrap();
        assert!(engine.plan_is_complete(&session.id).await.unwrap());
    }

    #[tokio::test]
    async fn rejects_stale_revision_scope_overlap_and_existing_ids() {
        let (_data, engine, session) = fixture().await;
        assert!(
            engine
                .append_plan_tasks_in_run(
                    &session.id,
                    vec![new_task("T2", "src/b.rs")],
                    "stale",
                    Some(99),
                    5,
                )
                .await
                .is_err()
        );
        assert!(
            engine
                .append_plan_tasks_in_run(
                    &session.id,
                    vec![new_task("T2", "src/a.rs")],
                    "overlap",
                    None,
                    5,
                )
                .await
                .is_err()
        );
        assert!(
            engine
                .append_plan_tasks_in_run(
                    &session.id,
                    vec![new_task("T1", "src/b.rs")],
                    "duplicate",
                    None,
                    5,
                )
                .await
                .is_err()
        );
    }
}
