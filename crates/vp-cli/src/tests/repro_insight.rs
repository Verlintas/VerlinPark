//! Session repro/insight/recipe CLI parse and render tests.

use super::*;

#[test]
fn repro_parses_and_renders_an_inputs_only_manifest() {
    let cli = Cli::try_parse_from(["vp", "repro", "ses-1"]).unwrap();
    match cli.command {
        Command::Repro { session } => assert_eq!(session, "ses-1"),
        other => panic!("expected repro, got {other:?}"),
    }
    let manifest = json!({
        "schema": "verlinpark.session_repro/v1",
        "generated_at": "2026-12-06T00:00:00Z",
        "inputs_only": true,
        "session_id": "ses-1",
        "project_id": "prj-1",
        "session_status": "idle",
        "branch": "main",
        "base_commit": "0123456789abcdef0123456789abcdef01234567",
        "worktree_head": "89abcdef0123456789abcdef0123456789abcdef",
        "prompt_layout": 3,
        "provider": "queue",
        "compatibility": {
            "status": "drift",
            "plan_revision": 2,
            "migration_required": false
        },
        "prompt_prefix": {
            "prompt_prefix_hash": "prefix1234567890",
            "cache_epoch": "epoch1234567890",
            "tool_bundle": "leader",
            "tool_count": 49,
            "mcp_tool_count": 2,
            "preamble_tokens_estimate": 7000,
            "core_hash": "core1234567890",
            "project_hash": "project1234567890",
            "tools_hash": "tools1234567890",
            "volatile_hash": "volatile1234567890"
        },
        "role_models": [
            {"role": "leader", "model": "test-model", "prices_configured": true}
        ],
        "budgets": {
            "token_budget": 1000,
            "cost_budget_usd": 1.5,
            "time_budget_secs": 60,
            "unlimited": false
        },
        "counts": {"events": 7, "usage_entries": 3, "artifacts": 1},
        "warnings": ["inputs only; this manifest is not a deterministic replay"]
    });
    let rendered = crate::render::repro_lines(&manifest).unwrap().join("\n");
    assert!(rendered.contains("session=ses-1"));
    assert!(rendered.contains("compatibility=drift"));
    assert!(rendered.contains("bundle=leader"));
    assert!(rendered.contains("role leader"));
    assert!(rendered.contains("inputs only; not a deterministic replay"));
    assert!(!rendered.contains("api_key"));
    assert!(!rendered.contains("goal"));
    assert!(crate::render::repro_lines(&json!({"schema": "other"})).is_none());
}

#[test]
fn insight_and_recipes_parse_and_render_read_only_ledgers() {
    let cli = Cli::try_parse_from(["vp", "insight", "ses-1"]).unwrap();
    match cli.command {
        Command::Insight { session } => assert_eq!(session, "ses-1"),
        other => panic!("expected insight, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "vp",
        "recipes",
        "ses-1",
        "--limit",
        "10",
        "--min-support",
        "3",
    ])
    .unwrap();
    match cli.command {
        Command::Recipes {
            session,
            limit,
            min_support,
        } => {
            assert_eq!(session, "ses-1");
            assert_eq!(limit, Some(10));
            assert_eq!(min_support, Some(3));
        }
        other => panic!("expected recipes, got {other:?}"),
    }

    let insight = json!({
        "schema": "verlinpark.session_insight/v1",
        "session_id": "ses-1",
        "project_id": "prj-1",
        "advisory_only": true,
        "event_count": 42,
        "tool_calls": 9,
        "deliberation": {
            "roundtable_events": 2,
            "roundtable_rounds": 2,
            "roundtable_managers": 2,
            "scout_completed": 1,
            "progress_rounds": 1,
            "progress_assessment": "blocked",
            "deliberation_tokens": 450,
            "deliberation_cost_usd": 0.3,
            "deliberation_token_share": 0.23,
            "observations": ["manager roundtable: 2 events"]
        },
        "team": {
            "merged_tasks": 1,
            "failed_tasks": 0,
            "blocked_tasks": 0,
            "retries": 0,
            "verifier_approvals": 1,
            "verifier_rejections": 0,
            "merge_conflicts": 0,
            "cost_per_merged_task_usd": 1.25,
            "health_flags": ["no negative health signals"]
        },
        "warnings": []
    });
    let rendered = crate::render::insight_lines(&insight).unwrap().join("\n");
    assert!(rendered.contains("session=ses-1"));
    assert!(rendered.contains("roundtables=2"));
    assert!(rendered.contains("cost/merged=$1.2500"));
    assert!(rendered.contains("advisory only"));

    let recipes = json!({
        "schema": "verlinpark.session_recipes/v1",
        "session_id": "ses-1",
        "advisory_only": true,
        "scanned_tool_calls": 6,
        "truncated": false,
        "min_support": 2,
        "candidates": [{
            "tools": ["read_file", "edit_file", "run_project_task"],
            "steps": [
                {"tool": "read_file", "argument_keys": ["path"]},
                {"tool": "edit_file", "argument_keys": ["content", "path"]},
                {"tool": "run_project_task", "argument_keys": ["command"]}
            ],
            "support": 2,
            "score": 4.0,
            "roles": ["worker"],
            "first_seq": 10
        }],
        "warnings": ["proposals only; nothing was registered"]
    });
    let rendered = crate::render::recipe_lines(&recipes).unwrap().join("\n");
    assert!(rendered.contains("candidates=1"));
    assert!(rendered.contains("read_file(path)"));
    assert!(rendered.contains("proposals only"));
    assert!(!rendered.contains("secret"));
}

#[test]
fn source_freshness_parses_and_renders_read_only_audit() {
    let cli = Cli::try_parse_from([
        "vp",
        "source-freshness",
        "prj-1",
        "--volatile-days",
        "14",
        "--stable-days",
        "365",
    ])
    .unwrap();
    match cli.command {
        Command::SourceFreshness {
            project,
            volatile_days,
            stable_days,
        } => {
            assert_eq!(project, "prj-1");
            assert_eq!(volatile_days, Some(14));
            assert_eq!(stable_days, Some(365));
        }
        other => panic!("expected source-freshness, got {other:?}"),
    }

    let result = json!({
        "project_id": "prj-1",
        "generated_at": "2026-12-06T00:00:00Z",
        "advisory_only": true,
        "volatile_days": 30,
        "stable_days": 180,
        "total_sources": 3,
        "volatile_sources": 1,
        "stable_sources": 1,
        "immutable_sources": 1,
        "stale_sources": 1,
        "unknown_age_sources": 0,
        "missing_uri_sources": 0,
        "truncated": false,
        "sources": [
            {
                "source_id": "web-old",
                "title": "Old API docs",
                "kind": "web",
                "freshness_class": "volatile",
                "age_days": 90,
                "threshold_days": 30,
                "stale": true,
                "updated_at": "2026-09-01T00:00:00Z"
            },
            {
                "source_id": "file-recent",
                "title": "Recent notes",
                "kind": "file",
                "freshness_class": "stable",
                "age_days": 10,
                "threshold_days": 180,
                "stale": false,
                "updated_at": "2026-11-26T00:00:00Z"
            }
        ],
        "warnings": ["no network re-fetch, content-hash verification, or claim support check was performed"]
    });
    let rendered = crate::render::source_freshness_lines(&result)
        .unwrap()
        .join("\n");
    assert!(rendered.contains("source freshness"));
    assert!(rendered.contains("STALE"));
    assert!(rendered.contains("volatile"));
    assert!(rendered.contains("no network re-fetch"));
    assert!(!rendered.contains("api_key"));
    assert!(crate::render::source_freshness_lines(&json!({"sources": []})).is_none());
}

#[test]
fn claim_commands_parse_and_render_without_hidden_authority() {
    let cli = Cli::try_parse_from([
        "vp",
        "claim-create",
        "prj-1",
        "--key",
        "api.ttl",
        "--statement",
        "The cache TTL defaults to five minutes.",
        "--source-id",
        "src-1",
        "--quote",
        "five minutes",
        "--confidence",
        "high",
    ])
    .unwrap();
    match cli.command {
        Command::ClaimCreate {
            project,
            key,
            statement,
            source_id,
            confidence,
            ..
        } => {
            assert_eq!(project, "prj-1");
            assert_eq!(key, "api.ttl");
            assert!(statement.contains("five minutes"));
            assert_eq!(source_id.as_deref(), Some("src-1"));
            assert_eq!(confidence.as_deref(), Some("high"));
        }
        other => panic!("expected claim-create, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "vp", "claims", "prj-1", "--status", "stale", "--limit", "10",
    ])
    .unwrap();
    match cli.command {
        Command::Claims {
            project,
            status,
            limit,
            ..
        } => {
            assert_eq!(project, "prj-1");
            assert_eq!(status.as_deref(), Some("stale"));
            assert_eq!(limit, Some(10));
        }
        other => panic!("expected claims, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["vp", "claim-supersede", "claim-1", "claim-2"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::ClaimSupersede {
            claim_id,
            replacement_claim_id
        } if claim_id == "claim-1" && replacement_claim_id == "claim-2"
    ));
    let cli = Cli::try_parse_from(["vp", "claim-check", "claim-1"]).unwrap();
    assert!(matches!(cli.command, Command::ClaimCheck { claim_id } if claim_id == "claim-1"));
    let cli = Cli::try_parse_from(["vp", "claim-conflicts", "prj-1", "--limit", "5"]).unwrap();
    match cli.command {
        Command::ClaimConflicts { project, limit } => {
            assert_eq!(project, "prj-1");
            assert_eq!(limit, Some(5));
        }
        other => panic!("expected claim-conflicts, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["vp", "claim-history", "claim-1", "--limit", "10"]).unwrap();
    match cli.command {
        Command::ClaimHistory { claim_id, limit } => {
            assert_eq!(claim_id, "claim-1");
            assert_eq!(limit, Some(10));
        }
        other => panic!("expected claim-history, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["vp", "claim-archive", "claim-1"]).unwrap();
    assert!(matches!(cli.command, Command::ClaimArchive { claim_id } if claim_id == "claim-1"));

    let listed = json!({
        "project_id": "prj-1",
        "generated_at": "2026-12-06T00:00:00Z",
        "claims": [{
            "id": "claim-1",
            "project_id": "prj-1",
            "key": "api.ttl",
            "statement": "The cache TTL defaults to five minutes.",
            "status": "active",
            "confidence": "high",
            "stale": true,
            "valid_until": "2026-01-01T00:00:00Z",
            "source_stale": true
        }],
        "counts": {
            "total": 1,
            "active": 0,
            "stale": 1,
            "superseded": 0,
            "archived": 0,
            "unverified": 1,
            "expiring_soon": 1,
            "source_stale": 1
        },
        "truncated": false,
        "warnings": ["claims are explicit operator statements"]
    });
    let rendered = crate::render::claim_lines(&listed).unwrap().join("\n");
    assert!(rendered.contains("claims: project=prj-1"));
    assert!(rendered.contains("stale=1"));
    assert!(rendered.contains("source_stale=1"));
    assert!(rendered.contains("STALE"));
    assert!(rendered.contains("api.ttl"));
    assert!(rendered.contains("source=stale"));

    let single = json!({
        "id": "claim-1",
        "project_id": "prj-1",
        "key": "api.ttl",
        "statement": "The cache TTL defaults to five minutes.",
        "status": "active",
        "confidence": "high",
        "stale": false,
        "source_url": "https://example.com/docs",
        "valid_until": null,
        "last_verified_at": null,
        "source_freshness_class": "volatile",
        "source_age_days": 90,
        "source_stale": true
    });
    let rendered = crate::render::claim_lines(&single).unwrap().join("\n");
    assert!(rendered.contains("claim: id=claim-1"));
    assert!(rendered.contains("source=https://example.com/docs"));
    assert!(rendered.contains("source_freshness=volatile"));
    assert!(rendered.contains("stale=true"));
    assert!(!rendered.contains("approved"));

    let check = json!({
        "claim_id": "claim-1",
        "source_id": "src-1",
        "checked": true,
        "found": true,
        "quote_chars": 12,
        "scanned_chars": 40,
        "chunks_scanned": 1,
        "total_chunks": 1,
        "first_chunk_no": 0,
        "truncated": false,
        "reason": "exact_match",
        "warnings": ["presence is not semantic support"]
    });
    let rendered = crate::render::claim_lines(&check).unwrap().join("\n");
    assert!(rendered.contains("claim check: claim-1"));
    assert!(rendered.contains("found"));
    assert!(rendered.contains("reason=exact_match"));
    assert!(rendered.contains("presence is not semantic support"));

    let history = json!({
        "claim_id": "claim-1",
        "project_id": "prj-1",
        "events": [
            {"id": 3, "claim_id": "claim-1", "project_id": "prj-1", "kind": "archived", "payload": {}, "created_at": "2026-12-07T00:00:00Z"},
            {"id": 2, "claim_id": "claim-1", "project_id": "prj-1", "kind": "verified", "payload": {"note": "rechecked"}, "created_at": "2026-12-06T00:00:00Z"}
        ],
        "truncated": false
    });
    let rendered = crate::render::claim_lines(&history).unwrap().join("\n");
    assert!(rendered.contains("claim history: claim-1"));
    assert!(rendered.contains("archived"));
    assert!(rendered.contains("note=rechecked"));

    let conflicts = json!({
        "project_id": "prj-1",
        "generated_at": "2026-12-07T00:00:00Z",
        "advisory_only": true,
        "total_claims": 3,
        "active_claims": 2,
        "counts": {
            "keys_with_multiple_active": 1,
            "duplicate_groups": 0,
            "competing_groups": 1
        },
        "conflicts": [{
            "key": "api.ttl",
            "kind": "competing",
            "newest_at": "2026-12-07T00:00:00Z",
            "oldest_at": "2026-12-06T00:00:00Z",
            "claims": [
                {"id": "claim-1", "statement": "five minutes", "status": "active", "stale": false, "confidence": "high", "updated_at": "2026-12-06T00:00:00Z"},
                {"id": "claim-2", "statement": "configurable", "status": "active", "stale": false, "confidence": "medium", "updated_at": "2026-12-07T00:00:00Z"}
            ]
        }],
        "truncated": false,
        "warnings": ["grouping uses the operator key"]
    });
    let rendered = crate::render::claim_lines(&conflicts).unwrap().join("\n");
    assert!(rendered.contains("claim conflicts: project=prj-1"));
    assert!(rendered.contains("competing_groups=1"));
    assert!(rendered.contains("[competing] key=api.ttl"));
    assert!(rendered.contains("not semantic contradiction detection"));
}

#[test]
fn recipe_preview_parses_and_renders_read_only_gates() {
    let cli = Cli::try_parse_from([
        "vp",
        "recipe-preview",
        "--tool",
        "read_file",
        "--tool",
        "edit_file",
    ])
    .unwrap();
    match cli.command {
        Command::RecipePreview { tools } => {
            assert_eq!(tools, vec!["read_file", "edit_file"]);
        }
        other => panic!("expected recipe-preview, got {other:?}"),
    }

    let result = json!({
        "schema": "verlinpark.recipe_promotion/v1",
        "status": "candidate",
        "auto_register": false,
        "requires_operator_approval": true,
        "tools": [
            {"name": "read_file", "known": true, "control": false, "description": "read a file"},
            {"name": "edit_file", "known": true, "control": false, "description": "edit a file"}
        ],
        "missing_tools": [],
        "control_tools": [],
        "blocked_reasons": [],
        "checklist": [
            "write a sandboxed implementation",
            "declare schema and effect class",
            "add tests",
            "run shadow mode",
            "operator approval",
            "pin and quarantine"
        ],
        "warnings": ["preview only: nothing is registered"]
    });
    let rendered = crate::render::recipe_preview_lines(&result)
        .unwrap()
        .join("\n");
    assert!(rendered.contains("recipe promotion: status=candidate"));
    assert!(rendered.contains("read_file"));
    assert!(rendered.contains("gate 1:"));
    assert!(rendered.contains("nothing was registered"));
    assert!(!rendered.contains("auto_register=true"));
}

#[test]
fn secret_exposure_parses_and_renders_read_only_audit() {
    let cli = Cli::try_parse_from(["vp", "secret-exposure", "ses-1", "--limit", "50"]).unwrap();
    match cli.command {
        Command::SecretExposure { session, limit } => {
            assert_eq!(session, "ses-1");
            assert_eq!(limit, Some(50));
        }
        other => panic!("expected secret-exposure, got {other:?}"),
    }
    let value = serde_json::json!({
        "session_id": "ses-1",
        "read_only": true,
        "pattern_only": true,
        "acknowledged": false,
        "findings": 2,
        "scanned_messages": 3,
        "scanned_events": 4,
        "scanned_effects": 1,
        "counts": [{"surface": "messages", "count": 1}, {"surface": "events", "count": 1}],
        "entries": [
            {"surface": "messages", "row_id": "m1", "field": "content", "match_kind": "credential_shape"},
            {"surface": "events", "row_id": "7", "field": "agent.message", "match_kind": "sensitive_key"}
        ],
        "truncated": false,
        "caveat": "pattern only"
    });
    let rendered = crate::render::secret_exposure_lines(&value)
        .unwrap()
        .join("\n");
    assert!(rendered.contains("findings=2"));
    assert!(rendered.contains("acknowledged=no"));
    assert!(rendered.contains("surface messages: 1"));
    assert!(rendered.contains("pattern only"));
    assert!(!rendered.contains("sk_live"));
}
