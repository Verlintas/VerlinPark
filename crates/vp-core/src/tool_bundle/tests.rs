use super::*;
use serde_json::json;

fn schema(name: &str) -> ToolSchema {
    ToolSchema {
        name: name.to_string(),
        description: format!("description for {name}"),
        parameters: json!({
            "type": "object",
            "properties": {
                "z": {"type": "string"},
                "a": {"type": "integer"}
            },
            "required": ["a"]
        }),
    }
}

fn schemas(names: &[&str]) -> Vec<ToolSchema> {
    names.iter().map(|name| schema(name)).collect()
}

fn selected_names(kind: ToolBundleKind, role: &str, profile: &str) -> Vec<&'static str> {
    bundle_tool_names(kind, role, profile)
}

/// Explicit `Full` selection for tests that intentionally exercise the
/// last-resort fallback. Production reaches `Full` only through an unknown
/// role or an explicit preview, never through a known role's task kind.
fn full_selection(role: &str, profile: &str) -> ToolBundleSelection {
    ToolBundleSelection::new(
        ToolBundleKind::Full,
        role,
        profile,
        None,
        "unknown_role_full",
        true,
    )
}

#[test]
fn task_kind_mapping_is_deterministic_and_case_insensitive() {
    for (kind, expected) in [
        ("implementation", ToolBundleKind::Coding),
        ("IMPLEMENT", ToolBundleKind::Coding),
        (" code ", ToolBundleKind::Coding),
        ("bug-fix", ToolBundleKind::Coding),
        ("bug_fix", ToolBundleKind::Coding),
        ("refactor", ToolBundleKind::Coding),
        ("verification", ToolBundleKind::Verification),
        ("review", ToolBundleKind::Verification),
        ("AUDIT", ToolBundleKind::Verification),
        ("research", ToolBundleKind::Research),
        ("investigate", ToolBundleKind::Research),
        ("discovery", ToolBundleKind::Research),
        ("minimal", ToolBundleKind::Minimal),
        ("trivial", ToolBundleKind::Minimal),
        ("one-file", ToolBundleKind::Minimal),
        ("format", ToolBundleKind::Minimal),
    ] {
        assert_eq!(task_kind_bundle(kind), Some(expected), "kind {kind}");
    }
    assert_eq!(task_kind_bundle(""), None);
    assert_eq!(task_kind_bundle("   "), None);
    assert_eq!(task_kind_bundle("unknown-engineering-thing"), None);
}

#[test]
fn selection_respects_role_and_task_kind() {
    let leader = select_bundle("leader", "coding", Some("implementation"));
    assert_eq!(leader.kind, ToolBundleKind::Leader);
    assert_eq!(leader.reason, "role_leader");
    assert!(!leader.fallback);

    let manager = select_bundle("manager", "generic", Some("minimal"));
    assert_eq!(manager.kind, ToolBundleKind::Leader);

    let verifier = select_bundle("verifier", "verification", Some("implementation"));
    assert_eq!(verifier.kind, ToolBundleKind::Verification);

    let scout = select_bundle("scout", "research", Some("implementation"));
    assert_eq!(scout.kind, ToolBundleKind::Research);

    let worker = select_bundle("worker", "coding", Some("implementation"));
    assert_eq!(worker.kind, ToolBundleKind::Coding);
    assert_eq!(worker.reason, "task_kind");
    assert!(!worker.fallback);

    let worker_missing = select_bundle("worker", "coding", None);
    assert_eq!(worker_missing.kind, ToolBundleKind::Coding);
    assert!(worker_missing.fallback);
    assert_eq!(worker_missing.reason, "no_task_kind_role_default");

    let worker_unknown = select_bundle("worker", "coding", Some("esoteric"));
    assert_eq!(worker_unknown.kind, ToolBundleKind::Coding);
    assert!(worker_unknown.fallback);
    assert_eq!(worker_unknown.reason, "task_kind_unknown_role_default");

    let labour = select_bundle("labour", "coding", Some("review"));
    assert_eq!(labour.kind, ToolBundleKind::Verification);
}

#[test]
fn unknown_task_kind_falls_back_to_the_role_default_not_full() {
    // A Worker keeps a delegating, design-capable surface for generic or
    // unknown profiles; Labour still uses the profile's minimal default.
    for (profile, expected) in [
        ("coding", ToolBundleKind::Coding),
        ("research", ToolBundleKind::Research),
        ("verification", ToolBundleKind::Verification),
        ("generic", ToolBundleKind::Coding),
        ("unrecognized-profile", ToolBundleKind::Coding),
    ] {
        let selection = select_bundle("worker", profile, Some("esoteric"));
        assert_eq!(selection.kind, expected, "profile {profile}");
        assert!(selection.fallback, "profile {profile}");
        assert_eq!(
            selection.reason, "task_kind_unknown_role_default",
            "profile {profile}"
        );
        assert_eq!(selection.task_kind.as_deref(), Some("esoteric"));
        assert_ne!(selection.kind, ToolBundleKind::Full);
    }
    for profile in ["coding", "research", "verification", "generic"] {
        let selection = select_bundle("labour", profile, None);
        assert_eq!(selection.kind, default_bundle_for_profile(profile));
        assert_eq!(selection.reason, "no_task_kind_role_default");
        assert!(selection.fallback);
    }
    // Whitespace is treated as a missing kind, not an unknown one.
    let blank = select_bundle("worker", "research", Some("   "));
    assert_eq!(blank.kind, ToolBundleKind::Research);
    assert_eq!(blank.reason, "no_task_kind_role_default");
    // A genuinely unknown role still uses the explicit last-resort Full
    // bundle: there is no role default to derive.
    let unknown_role = select_bundle("intern", "coding", Some("esoteric"));
    assert_eq!(unknown_role.kind, ToolBundleKind::Full);
    assert_eq!(unknown_role.reason, "unknown_role_full");
    assert!(unknown_role.fallback);
}

#[test]
fn leader_bundle_membership_is_exact() {
    let generic = selected_names(ToolBundleKind::Leader, "leader", "generic");
    assert_eq!(generic.len(), 53);
    assert_eq!(
        generic,
        vec![
            "apply_patch",
            "ask_user",
            "budget_status",
            "build_context",
            "code_diagnostics",
            "coordinate",
            "delegate",
            "delegate_acp",
            "deliberate_team_plan",
            "edit_file",
            "effect_guide",
            "effect_reconcile",
            "fetch_url",
            "file_info",
            "find_files",
            "find_references",
            "find_symbol",
            "git",
            "grep",
            "list_dir",
            "list_sources",
            "lsp_query",
            "mcp",
            "plan_fanout",
            "process",
            "publish_artifact",
            "read_artifact",
            "read_file",
            "read_files",
            "read_mailbox",
            "read_source",
            "read_tool_output",
            "recall",
            "remember",
            "repo_map",
            "revise_team_plan",
            "run_script",
            "run_team_plan",
            "scout",
            "search_sources",
            "send_message",
            "shell",
            "submit_team_plan",
            "task_control",
            "team_status",
            "timer",
            "todo_write",
            "tool_help",
            "tool_search",
            "use_skill",
            "wait_for_gate",
            "web_search",
            "write_file",
        ]
    );
    let coding = selected_names(ToolBundleKind::Leader, "leader", "coding");
    assert!(coding.len() <= LEADER_TOOL_LIMIT);
    assert_eq!(coding.len(), 55);
    assert!(coding.contains(&"browser"));
    assert!(coding.contains(&"computer"));
    let research = selected_names(ToolBundleKind::Leader, "leader", "research");
    assert!(!research.contains(&"browser"));
    assert!(!research.contains(&"computer"));
}

#[test]
fn coding_bundle_membership_is_exact_and_role_conditional() {
    let worker = selected_names(ToolBundleKind::Coding, "worker", "coding");
    assert!(worker.len() <= CODING_TOOL_LIMIT);
    assert_eq!(worker.len(), 39);
    assert!(worker.contains(&"delegate"));
    assert!(worker.contains(&"browser"));
    assert!(worker.contains(&"computer"));
    for required in [
        "read_file",
        "write_file",
        "edit_file",
        "apply_patch",
        "find_files",
        "grep",
        "shell",
        "process",
        "git",
        "repo_map",
        "code_diagnostics",
        "lsp_query",
        "run_project_task",
        "run_script",
        "publish_artifact",
        "recall",
        "remember",
        "coordinate",
        "read_tool_output",
        "tool_help",
    ] {
        assert!(
            worker.contains(&required),
            "coding bundle missing {required}"
        );
    }
    let labour = selected_names(ToolBundleKind::Coding, "labour", "coding");
    assert!(!labour.contains(&"delegate"));
    assert!(labour.len() <= CODING_TOOL_LIMIT);
    let research_profile = selected_names(ToolBundleKind::Coding, "worker", "research");
    assert!(!research_profile.contains(&"browser"));
    assert!(!research_profile.contains(&"computer"));
    assert!(research_profile.contains(&"delegate"));
}

#[test]
fn research_bundle_is_read_only_and_exact() {
    let names = selected_names(ToolBundleKind::Research, "worker", "research");
    assert_eq!(names.len(), 34);
    for required in [
        "read_file",
        "grep",
        "fetch_url",
        "web_search",
        "search_sources",
        "recall",
        "repo_map",
        "git",
        "read_pdf",
        "read_document",
        "use_skill",
        "read_tool_output",
    ] {
        assert!(
            names.contains(&required),
            "research bundle missing {required}"
        );
    }
    for forbidden in [
        "write_file",
        "edit_file",
        "apply_patch",
        "file_manage",
        "shell",
        "process",
        "delegate",
        "delegate_many",
        "delegate_acp",
        "submit_team_plan",
        "run_team_plan",
        "todo_write",
        "archive_extract",
        "media_transcode",
    ] {
        assert!(
            !names.contains(&forbidden),
            "research bundle must not advertise {forbidden}"
        );
    }
}

#[test]
fn verification_bundle_is_read_only_and_exact() {
    let names = selected_names(ToolBundleKind::Verification, "verifier", "verification");
    assert_eq!(names.len(), 38);
    assert!(names.contains(&"submit_verdict"));
    assert!(names.contains(&"shell"));
    for forbidden in [
        "write_file",
        "edit_file",
        "apply_patch",
        "file_manage",
        "delegate",
        "delegate_many",
        "delegate_acp",
        "submit_team_plan",
        "run_team_plan",
        "deliberate_team_plan",
        "todo_write",
        "archive_extract",
        "media_transcode",
        "publish_artifact_file",
        "remember",
    ] {
        assert!(
            !names.contains(&forbidden),
            "verification bundle must not advertise {forbidden}"
        );
    }
    for required in [
        "read_file",
        "grep",
        "git",
        "shell",
        "process",
        "lsp_query",
        "code_diagnostics",
        "read_tool_output",
        "tool_help",
    ] {
        assert!(names.contains(&required), "verification missing {required}");
    }
}

#[test]
fn minimal_bundle_is_exact_and_small() {
    let names = selected_names(ToolBundleKind::Minimal, "worker", "coding");
    assert_eq!(
        names,
        vec![
            "edit_file",
            "list_dir",
            "read_file",
            "read_tool_output",
            "shell",
            "write_file",
        ]
    );
    assert!(names.len() <= MINIMAL_TOOL_LIMIT);
    let leader_minimal = selected_names(ToolBundleKind::Minimal, "leader", "generic");
    assert_eq!(leader_minimal, names);
}

#[test]
fn leader_is_far_smaller_than_the_full_legacy_set() {
    let full = tool_schemas_for_test();
    let leader = bundle_tool_names(ToolBundleKind::Leader, "leader", "generic");
    assert!(
        full.len() > 60,
        "legacy set unexpectedly small: {}",
        full.len()
    );
    assert!(leader.len() <= LEADER_TOOL_LIMIT);
    assert!(leader.len() + 15 < full.len());
}

/// A synthetic full list with every legacy special tool. This keeps the
/// size assertion meaningful without constructing an `AgentConfig`.
fn tool_schemas_for_test() -> Vec<ToolSchema> {
    BUNDLE_TOOL_CATALOG
        .iter()
        .map(|entry| schema(entry.name))
        .collect()
}

#[test]
fn catalog_is_unique_and_every_bundle_name_is_catalogued() {
    assert!(audit_matrix().is_empty(), "{:?}", audit_matrix());
    assert!(catalog_size() >= 70);
    for definition in TOOL_BUNDLE_DEFINITIONS {
        for name in definition.tools {
            assert!(
                catalog_entry(name).is_some(),
                "bundle {} references {name} without metadata",
                definition.kind.as_str()
            );
        }
    }
}

#[test]
fn read_only_roles_never_receive_write_shell_or_delegation_tools() {
    for (role, profile, kind) in [
        ("manager", "coding", ToolBundleKind::Leader),
        ("scout", "research", ToolBundleKind::Research),
        ("verifier", "verification", ToolBundleKind::Verification),
    ] {
        for name in bundle_tool_names(kind, role, profile) {
            assert!(
                !forbidden_for_read_only_role(role, name),
                "{role}/{profile} got {name}"
            );
        }
    }
}

#[test]
fn canonical_json_sorts_tools_and_parameter_keys() {
    let left = vec![schema("zeta"), schema("alpha")];
    let mut right = vec![schema("alpha"), schema("zeta")];
    right[0].parameters = json!({
        "required": ["a"],
        "properties": {
            "a": {"type": "integer"},
            "z": {"type": "string"}
        },
        "type": "object"
    });
    let left_json = canonical_tools_json(&left);
    let right_json = canonical_tools_json(&right);
    assert_eq!(left_json, right_json, "input order must not matter");
    assert!(left_json.starts_with(r#"[{"name":"alpha","description":"#));
    let alpha = &left_json[..left_json.find("zeta").unwrap()];
    assert!(alpha.find("description").unwrap() < alpha.find("parameters").unwrap());
    assert!(left_json.contains(r#""properties":{"a":{"type":"integer"},"z":{"type":"string"}}"#));
    assert_eq!(
        canonical_tools_hash(&left),
        canonical_tools_hash(&right),
        "hash must be order independent"
    );
}

#[test]
fn canonical_fixture_bytes_and_hash_are_locked() {
    // This fixture is the contract for the canonical serializer. A change
    // here is a deliberate prompt-prefix epoch change, not an accident.
    let tools = vec![schema("zeta"), schema("alpha")];
    let expected = concat!(
        r#"[{"name":"alpha","description":"description for alpha","parameters":"#,
        r#"{"properties":{"a":{"type":"integer"},"z":{"type":"string"}},"required":["a"],"type":"object"}},"#,
        r#"{"name":"zeta","description":"description for zeta","parameters":"#,
        r#"{"properties":{"a":{"type":"integer"},"z":{"type":"string"}},"required":["a"],"type":"object"}}]"#
    );
    assert_eq!(canonical_tools_json(&tools), expected);
    assert_eq!(
        canonical_tools_hash(&tools),
        "de27c9a7e774452238f63e36f439d6a0d096a014945ca28cbafab9a0926eed4b"
    );
    let mut permuted = tools;
    permuted.reverse();
    assert_eq!(canonical_tools_json(&permuted), expected);
}

#[test]
fn canonical_json_deduplicates_by_name_deterministically() {
    let mut tools = vec![schema("read_file"), schema("read_file")];
    tools[1].description = "second description".into();
    let json = canonical_tools_json(&tools);
    assert_eq!(json.matches(r#""name":"read_file""#).count(), 1);
    assert_eq!(canonical_tools_json(&tools), canonical_tools_json(&tools));
}

#[test]
fn canonical_hash_changes_when_description_or_parameters_change() {
    let base = vec![schema("read_file")];
    let base_hash = canonical_tools_hash(&base);
    let mut description = base.clone();
    description[0].description = "changed".into();
    assert_ne!(base_hash, canonical_tools_hash(&description));
    let mut parameters = base.clone();
    parameters[0].parameters = json!({"type": "object"});
    assert_ne!(base_hash, canonical_tools_hash(&parameters));
}

#[test]
fn canonical_hash_contains_no_session_data() {
    let tool = schema("read_file");
    let json = canonical_tool_json(&tool);
    assert!(!json.contains("session"));
    assert!(!json.contains("worktree"));
    assert!(!json.contains("2026-"));
}

#[test]
fn freeze_filters_to_the_named_bundle_and_sorts() {
    let available = schemas(&[
        "write_file",
        "read_file",
        "shell",
        "delegate",
        "submit_verdict",
        "totally_unrelated",
    ]);
    let selection = select_bundle("worker", "coding", Some("trivial"));
    let frozen = freeze(selection, available, Vec::new());
    assert_eq!(frozen.kind(), ToolBundleKind::Minimal);
    assert_eq!(
        frozen.tool_names(),
        vec!["read_file", "shell", "write_file"],
        "minimal bundle keeps only its explicit names and sorts"
    );
    assert!(frozen.requested.contains(&"edit_file".to_string()));
    assert!(frozen.omitted.contains(&"edit_file".to_string()));
    assert!(frozen.omitted.contains(&"list_dir".to_string()));
    assert!(frozen.omitted.contains(&"read_tool_output".to_string()));
    assert_eq!(frozen.tool_count(), 3);
    assert_eq!(frozen.mcp_count(), 0);
    assert!(frozen.within_target().unwrap_or(false));
}

#[test]
fn full_fallback_keeps_every_available_schema() {
    let available = schemas(&["write_file", "read_file", "shell", "remote_exec"]);
    let selection = full_selection("worker", "coding");
    let frozen = freeze(selection, available.clone(), Vec::new());
    assert_eq!(frozen.kind(), ToolBundleKind::Full);
    assert!(frozen.selection.fallback);
    assert_eq!(frozen.tool_count(), available.len());
    assert_eq!(
        frozen.tool_names(),
        vec!["read_file", "remote_exec", "shell", "write_file"]
    );
    assert_eq!(frozen.target_limit, None);
    assert_eq!(frozen.requested, Vec::<String>::new());
    // A known role with an unknown kind no longer reaches this path.
    assert_ne!(
        select_bundle("worker", "coding", Some("make-it-up")).kind,
        ToolBundleKind::Full
    );
}

#[test]
fn freeze_is_stable_across_input_order_and_sessions() {
    let available_a = schemas(&["write_file", "read_file", "shell", "edit_file"]);
    let available_b = schemas(&["shell", "edit_file", "read_file", "write_file"]);
    let first = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        available_a,
        Vec::new(),
    );
    let second = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        available_b,
        Vec::new(),
    );
    assert_eq!(first.tool_names(), second.tool_names());
    assert_eq!(first.bundle_hash, second.bundle_hash);
    assert_eq!(first.tools_hash, second.tools_hash);
    assert_eq!(first.requested, second.requested);
}

#[test]
fn bundle_hash_changes_when_selection_or_schema_changes() {
    let available = schemas(&[
        "read_file",
        "write_file",
        "shell",
        "edit_file",
        "run_project_task",
    ]);
    let minimal = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        available.clone(),
        Vec::new(),
    );
    let coding = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        available.clone(),
        Vec::new(),
    );
    assert_ne!(minimal.bundle_hash, coding.bundle_hash);
    assert_ne!(minimal.tools_hash, coding.tools_hash);

    let mut changed = available;
    changed[0].description = "different stable bytes".into();
    let changed = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        changed,
        Vec::new(),
    );
    assert_ne!(minimal.bundle_hash, changed.bundle_hash);
    assert_ne!(minimal.tools_hash, changed.tools_hash);
}

#[test]
fn mcp_tools_are_sorted_deduplicated_and_frozen_once() {
    let available = schemas(&["read_file", "write_file", "shell"]);
    let mcp = schemas(&["mcp__z__beta", "mcp__a__alpha", "mcp__z__beta"]);
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        available,
        mcp,
    );
    let names = frozen.tool_names();
    let mcp_names = frozen
        .mcp_tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(mcp_names, vec!["mcp__a__alpha", "mcp__z__beta"]);
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("mcp__"))
            .count(),
        1 + 1
    );
    assert_eq!(frozen.tools_hash, canonical_tools_hash(&frozen.tools));
    // A second freeze with shuffled MCP input produces the same bytes.
    let again = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["shell", "write_file", "read_file"]),
        schemas(&["mcp__a__alpha", "mcp__z__beta"]),
    );
    assert_eq!(frozen.tools_hash, again.tools_hash);
}

#[test]
fn mcp_tools_cannot_shadow_a_builtin_name() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file"]),
        vec![schema("read_file"), schema("mcp__a__alpha")],
    );
    assert_eq!(
        frozen
            .tools
            .iter()
            .filter(|tool| tool.name == "read_file")
            .count(),
        1
    );
    assert!(frozen.contains("mcp__a__alpha"));
}

#[test]
fn minimal_bundle_excludes_dynamic_mcp_and_warns() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("typo")),
        schemas(&["read_file", "write_file", "edit_file", "shell", "list_dir"]),
        schemas(&["mcp__a__alpha"]),
    );
    assert_eq!(frozen.mcp_count(), 0);
    assert!(
        frozen
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_bundle_mcp_excluded")
    );
    assert!(!frozen.contains("mcp__a__alpha"));
}

#[test]
fn read_only_selection_drops_writes_even_if_policy_leaks_one() {
    let frozen = freeze(
        select_bundle("verifier", "verification", Some("review")),
        schemas(&["read_file", "write_file", "shell", "process"]),
        Vec::new(),
    );
    // write_file is not in the verification bundle, so it is dropped.
    assert!(!frozen.contains("write_file"));
    assert!(frozen.contains("shell"));
    assert!(frozen.contains("process"));
    assert!(
        !frozen
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_bundle_read_only_violation"),
        "{:?}",
        frozen.warnings
    );
}

#[test]
fn telemetry_payload_has_no_schema_text_and_has_stable_fields() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file", "write_file", "shell", "edit_file"]),
        schemas(&["mcp__a__alpha"]),
    );
    let payload = frozen.telemetry_payload();
    assert_eq!(payload["tool_bundle"], "coding");
    assert_eq!(payload["tool_bundle_frozen"], true);
    assert_eq!(payload["tool_bundle_tool_count"], 4);
    assert_eq!(payload["tool_bundle_mcp_count"], 1);
    assert_eq!(payload["tool_bundle_total_tool_count"], 5);
    assert_eq!(payload["tool_bundle_target_limit"], 40);
    assert_eq!(payload["tool_bundle_within_target"], true);
    assert!(payload["tool_bundle_hash"].as_str().unwrap().len() == 64);
    assert!(payload["tool_bundle_tools_hash"].as_str().unwrap().len() == 64);
    let text = payload.to_string();
    assert!(!text.contains("description for"));
}

#[test]
fn category_counts_are_sorted_and_sum_to_the_bundle() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file", "write_file", "shell", "edit_file", "delegate"]),
        schemas(&["mcp__a__alpha"]),
    );
    let counts = frozen.category_counts();
    let mut sorted = counts
        .iter()
        .map(|count| count.category)
        .collect::<Vec<_>>();
    sorted.sort();
    let actual = counts
        .iter()
        .map(|count| count.category)
        .collect::<Vec<_>>();
    assert_eq!(actual, sorted);
    assert_eq!(
        counts.iter().map(|count| count.tools).sum::<usize>(),
        frozen.tool_count()
    );
    assert_eq!(
        counts.iter().map(|count| count.schema_bytes).sum::<u64>(),
        frozen
            .tools
            .iter()
            .map(|tool| canonical_tool_json(tool).len() as u64)
            .sum::<u64>()
    );
    assert!(counts.iter().any(|count| count.category == "files"));
    assert!(counts.iter().any(|count| count.category == "mcp"));
    assert!(counts.iter().any(|count| count.category == "delegation"));
}

#[test]
fn manifest_payload_has_names_hashes_and_no_schema_text() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file", "write_file", "shell", "edit_file"]),
        schemas(&["mcp__a__alpha"]),
    );
    let manifest = frozen.manifest_payload();
    assert_eq!(manifest["bundle"], "coding");
    assert_eq!(manifest["frozen"], true);
    assert_eq!(manifest["builtin_count"], 4);
    assert_eq!(manifest["mcp_count"], 1);
    assert_eq!(manifest["total_count"], 5);
    let tools = manifest["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    for tool in tools {
        assert!(tool["name"].as_str().is_some());
        assert!(tool["schema_hash"].as_str().unwrap().len() == 64);
        assert!(tool["category"].as_str().is_some());
    }
    let text = manifest.to_string();
    assert!(!text.contains("description for"));
    assert!(!text.contains(r#""parameters""#));
    assert_eq!(manifest["schema_bytes"], frozen.schema_bytes());
    assert_eq!(manifest["tokens_estimate"], frozen.estimated_tokens());
}

#[test]
fn summary_payload_bounds_tool_metadata() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file", "write_file", "shell", "edit_file"]),
        Vec::new(),
    );
    let summary = frozen.summary_payload(true);
    assert_eq!(summary["bundle"], "coding");
    assert_eq!(summary["builtin_count"], 4);
    assert_eq!(summary["tools"].as_array().unwrap().len(), 4);
    for tool in summary["tools"].as_array().unwrap() {
        assert!(tool["schema_hash"].as_str().unwrap().len() == 64);
        assert!(tool["description_chars"].as_u64().unwrap() > 0);
    }
    let without = frozen.summary_payload(false);
    assert_eq!(without["tools"].as_array().unwrap().len(), 0);
}

#[test]
fn catalog_entries_are_bounded_and_sorted() {
    let entries = catalog_entries();
    assert_eq!(entries.len(), TOOL_BUNDLE_DEFINITIONS.len());
    let minimal = entries
        .iter()
        .find(|entry| entry.kind == ToolBundleKind::Minimal)
        .unwrap();
    assert_eq!(minimal.requested_count, 6);
    assert_eq!(minimal.target_limit, Some(MINIMAL_TOOL_LIMIT));
    let leader = entries
        .iter()
        .find(|entry| entry.kind == ToolBundleKind::Leader)
        .unwrap();
    assert_eq!(leader.requested_count, 53);
    let orchestrator = entries
        .iter()
        .find(|entry| entry.kind == ToolBundleKind::LeaderOrchestrator)
        .unwrap();
    assert_eq!(orchestrator.requested_count, 44);
    assert_eq!(
        orchestrator.target_limit,
        Some(LEADER_ORCHESTRATOR_TOOL_LIMIT)
    );
    assert!(orchestrator.requested_count <= LEADER_ORCHESTRATOR_TOOL_LIMIT);
    assert!(orchestrator.requested_count < leader.requested_count);
    let coding = entries
        .iter()
        .find(|entry| entry.kind == ToolBundleKind::Coding)
        .unwrap();
    assert_eq!(coding.requested_count, 39);
    assert_eq!(coding.target_limit, Some(CODING_TOOL_LIMIT));
    let full = entries
        .iter()
        .find(|entry| entry.kind == ToolBundleKind::Full)
        .unwrap();
    assert_eq!(full.requested_count, 0);
    assert_eq!(full.target_limit, None);
}

#[test]
fn estimate_tool_tokens_is_monotonic() {
    let small = schemas(&["read_file"]);
    let large = schemas(&["read_file", "write_file", "shell"]);
    assert!(estimate_tool_tokens(&small) < estimate_tool_tokens(&large));
    assert!(estimate_tool_tokens(&small) > 0);
}

#[test]
fn kind_names_round_trip_and_display() {
    for kind in [
        ToolBundleKind::Leader,
        ToolBundleKind::LeaderOrchestrator,
        ToolBundleKind::Coding,
        ToolBundleKind::Research,
        ToolBundleKind::Verification,
        ToolBundleKind::Minimal,
        ToolBundleKind::Full,
    ] {
        assert_eq!(ToolBundleKind::parse(kind.as_str()), Some(kind));
        assert_eq!(kind.to_string(), kind.as_str());
    }
    assert_eq!(
        ToolBundleKind::parse(" LEADER "),
        Some(ToolBundleKind::Leader)
    );
    assert_eq!(
        ToolBundleKind::parse("orchestrator"),
        Some(ToolBundleKind::LeaderOrchestrator)
    );
    assert_eq!(ToolBundleKind::parse("nope"), None);
    assert!(ToolBundleKind::Leader.is_partitioned());
    assert!(ToolBundleKind::LeaderOrchestrator.is_partitioned());
    assert!(!ToolBundleKind::Full.is_partitioned());
}

#[test]
fn target_limits_and_mcp_semantics_are_explicit() {
    assert_eq!(ToolBundleKind::Leader.target_limit(), Some(55));
    assert_eq!(
        ToolBundleKind::LeaderOrchestrator.target_limit(),
        Some(LEADER_ORCHESTRATOR_TOOL_LIMIT)
    );
    assert_eq!(ToolBundleKind::Coding.target_limit(), Some(40));
    assert_eq!(ToolBundleKind::Minimal.target_limit(), Some(12));
    assert_eq!(ToolBundleKind::Research.target_limit(), None);
    assert_eq!(ToolBundleKind::Verification.target_limit(), None);
    assert_eq!(ToolBundleKind::Full.target_limit(), None);
    assert!(ToolBundleKind::Leader.allows_dynamic_mcp());
    assert!(ToolBundleKind::LeaderOrchestrator.allows_dynamic_mcp());
    assert!(ToolBundleKind::Coding.allows_dynamic_mcp());
    assert!(!ToolBundleKind::Minimal.allows_dynamic_mcp());
    assert!(ToolBundleKind::Full.allows_dynamic_mcp());
}

#[test]
fn bundle_tool_specs_expose_categories_and_write_flags() {
    let specs = bundle_tool_specs(ToolBundleKind::Coding, "worker", "coding");
    let by_name = specs
        .iter()
        .map(|spec| (spec.name, *spec))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(by_name["write_file"].category, ToolCategory::Files);
    assert!(by_name["write_file"].workspace_write);
    assert_eq!(by_name["git"].category, ToolCategory::Git);
    assert!(!by_name["git"].workspace_write);
    assert_eq!(by_name["delegate"].category, ToolCategory::Delegation);
    assert!(by_name["delegate"].delegation);
    assert_eq!(by_name["lsp_query"].category, ToolCategory::Diagnostics);
    let minimal = bundle_tool_specs(ToolBundleKind::Minimal, "worker", "coding");
    assert_eq!(minimal.len(), 6);
    assert!(
        minimal
            .iter()
            .all(|spec| catalog_entry(spec.name).is_some())
    );
}

#[test]
fn freeze_deduplicates_builtin_schemas_by_name() {
    let mut duplicate = schema("read_file");
    duplicate.description = "second copy".into();
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        vec![schema("read_file"), duplicate, schema("write_file")],
        Vec::new(),
    );
    assert_eq!(
        frozen
            .tools
            .iter()
            .filter(|tool| tool.name == "read_file")
            .count(),
        1
    );
    assert_eq!(frozen.tool_count(), 2);
}

#[test]
fn full_bundle_appends_dynamic_mcp_but_minimal_does_not() {
    let full = freeze(
        full_selection("worker", "coding"),
        schemas(&["read_file", "remote_exec"]),
        schemas(&["mcp__z__z", "mcp__a__a"]),
    );
    assert_eq!(full.kind(), ToolBundleKind::Full);
    assert_eq!(full.mcp_count(), 2);
    assert_eq!(
        full.mcp_tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["mcp__a__a", "mcp__z__z"]
    );
    let minimal = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        schemas(&["read_file", "write_file", "edit_file", "shell", "list_dir"]),
        schemas(&["mcp__a__a"]),
    );
    assert_eq!(minimal.mcp_count(), 0);
    assert!(
        minimal
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_bundle_mcp_excluded")
    );
}

#[test]
fn dynamic_mcp_cap_is_enforced_deterministically() {
    let mcp = (0..(MAX_BUNDLE_MCP_TOOLS + 5))
        .map(|index| schema(&format!("mcp__srv__tool_{index:02}")))
        .collect::<Vec<_>>();
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file"]),
        mcp,
    );
    assert_eq!(frozen.mcp_count(), MAX_BUNDLE_MCP_TOOLS);
    assert_eq!(
        frozen.mcp_tools.last().map(|tool| tool.name.as_str()),
        Some("mcp__srv__tool_31")
    );
    let mut reversed = (0..(MAX_BUNDLE_MCP_TOOLS + 5))
        .rev()
        .map(|index| schema(&format!("mcp__srv__tool_{index:02}")))
        .collect::<Vec<_>>();
    reversed.truncate(MAX_BUNDLE_MCP_TOOLS + 5);
    let again = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file"]),
        reversed,
    );
    assert_eq!(frozen.tools_hash, again.tools_hash);
}

#[test]
fn empty_bundle_produces_a_warning_not_a_panic() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        Vec::new(),
        Vec::new(),
    );
    assert_eq!(frozen.tool_count(), 0);
    assert!(
        frozen
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_bundle_empty")
    );
}

#[test]
fn requested_and_omitted_lists_are_sorted_and_bounded() {
    let frozen = freeze(
        select_bundle("leader", "generic", None),
        schemas(&["read_file", "shell"]),
        Vec::new(),
    );
    let mut sorted = frozen.requested.clone();
    sorted.sort();
    assert_eq!(frozen.requested, sorted);
    let mut omitted = frozen.omitted.clone();
    omitted.sort();
    assert_eq!(frozen.omitted, omitted);
    assert!(frozen.omitted.contains(&"write_file".to_string()));
    assert!(!frozen.omitted.contains(&"read_file".to_string()));
    assert_eq!(
        frozen.requested.len(),
        frozen.builtin_count() + frozen.omitted.len()
    );
}

#[test]
fn manager_bundle_keeps_authority_delegation_and_prunes_workspace_writes() {
    let manager = bundle_tool_names(ToolBundleKind::Leader, "manager", "coding");
    for forbidden in [
        "write_file",
        "edit_file",
        "apply_patch",
        "file_manage",
        "shell",
        "process",
        "browser",
        "computer",
    ] {
        assert!(
            !manager.contains(&forbidden),
            "Manager requested {forbidden}"
        );
    }
    for authority in [
        "delegate",
        "delegate_many",
        "delegate_acp",
        "scout",
        "task_control",
    ] {
        assert!(
            manager.contains(&authority),
            "Manager must retain authority tool {authority}"
        );
    }
    assert!(manager.contains(&"read_file"));
    assert!(manager.contains(&"git"));
    assert!(manager.contains(&"team_status"));
    assert!(manager.contains(&"task_control"));
}

#[test]
fn scout_bundle_is_read_only_and_keeps_exploration_tools() {
    let scout = bundle_tool_names(ToolBundleKind::Research, "scout", "research");
    for required in [
        "read_file",
        "grep",
        "repo_map",
        "find_symbol",
        "code_diagnostics",
        "list_sources",
        "search_sources",
        "recall",
        "team_status",
        "read_tool_output",
    ] {
        assert!(scout.contains(&required), "Scout missing {required}");
    }
    for forbidden in [
        "shell",
        "write_file",
        "edit_file",
        "apply_patch",
        "process",
        "delegate",
        "ask_user",
        "use_skill",
        "browser",
        "computer",
    ] {
        assert!(!scout.contains(&forbidden), "Scout advertised {forbidden}");
    }
}

#[test]
fn unknown_role_falls_back_to_full() {
    let selection = select_bundle("auditor", "generic", Some("research"));
    assert_eq!(selection.kind, ToolBundleKind::Full);
    assert!(selection.fallback);
    assert_eq!(selection.reason, "unknown_role_full");
    assert_eq!(
        bundle_tool_names(selection.kind, "auditor", "generic"),
        Vec::<&str>::new()
    );
}

#[test]
fn leader_orchestrator_bundle_is_read_only_bounded_and_stable() {
    let names = selected_names(
        ToolBundleKind::LeaderOrchestrator,
        ROLE_LEADER,
        PROFILE_GENERIC,
    );
    assert_eq!(names.len(), LEADER_ORCHESTRATOR_TOOLS.len());
    assert_eq!(names.len(), 44);
    assert!(names.len() <= LEADER_ORCHESTRATOR_TOOL_LIMIT);
    assert!(
        names.len() < LEADER_TOOLS.len(),
        "orchestrator must be smaller than the default Leader surface"
    );
    for forbidden in [
        "write_file",
        "edit_file",
        "apply_patch",
        "file_manage",
        "run_script",
        "shell",
        "process",
        "wait_for",
        "run_project_task",
        "project_profile",
        "local_http",
        "browser",
        "computer",
        "mcp",
        "remote_write",
        "remote_exec",
        "remote_worktree",
        "remote_git",
        "remote_read",
        "remote_list",
        "archive_extract",
        "media_transcode",
        "publish_artifact_file",
    ] {
        assert!(
            !names.contains(&forbidden),
            "orchestrator bundle must not advertise {forbidden}"
        );
    }
    for required in [
        "read_file",
        "read_files",
        "grep",
        "git",
        "repo_map",
        "fetch_url",
        "web_search",
        "recall",
        "remember",
        "search_sources",
        "publish_artifact",
        "list_artifacts",
        "read_artifact",
        "ask_user",
        "coordinate",
        "team_status",
        "timer",
        "todo_write",
        "delegate",
        "delegate_acp",
        "submit_team_plan",
        "plan_fanout",
        "run_team_plan",
        "deliberate_team_plan",
        "scout",
        "task_control",
        "task_detail",
        "report_progress",
        "wait_for_gate",
        "budget_status",
        "tool_search",
    ] {
        assert!(
            names.contains(&required),
            "orchestrator bundle missing {required}"
        );
    }
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names, sorted, "names must be sorted and unique");
    for name in &names {
        assert!(catalog_entry(name).is_some(), "missing metadata for {name}");
    }
    // A coding profile never re-adds the GUI surfaces in this mode.
    let coding = selected_names(
        ToolBundleKind::LeaderOrchestrator,
        ROLE_LEADER,
        PROFILE_CODING,
    );
    assert_eq!(coding, names);
    // Managers keep the parallel Worker batch and lose every write tool.
    let manager = selected_names(
        ToolBundleKind::LeaderOrchestrator,
        ROLE_MANAGER,
        PROFILE_CODING,
    );
    assert!(manager.contains(&"delegate_many"));
    assert!(manager.len() <= LEADER_ORCHESTRATOR_TOOL_LIMIT);
    for name in &manager {
        let spec = catalog_entry(name).expect("catalog");
        assert!(!spec.workspace_write, "Manager received {name}");
        assert!(
            !matches!(*name, "shell" | "process" | "browser" | "computer"),
            "Manager received {name}"
        );
    }
}

#[test]
fn orchestrator_freeze_is_smaller_than_the_standard_leader_bundle() {
    let standard = freeze(
        select_bundle(ROLE_LEADER, PROFILE_GENERIC, None),
        schemas(LEADER_TOOLS),
        Vec::new(),
    );
    let orchestrator = freeze(
        select_bundle_with_mode(
            ROLE_LEADER,
            PROFILE_GENERIC,
            None,
            ToolBundleMode::LeaderOrchestrator,
        ),
        schemas(LEADER_ORCHESTRATOR_TOOLS),
        Vec::new(),
    );
    assert_eq!(orchestrator.kind(), ToolBundleKind::LeaderOrchestrator);
    assert_eq!(orchestrator.builtin_count(), 44);
    assert_eq!(orchestrator.omitted, Vec::<String>::new());
    assert_eq!(orchestrator.within_target(), Some(true));
    assert!(orchestrator.builtin_count() < standard.builtin_count());
    assert!(orchestrator.schema_bytes() < standard.schema_bytes());
    assert_ne!(orchestrator.bundle_hash, standard.bundle_hash);
    assert_ne!(orchestrator.tools_hash, standard.tools_hash);
    assert_ne!(
        bundle_contract_hash(&orchestrator.selection),
        bundle_contract_hash(&standard.selection)
    );
    let again = freeze(
        select_bundle_with_mode(
            ROLE_LEADER,
            PROFILE_GENERIC,
            None,
            ToolBundleMode::LeaderOrchestrator,
        ),
        schemas(LEADER_ORCHESTRATOR_TOOLS),
        Vec::new(),
    );
    assert_eq!(orchestrator.tool_names(), again.tool_names());
    assert_eq!(orchestrator.bundle_hash, again.bundle_hash);
    assert_eq!(orchestrator.tools_hash, again.tools_hash);
}

#[test]
fn mode_selection_preserves_the_standard_default() {
    for (role, profile, kind) in [
        (ROLE_LEADER, PROFILE_GENERIC, None),
        (ROLE_MANAGER, PROFILE_CODING, Some("implementation")),
        (ROLE_WORKER, PROFILE_CODING, Some("implementation")),
        (ROLE_VERIFIER, PROFILE_VERIFICATION, Some("review")),
        (ROLE_SCOUT, PROFILE_RESEARCH, None),
    ] {
        assert_eq!(
            select_bundle_with_mode(role, profile, kind, ToolBundleMode::Standard),
            select_bundle(role, profile, kind),
            "{role}/{profile}"
        );
    }
    let orchestrator = select_bundle_with_mode(
        ROLE_LEADER,
        PROFILE_GENERIC,
        Some("implementation"),
        ToolBundleMode::LeaderOrchestrator,
    );
    assert_eq!(orchestrator.kind, ToolBundleKind::LeaderOrchestrator);
    assert_eq!(orchestrator.reason, "mode_leader_orchestrator");
    assert!(!orchestrator.fallback);
    assert_eq!(orchestrator.task_kind.as_deref(), Some("implementation"));
    let manager = select_bundle_with_mode(
        " Manager ",
        " Coding ",
        None,
        ToolBundleMode::LeaderOrchestrator,
    );
    assert_eq!(manager.kind, ToolBundleKind::LeaderOrchestrator);
    assert_eq!(manager.role, "manager");
    assert_eq!(manager.profile, "coding");
    // Other roles ignore the mode entirely.
    for (role, profile) in [
        (ROLE_WORKER, PROFILE_CODING),
        (ROLE_LABOUR, PROFILE_CODING),
        (ROLE_VERIFIER, PROFILE_VERIFICATION),
        (ROLE_SCOUT, PROFILE_RESEARCH),
    ] {
        assert_eq!(
            select_bundle_with_mode(
                role,
                profile,
                Some("implementation"),
                ToolBundleMode::LeaderOrchestrator
            ),
            select_bundle(role, profile, Some("implementation")),
            "{role}/{profile}"
        );
    }
    for mode in [ToolBundleMode::Standard, ToolBundleMode::LeaderOrchestrator] {
        assert_eq!(ToolBundleMode::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(
        ToolBundleMode::parse("default"),
        Some(ToolBundleMode::Standard)
    );
    assert_eq!(ToolBundleMode::default(), ToolBundleMode::Standard);
}

#[test]
fn capability_gates_are_bounded_sorted_and_catalogued() {
    let mut previous = "";
    let mut seen = BTreeSet::new();
    for gate in TOOL_CAPABILITY_GATES {
        assert!(seen.insert(gate.tool), "duplicate gate for {}", gate.tool);
        assert!(
            gate.tool > previous,
            "gate table must be sorted by tool name"
        );
        previous = gate.tool;
        assert!(
            catalog_entry(gate.tool).is_some(),
            "gated tool {} is not catalogued",
            gate.tool
        );
        assert!(
            !gate.requires.is_empty(),
            "gate for {} requires nothing",
            gate.tool
        );
        for capability in gate.requires {
            assert!(
                ToolCapability::ALL.contains(capability),
                "{} requires an unknown capability",
                gate.tool
            );
        }
    }
    assert_eq!(seen.len(), TOOL_CAPABILITY_GATES.len());
    assert_eq!(ToolCapability::ALL.len(), 9);
}

#[test]
fn capability_defaults_are_permissive_and_none_is_conservative() {
    let permissive = ToolCapabilities::default();
    assert_eq!(permissive, ToolCapabilities::all());
    assert!(permissive.gated_off().is_empty());
    let conservative = ToolCapabilities::none();
    assert_eq!(conservative.gated_off().len(), 9);
    for tool in [
        "mcp",
        "remote_read",
        "remote_write",
        "remote_exec",
        "remote_git",
        "remote_list",
        "remote_worktree",
        "archive_list",
        "archive_extract",
        "media_info",
        "media_transcode",
        "browser",
        "computer",
        "web_search",
        "publish_artifact_file",
        "lsp_query",
    ] {
        assert!(permissive.allows_tool(tool), "permissive hid {tool}");
        assert!(!conservative.allows_tool(tool), "none advertised {tool}");
    }
    // Core/read surfaces are never capability-gated.
    for tool in [
        "fetch_url",
        "read_file",
        "shell",
        "write_file",
        "publish_artifact",
        "list_artifacts",
        "read_artifact",
        "read_pdf",
        "read_image",
        "read_document",
        "data_query",
        "use_skill",
    ] {
        assert!(conservative.allows_tool(tool), "none hid core tool {tool}");
    }
    let payload = conservative.payload();
    assert_eq!(payload["mcp_configured"], false);
    assert_eq!(payload["gated_off"].as_array().unwrap().len(), 9);
    assert_eq!(payload["gated_off"][0], "mcp");
    assert_eq!(payload["gated_off"][8], "lsp");
}

#[test]
fn capability_flags_control_only_their_gated_tools() {
    for (capability, allowed, denied) in [
        (ToolCapability::Mcp, "mcp", "remote_read"),
        (ToolCapability::RemoteHost, "remote_write", "mcp"),
        (ToolCapability::ArchiveMedia, "media_info", "browser"),
        (ToolCapability::BrowserHelper, "browser", "computer"),
        (ToolCapability::ExperimentalTools, "run_script", "browser"),
        (ToolCapability::WebSearch, "web_search", "lsp_query"),
        (
            ToolCapability::Artifacts,
            "publish_artifact_file",
            "archive_extract",
        ),
        (ToolCapability::Lsp, "lsp_query", "mcp"),
    ] {
        let capabilities = ToolCapabilities::none().with(capability, true);
        assert!(
            capabilities.allows_tool(allowed),
            "{} should enable {allowed}",
            capability.as_str()
        );
        assert!(
            !capabilities.allows_tool(denied),
            "{} should not enable {denied}",
            capability.as_str()
        );
    }
    // computer needs both the packaged helper and explicit project consent.
    let helper_only = ToolCapabilities::none().with(ToolCapability::ComputerHelper, true);
    assert!(!helper_only.allows_tool("computer"));
    let computer = helper_only.with(ToolCapability::ExperimentalTools, true);
    assert!(computer.allows_tool("computer"));
    // archive_extract needs both the archive reader and the artifact store.
    let archive_only = ToolCapabilities::none().with(ToolCapability::ArchiveMedia, true);
    assert!(archive_only.allows_tool("archive_list"));
    assert!(!archive_only.allows_tool("archive_extract"));
    let both = archive_only.with(ToolCapability::Artifacts, true);
    assert!(both.allows_tool("archive_extract"));
}

#[test]
fn capability_serde_defaults_missing_fields_to_permissive() {
    let full: ToolCapabilities =
        serde_json::from_value(serde_json::json!({})).expect("empty object deserializes");
    assert_eq!(full, ToolCapabilities::all());
    let partial: ToolCapabilities =
        serde_json::from_value(serde_json::json!({"mcp_configured": false}))
            .expect("partial object deserializes");
    assert!(!partial.mcp_configured);
    assert!(partial.remote_host_configured);
    assert!(partial.allows_tool("remote_read"));
    assert!(!partial.allows_tool("mcp"));
    let round_trip: ToolCapabilities =
        serde_json::from_value(serde_json::to_value(ToolCapabilities::none()).unwrap()).unwrap();
    assert_eq!(round_trip, ToolCapabilities::none());
}

#[test]
fn selection_normalizes_role_and_profile_case_and_whitespace() {
    let selection = select_bundle("  WoRkEr ", " CODING ", Some("  Trivial  "));
    assert_eq!(selection.kind, ToolBundleKind::Minimal);
    assert_eq!(selection.role, "worker");
    assert_eq!(selection.profile, "coding");
    assert_eq!(selection.task_kind.as_deref(), Some("Trivial"));
}

#[test]
fn canonical_json_handles_nested_arrays_and_unicode() {
    let mut tool = schema("unicode");
    tool.description = "héllo 世界".into();
    tool.parameters = json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "z": {"type": "string"},
                        "a": {"type": "number"}
                    }
                }
            },
            "enum": ["β", "α"]
        }
    });
    let json = canonical_tool_json(&tool);
    assert!(json.contains("héllo 世界"));
    let outer = json.find(r#""properties":{"enum""#).unwrap();
    let inner = json.find(r#""properties":{"a""#).unwrap();
    assert!(outer < inner);
    // Array order is semantic and must be preserved.
    assert!(json.find("\"β\"").unwrap() < json.find("\"α\"").unwrap());
    assert_eq!(json, canonical_tool_json(&tool));
    assert_eq!(tool_schema_hash(&tool), tool_schema_hash(&tool));
}

#[test]
fn canonical_tool_json_field_order_is_name_description_parameters() {
    let json = canonical_tool_json(&schema("ordered"));
    let name = json.find(r#""name""#).unwrap();
    let description = json.find(r#""description""#).unwrap();
    let parameters = json.find(r#""parameters""#).unwrap();
    assert!(name < description);
    assert!(description < parameters);
    assert!(json.starts_with(r#"{"name":"ordered""#));
}

#[test]
fn canonical_hash_is_invariant_under_all_permutations() {
    let base = schemas(&["alpha", "beta", "gamma", "delta", "epsilon"]);
    let expected = canonical_tools_hash(&base);
    let permutations = [
        vec![4, 3, 2, 1, 0],
        vec![1, 0, 3, 4, 2],
        vec![2, 4, 0, 1, 3],
        vec![0, 2, 1, 3, 4],
        vec![3, 1, 4, 0, 2],
    ];
    for order in permutations {
        let permuted = order
            .into_iter()
            .map(|index| base[index].clone())
            .collect::<Vec<_>>();
        assert_eq!(canonical_tools_hash(&permuted), expected);
        assert_eq!(canonical_tools_json(&permuted), canonical_tools_json(&base));
    }
}

#[test]
fn bundle_hash_includes_role_and_profile_identity() {
    let tools = schemas(&["read_file", "write_file", "shell", "edit_file"]);
    let coding = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        tools.clone(),
        Vec::new(),
    );
    let research = freeze(
        select_bundle("worker", "research", Some("trivial")),
        tools,
        Vec::new(),
    );
    assert_eq!(coding.tools_hash, research.tools_hash);
    assert_ne!(coding.bundle_hash, research.bundle_hash);
}

#[test]
fn leader_schema_estimate_is_much_smaller_than_full_catalog() {
    let leader = bundle_tool_names(ToolBundleKind::Leader, "leader", "generic")
        .into_iter()
        .map(|name| {
            let mut tool = schema(name);
            tool.description = format!(
                "{} description that is intentionally long enough to model a real schema",
                name
            );
            tool
        })
        .collect::<Vec<_>>();
    let full = BUNDLE_TOOL_CATALOG
        .iter()
        .map(|entry| {
            let mut tool = schema(entry.name);
            tool.description = format!(
                "{} description that is intentionally long enough to model a real schema",
                entry.name
            );
            tool
        })
        .collect::<Vec<_>>();
    let leader_tokens = estimate_tool_tokens(&leader);
    let full_tokens = estimate_tool_tokens(&full);
    assert!(leader_tokens < full_tokens);
    assert!(leader_tokens * 2 < full_tokens * 3);
    assert!(canonical_tools_json(&leader).len() < canonical_tools_json(&full).len());
}

#[test]
fn summary_payload_marks_unbundled_tools_without_panicking() {
    let mut custom = schema("custom_tool");
    custom.description = "custom".into();
    let frozen = freeze(full_selection("worker", "coding"), vec![custom], Vec::new());
    let summary = frozen.summary_payload(true);
    assert_eq!(summary["tools"][0]["category"], "unbundled");
    assert_eq!(summary["tools"][0]["workspace_write"], false);
    assert_eq!(summary["requested"].as_array().unwrap().len(), 0);
}

#[test]
fn telemetry_warnings_are_structured_and_bounded() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        schemas(&["read_file"]),
        Vec::new(),
    );
    let payload = frozen.telemetry_payload();
    let warnings = payload["tool_bundle_warnings"].as_array().unwrap();
    assert!(!warnings.is_empty());
    for warning in warnings {
        assert!(warning["code"].as_str().is_some());
        assert!(warning["message"].as_str().is_some());
    }
    assert_eq!(payload["tool_bundle_omitted"].as_array().unwrap().len(), 5);
}

#[test]
fn catalog_rows_have_consistent_representatives() {
    for entry in catalog_entries() {
        assert!(!entry.title.is_empty());
        assert!(!entry.summary.is_empty());
        if let Some(limit) = entry.target_limit {
            assert!(
                entry.requested_count <= limit,
                "{} requested {} > {limit}",
                entry.kind.as_str(),
                entry.requested_count
            );
        }
        match entry.kind {
            ToolBundleKind::Leader => assert_eq!(entry.representative_role, "leader"),
            ToolBundleKind::LeaderOrchestrator => {
                assert_eq!(entry.representative_role, "leader")
            }
            ToolBundleKind::Verification => assert_eq!(entry.representative_role, "verifier"),
            ToolBundleKind::Coding | ToolBundleKind::Minimal => {
                assert_eq!(entry.representative_role, "worker")
            }
            ToolBundleKind::Research => assert_eq!(entry.representative_profile, "research"),
            ToolBundleKind::Full => assert_eq!(entry.requested_count, 0),
        }
    }
}

#[test]
fn matrix_audit_is_clean_and_catalog_covers_every_partitioned_name() {
    assert!(audit_matrix().is_empty(), "{:?}", audit_matrix());
    for kind in [
        ToolBundleKind::Leader,
        ToolBundleKind::LeaderOrchestrator,
        ToolBundleKind::Coding,
        ToolBundleKind::Research,
        ToolBundleKind::Verification,
        ToolBundleKind::Minimal,
    ] {
        for (role, profile) in [
            ("leader", "coding"),
            ("manager", "coding"),
            ("worker", "coding"),
            ("worker", "research"),
            ("worker", "verification"),
            ("labour", "coding"),
            ("verifier", "verification"),
            ("scout", "research"),
        ] {
            let names = bundle_tool_names(kind, role, profile);
            let mut deduped = names.clone();
            deduped.dedup();
            assert_eq!(names, deduped);
            for name in names {
                assert!(
                    catalog_entry(name).is_some(),
                    "{kind:?} {role}/{profile} missing metadata for {name}"
                );
            }
        }
    }
}

#[test]
fn definitions_are_stable_and_full_has_no_explicit_tools() {
    assert_eq!(definition(ToolBundleKind::Leader).tools, LEADER_TOOLS);
    assert_eq!(
        definition(ToolBundleKind::LeaderOrchestrator).tools,
        LEADER_ORCHESTRATOR_TOOLS
    );
    assert_eq!(definition(ToolBundleKind::Coding).tools, CODING_TOOLS);
    assert_eq!(definition(ToolBundleKind::Research).tools, RESEARCH_TOOLS);
    assert_eq!(
        definition(ToolBundleKind::Verification).tools,
        VERIFICATION_TOOLS
    );
    assert_eq!(definition(ToolBundleKind::Minimal).tools, MINIMAL_TOOLS);
    assert!(definition(ToolBundleKind::Full).tools.is_empty());
    assert_eq!(definition(ToolBundleKind::Full).kind, ToolBundleKind::Full);
}

#[test]
fn frozen_bundle_reports_schema_bytes_and_token_estimates() {
    let frozen = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file", "write_file", "shell", "edit_file"]),
        schemas(&["mcp__a__alpha"]),
    );
    assert!(frozen.schema_bytes() > 0);
    assert_eq!(
        frozen.schema_bytes(),
        canonical_tools_json(&frozen.tools).len() as u64
    );
    assert_eq!(frozen.estimated_tokens(), frozen.schema_bytes() / 4);
    let payload = frozen.telemetry_payload();
    assert_eq!(payload["tool_bundle_schema_bytes"], frozen.schema_bytes());
    assert_eq!(
        payload["tool_bundle_tokens_estimate"],
        frozen.estimated_tokens()
    );
    let summary = frozen.summary_payload(true);
    assert_eq!(summary["schema_bytes"], frozen.schema_bytes());
    assert_eq!(summary["estimated_tokens"], frozen.estimated_tokens());
}

#[test]
fn every_task_kind_alias_maps_to_the_expected_bundle() {
    for kind in [
        "implementation",
        "implement",
        "implementing",
        "coding",
        "code",
        "edit",
        "fix",
        "bugfix",
        "bug_fix",
        "bug-fix",
        "refactor",
        "feature",
        "test",
        "testing",
        "build",
        "integration",
        "integrate",
    ] {
        assert_eq!(
            task_kind_bundle(kind),
            Some(ToolBundleKind::Coding),
            "{kind}"
        );
    }
    for kind in [
        "verification",
        "verify",
        "review",
        "audit",
        "validate",
        "validation",
        "check",
        "quality",
        "quality-gate",
    ] {
        assert_eq!(
            task_kind_bundle(kind),
            Some(ToolBundleKind::Verification),
            "{kind}"
        );
    }
    for kind in [
        "research",
        "investigate",
        "investigation",
        "discovery",
        "explore",
        "exploration",
        "spike",
        "analysis",
        "analyze",
        "design",
        "docs",
        "documentation",
    ] {
        assert_eq!(
            task_kind_bundle(kind),
            Some(ToolBundleKind::Research),
            "{kind}"
        );
    }
    for kind in [
        "minimal",
        "trivial",
        "typo",
        "format",
        "formatting",
        "rename",
        "comment",
        "comments",
        "lint",
        "one_file",
        "one-file",
        "onefile",
        "small",
        "chore",
    ] {
        assert_eq!(
            task_kind_bundle(kind),
            Some(ToolBundleKind::Minimal),
            "{kind}"
        );
    }
    for kind in ["", " ", "unknown", "epic", "discovery-of-unknowns"] {
        assert_eq!(task_kind_bundle(kind), None, "{kind}");
    }
}

#[test]
fn requested_counts_for_standard_combinations_are_locked() {
    // These are the static request counts before role-policy resolution.
    // Actual runtime counts are asserted by the agent matrix test.
    let expected = [
        (ToolBundleKind::Leader, "leader", "generic", 53),
        (ToolBundleKind::Leader, "leader", "coding", 55),
        (ToolBundleKind::Leader, "manager", "coding", 44),
        (ToolBundleKind::LeaderOrchestrator, "leader", "generic", 44),
        (ToolBundleKind::LeaderOrchestrator, "leader", "coding", 44),
        (ToolBundleKind::LeaderOrchestrator, "manager", "coding", 44),
        (ToolBundleKind::Coding, "worker", "coding", 39),
        (ToolBundleKind::Coding, "labour", "coding", 37),
        (ToolBundleKind::Coding, "worker", "research", 37),
        (ToolBundleKind::Research, "worker", "research", 34),
        (ToolBundleKind::Research, "scout", "research", 33),
        (ToolBundleKind::Verification, "verifier", "verification", 38),
        (ToolBundleKind::Minimal, "worker", "coding", 6),
    ];
    for (kind, role, profile, count) in expected {
        assert_eq!(
            bundle_tool_names(kind, role, profile).len(),
            count,
            "{kind:?} {role}/{profile}"
        );
    }
}

#[test]
fn every_bundle_name_list_is_sorted_and_duplicate_free() {
    for kind in TOOL_BUNDLE_DEFINITIONS
        .iter()
        .map(|definition| definition.kind)
    {
        for (role, profile) in [
            ("leader", "generic"),
            ("leader", "coding"),
            ("leader", "research"),
            ("manager", "coding"),
            ("worker", "coding"),
            ("worker", "research"),
            ("worker", "verification"),
            ("worker", "generic"),
            ("labour", "coding"),
            ("verifier", "verification"),
            ("scout", "research"),
        ] {
            let names = bundle_tool_names(kind, role, profile);
            let mut sorted = names.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(names, sorted, "{kind:?} {role}/{profile}");
        }
    }
}

#[test]
fn canonical_json_handles_empty_and_scalar_parameters() {
    for parameters in [
        json!({}),
        json!(null),
        json!(true),
        json!(42),
        json!("scalar"),
        json!([1, 2, 3]),
    ] {
        let mut tool = schema("edge");
        tool.parameters = parameters;
        let first = canonical_tool_json(&tool);
        assert_eq!(first, canonical_tool_json(&tool));
        assert!(first.starts_with(r#"{"name":"edge","description":"#));
        assert_eq!(tool_schema_hash(&tool).len(), 64);
    }
}

#[test]
fn canonical_json_preserves_array_order_inside_parameter_objects() {
    let mut tool = schema("array_order");
    tool.parameters = json!({
        "type": "object",
        "properties": {
            "values": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"b": {"type": "string"}, "a": {"type": "string"}}
                }
            }
        }
    });
    let json = canonical_tool_json(&tool);
    // Object keys are sorted recursively, but array order is untouched.
    assert!(json.contains(r#""properties":{"a":{"type":"string"},"b":{"type":"string"}}"#));
    assert_eq!(json.matches(r#""type":"array""#).count(), 1);
}

#[test]
fn canonical_json_handles_numbers_booleans_and_null_members() {
    let mut tool = schema("mixed");
    tool.parameters = json!({
        "type": "object",
        "properties": {
            "flag": {"type": "boolean", "default": true},
            "none": {"type": "null"},
            "count": {"type": "integer", "default": 7},
            "ratio": {"type": "number", "default": 1.5}
        },
        "additionalProperties": false
    });
    let json = canonical_tool_json(&tool);
    assert!(json.contains(r#""additionalProperties":false"#));
    assert!(json.contains(r#""default":true"#));
    assert!(json.contains(r#""default":7"#));
    assert!(json.contains(r#""default":1.5"#));
    assert!(json.contains(r#""type":"null""#));
    let again = canonical_tool_json(&tool);
    assert_eq!(json, again);
}

#[test]
fn warning_payload_shape_is_stable() {
    let warning = ToolBundleWarning::new("tool_bundle_omitted", "missing write_file");
    let payload = warning.payload();
    assert_eq!(payload["code"], "tool_bundle_omitted");
    assert_eq!(payload["message"], "missing write_file");
    assert_eq!(payload.as_object().unwrap().len(), 2);
}

#[test]
fn catalog_lookup_is_exact_and_static() {
    assert!(catalog_entry("read_file").is_some());
    assert!(catalog_entry("Read_File").is_none());
    assert!(catalog_entry("not_a_tool").is_none());
    let before = catalog_entry("read_file").unwrap().name;
    let _ = bundle_tool_names(ToolBundleKind::Leader, "leader", "generic");
    let after = catalog_entry("read_file").unwrap().name;
    assert_eq!(before, after);
}

#[test]
fn tool_schema_hash_binds_the_tool_name() {
    let mut alpha = schema("alpha");
    let mut beta = schema("beta");
    alpha.parameters = json!({"type": "object"});
    beta.parameters = json!({"type": "object"});
    assert_ne!(tool_schema_hash(&alpha), tool_schema_hash(&beta));
}

#[test]
fn full_bundle_has_no_target_and_no_explicit_requests() {
    let frozen = freeze(
        full_selection("worker", "coding"),
        schemas(&["read_file", "write_file"]),
        Vec::new(),
    );
    assert_eq!(frozen.target_limit, None);
    assert_eq!(frozen.within_target(), None);
    assert!(frozen.requested.is_empty());
    assert!(frozen.omitted.is_empty());
    assert!(!frozen.selection.kind.is_partitioned());
}

#[test]
fn requested_names_are_always_catalogued_for_partitioned_bundles() {
    for kind in [
        ToolBundleKind::Leader,
        ToolBundleKind::LeaderOrchestrator,
        ToolBundleKind::Coding,
        ToolBundleKind::Research,
        ToolBundleKind::Verification,
        ToolBundleKind::Minimal,
    ] {
        for (role, profile) in [
            ("leader", "generic"),
            ("leader", "coding"),
            ("manager", "coding"),
            ("worker", "coding"),
            ("worker", "research"),
            ("worker", "verification"),
            ("labour", "coding"),
            ("verifier", "verification"),
            ("scout", "research"),
        ] {
            for name in bundle_tool_names(kind, role, profile) {
                assert!(
                    catalog_entry(name).is_some(),
                    "{kind:?} {role}/{profile} requests uncatalogued {name}"
                );
            }
        }
    }
}

#[test]
fn minimal_never_accepts_dynamic_mcp_even_under_the_cap() {
    let mcp = (0..MAX_BUNDLE_MCP_TOOLS)
        .map(|index| schema(&format!("mcp__srv__tool_{index:02}")))
        .collect::<Vec<_>>();
    let frozen = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        schemas(&["read_file", "write_file", "edit_file", "shell", "list_dir"]),
        mcp,
    );
    assert_eq!(frozen.mcp_count(), 0);
    assert_eq!(frozen.tool_count(), 5);
    assert!(
        frozen
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_bundle_mcp_excluded")
    );
}

#[test]
fn selection_payload_includes_fallback_and_task_kind() {
    let fallback = select_bundle("worker", "coding", Some("unknown"));
    let payload = fallback.payload();
    assert_eq!(payload["bundle"], "coding");
    assert_eq!(payload["fallback"], true);
    assert_eq!(payload["task_kind"], "unknown");
    assert_eq!(payload["reason"], "task_kind_unknown_role_default");
    let missing = select_bundle("worker", "generic", None);
    assert_eq!(missing.payload()["bundle"], "coding");
    assert_eq!(missing.payload()["fallback"], true);
}

#[test]
fn bundle_hash_excludes_mcp_but_tools_hash_includes_it() {
    let selection = select_bundle("worker", "coding", Some("implementation"));
    let builtins = schemas(&["read_file", "write_file", "shell", "edit_file"]);
    let without = freeze(selection.clone(), builtins.clone(), Vec::new());
    let with = freeze(
        selection,
        builtins,
        schemas(&["mcp__a__alpha", "mcp__z__zeta"]),
    );
    assert_eq!(without.bundle_hash, with.bundle_hash);
    assert_ne!(without.tools_hash, with.tools_hash);
    assert_eq!(without.builtin_count(), with.builtin_count());
    assert_eq!(with.mcp_count(), 2);
}

#[test]
fn category_counts_cover_mcp_and_unbundled_tools() {
    let frozen = freeze(
        full_selection("worker", "coding"),
        vec![schema("custom_tool")],
        vec![schema("mcp__a__alpha")],
    );
    let counts = frozen.category_counts();
    assert!(counts.iter().any(|count| count.category == "unbundled"));
    assert!(counts.iter().any(|count| count.category == "mcp"));
    assert_eq!(counts.iter().map(|count| count.tools).sum::<usize>(), 2);
}

#[test]
fn canonical_hash_is_stable_for_a_large_nested_schema() {
    let mut tool = schema("large");
    let mut properties = serde_json::Map::new();
    for index in 0..100 {
        properties.insert(
            format!("field_{index:03}"),
            json!({"type": "string", "description": format!("field {index}")}),
        );
    }
    tool.parameters = json!({
        "type": "object",
        "properties": properties,
        "required": (0..100).map(|index| format!("field_{index:03}")).collect::<Vec<_>>()
    });
    let first = canonical_tool_json(&tool);
    let mut rebuilt = tool.clone();
    // Reverse the in-memory object order; canonicalization must restore it.
    if let Some(object) = rebuilt
        .parameters
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        let mut entries = object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>();
        entries.reverse();
        object.clear();
        for (key, value) in entries {
            object.insert(key, value);
        }
    }
    let second = canonical_tool_json(&rebuilt);
    assert_eq!(first, second);
    assert_eq!(tool_schema_hash(&tool), tool_schema_hash(&rebuilt));
    assert!(first.contains("field_000"));
    assert!(first.contains("field_099"));
}

#[test]
fn empty_tool_list_has_a_stable_empty_array_hash() {
    assert_eq!(canonical_tools_json(&[]), "[]");
    assert_eq!(
        canonical_tools_hash(&[]),
        "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
    );
    assert_eq!(estimate_tool_tokens(&[]), 0);
}

#[test]
fn bundle_hash_changes_with_task_kind_even_when_tools_match() {
    let tools = schemas(&["read_file"]);
    let minimal = freeze(
        select_bundle("worker", "coding", Some("trivial")),
        tools.clone(),
        Vec::new(),
    );
    let coding = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        tools,
        Vec::new(),
    );
    // Both previews select the same available schema, but the selection
    // identity (kind + task kind) differs and must change the bundle hash.
    assert_eq!(minimal.tool_names(), coding.tool_names());
    assert_ne!(minimal.bundle_hash, coding.bundle_hash);
    assert_eq!(minimal.tools_hash, coding.tools_hash);
}

#[test]
fn freeze_warning_order_is_deterministic() {
    let run = || {
        freeze(
            select_bundle("worker", "coding", Some("trivial")),
            schemas(&["read_file"]),
            Vec::new(),
        )
    };
    let first = run();
    let second = run();
    assert_eq!(first.warnings, second.warnings);
    assert_eq!(first.omitted, second.omitted);
    assert_eq!(first.bundle_hash, second.bundle_hash);
}

#[test]
fn freeze_does_not_mutate_the_static_definitions() {
    let before = LEADER_TOOLS.len();
    let _ = freeze(
        select_bundle("worker", "coding", Some("implementation")),
        schemas(&["read_file"]),
        Vec::new(),
    );
    let _ = bundle_tool_names(ToolBundleKind::Leader, "leader", "coding");
    assert_eq!(LEADER_TOOLS.len(), before);
    assert_eq!(LEADER_TOOLS, definition(ToolBundleKind::Leader).tools);
}

#[test]
fn selection_payload_is_bounded() {
    let selection = select_bundle("worker", "coding", Some("implementation"));
    let payload = selection.payload();
    assert_eq!(payload["bundle"], "coding");
    assert_eq!(payload["role"], "worker");
    assert_eq!(payload["profile"], "coding");
    assert_eq!(payload["task_kind"], "implementation");
    assert_eq!(payload["fallback"], false);
}
