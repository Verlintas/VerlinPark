use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use tempfile::TempDir;
    use vp_protocol::types::{
        ProgramCreateParams, ProgramMilestoneCreateParams, ProgramMilestoneUpdateParams,
        ProgramReplayParams, ProgramStatusParams, ProgramUpdateParams, Project,
    };
    use vp_store::Store;

    fn setup() -> (TempDir, Engine, Project) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("programs"))
            .unwrap();
        (data, Engine::new(store), project)
    }

    fn policy() -> ProgramPolicy {
        ProgramPolicy {
            auto_dispatch: true,
            max_attempts: 2,
            retry_backoff_secs: 60,
            dependency_failure: DependencyFailurePolicy::Block,
            token_budget: None,
            cost_budget_usd: None,
            max_parallel_milestones: 2,
        }
    }

    async fn create_program(engine: &Engine, project: &Project) -> Program {
        engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Ship a multi-session program".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap()
    }

    async fn add_milestone(
        engine: &Engine,
        program: &Program,
        title: &str,
        deps: Vec<String>,
    ) -> ProgramMilestone {
        engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: title.into(),
                objective: format!("Deliver {title}."),
                acceptance: vec!["the deliverable is verified".into()],
                deps,
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap()
    }

    async fn attach_completed_plan(
        engine: &Engine,
        controller: &ProgramController,
        program: &Program,
        milestone: &ProgramMilestone,
    ) -> Session {
        let store = engine.store().clone();
        let session = store
            .create_session(&program.project_id, "milestone session")
            .unwrap();
        store.update_session_status(&session.id, "idle").unwrap();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        let plan = milestone_plan(program, &claimed);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = store
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        store
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        store
            .finish_plan_task(
                &session.id,
                seq,
                "T1",
                "completed",
                Some("verified and merged"),
            )
            .unwrap();
        session
    }

    async fn attach_failed_plan(
        engine: &Engine,
        controller: &ProgramController,
        program: &Program,
        milestone: &ProgramMilestone,
        detail: &str,
    ) -> Session {
        let store = engine.store().clone();
        let session = store
            .create_session(&program.project_id, "failing milestone")
            .unwrap();
        store.update_session_status(&session.id, "idle").unwrap();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        let plan = milestone_plan(program, &claimed);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = store
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        store
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        store
            .finish_plan_task(&session.id, seq, "T1", "failed", Some(detail))
            .unwrap();
        session
    }

    #[tokio::test]
    async fn lifecycle_ready_claim_verify_complete_and_program_completion() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        assert_eq!(program.status, ProgramStatus::Active);
        let first = add_milestone(&engine, &program, "Foundation", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Integration", vec![first.id.clone()]).await;
        assert_eq!(first.status, ProgramMilestoneStatus::Pending);
        assert_eq!(second.key, "2");

        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let first = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, ProgramMilestoneStatus::Ready);
        assert_eq!(second.status, ProgramMilestoneStatus::Pending);

        let candidates = controller.ready_candidates(None, 10).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].milestone.id, first.id);

        let claimed = controller.claim_start(&first.id).unwrap().unwrap();
        assert_eq!(claimed.status, ProgramMilestoneStatus::Running);
        assert_eq!(claimed.attempts, 1);
        assert!(claimed.session_id.is_none());
        // The atomic claim prevents a second session launch.
        assert!(controller.claim_start(&first.id).unwrap().is_none());

        let session = engine.store().create_session(&project.id, "first").unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        let attached = controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        assert_eq!(attached.session_id.as_deref(), Some(session.id.as_str()));
        let plan = milestone_plan(&program, &attached);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = engine
            .store()
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        engine
            .store()
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        engine
            .store()
            .finish_plan_task(
                &session.id,
                seq,
                "T1",
                "completed",
                Some("verified and integrated"),
            )
            .unwrap();

        controller.reconcile(None).await.unwrap();
        let first = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, ProgramMilestoneStatus::Verifying);
        controller.reconcile(None).await.unwrap();
        let first = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, ProgramMilestoneStatus::Completed);
        assert!(first.result.is_some());
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Active);

        controller.reconcile(None).await.unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(second.status, ProgramMilestoneStatus::Ready);
        let _ = attach_completed_plan(&engine, &controller, &program, &second).await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(second.status, ProgramMilestoneStatus::Completed);
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Completed);
        assert!(program.completed_at.is_some());
    }

    #[tokio::test]
    async fn completed_plan_with_a_merged_integrator_entry_completes() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Merged work", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        let session = attach_completed_plan(&engine, &controller, &program, &milestone).await;
        let entry = engine
            .store()
            .enqueue_merge(
                &session.id,
                "agent-1",
                "Worker",
                Some("T1"),
                "verlinpark/session/task",
                "commit",
                "base",
                Some("test entry"),
            )
            .unwrap();
        engine
            .store()
            .update_merge_queue_entry(&entry.id, "merged", Some("integrator: merged"))
            .unwrap()
            .expect("entry updated");

        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            milestone.status,
            ProgramMilestoneStatus::Completed,
            "a real Integrator merge must count as clean integration evidence: {milestone:?}"
        );
    }

    #[tokio::test]
    async fn skipped_plan_task_blocks_the_milestone_instead_of_completing() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Skipped work", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        let store = engine.store().clone();
        let session = store
            .create_session(&program.project_id, "skipped milestone")
            .unwrap();
        store.update_session_status(&session.id, "idle").unwrap();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        engine
            .set_team_plan(&session.id, &milestone_plan(&program, &claimed))
            .await
            .unwrap();
        engine.skip_plan_task(&session.id, "T1").await.unwrap();

        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            milestone.status,
            ProgramMilestoneStatus::Blocked,
            "an explicitly skipped task must not complete the milestone: {milestone:?}"
        );
    }

    #[tokio::test]
    async fn landed_session_still_completes_its_completed_milestone() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Landed work", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        let session = attach_completed_plan(&engine, &controller, &program, &milestone).await;
        engine
            .store()
            .update_session_status(&session.id, "landed")
            .unwrap();

        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            milestone.status,
            ProgramMilestoneStatus::Completed,
            "a landed session must not freeze a completed milestone: {milestone:?}"
        );
    }

    #[tokio::test]
    async fn pause_stops_new_dispatch_but_resume_restores_ready_work() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Paused work", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&milestone.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Ready
        );
        engine
            .pause_program(vp_protocol::types::ProgramActionParams {
                program_id: program.id.clone(),
                reason: Some("operator pause".into()),
            })
            .await
            .unwrap();
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
        assert!(
            controller.claim_start(&milestone.id).unwrap().is_none(),
            "a paused program must reject even a manual claim"
        );
        engine
            .resume_program(vp_protocol::types::ProgramActionParams {
                program_id: program.id.clone(),
                reason: None,
            })
            .await
            .unwrap();
        assert_eq!(controller.ready_candidates(None, 10).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn transient_failure_schedules_backoff_and_manual_retry_resets_attempts() {
        let (_dir, engine, project) = setup();
        let mut program_policy = policy();
        program_policy.retry_backoff_secs = 3_600;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Retry a milestone".into(),
                policy: Some(program_policy),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let milestone = add_milestone(&engine, &program, "Retry me", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let _ =
            attach_failed_plan(&engine, &controller, &program, &milestone, "tests failed").await;
        controller.reconcile(None).await.unwrap();
        let failed = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(failed.status, ProgramMilestoneStatus::Failed);
        assert!(failed.next_attempt_at.is_some());
        assert_eq!(failed.last_error.as_deref(), Some("tests failed"));
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
        let events = engine
            .store()
            .list_program_events(&program.id, Some(100))
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.kind == "program.milestone.failed")
        );
        assert!(
            events
                .iter()
                .any(|event| event.kind == "program.milestone.retried")
        );

        engine
            .retry_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: milestone.id.clone(),
                reason: Some("operator retry".into()),
            })
            .await
            .unwrap();
        let retried = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(retried.status, ProgramMilestoneStatus::Pending);
        assert_eq!(retried.attempts, 0);
        assert!(retried.next_attempt_at.is_none());
        controller.reconcile(None).await.unwrap();
        assert_eq!(controller.ready_candidates(None, 10).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn exhausted_attempts_block_and_dependency_policy_blocks_dependents() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let first = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "Fails permanently".into(),
                objective: "fail".into(),
                acceptance: vec!["never".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(1),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let second = add_milestone(
            &engine,
            &program,
            "Depends on failure",
            vec![first.id.clone()],
        )
        .await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let _ = attach_failed_plan(&engine, &controller, &program, &first, "boom").await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let first = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, ProgramMilestoneStatus::Blocked);
        assert_eq!(second.status, ProgramMilestoneStatus::Blocked);
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Failed);
        assert!(program.reason.unwrap().contains("blocked"));
    }

    #[tokio::test]
    async fn dependency_cancel_policy_cancels_dependents() {
        let (_dir, engine, project) = setup();
        let mut program_policy = policy();
        program_policy.dependency_failure = DependencyFailurePolicy::Cancel;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Cancel dependents".into(),
                policy: Some(program_policy),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "Root".into(),
                objective: "root".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(1),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let second = add_milestone(&engine, &program, "Child", vec![first.id.clone()]).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let _ = attach_failed_plan(&engine, &controller, &program, &first, "boom").await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let first = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, ProgramMilestoneStatus::Blocked);
        assert_eq!(second.status, ProgramMilestoneStatus::Cancelled);
    }

    #[tokio::test]
    async fn dependency_retry_policy_leaves_dependents_pending_without_spinning() {
        let (_dir, engine, project) = setup();
        let mut program_policy = policy();
        program_policy.dependency_failure = DependencyFailurePolicy::Retry;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Retry dependencies".into(),
                policy: Some(program_policy),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "Root".into(),
                objective: "root".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(1),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let second = add_milestone(&engine, &program, "Child", vec![first.id.clone()]).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let _ = attach_failed_plan(&engine, &controller, &program, &first, "boom").await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&first.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Blocked
        );
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&second.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Pending
        );
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
        engine
            .retry_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: first.id.clone(),
                reason: None,
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let candidates = controller.ready_candidates(None, 10).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].milestone.id, first.id);
    }

    #[tokio::test]
    async fn program_budget_exhaustion_blocks_work_and_fails_closed() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Budgeted program".into(),
                policy: Some(policy()),
                token_budget: Some(100),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Spender", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Should not run", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let session = engine
            .store()
            .create_session_with_limits(&project.id, "spend", Some(100), None, None)
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        let claimed = controller.claim_start(&first.id).unwrap().unwrap();
        let _ = claimed;
        controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        engine
            .store()
            .add_session_usage(&session.id, 90, 30)
            .unwrap();
        engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: first.id.clone(),
                reason: Some("settled".into()),
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(second.status, ProgramMilestoneStatus::Blocked);
        assert!(second.last_error.unwrap().contains("budget"));
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Failed);
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
    }

    #[tokio::test]
    async fn milestone_budget_exhaustion_blocks_instead_of_retrying() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Milestone budget".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let milestone = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "Budgeted milestone".into(),
                objective: "spend".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(5),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: Some(100),
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let session = engine.store().create_session(&project.id, "spend").unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        let plan = milestone_plan(&program, &claimed);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = engine
            .store()
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        engine
            .store()
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        engine
            .store()
            .finish_plan_task(&session.id, seq, "T1", "failed", Some("budget stop"))
            .unwrap();
        engine
            .store()
            .add_session_usage(&session.id, 80, 40)
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(milestone.status, ProgramMilestoneStatus::Blocked);
        assert!(milestone.last_error.unwrap().contains("budget"));
        assert!(milestone.next_attempt_at.is_none());
    }

    #[tokio::test]
    async fn parallel_milestones_receive_disjoint_program_allowances() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Shared program budget".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "First", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed_first = controller.claim_start(&first.id).unwrap().unwrap();
        let first_budget = controller
            .budget_for_start(&program, &claimed_first)
            .unwrap();
        let claimed_second = controller.claim_start(&second.id).unwrap().unwrap();
        let second_budget = controller
            .budget_for_start(&program, &claimed_second)
            .unwrap();

        assert_eq!(first_budget.token_budget, Some(5_000));
        assert_eq!(second_budget.token_budget, Some(5_000));
        let granted = first_budget.token_budget.unwrap() + second_budget.token_budget.unwrap();
        assert!(
            granted <= 10_000,
            "parallel milestones were granted {granted} of a 10,000-token program"
        );
        assert_eq!(controller.reserved_for_program(&program.id).tokens, granted);
    }

    #[tokio::test]
    async fn parallel_milestones_share_a_cost_budget() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Shared USD budget".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: Some(4.0),
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "First", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed_first = controller.claim_start(&first.id).unwrap().unwrap();
        let first_budget = controller
            .budget_for_start(&program, &claimed_first)
            .unwrap();
        let claimed_second = controller.claim_start(&second.id).unwrap().unwrap();
        let second_budget = controller
            .budget_for_start(&program, &claimed_second)
            .unwrap();

        assert!((first_budget.cost_budget_usd.unwrap() - 2.0).abs() < 1e-9);
        assert!((second_budget.cost_budget_usd.unwrap() - 2.0).abs() < 1e-9);
        let granted =
            first_budget.cost_budget_usd.unwrap() + second_budget.cost_budget_usd.unwrap();
        assert!(
            granted <= 4.0 + 1e-9,
            "parallel milestones were granted ${granted} of a $4.00 program"
        );
        assert!((controller.reserved_for_program(&program.id).cost_usd - granted).abs() < 1e-9);
    }

    #[tokio::test]
    async fn retry_receives_only_the_unreserved_program_remainder() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Retry remainder".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Retried", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Still running", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed_first = controller.claim_start(&first.id).unwrap().unwrap();
        let first_budget = controller
            .budget_for_start(&program, &claimed_first)
            .unwrap();
        assert_eq!(first_budget.token_budget, Some(5_000));
        let claimed_second = controller.claim_start(&second.id).unwrap().unwrap();
        let second_budget = controller
            .budget_for_start(&program, &claimed_second)
            .unwrap();
        assert_eq!(second_budget.token_budget, Some(5_000));

        // Settle the first attempt at 4,000 tokens, then fail it. Its grant is
        // released, but the sibling's 5,000-token grant is still held.
        let session = engine
            .store()
            .create_session_with_limits(&project.id, "first attempt", Some(5_000), None, None)
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        engine
            .store()
            .add_session_usage(&session.id, 3_000, 1_000)
            .unwrap();
        controller
            .fail_start(&program, &claimed_first, "attempt failed")
            .unwrap();
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 5_000);

        let retry = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(retry.status, ProgramMilestoneStatus::Failed);
        let retry_budget = controller.budget_for_start(&program, &retry).unwrap();
        assert_eq!(
            retry_budget.token_budget,
            Some(1_000),
            "a retry must only receive the program remainder that is not reserved"
        );
    }

    #[tokio::test]
    async fn failed_start_releases_the_program_reservation() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Failed start".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let milestone = add_milestone(&engine, &program, "No session", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        let budget = controller.budget_for_start(&program, &claimed).unwrap();
        assert_eq!(budget.token_budget, Some(10_000));
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 10_000);

        controller
            .fail_start(&program, &claimed, "could not create a program session")
            .unwrap();
        assert_eq!(
            controller.reserved_for_program(&program.id).tokens,
            0,
            "a failed start must not leak the milestone's grant"
        );

        let retry = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        let retry_budget = controller.budget_for_start(&program, &retry).unwrap();
        assert_eq!(retry_budget.token_budget, Some(10_000));
    }

    #[tokio::test]
    async fn completed_and_cancelled_milestones_release_program_reservations() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Terminal releases".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Completes", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Cancelled", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed_first = controller.claim_start(&first.id).unwrap().unwrap();
        controller
            .budget_for_start(&program, &claimed_first)
            .unwrap();
        let claimed_second = controller.claim_start(&second.id).unwrap().unwrap();
        controller
            .budget_for_start(&program, &claimed_second)
            .unwrap();
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 10_000);

        engine
            .store()
            .complete_program_milestone(&first.id, "verified")
            .unwrap();
        controller.release_stale_reservations().unwrap();
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 5_000);

        engine
            .store()
            .cancel_program_milestone(&second.id, "operator stop", false)
            .unwrap();
        controller.release_stale_reservations().unwrap();
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 0);
    }

    #[tokio::test]
    async fn restart_style_sweep_releases_abandoned_reservations() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Restart sweep".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Crashed", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Live", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();
        let claimed_first = controller.claim_start(&first.id).unwrap().unwrap();
        controller
            .budget_for_start(&program, &claimed_first)
            .unwrap();
        let claimed_second = controller.claim_start(&second.id).unwrap().unwrap();
        controller
            .budget_for_start(&program, &claimed_second)
            .unwrap();
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 10_000);

        // Simulate a crash between the projection write and the in-memory
        // release: the milestone is terminal, but its grant is still held.
        engine
            .store()
            .block_program_milestone(&first.id, "dispatch crashed")
            .unwrap();
        let restarted = Engine::new(engine.store().clone());
        let restarted_controller = restarted.programs();
        assert_eq!(
            restarted_controller
                .reserved_for_program(&program.id)
                .tokens,
            10_000
        );
        restarted_controller
            .reconcile(Some(&project.id))
            .await
            .unwrap();
        assert_eq!(
            restarted_controller
                .reserved_for_program(&program.id)
                .tokens,
            5_000,
            "the restart sweep must release a terminal milestone's reservation"
        );

        engine
            .store()
            .cancel_program_milestone(&second.id, "operator stop", false)
            .unwrap();
        restarted_controller
            .reconcile(Some(&project.id))
            .await
            .unwrap();
        assert_eq!(
            restarted_controller
                .reserved_for_program(&program.id)
                .tokens,
            0
        );
    }

    #[tokio::test]
    async fn single_slot_program_serializes_milestones_on_the_full_allowance() {
        let (_dir, engine, project) = setup();
        let mut single_slot = policy();
        single_slot.max_parallel_milestones = 1;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Serialized program budget".into(),
                policy: Some(single_slot),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "First", Vec::new()).await;
        let _second = add_milestone(&engine, &program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed = controller.claim_start(&first.id).unwrap().unwrap();
        let budget = controller.budget_for_start(&program, &claimed).unwrap();
        assert_eq!(
            budget.token_budget,
            Some(10_000),
            "a single-slot program must not pre-split its allowance across milestones that cannot run"
        );
        assert_eq!(controller.reserved_for_program(&program.id).tokens, 10_000);
        assert!(
            controller
                .ready_candidates_in_project(Some(&project.id), None, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn sequential_milestones_keep_the_full_allowance_for_the_ready_head() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Sequential program budget".into(),
                policy: Some(policy()),
                token_budget: Some(10_000),
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Head", Vec::new()).await;
        let _second = add_milestone(&engine, &program, "Tail", vec![first.id.clone()]).await;
        let controller = engine.programs();
        controller.reconcile(Some(&project.id)).await.unwrap();

        let claimed = controller.claim_start(&first.id).unwrap().unwrap();
        let budget = controller.budget_for_start(&program, &claimed).unwrap();
        assert_eq!(
            budget.token_budget,
            Some(10_000),
            "a dependency-blocked milestone must not take a share before it can run"
        );
    }

    #[tokio::test]
    async fn readiness_respects_priority_aging_and_max_parallel() {
        let (_dir, engine, project) = setup();
        let mut program_policy = policy();
        program_policy.max_parallel_milestones = 1;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Priority program".into(),
                policy: Some(program_policy.clone()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let low = add_milestone(&engine, &program, "Low", Vec::new()).await;
        let high = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "High".into(),
                objective: "high".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(50),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let controller = ProgramController::with_aging(engine.store().clone(), Duration::ZERO);
        controller.reconcile(None).await.unwrap();
        let candidates = controller.ready_candidates(None, 10).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].milestone.id, high.id);
        controller.claim_start(&high.id).unwrap().unwrap();
        assert!(
            controller
                .ready_candidates(None, 10)
                .unwrap()
                .iter()
                .all(|candidate| candidate.milestone.id != low.id)
        );
        assert_eq!(program_policy.max_parallel_milestones, 1);
    }

    #[tokio::test]
    async fn project_scoped_candidates_are_not_starved_by_other_projects() {
        let (_dir, engine, first_project) = setup();
        let other_repo = TempDir::new().unwrap();
        let second_project = engine
            .store()
            .add_project(other_repo.path().to_str().unwrap(), Some("other"))
            .unwrap();

        let first_program = create_program(&engine, &first_project).await;
        let first_milestone = add_milestone(&engine, &first_program, "First", Vec::new()).await;
        let second_program = create_program(&engine, &second_project).await;
        let second_milestone = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: second_program.id.clone(),
                key: None,
                title: "High priority".into(),
                objective: "win the global scan".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(100),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();

        let controller = ProgramController::new(engine.store().clone());
        controller.reconcile(None).await.unwrap();

        let scoped = controller
            .ready_candidates_in_project(Some(&first_project.id), None, 1)
            .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].milestone.id, first_milestone.id);
        let scoped_second = controller
            .ready_candidates_in_project(Some(&second_project.id), None, 1)
            .unwrap();
        assert_eq!(scoped_second.len(), 1);
        assert_eq!(scoped_second[0].milestone.id, second_milestone.id);
        let global = controller.ready_candidates(None, 10).unwrap();
        assert!(
            global
                .iter()
                .any(|candidate| candidate.milestone.id == first_milestone.id)
        );
        assert!(
            global
                .iter()
                .any(|candidate| candidate.milestone.id == second_milestone.id)
        );
    }

    #[tokio::test]
    async fn validation_rejects_bad_bounds_duplicate_keys_and_cycles() {
        let (_dir, engine, project) = setup();
        let mut bad = policy();
        bad.max_attempts = 0;
        let error = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Bad".into(),
                policy: Some(bad),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("max_attempts"));

        let program = create_program(&engine, &project).await;
        let first = add_milestone(&engine, &program, "First", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Second", vec![first.id.clone()]).await;
        let duplicate_key = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: Some(first.key.clone()),
                title: "Duplicate".into(),
                objective: "duplicate".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: Vec::new(),
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap_err();
        assert!(duplicate_key.to_string().contains("already exists"));

        let cycle = engine
            .update_program_milestone(ProgramMilestoneUpdateParams {
                milestone_id: first.id.clone(),
                title: first.title.clone(),
                objective: first.objective.clone(),
                key: Some(first.key.clone()),
                acceptance: first.acceptance.clone(),
                deps: vec![second.id.clone()],
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap_err();
        assert!(cycle.to_string().contains("cycle"));
    }

    #[tokio::test]
    async fn events_are_full_rows_and_replay_repair_restores_projection() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Replay", Vec::new()).await;
        let events = engine
            .store()
            .list_program_events(&program.id, Some(100))
            .unwrap();
        let created = events
            .iter()
            .find(|event| event.kind == "program.created")
            .unwrap();
        let payload: Program = serde_json::from_value(created.payload.clone()).unwrap();
        assert_eq!(payload, program);
        let milestone_event = events
            .iter()
            .find(|event| event.kind == "program.milestone.created")
            .unwrap();
        let milestone_payload: ProgramMilestone =
            serde_json::from_value(milestone_event.payload.clone()).unwrap();
        assert_eq!(milestone_payload, milestone);

        let mut corrupt = program.clone();
        corrupt.goal = "corrupted outside the event log".into();
        engine.store().insert_program_snapshot(&corrupt).unwrap();
        let report = engine.replay_program(&program.id, false).await.unwrap();
        assert!(!report.consistent);
        assert_eq!(report.event_count, events.len());
        let repaired = engine.replay_program(&program.id, true).await.unwrap();
        assert!(repaired.repaired);
        let restored = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(restored.goal, program.goal);
        let report = engine.replay_program(&program.id, false).await.unwrap();
        assert!(report.consistent);
    }

    #[tokio::test]
    async fn delete_is_tombstoned_and_replay_understands_it() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Delete me".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: false,
            })
            .await
            .unwrap();
        let _milestone = add_milestone(&engine, &program, "Draft milestone", Vec::new()).await;
        engine
            .delete_program(vp_protocol::types::ProgramDeleteParams {
                program_id: program.id.clone(),
            })
            .await
            .unwrap();
        assert!(engine.store().get_program(&program.id).unwrap().is_none());
        assert!(
            engine
                .store()
                .list_program_milestones(&program.id)
                .unwrap()
                .is_empty()
        );
        let events = engine
            .store()
            .list_program_events(&program.id, Some(100))
            .unwrap();
        assert!(events.iter().any(|event| event.kind == "program.deleted"));
        let report = engine.replay_program(&program.id, false).await.unwrap();
        assert!(report.consistent);
    }

    #[tokio::test]
    async fn manifest_contains_program_rows_and_events() {
        let (dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let _milestone = add_milestone(&engine, &program, "Manifest milestone", Vec::new()).await;
        engine.record_project_manifest().await.unwrap();
        let snapshots = vp_store::read_project_manifest(dir.path()).unwrap();
        assert_eq!(snapshots.len(), 1);
        let snapshot = &snapshots[0];
        assert_eq!(snapshot.programs.len(), 1);
        assert_eq!(snapshot.programs[0].id, program.id);
        assert_eq!(snapshot.program_milestones.len(), 1);
        assert!(
            snapshot
                .program_events
                .iter()
                .any(|event| event.kind == "program.created")
        );
        assert_eq!(project.id, snapshot.project.id);
    }

    #[tokio::test]
    async fn status_reports_counts_usage_and_bounded_events() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let _first = add_milestone(&engine, &program, "One", Vec::new()).await;
        let _second = add_milestone(&engine, &program, "Two", Vec::new()).await;
        let status = engine
            .program_status(ProgramStatusParams {
                program_id: program.id.clone(),
                event_limit: Some(2),
            })
            .await
            .unwrap();
        assert_eq!(status.counts.total(), 2);
        assert_eq!(status.counts.pending, 2);
        assert_eq!(status.events.len(), 2);
        assert_eq!(status.usage, ProgramUsage::default());
        let list = engine
            .list_programs(
                Some(project.id.clone()),
                Some(ProgramStatus::Active),
                Some(10),
            )
            .await
            .unwrap();
        assert_eq!(list.programs.len(), 1);
        assert_eq!(list.programs[0].counts.total(), 2);
    }

    #[tokio::test]
    async fn update_program_and_milestone_keep_events_consistent() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Editable", Vec::new()).await;
        let mut changed_policy = policy();
        changed_policy.max_parallel_milestones = 1;
        let updated = engine
            .update_program(ProgramUpdateParams {
                program_id: program.id.clone(),
                goal: "Updated goal".into(),
                policy: changed_policy,
                token_budget: Some(500),
                cost_budget_usd: Some(2.0),
            })
            .await
            .unwrap();
        assert_eq!(updated.goal, "Updated goal");
        assert_eq!(updated.token_budget, Some(500));
        let updated_milestone = engine
            .update_program_milestone(ProgramMilestoneUpdateParams {
                milestone_id: milestone.id.clone(),
                title: "Edited title".into(),
                objective: "Edited objective".into(),
                key: Some(milestone.key.clone()),
                acceptance: vec!["edited acceptance".into()],
                deps: Vec::new(),
                priority: Some(7),
                max_attempts: Some(3),
                profile: Some("research".into()),
                write_scope: vec!["docs".into()],
                token_budget: Some(1_000),
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        assert_eq!(updated_milestone.profile, "research");
        assert_eq!(updated_milestone.priority, 7);
        let report = engine.replay_program(&program.id, false).await.unwrap();
        assert!(report.consistent);
        let events = engine
            .store()
            .list_program_events(&program.id, Some(100))
            .unwrap();
        assert!(events.iter().any(|event| event.kind == "program.updated"));
        assert!(
            events
                .iter()
                .any(|event| event.kind == "program.milestone.updated")
        );
    }

    #[tokio::test]
    async fn program_replay_params_decode_and_unknown_fields_are_ignored() {
        let params: ProgramReplayParams =
            serde_json::from_value(json!({"program_id": "p1", "repair": true})).unwrap();
        assert!(params.repair);
        let legacy: ProgramReplayParams =
            serde_json::from_value(json!({"program_id": "p1"})).unwrap();
        assert!(!legacy.repair);
    }

    #[tokio::test]
    async fn cost_budget_exhaustion_blocks_work_and_fails_closed() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Cost budget".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: Some(1.0),
                activate: true,
            })
            .await
            .unwrap();
        let first = add_milestone(&engine, &program, "Cost spender", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Blocked by cost", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let session = engine
            .store()
            .create_session(&project.id, "cost session")
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        controller.claim_start(&first.id).unwrap().unwrap();
        controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        engine
            .store()
            .add_session_cost_with_event(&session.id, 1.5)
            .unwrap();
        engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: first.id.clone(),
                reason: Some("settled".into()),
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let second = engine
            .store()
            .get_program_milestone(&second.id)
            .unwrap()
            .unwrap();
        assert_eq!(second.status, ProgramMilestoneStatus::Blocked);
        assert!(second.last_error.unwrap().contains("budget"));
        assert_eq!(
            engine
                .store()
                .get_program(&program.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramStatus::Failed
        );
    }

    #[tokio::test]
    async fn pause_stops_dispatch_but_an_in_flight_milestone_can_complete() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "In flight", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        let session = engine
            .store()
            .create_session(&project.id, "in flight")
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        let plan = milestone_plan(&program, &claimed);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = engine
            .store()
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        engine
            .store()
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        engine
            .store()
            .finish_plan_task(&session.id, seq, "T1", "completed", Some("done"))
            .unwrap();
        engine
            .pause_program(vp_protocol::types::ProgramActionParams {
                program_id: program.id.clone(),
                reason: Some("pause while running".into()),
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        let milestone = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(milestone.status, ProgramMilestoneStatus::Completed);
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Completed);
    }

    #[tokio::test]
    async fn cancelled_sibling_still_allows_a_program_with_one_completion() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let first = add_milestone(&engine, &program, "Completed", Vec::new()).await;
        let second = add_milestone(&engine, &program, "Skipped", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let session = engine
            .store()
            .create_session(&project.id, "completion")
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        controller.claim_start(&first.id).unwrap().unwrap();
        controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        let plan = milestone_plan(&program, &first);
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let seq = engine
            .store()
            .latest_event_seq(&session.id, "team_plan.submitted")
            .unwrap();
        engine
            .store()
            .claim_plan_tasks(&session.id, seq, &["T1".to_string()])
            .unwrap();
        engine
            .store()
            .finish_plan_task(&session.id, seq, "T1", "completed", Some("done"))
            .unwrap();
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: second.id.clone(),
                reason: Some("not needed".into()),
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Completed);
    }

    #[tokio::test]
    async fn program_with_only_cancelled_milestones_fails_instead_of_claiming_success() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Only milestone", Vec::new()).await;
        engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: milestone.id.clone(),
                reason: Some("skipped".into()),
            })
            .await
            .unwrap();
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let program = engine.store().get_program(&program.id).unwrap().unwrap();
        assert_eq!(program.status, ProgramStatus::Failed);
        assert!(program.reason.unwrap().contains("no completed milestones"));
    }

    #[tokio::test]
    async fn delete_rejects_a_running_milestone() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Running", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        controller.claim_start(&milestone.id).unwrap().unwrap();
        let error = engine
            .delete_program(vp_protocol::types::ProgramDeleteParams {
                program_id: program.id.clone(),
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("running"));
        assert!(engine.store().get_program(&program.id).unwrap().is_some());
    }

    #[tokio::test]
    async fn archived_programs_cannot_resume_and_are_never_ready() {
        let (_dir, engine, project) = setup();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Archive".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: false,
            })
            .await
            .unwrap();
        let milestone = add_milestone(&engine, &program, "Archived work", Vec::new()).await;
        let mut archived = program.clone();
        archived.archived = true;
        archived.reason = Some("imported archive".into());
        engine.store().insert_program_snapshot(&archived).unwrap();
        let error = engine
            .resume_program(vp_protocol::types::ProgramActionParams {
                program_id: program.id.clone(),
                reason: None,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("archive"));
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
        assert!(controller.claim_start(&milestone.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn project_scoped_tick_does_not_advance_another_project() {
        let (_dir, engine, first_project) = setup();
        let other_repo = TempDir::new().unwrap();
        let second_project = engine
            .store()
            .add_project(other_repo.path().to_str().unwrap(), Some("other"))
            .unwrap();
        let first_program = create_program(&engine, &first_project).await;
        let first_milestone = add_milestone(&engine, &first_program, "First", Vec::new()).await;
        let second_program = engine
            .create_program(ProgramCreateParams {
                project_id: second_project.id.clone(),
                goal: "Second project".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let second_milestone = add_milestone(&engine, &second_program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(Some(&first_project.id)).await.unwrap();
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&first_milestone.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Ready
        );
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&second_milestone.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Pending
        );
    }

    #[tokio::test]
    async fn ready_candidates_round_robin_on_equal_priority() {
        let (_dir, engine, first_project) = setup();
        let other_repo = TempDir::new().unwrap();
        let second_project = engine
            .store()
            .add_project(other_repo.path().to_str().unwrap(), Some("other"))
            .unwrap();
        let first_program = create_program(&engine, &first_project).await;
        let _first = add_milestone(&engine, &first_program, "First", Vec::new()).await;
        let second_program = engine
            .create_program(ProgramCreateParams {
                project_id: second_project.id.clone(),
                goal: "Second".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let _second = add_milestone(&engine, &second_program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let candidates = controller
            .ready_candidates(Some(&first_program.id), 10)
            .unwrap();
        assert_eq!(candidates.len(), 2);
        assert_ne!(candidates[0].program.id, first_program.id);
        let candidates = controller
            .ready_candidates(Some(&second_program.id), 10)
            .unwrap();
        assert_ne!(candidates[0].program.id, second_program.id);
    }

    #[tokio::test]
    async fn skip_emits_skipped_event_and_terminal_cancelled_row() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Skip", Vec::new()).await;
        let skipped = engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: milestone.id.clone(),
                reason: Some("operator skip".into()),
            })
            .await
            .unwrap();
        assert_eq!(skipped.status, ProgramMilestoneStatus::Cancelled);
        assert!(skipped.completed_at.is_some());
        let events = engine
            .store()
            .list_program_events(&program.id, Some(100))
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.kind == "program.milestone.skipped")
        );
    }

    #[tokio::test]
    async fn dependency_retry_unblocks_after_the_dependency_completes() {
        let (_dir, engine, project) = setup();
        let mut program_policy = policy();
        program_policy.dependency_failure = DependencyFailurePolicy::Retry;
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Unblock".into(),
                policy: Some(program_policy),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: None,
                title: "Root".into(),
                objective: "root".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(1),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let second = add_milestone(&engine, &program, "Child", vec![first.id.clone()]).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let _ = attach_failed_plan(&engine, &controller, &program, &first, "boom").await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&second.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Pending
        );
        engine
            .retry_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: first.id.clone(),
                reason: None,
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let retried = engine
            .store()
            .get_program_milestone(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(retried.status, ProgramMilestoneStatus::Ready);
        let _ = attach_completed_plan(&engine, &controller, &program, &retried).await;
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        controller.reconcile(None).await.unwrap();
        assert_eq!(
            engine
                .store()
                .get_program_milestone(&second.id)
                .unwrap()
                .unwrap()
                .status,
            ProgramMilestoneStatus::Ready
        );
    }

    #[tokio::test]
    async fn replay_repair_restores_a_corrupted_milestone_row() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Replay repair", Vec::new()).await;
        let mut corrupt = milestone.clone();
        corrupt.title = "corrupted milestone".into();
        corrupt.status = ProgramMilestoneStatus::Blocked;
        engine
            .store()
            .insert_program_milestone_snapshot(&corrupt)
            .unwrap();
        let report = engine.replay_program(&program.id, false).await.unwrap();
        assert!(!report.consistent);
        assert!(!report.milestones_match);
        let report = engine.replay_program(&program.id, true).await.unwrap();
        assert!(report.repaired);
        let restored = engine
            .store()
            .get_program_milestone(&milestone.id)
            .unwrap()
            .unwrap();
        assert_eq!(restored.title, "Replay repair");
        assert_eq!(restored.status, ProgramMilestoneStatus::Pending);
        assert!(
            engine
                .replay_program(&program.id, false)
                .await
                .unwrap()
                .consistent
        );
    }

    #[tokio::test]
    async fn engine_tick_reports_ready_work_without_starting_sessions() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Tick only", Vec::new()).await;
        let tick = engine
            .program_tick(vp_protocol::types::ProgramTickParams {
                project_id: Some(project.id.clone()),
            })
            .await
            .unwrap();
        assert_eq!(tick.programs, 1);
        assert_eq!(tick.sessions_started, 0);
        assert_eq!(tick.ready.len(), 1);
        assert_eq!(tick.ready[0].id, milestone.id);
        assert!(
            engine
                .list_sessions(Some(project.id.clone()))
                .await
                .unwrap()
                .is_empty(),
            "the diagnostic tick must not create a session"
        );
    }

    #[tokio::test]
    async fn terminal_programs_reject_updates_and_running_milestones_reject_edits() {
        let (_dir, engine, project) = setup();
        let program = create_program(&engine, &project).await;
        let milestone = add_milestone(&engine, &program, "Edit guard", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        controller.claim_start(&milestone.id).unwrap().unwrap();
        let error = engine
            .update_program_milestone(ProgramMilestoneUpdateParams {
                milestone_id: milestone.id.clone(),
                title: "Changed".into(),
                objective: "Changed".into(),
                key: Some(milestone.key.clone()),
                acceptance: vec!["changed".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: Vec::new(),
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot be edited"));

        engine
            .skip_program_milestone(vp_protocol::types::ProgramMilestoneActionParams {
                milestone_id: milestone.id.clone(),
                reason: Some("done".into()),
            })
            .await
            .unwrap();
        controller.reconcile(None).await.unwrap();
        let terminal = engine.store().get_program(&program.id).unwrap().unwrap();
        assert!(terminal.status.is_terminal());
        let error = engine
            .update_program(ProgramUpdateParams {
                program_id: program.id.clone(),
                goal: "Should not change".into(),
                policy: policy(),
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("terminal"));
    }

    #[tokio::test]
    async fn program_list_filters_by_status_and_project() {
        let (_dir, engine, project) = setup();
        let other_repo = TempDir::new().unwrap();
        let other_project = engine
            .store()
            .add_project(other_repo.path().to_str().unwrap(), Some("other"))
            .unwrap();
        let active = create_program(&engine, &project).await;
        let draft = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Draft program".into(),
                policy: None,
                token_budget: None,
                cost_budget_usd: None,
                activate: false,
            })
            .await
            .unwrap();
        engine
            .create_program(ProgramCreateParams {
                project_id: other_project.id.clone(),
                goal: "Other project program".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let active_list = engine
            .list_programs(Some(project.id.clone()), Some(ProgramStatus::Active), None)
            .await
            .unwrap();
        assert_eq!(active_list.programs.len(), 1);
        assert_eq!(active_list.programs[0].program.id, active.id);
        let draft_list = engine
            .list_programs(Some(project.id.clone()), Some(ProgramStatus::Draft), None)
            .await
            .unwrap();
        assert_eq!(draft_list.programs.len(), 1);
        assert_eq!(draft_list.programs[0].program.id, draft.id);
        let all = engine.list_programs(None, None, None).await.unwrap();
        assert_eq!(all.programs.len(), 3);
    }

    #[tokio::test]
    async fn parallel_candidates_come_from_multiple_programs() {
        let (_dir, engine, first_project) = setup();
        let other_repo = TempDir::new().unwrap();
        let second_project = engine
            .store()
            .add_project(other_repo.path().to_str().unwrap(), Some("other"))
            .unwrap();
        let first_program = create_program(&engine, &first_project).await;
        let first = add_milestone(&engine, &first_program, "First", Vec::new()).await;
        let second_program = engine
            .create_program(ProgramCreateParams {
                project_id: second_project.id.clone(),
                goal: "Second".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let second = add_milestone(&engine, &second_program, "Second", Vec::new()).await;
        let controller = engine.programs();
        controller.reconcile(None).await.unwrap();
        let candidates = controller.ready_candidates(None, 10).unwrap();
        assert_eq!(candidates.len(), 2);
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate.milestone.id == first.id)
        );
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate.milestone.id == second.id)
        );
        controller.claim_start(&first.id).unwrap().unwrap();
        controller.claim_start(&second.id).unwrap().unwrap();
        assert!(controller.ready_candidates(None, 10).unwrap().is_empty());
    }

    #[test]
    fn milestone_plan_is_deterministic_and_inherits_policy_defaults() {
        let program = Program {
            id: "prog-plan".into(),
            project_id: "project-1".into(),
            goal: "Program goal".into(),
            status: ProgramStatus::Active,
            policy: ProgramPolicy {
                auto_dispatch: true,
                max_attempts: 2,
                retry_backoff_secs: 60,
                dependency_failure: DependencyFailurePolicy::Block,
                token_budget: Some(7_000),
                cost_budget_usd: Some(1.5),
                max_parallel_milestones: 2,
            },
            token_budget: None,
            cost_budget_usd: None,
            reason: None,
            archived: false,
            created_at: "2026-11-11T00:00:00Z".into(),
            updated_at: "2026-11-11T00:00:00Z".into(),
            completed_at: None,
        };
        let milestone = ProgramMilestone {
            id: "ms-plan".into(),
            program_id: program.id.clone(),
            key: "1.2".into(),
            title: "Research milestone".into(),
            objective: "Investigate the API".into(),
            acceptance: vec!["notes are cited".into()],
            deps: Vec::new(),
            priority: 5,
            status: ProgramMilestoneStatus::Ready,
            session_id: None,
            plan_revision: None,
            attempts: 0,
            max_attempts: 3,
            next_attempt_at: None,
            result: None,
            last_error: None,
            profile: "research".into(),
            write_scope: vec!["docs".into()],
            token_budget: None,
            cost_budget_usd: None,
            created_at: "2026-11-11T00:00:00Z".into(),
            updated_at: "2026-11-11T00:00:00Z".into(),
            completed_at: None,
        };
        let plan = milestone_plan(&program, &milestone);
        assert_eq!(plan.departments.len(), 1);
        assert_eq!(plan.departments[0].name, "research");
        assert_eq!(plan.departments[0].manager_title, "Research Manager");
        assert_eq!(plan.departments[0].token_budget, Some(7_000));
        assert_eq!(plan.departments[0].cost_budget_usd, Some(1.5));
        assert_eq!(plan.tasks.len(), 1);
        assert_eq!(plan.tasks[0].id, "T1");
        assert_eq!(plan.tasks[0].profile.as_deref(), Some("research"));
        assert_eq!(plan.tasks[0].priority, 5);
        assert_eq!(plan.tasks[0].write_scope, vec!["docs"]);
        assert_eq!(plan.tasks[0].acceptance, vec!["notes are cited"]);
        assert!(plan.departments[0].objective.contains("Program goal"));
        assert!(plan.departments[0].objective.contains("Milestone 1.2"));
        assert_eq!(
            milestone_session_goal(&program, &milestone),
            "Program goal · 1.2 Research milestone"
        );
    }
}

#[cfg(test)]
mod bundle_tests {
    use super::*;
    use crate::Engine;
    use tempfile::TempDir;
    use vp_protocol::types::{ProgramCreateParams, ProgramMilestoneCreateParams, Project};
    use vp_store::Store;

    fn policy() -> ProgramPolicy {
        ProgramPolicy {
            auto_dispatch: false,
            max_attempts: 2,
            retry_backoff_secs: 60,
            dependency_failure: DependencyFailurePolicy::Block,
            token_budget: None,
            cost_budget_usd: None,
            max_parallel_milestones: 2,
        }
    }

    #[tokio::test]
    async fn session_bundle_exports_and_imports_the_program_ledger_as_an_archive() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project: Project = engine
            .add_project(
                repo.path().to_str().unwrap().to_string(),
                Some("bundle".into()),
            )
            .await
            .unwrap();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Bundled program".into(),
                policy: Some(policy()),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let milestone = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: Some("1".into()),
                title: "Bundle milestone".into(),
                objective: "ship".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: vec!["src".into()],
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let session = engine
            .store()
            .create_session(&project.id, "bundle session")
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        let controller = engine.programs();
        let claimed = controller.claim_start(&milestone.id).unwrap().unwrap();
        controller
            .attach_session(&milestone.id, &session.id, 1)
            .unwrap();
        engine
            .set_team_plan(&session.id, &milestone_plan(&program, &claimed))
            .await
            .unwrap();
        engine
            .store()
            .add_session_usage(&session.id, 40, 2)
            .unwrap();

        let bundle = engine.export_session(&session.id).await.unwrap();
        assert_eq!(bundle.programs.len(), 1);
        assert_eq!(bundle.program_milestones.len(), 1);
        assert!(!bundle.program_events.is_empty());
        assert_eq!(bundle.programs[0].id, program.id);

        let imported_dir = TempDir::new().unwrap();
        let imported_store = Store::open(imported_dir.path()).unwrap();
        imported_store.import_session_bundle(&bundle).unwrap();
        let imported = imported_store.get_program(&program.id).unwrap().unwrap();
        assert!(imported.archived);
        assert_eq!(imported.status, ProgramStatus::Paused);
        assert_eq!(
            imported_store
                .list_program_milestones(&program.id)
                .unwrap()
                .len(),
            1
        );
        let imported_usage = imported_store.program_usage(&program.id).unwrap();
        let replay = ProgramController::new(imported_store)
            .replay(&program.id, false)
            .unwrap();
        assert!(replay.consistent, "{:?}", replay.mismatches);
        assert_eq!(imported_usage.token_spent, 42);
    }
}

#[cfg(test)]
mod bundle_overwrite_tests {
    use super::*;
    use crate::Engine;
    use tempfile::TempDir;
    use vp_protocol::types::{ProgramCreateParams, ProgramMilestoneCreateParams};
    use vp_store::Store;

    #[tokio::test]
    async fn importing_a_bundle_never_overwrites_a_live_program_ledger() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("overwrite".into()),
            )
            .await
            .unwrap();
        let program = engine
            .create_program(ProgramCreateParams {
                project_id: project.id.clone(),
                goal: "Original program".into(),
                policy: Some(ProgramPolicy {
                    auto_dispatch: false,
                    max_attempts: 2,
                    retry_backoff_secs: 60,
                    dependency_failure: DependencyFailurePolicy::Block,
                    token_budget: None,
                    cost_budget_usd: None,
                    max_parallel_milestones: 2,
                }),
                token_budget: None,
                cost_budget_usd: None,
                activate: true,
            })
            .await
            .unwrap();
        let first = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: Some("1".into()),
                title: "First".into(),
                objective: "first".into(),
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: Vec::new(),
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let controller = engine.programs();
        engine
            .store()
            .update_session_status(
                &engine
                    .store()
                    .create_session(&project.id, "first session")
                    .unwrap()
                    .id,
                "idle",
            )
            .unwrap();
        let session = engine
            .store()
            .create_session(&project.id, "first session")
            .unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        controller.claim_start(&first.id).unwrap().unwrap();
        controller
            .attach_session(&first.id, &session.id, 1)
            .unwrap();
        engine
            .set_team_plan(&session.id, &milestone_plan(&program, &first))
            .await
            .unwrap();
        let first_bundle = engine.export_session(&session.id).await.unwrap();

        let imported_dir = TempDir::new().unwrap();
        let imported_store = Store::open(imported_dir.path()).unwrap();
        imported_store.import_session_bundle(&first_bundle).unwrap();
        let mut live = imported_store.get_program(&program.id).unwrap().unwrap();
        live.goal = "live program".into();
        live.archived = false;
        live.status = ProgramStatus::Active;
        live.reason = None;
        imported_store.insert_program_snapshot(&live).unwrap();

        let second = engine
            .create_program_milestone(ProgramMilestoneCreateParams {
                program_id: program.id.clone(),
                key: Some("2".into()),
                title: "Second".into(),
                objective: "second".into(),
                acceptance: vec!["done".into()],
                deps: vec![first.id.clone()],
                priority: Some(0),
                max_attempts: Some(2),
                profile: Some("coding".into()),
                write_scope: Vec::new(),
                token_budget: None,
                cost_budget_usd: None,
            })
            .await
            .unwrap();
        let second_session = engine
            .store()
            .create_session(&project.id, "second session")
            .unwrap();
        engine
            .store()
            .update_session_status(&second_session.id, "idle")
            .unwrap();
        engine
            .store()
            .insert_program_milestone_snapshot(&ProgramMilestone {
                status: ProgramMilestoneStatus::Completed,
                session_id: Some(second_session.id.clone()),
                ..second
            })
            .unwrap();
        let second_bundle = engine.export_session(&second_session.id).await.unwrap();
        imported_store
            .import_session_bundle(&second_bundle)
            .unwrap();

        let restored = imported_store.get_program(&program.id).unwrap().unwrap();
        assert_eq!(restored.goal, "live program");
        assert!(!restored.archived);
        assert_eq!(
            imported_store
                .list_program_milestones(&program.id)
                .unwrap()
                .len(),
            1
        );
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    fn program(profile_budget: Option<u64>, budget_usd: Option<f64>) -> Program {
        Program {
            id: "program-1".into(),
            project_id: "project-1".into(),
            goal: "Ship the milestone".into(),
            status: ProgramStatus::Active,
            policy: ProgramPolicy {
                auto_dispatch: true,
                max_attempts: 2,
                retry_backoff_secs: 30,
                dependency_failure: DependencyFailurePolicy::Block,
                token_budget: profile_budget,
                cost_budget_usd: budget_usd,
                max_parallel_milestones: 2,
            },
            token_budget: None,
            cost_budget_usd: None,
            reason: None,
            archived: false,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            completed_at: None,
        }
    }

    fn milestone(profile: &str) -> ProgramMilestone {
        ProgramMilestone {
            id: "milestone-1".into(),
            program_id: "program-1".into(),
            key: "1".into(),
            title: "Milestone title".into(),
            objective: "Do the milestone work".into(),
            acceptance: vec!["the work is complete".into()],
            deps: Vec::new(),
            priority: 5,
            status: ProgramMilestoneStatus::Pending,
            session_id: None,
            plan_revision: None,
            attempts: 0,
            max_attempts: 2,
            next_attempt_at: None,
            result: None,
            last_error: None,
            profile: profile.into(),
            write_scope: Vec::new(),
            token_budget: None,
            cost_budget_usd: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            completed_at: None,
        }
    }

    #[test]
    fn every_supported_profile_produces_a_valid_plan() {
        for (profile, department, kind) in [
            ("coding", "delivery", "coding"),
            ("research", "research", "research"),
            ("verification", "verification", "review"),
            ("generic", "delivery", "task"),
        ] {
            let plan = milestone_plan(&program(None, None), &milestone(profile));
            crate::agent::validate_team_plan(&plan, 5)
                .unwrap_or_else(|error| panic!("{profile} plan must validate: {error:#}"));
            assert_eq!(plan.departments.len(), 1);
            assert_eq!(plan.departments[0].name, department);
            assert_eq!(plan.departments[0].profile, profile);
            assert_eq!(plan.tasks.len(), 1);
            assert_eq!(plan.tasks[0].kind, kind);
            assert_eq!(plan.tasks[0].profile.as_deref(), Some(profile));
            assert!(plan.tasks[0].deps.is_empty());
        }
    }

    #[test]
    fn write_scope_on_a_read_only_profile_is_rejected_by_plan_validation() {
        let mut milestone = milestone("verification");
        milestone.write_scope = vec!["src".into()];
        let plan = milestone_plan(&program(None, None), &milestone);
        let error = crate::agent::validate_team_plan(&plan, 5).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("read-only verification task") && message.contains("write scope"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn plans_inherit_program_budgets_and_default_acceptance() {
        let mut milestone = milestone("coding");
        milestone.acceptance.clear();
        let plan = milestone_plan(&program(Some(90_000), Some(4.5)), &milestone);
        assert_eq!(plan.departments[0].token_budget, Some(90_000));
        assert_eq!(plan.departments[0].cost_budget_usd, Some(4.5));
        assert_eq!(plan.tasks[0].token_budget, Some(90_000));
        assert_eq!(plan.tasks[0].cost_budget_usd, Some(4.5));
        assert_eq!(plan.tasks[0].acceptance.len(), 1);
        assert!(!plan.tasks[0].acceptance[0].is_empty());
        crate::agent::validate_team_plan(&plan, 5).unwrap();
    }

    #[test]
    fn milestone_budgets_take_precedence_over_program_defaults() {
        let mut milestone = milestone("coding");
        milestone.token_budget = Some(1_000);
        milestone.cost_budget_usd = Some(0.5);
        let plan = milestone_plan(&program(Some(90_000), Some(4.5)), &milestone);
        assert_eq!(plan.departments[0].token_budget, Some(1_000));
        assert_eq!(plan.departments[0].cost_budget_usd, Some(0.5));
        crate::agent::validate_team_plan(&plan, 5).unwrap();
    }

    #[test]
    fn retries_receive_only_the_remaining_milestone_budget() {
        let program = program(Some(90_000), Some(4.5));
        let mut milestone = milestone("coding");
        milestone.token_budget = Some(10_000);
        milestone.cost_budget_usd = Some(1.0);
        let program_usage = ProgramUsage {
            token_spent: 2_000,
            cost_spent_usd: 0.2,
        };
        let milestone_usage = ProgramUsage {
            token_spent: 7_500,
            cost_spent_usd: 0.8,
        };
        let (tokens, cost) = effective_budget(
            &program,
            &milestone,
            &program_usage,
            &milestone_usage,
            ProgramReservation::default(),
            1,
        )
        .unwrap();
        assert_eq!(tokens, Some(2_500));
        assert!((cost.unwrap() - 0.2).abs() < 1e-9);
        let plan = milestone_plan_with_budget(&program, &milestone, tokens, cost);
        assert_eq!(plan.tasks[0].token_budget, Some(2_500));
        crate::agent::validate_team_plan(&plan, 5).unwrap();
    }

    #[test]
    fn exhausted_milestone_budget_refuses_another_attempt() {
        let program = program(None, None);
        let mut milestone = milestone("coding");
        milestone.token_budget = Some(1_000);
        let usage = ProgramUsage {
            token_spent: 1_000,
            cost_spent_usd: 0.0,
        };
        let error = effective_budget(
            &program,
            &milestone,
            &usage,
            &usage,
            ProgramReservation::default(),
            1,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("milestone token budget is exhausted"),
            "unexpected error: {error}"
        );
        assert!(milestone_aggregate_budget_exhausted(
            &program, &milestone, &usage
        ));
    }
}
