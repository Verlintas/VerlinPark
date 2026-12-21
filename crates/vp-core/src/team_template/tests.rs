use super::*;
use tempfile::TempDir;
use vp_protocol::types::{
    AgentHireApproveParams, AgentIdentityPolicy, CreateAgentIdentityParams,
    TeamTemplateExportParams, TeamTemplateImportParams, TeamTemplateResolution,
};
use vp_store::Store;

fn init_repo(path: &std::path::Path) {
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "team@test.local"],
        vec!["config", "user.name", "Team Test"],
        vec!["add", "."],
        vec!["commit", "-q", "-m", "initial"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(path)
            .status()
            .expect("git");
        assert!(status.success(), "git {:?} failed", args);
    }
}

fn test_engine(dir: &TempDir, name: &str) -> (Engine, String) {
    let store = Store::open(dir.path()).expect("store");
    let engine = Engine::new(store);
    let root = dir.path().join(format!("repo-{name}"));
    std::fs::create_dir_all(&root).expect("repo");
    std::fs::write(root.join("README.md"), "team template test\n").expect("readme");
    init_repo(&root);
    let project = engine
        .store()
        .add_project(root.to_str().expect("path"), Some(name))
        .expect("project");
    (engine, project.id)
}

async fn enable_identity_policy(engine: &Engine, project_id: &str) {
    engine
        .set_agent_identity_policy(
            project_id,
            AgentIdentityPolicy {
                enabled: true,
                ..AgentIdentityPolicy::default()
            },
        )
        .await
        .expect("policy");
}

async fn create_identity(
    engine: &Engine,
    project_id: &str,
    role: &str,
    title: &str,
    department: Option<&str>,
    component: Option<&str>,
    parent: Option<&str>,
) -> String {
    engine
        .create_agent_identity(CreateAgentIdentityParams {
            project_id: project_id.to_string(),
            role: role.to_string(),
            title: Some(title.to_string()),
            department: department.map(str::to_string),
            component: component.map(str::to_string),
            profile: Some(
                if role == "worker" {
                    "coding"
                } else {
                    "generic"
                }
                .to_string(),
            ),
            model: Some("test-model".to_string()),
            parent_identity_id: parent.map(str::to_string),
            policy: None,
        })
        .await
        .expect("identity")
        .identity
        .id
}

async fn source_project(engine: &Engine, project_id: &str) -> (String, String, String) {
    enable_identity_policy(engine, project_id).await;
    let leader = create_identity(engine, project_id, "leader", "Leader", None, None, None).await;
    let manager = create_identity(
        engine,
        project_id,
        "manager",
        "Platform Manager",
        Some("Platform"),
        Some("platform"),
        Some(&leader),
    )
    .await;
    let worker = create_identity(
        engine,
        project_id,
        "worker",
        "Auth Worker",
        Some("Platform"),
        Some("auth"),
        Some(&manager),
    )
    .await;
    (leader, manager, worker)
}

fn export_params(project_id: &str, name: &str) -> TeamTemplateExportParams {
    TeamTemplateExportParams {
        project_id: project_id.to_string(),
        name: name.to_string(),
        version: Some("1.2.3".to_string()),
        description: Some("Portable platform team".to_string()),
    }
}

fn import_params(
    project_id: &str,
    json: &str,
    apply: bool,
    approved: bool,
) -> TeamTemplateImportParams {
    TeamTemplateImportParams {
        project_id: project_id.to_string(),
        json: json.to_string(),
        dry_run: !apply,
        apply,
        approved,
        operator: Some("test-operator".to_string()),
        resolutions: Vec::new(),
    }
}

fn typed_code(error: anyhow::Error) -> String {
    error
        .downcast_ref::<AgentIdentityError>()
        .map(|error| error.code.to_string())
        .unwrap_or_else(|| error.to_string())
}

#[tokio::test]
async fn export_is_deterministic_and_contains_no_context() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, project_id) = test_engine(&dir, "source");
    let (leader, manager, worker) = source_project(&engine, &project_id).await;
    engine
        .set_project_budget(
            &project_id,
            ProjectBudget {
                token_budget: Some(250_000),
                cost_budget_usd: Some(12.5),
            },
        )
        .await
        .expect("budget");

    let first = engine
        .export_team_template(export_params(&project_id, "Platform Team"))
        .await
        .expect("export");
    let second = engine
        .export_team_template(export_params(&project_id, "Platform Team"))
        .await
        .expect("export again");
    assert_eq!(first.template.content_hash, second.template.content_hash);
    assert_eq!(first.json, second.json);
    assert_eq!(first.template.template_id, second.template.template_id);
    assert_eq!(first.template.schema_version, TEAM_TEMPLATE_SCHEMA_VERSION);
    assert_eq!(first.template.departments.len(), 1);
    assert_eq!(first.template.departments[0].name, "Platform");
    assert_eq!(first.template.departments[0].workers.len(), 1);
    assert_eq!(
        first.template.provenance.source_project.as_deref(),
        Some("source")
    );
    assert_eq!(first.template.budgets.defaults.token_budget, Some(250_000));
    assert_eq!(
        first.template.model_bindings.get("leader"),
        Some(&"test-model".to_string())
    );
    assert!(first.json.contains(&first.template.content_hash));
    assert!(first.markdown.contains("Platform Team"));
    assert!(first.markdown.contains(&first.template.content_hash));
    assert_eq!(render_team_markdown(&first.template), first.markdown);

    for forbidden in [
        leader.as_str(),
        manager.as_str(),
        worker.as_str(),
        project_id.as_str(),
        "\"session_id\"",
        "\"worktree\"",
        "\"branch\"",
        "\"agent_id\"",
        "\"identity_id\"",
        "\"performance\"",
        "\"tool_output\"",
        "/tmp/",
        "repo-source",
    ] {
        assert!(
            !first.json.contains(forbidden),
            "export leaked {forbidden}:\n{}",
            first.json
        );
    }
    let parsed = parse_team_template_json(&first.json).expect("parse round trip");
    assert_eq!(parsed, first.template);
}

#[tokio::test]
async fn preview_reports_leader_overlay_and_pending_hires_without_writes() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");

    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    let leader = create_identity(
        &engine,
        &target_id,
        "leader",
        "Local Leader",
        None,
        None,
        None,
    )
    .await;
    let preview = engine
        .preview_team_template(
            import_params(&target_id, &export.json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect("preview");
    assert!(preview.preview.valid);
    assert!(preview.preview.leader_overlay);
    assert_eq!(
        preview.preview.leader_identity_id.as_deref(),
        Some(leader.as_str())
    );
    assert_eq!(preview.preview.departments.len(), 1);
    assert_eq!(
        preview.preview.departments[0].manager.action,
        "create_pending_hire"
    );
    assert_eq!(preview.preview.departments[0].workers[0].action, "blocked");
    assert_eq!(preview.preview.new_hire_slots.len(), 1);
    assert!(preview.pending_hire_request_ids.is_empty());
    assert!(preview.entry.is_none());
    // Preview creates no hire request and no library record.
    let hires = engine
        .store()
        .list_agent_identities(&target_id, None, None)
        .expect("identities");
    assert_eq!(hires.len(), 1);
}

#[tokio::test]
async fn apply_requires_approval_and_creates_only_pending_requests() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");

    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    let leader = create_identity(
        &engine,
        &target_id,
        "leader",
        "Local Leader",
        None,
        None,
        None,
    )
    .await;
    let denied = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("approval required");
    assert_eq!(
        typed_code(denied),
        team_template_codes::TEMPLATE_APPROVAL_REQUIRED
    );

    let applied = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("apply");
    assert!(applied.applied);
    assert!(applied.changed);
    assert_eq!(applied.pending_hire_request_ids.len(), 1);
    let entry = applied.entry.expect("entry");
    assert!(entry.applied);
    assert!(!entry.read_only);
    assert!(
        engine
            .store()
            .get_agent_identity(&leader)
            .expect("leader")
            .is_some()
    );
    let identities = engine
        .store()
        .list_agent_identities(&target_id, None, None)
        .expect("identities");
    assert_eq!(identities.len(), 1);
    let requests = vp_store::store::employment::list_agent_hire_requests(
        engine.store(),
        &vp_protocol::types::AgentHireListParams {
            identity_id: None,
            project_id: target_id.clone(),
            status: Some("pending".to_string()),
            limit: Some(50),
        },
    )
    .expect("hire requests");
    assert_eq!(requests.requests.len(), 1);
    assert_eq!(requests.requests[0].status, "pending");
    assert_eq!(
        requests.requests[0]
            .policy
            .get("team_template")
            .and_then(|value| value.get("content_hash"))
            .and_then(|value| value.as_str()),
        Some(export.template.content_hash.as_str())
    );
    let leader_after = engine
        .store()
        .get_agent_identity(&leader)
        .expect("leader")
        .expect("leader row");
    assert_eq!(leader_after.title.as_deref(), Some("Local Leader"));

    // Re-apply is idempotent: no duplicate request and no new identity.
    let again = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("idempotent apply");
    assert!(again.applied);
    assert!(!again.changed);
    assert!(again.pending_hire_request_ids.is_empty());
    let requests = vp_store::store::employment::list_agent_hire_requests(
        engine.store(),
        &vp_protocol::types::AgentHireListParams {
            identity_id: None,
            project_id: target_id.clone(),
            status: Some("pending".to_string()),
            limit: Some(50),
        },
    )
    .expect("hire requests");
    assert_eq!(requests.requests.len(), 1);
}

#[tokio::test]
async fn approving_manager_then_reapplying_creates_the_worker_request() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let applied = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("apply");
    assert_eq!(applied.pending_hire_request_ids.len(), 1);
    let manager_request = applied.pending_hire_request_ids[0].clone();
    let approved = engine
        .approve_agent_hire(AgentHireApproveParams {
            request_id: manager_request,
            operator: Some("reviewer".to_string()),
            approval_risk: Some("host_state".to_string()),
        })
        .await
        .expect("approve manager");
    let approved_identity = approved.identity.expect("manager identity");
    assert_eq!(
        approved_identity
            .policy
            .get("team_template")
            .and_then(|value| value.get("content_hash"))
            .and_then(|value| value.as_str()),
        Some(export.template.content_hash.as_str())
    );
    assert_eq!(
        approved_identity
            .policy
            .get("team_template")
            .and_then(|value| value.get("slot"))
            .and_then(|value| value.as_str()),
        Some("manager:Platform:")
    );
    let reapply = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("staged re-apply");
    assert!(reapply.applied);
    assert!(reapply.changed);
    assert_eq!(reapply.pending_hire_request_ids.len(), 1);
    let identities = engine
        .store()
        .list_agent_identities(&target_id, None, None)
        .expect("identities");
    assert_eq!(identities.len(), 2);
    assert_eq!(
        identities
            .iter()
            .filter(|identity| identity.role == "manager")
            .count(),
        1
    );
    assert_eq!(
        identities
            .iter()
            .filter(|identity| identity.role == "worker")
            .count(),
        0
    );
}

#[tokio::test]
async fn budget_widening_is_rejected_and_target_budget_is_unchanged() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    engine
        .set_project_budget(
            &source_id,
            ProjectBudget {
                token_budget: Some(500_000),
                cost_budget_usd: Some(25.0),
            },
        )
        .await
        .expect("source budget");
    let export = engine
        .export_team_template(export_params(&source_id, "Large Team"))
        .await
        .expect("export");

    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    engine
        .set_project_budget(
            &target_id,
            ProjectBudget {
                token_budget: Some(1_000),
                cost_budget_usd: Some(0.5),
            },
        )
        .await
        .expect("target budget");
    let preview = engine
        .preview_team_template(
            import_params(&target_id, &export.json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect("preview");
    assert!(!preview.preview.apply_allowed);
    assert!(!preview.preview.policy_conflicts.is_empty());
    let error = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("widening rejected");
    assert_eq!(
        typed_code(error),
        team_template_codes::TEMPLATE_BUDGET_WIDENING
    );
    let budget = engine
        .store()
        .get_project_budget(&target_id)
        .expect("budget");
    assert_eq!(budget.token_budget, Some(1_000));
    assert_eq!(budget.cost_budget_usd, Some(0.5));
}

#[tokio::test]
async fn unknown_model_fails_closed_and_preview_shows_the_gap() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let mut template = export.template.clone();
    template
        .model_bindings
        .insert("worker".to_string(), "unconfigured-model".to_string());
    finalize_team_template(&mut template).expect("hash");
    let json = team_template_json(&template).expect("json");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let preview = engine
        .preview_team_template(
            import_params(&target_id, &json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect("preview");
    assert!(!preview.preview.apply_allowed);
    assert!(!preview.preview.model_gaps.is_empty());
    let error = engine
        .import_team_template(
            import_params(&target_id, &json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("model rejected");
    assert_eq!(
        typed_code(error),
        team_template_codes::TEMPLATE_MODEL_INVALID
    );
}

#[tokio::test]
async fn invalid_tool_bundle_and_unknown_fields_fail_closed() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let mut template = export.template.clone();
    template
        .tool_policy
        .get_mut("leader")
        .expect("leader policy")
        .bundle = Some("unknown-bundle".to_string());
    finalize_team_template(&mut template).expect("hash");
    let json = team_template_json(&template).expect("json");
    let (engine, target_id) = test_engine(&dir, "target");
    let error = engine
        .preview_team_template(
            import_params(&target_id, &json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("tool rejected");
    assert_eq!(
        typed_code(error),
        team_template_codes::TEMPLATE_TOOL_INVALID
    );

    let leaked = export
        .json
        .replacen("\"name\":", "\"worktree\": \"/tmp/repo\", \"name\":", 1);
    let error = engine
        .preview_team_template(
            import_params(&target_id, &leaked, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("unknown field rejected");
    assert_eq!(typed_code(error), team_template_codes::TEMPLATE_INVALID);
}

#[tokio::test]
async fn target_identity_caps_block_apply_before_any_request() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Capped Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    engine
        .set_agent_identity_policy(
            &target_id,
            AgentIdentityPolicy {
                enabled: true,
                max_managers: 0,
                max_workers: 0,
                hire_requires_approval: true,
                retirement_requires_approval: true,
            },
        )
        .await
        .expect("policy");
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let error = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("cap must reject apply");
    let code = typed_code(error);
    assert!(
        code == "HIRE_CAP_EXCEEDED" || code == "IDENTITY_CAP_EXCEEDED",
        "unexpected cap code: {code}"
    );
    let identities = engine
        .store()
        .list_agent_identities(&target_id, None, None)
        .expect("identities");
    assert_eq!(identities.len(), 1);
    let requests = vp_store::store::employment::list_agent_hire_requests(
        engine.store(),
        &vp_protocol::types::AgentHireListParams {
            identity_id: None,
            project_id: target_id.clone(),
            status: None,
            limit: Some(50),
        },
    )
    .expect("hire requests");
    assert!(requests.requests.is_empty());
}

#[tokio::test]
async fn context_leakage_and_invalid_tool_names_fail_closed() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Leak Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;

    for (needle, code) in [
        (
            "https://github.com/example/repo",
            team_template_codes::TEMPLATE_CONTEXT_LEAK,
        ),
        (
            "sk-1234567890",
            team_template_codes::TEMPLATE_SECRET_DETECTED,
        ),
        (
            "/Users/example/repo",
            team_template_codes::TEMPLATE_CONTEXT_LEAK,
        ),
    ] {
        let mut template = export.template.clone();
        template.description = format!("leak {needle}");
        finalize_team_template(&mut template).expect("hash");
        let json = team_template_json(&template).expect("json");
        let error = engine
            .preview_team_template(
                import_params(&target_id, &json, false, false),
                vec!["test-model".to_string()],
            )
            .await
            .expect_err("leak rejected");
        assert_eq!(typed_code(error), code);
    }

    let mut template = export.template.clone();
    template
        .tool_policy
        .get_mut("worker")
        .expect("worker policy")
        .allow = vec!["not_a_real_tool".to_string()];
    finalize_team_template(&mut template).expect("hash");
    let json = team_template_json(&template).expect("json");
    let error = engine
        .preview_team_template(
            import_params(&target_id, &json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("tool rejected");
    assert_eq!(
        typed_code(error),
        team_template_codes::TEMPLATE_TOOL_INVALID
    );
}

#[tokio::test]
async fn conflict_requires_merge_and_never_overwrites_the_existing_manager() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    let leader = create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let existing_manager = create_identity(
        &engine,
        &target_id,
        "manager",
        "Other Manager",
        Some("Platform"),
        Some("platform"),
        Some(&leader),
    )
    .await;
    let preview = engine
        .preview_team_template(
            import_params(&target_id, &export.json, false, false),
            vec!["test-model".to_string()],
        )
        .await
        .expect("preview");
    assert!(!preview.preview.apply_allowed);
    assert!(!preview.preview.conflicts.is_empty());
    let slot = preview.preview.departments[0].manager.slot.clone();
    let error = engine
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect_err("conflict rejected");
    assert_eq!(
        typed_code(error),
        team_template_codes::TEMPLATE_APPLY_CONFLICT
    );

    let mut resolved = import_params(&target_id, &export.json, true, true);
    resolved.resolutions = vec![TeamTemplateResolution {
        slot,
        action: "merge".to_string(),
        identity_id: Some(existing_manager.clone()),
        title: None,
    }];
    let applied = engine
        .import_team_template(resolved, vec!["test-model".to_string()])
        .await
        .expect("merge apply");
    assert!(applied.applied);
    let manager = engine
        .store()
        .get_agent_identity(&existing_manager)
        .expect("manager")
        .expect("manager row");
    assert_eq!(manager.title.as_deref(), Some("Other Manager"));
    assert_eq!(manager.generation, 1);
}

#[tokio::test]
async fn import_only_is_read_only_and_diff_reports_the_missing_link() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let imported = engine
        .import_team_template(
            TeamTemplateImportParams {
                project_id: target_id.clone(),
                json: export.json.clone(),
                dry_run: false,
                apply: false,
                approved: false,
                operator: Some("test".to_string()),
                resolutions: Vec::new(),
            },
            vec!["test-model".to_string()],
        )
        .await
        .expect("import only");
    assert!(!imported.applied);
    let entry = imported.entry.expect("entry");
    assert!(!entry.applied);
    assert!(entry.read_only);
    let diff = engine
        .diff_team_template(
            &target_id,
            &export.template.template_id,
            vec!["test-model".to_string()],
        )
        .await
        .expect("diff");
    assert!(diff.rows.iter().any(|row| row.kind == "not_applied"));
    assert!(!diff.rows.is_empty());
    let list = engine
        .list_team_templates(Some(target_id.clone()), Some(10))
        .await
        .expect("list");
    assert_eq!(list.templates.len(), 1);
    assert!(list.templates[0].read_only);
    let get = engine
        .get_team_template(&export.template.template_id, Some(&target_id))
        .await
        .expect("get");
    assert_eq!(get.entry.template_id, export.template.template_id);
    assert!(get.json.contains(&export.template.content_hash));
    assert!(get.markdown.contains(&export.template.name));
    let replay = engine
        .replay_team_templates(&target_id, false)
        .await
        .expect("replay");
    assert!(replay.mismatches.is_empty());
    assert_eq!(replay.templates, 1);
}

#[tokio::test]
async fn session_bundle_import_restores_template_evidence_without_hiring() {
    let data_dir = TempDir::new().expect("data dir");
    let (source, source_id) = test_engine(&data_dir, "bundle-source");
    source_project(&source, &source_id).await;
    let export = source
        .export_team_template(export_params(&source_id, "Bundle Team"))
        .await
        .expect("export");
    let (target, target_id) = test_engine(&data_dir, "bundle-target");
    enable_identity_policy(&target, &target_id).await;
    create_identity(&target, &target_id, "leader", "Leader", None, None, None).await;
    let applied = target
        .import_team_template(
            import_params(&target_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("apply");
    assert!(applied.applied);
    assert_eq!(applied.pending_hire_request_ids.len(), 1);
    let session = target
        .create_session(target_id.clone(), "bundle template".to_string(), None)
        .await
        .expect("session");
    let bundle = target.export_session(&session.id).await.expect("bundle");
    assert!(!bundle.team_templates.is_empty());
    assert!(!bundle.project_team_templates.is_empty());
    assert!(!bundle.team_template_events.is_empty());
    assert_eq!(bundle.agent_hire_requests.len(), 1);

    let import_dir = TempDir::new().expect("import dir");
    let import_store = Store::open(import_dir.path()).expect("import store");
    let import_engine = Engine::new(import_store.clone());
    import_engine
        .import_session(bundle)
        .await
        .expect("import bundle");
    let record = vp_store::store::team_template::get_team_template_record(
        &import_store,
        &export.template.template_id,
    )
    .expect("template")
    .expect("template row");
    assert_eq!(record.content_hash, export.template.content_hash);
    let links =
        vp_store::store::team_template::list_project_team_templates(&import_store, &target_id)
            .expect("links");
    assert_eq!(links.len(), 1);
    let identities = import_store
        .list_agent_identities(&target_id, None, None)
        .expect("identities");
    assert_eq!(identities.len(), 1);
    let requests = vp_store::store::employment::list_agent_hire_requests(
        &import_store,
        &vp_protocol::types::AgentHireListParams {
            identity_id: None,
            project_id: target_id.clone(),
            status: None,
            limit: Some(50),
        },
    )
    .expect("hire requests");
    assert_eq!(requests.requests.len(), 1);
    assert_eq!(requests.requests[0].origin, "imported");
}

#[tokio::test]
async fn db_rebuild_restores_templates_apply_links_and_events() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, project_id) = test_engine(&dir, "rebuild");
    enable_identity_policy(&engine, &project_id).await;
    create_identity(&engine, &project_id, "leader", "Leader", None, None, None).await;
    let export = engine
        .export_team_template(export_params(&project_id, "Rebuild Team"))
        .await
        .expect("export");
    let applied = engine
        .import_team_template(
            import_params(&project_id, &export.json, true, true),
            vec!["test-model".to_string()],
        )
        .await
        .expect("apply");
    assert!(applied.applied);
    engine.store().record_project_manifest().expect("manifest");
    drop(engine);
    let report = crate::rebuild::rebuild_database(dir.path(), false)
        .await
        .expect("rebuild");
    assert_eq!(report.projects, 1);
    let store = Store::open(dir.path()).expect("reopened store");
    let record = vp_store::store::team_template::get_team_template_record(
        &store,
        &export.template.template_id,
    )
    .expect("template")
    .expect("template row");
    assert_eq!(record.content_hash, export.template.content_hash);
    let links = vp_store::store::team_template::list_project_team_templates(
        &store,
        &record
            .source_project_id
            .clone()
            .unwrap_or_else(|| project_id.clone()),
    )
    .expect("links");
    assert_eq!(links.len(), 1);
    let events = vp_store::store::team_template::list_team_template_events_for_project(
        &store,
        &project_id,
        None,
    )
    .expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.kind == vp_protocol::types::TEAM_TEMPLATE_APPLIED_EVENT)
    );
    let replay = vp_store::store::team_template::replay_team_templates(&store, &project_id, false)
        .expect("replay");
    assert!(replay.mismatches.is_empty());
}

#[tokio::test]
async fn export_bundle_carries_templates_but_not_identity_context() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let session = engine
        .create_session(source_id.clone(), "bundle template".to_string(), None)
        .await
        .expect("session");
    let bundle = engine.export_session(&session.id).await.expect("bundle");
    assert!(
        bundle
            .team_templates
            .iter()
            .any(|record| record.content_hash == export.template.content_hash)
    );
    let encoded = serde_json::to_string(&bundle).expect("encode");
    assert!(!encoded.contains("\"worktree_path\""));
    let decoded: vp_protocol::types::SessionBundle =
        serde_json::from_str(&encoded).expect("decode");
    assert_eq!(decoded.team_templates.len(), bundle.team_templates.len());
}

#[tokio::test]
async fn apply_with_dry_run_still_requires_approval() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let error = engine
        .import_team_template(
            TeamTemplateImportParams {
                project_id: target_id.clone(),
                json: export.json.clone(),
                dry_run: true,
                apply: true,
                approved: false,
                operator: Some("test".to_string()),
                resolutions: Vec::new(),
            },
            vec!["test-model".to_string()],
        )
        .await
        .unwrap_err();
    let typed = error.downcast_ref::<AgentIdentityError>().expect("typed");
    assert_eq!(
        typed.code,
        vp_protocol::types::team_template_codes::TEMPLATE_APPROVAL_REQUIRED
    );
    // A dry run returns a preview even when approval is supplied.
    let preview = engine
        .import_team_template(
            TeamTemplateImportParams {
                project_id: target_id.clone(),
                json: export.json.clone(),
                dry_run: true,
                apply: true,
                approved: true,
                operator: Some("test".to_string()),
                resolutions: Vec::new(),
            },
            vec!["test-model".to_string()],
        )
        .await
        .expect("preview");
    assert!(!preview.applied);
    assert!(preview.entry.is_none());
    assert!(
        vp_store::store::employment::list_agent_hire_requests(
            engine.store(),
            &vp_protocol::types::AgentHireListParams {
                project_id: target_id.clone(),
                ..vp_protocol::types::AgentHireListParams::default()
            },
        )
        .expect("requests")
        .requests
        .is_empty()
    );
}

#[tokio::test]
async fn bundle_import_rejects_a_self_hashed_malformed_template() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let session = engine
        .create_session(source_id.clone(), "bundle template".to_string(), None)
        .await
        .expect("session");
    let mut bundle = engine.export_session(&session.id).await.expect("bundle");
    let record = bundle.team_templates.first_mut().expect("template record");
    record.template.name = "/Users/secret/team".to_string();
    record.name = record.template.name.clone();
    record.template.content_hash =
        vp_protocol::types::compute_team_template_hash(&record.template).expect("hash");
    record.content_hash = record.template.content_hash.clone();
    assert!(!export.template.content_hash.is_empty());
    let (target, _target_id) = test_engine(&dir, "target");
    let error = target.import_session(bundle).await.unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("absolute path"),
        "unexpected import error: {message}"
    );
}

#[tokio::test]
async fn template_reads_are_project_scoped() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, source_id) = test_engine(&dir, "source");
    source_project(&engine, &source_id).await;
    let export = engine
        .export_team_template(export_params(&source_id, "Platform Team"))
        .await
        .expect("export");
    let (engine, target_id) = test_engine(&dir, "target");
    enable_identity_policy(&engine, &target_id).await;
    create_identity(&engine, &target_id, "leader", "Leader", None, None, None).await;
    let error = engine
        .get_team_template(&export.template.template_id, Some(&target_id))
        .await
        .expect_err("a project that never imported the template must not read it");
    assert_eq!(
        error
            .downcast_ref::<AgentIdentityError>()
            .map(|typed| typed.code),
        Some(vp_protocol::types::team_template_codes::TEMPLATE_NOT_FOUND)
    );
    assert!(
        engine
            .list_team_templates(Some(target_id.clone()), Some(10))
            .await
            .expect("list")
            .templates
            .is_empty()
    );
}
