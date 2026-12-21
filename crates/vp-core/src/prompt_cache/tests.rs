use super::*;
use vp_providers::ToolSchema;

fn tool(name: &str) -> ToolSchema {
    ToolSchema {
        name: name.to_string(),
        description: format!("{name} tool"),
        parameters: serde_json::json!({"type": "object"}),
    }
}

fn sections() -> PromptSections {
    PromptSections::new("role charter", "sources and skills", "run context")
}

#[test]
fn render_is_stable_first_and_skips_empty_sections() {
    assert_eq!(
        PromptSections::new("core", "", "volatile").render(),
        "core\n\nvolatile"
    );
    assert_eq!(
        PromptSections::new("", "project", "volatile").render(),
        "project\n\nvolatile"
    );
    assert_eq!(PromptSections::new("core", "", "").render(), "core");
    assert_eq!(PromptSections::default().render(), "");
}

#[test]
fn provider_sections_preserve_core_project_volatile_order() {
    let provider = sections().provider_sections();
    assert_eq!(provider.len(), 3);
    assert_eq!(provider[0].kind, CORE_SECTION);
    assert_eq!(provider[1].kind, PROJECT_SECTION);
    assert_eq!(provider[2].kind, VOLATILE_SECTION);
    assert_eq!(provider[0].text, "role charter");
    assert_eq!(provider[1].text, "sources and skills");
    assert_eq!(provider[2].text, "run context");
}

#[test]
fn memory_brief_never_changes_the_shared_prefix() {
    let tools = vec![tool("read_file")];
    let without_memory = sections().hashes("model", &tools);
    let mut with_memory = sections();
    with_memory.volatile = format!(
        "{}\nRun memory: use the API key from 1Password.",
        with_memory.volatile
    );
    let with_memory = with_memory.hashes("model", &tools);
    assert_eq!(without_memory.core_hash, with_memory.core_hash);
    assert_eq!(without_memory.project_hash, with_memory.project_hash);
    assert_eq!(without_memory.tools_hash, with_memory.tools_hash);
    assert_eq!(without_memory.prefix_hash, with_memory.prefix_hash);
    assert_ne!(without_memory.volatile_hash, with_memory.volatile_hash);
}

#[test]
fn source_and_skill_changes_invalidate_only_the_project_component() {
    let tools = vec![tool("read_file")];
    let baseline = sections().hashes("model", &tools);
    let mut updated = sections();
    updated.project = "sources: new chunk; skills: rust-review".to_string();
    let updated = updated.hashes("model", &tools);
    assert_eq!(baseline.core_hash, updated.core_hash);
    assert_eq!(baseline.tools_hash, updated.tools_hash);
    assert_eq!(baseline.volatile_hash, updated.volatile_hash);
    assert_ne!(baseline.project_hash, updated.project_hash);
    assert_ne!(baseline.prefix_hash, updated.prefix_hash);
}

#[test]
fn tool_changes_invalidate_tools_and_prefix_but_not_sections() {
    let first = sections().hashes("model", &[tool("read_file")]);
    let second = sections().hashes("model", &[tool("read_file"), tool("write_file")]);
    assert_eq!(first.core_hash, second.core_hash);
    assert_eq!(first.project_hash, second.project_hash);
    assert_ne!(first.tools_hash, second.tools_hash);
    assert_ne!(first.prefix_hash, second.prefix_hash);
}

#[test]
fn tool_order_does_not_change_the_tools_hash() {
    let first = sections().hashes("model", &[tool("write_file"), tool("read_file")]);
    let second = sections().hashes("model", &[tool("read_file"), tool("write_file")]);
    assert_eq!(first.tools_hash, second.tools_hash);
    assert_eq!(first.prefix_hash, second.prefix_hash);
}

#[test]
fn model_change_creates_a_new_prefix_generation() {
    let tools = vec![tool("read_file")];
    let first = sections().hashes("model-a", &tools);
    let second = sections().hashes("model-b", &tools);
    assert_ne!(first.prefix_hash, second.prefix_hash);
}

#[test]
fn cache_policy_role_override_is_applied_without_inference() {
    let mut policy = CachePolicy::default();
    policy
        .role_ttl
        .insert("worker".to_string(), "1h".to_string());
    assert_eq!(
        prompt_cache_config(&policy, "leader").ttl,
        CacheTtl::FiveMinutes
    );
    assert_eq!(
        prompt_cache_config(&policy, "worker").ttl,
        CacheTtl::OneHour
    );
    assert!(prompt_cache_config(&policy, "leader").automatic);
}

#[test]
fn request_plan_matches_adapter_breakpoint_limits() {
    let policy = CachePolicy::default();
    let plan = request_cache_plan("anthropic", &sections(), 4, 2, &policy, "leader");
    assert_eq!(plan.breakpoints, 4);
    let openai = request_cache_plan("openai-compatible", &sections(), 4, 2, &policy, "leader");
    assert_eq!(openai.breakpoints, 0);
    assert!(openai.automatic);
}

#[test]
fn first_call_is_attributed_once() {
    let mut tracker = CacheCallTracker::default();
    let current = sections().hashes("model", &[]).fingerprint();
    assert_eq!(
        tracker.observe(&current, 0),
        Some(CacheMissReason::FirstCall)
    );
    // A second call with the same prefix and no reads is a TTL/provider
    // miss, not another first call.
    assert_eq!(
        tracker.observe(&current, 0),
        Some(CacheMissReason::TtlOrProviderMiss)
    );
}

#[test]
fn hits_do_not_produce_a_miss_reason() {
    let mut tracker = CacheCallTracker::default();
    let current = sections().hashes("model", &[]).fingerprint();
    assert_eq!(tracker.observe(&current, 1_024), None);
}

#[test]
fn tools_changed_takes_priority_over_project_changes() {
    let tools = vec![tool("read_file")];
    let first = sections().hashes("model", &tools);
    let mut tracker = CacheCallTracker::new(Some(first.fingerprint()));
    let mut updated = sections();
    updated.project = "new sources".to_string();
    let second = updated.hashes("model", &[tool("read_file"), tool("write_file")]);
    assert_eq!(
        tracker.observe(&second.fingerprint(), 0),
        Some(CacheMissReason::ToolsChanged)
    );
}

#[test]
fn project_change_is_distinguished_from_prefix_change() {
    let first = sections().hashes("model", &[]);
    let mut tracker = CacheCallTracker::new(Some(first.fingerprint()));
    let mut updated = sections();
    updated.project = "new sources".to_string();
    assert_eq!(
        tracker.observe(&updated.hashes("model", &[]).fingerprint(), 0),
        Some(CacheMissReason::ProjectChanged)
    );
}

#[test]
fn core_change_is_a_prefix_change() {
    let first = sections().hashes("model", &[]);
    let mut tracker = CacheCallTracker::new(Some(first.fingerprint()));
    let mut updated = sections();
    updated.core = "new charter".to_string();
    assert_eq!(
        tracker.observe(&updated.hashes("model", &[]).fingerprint(), 0),
        Some(CacheMissReason::PrefixChanged)
    );
}

#[test]
fn compaction_reset_is_attributed_only_when_the_prefix_is_otherwise_stable() {
    let current = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::new(Some(current.clone()));
    tracker.mark_compaction();
    assert_eq!(
        tracker.observe(&current, 0),
        Some(CacheMissReason::CompactionReset)
    );
    assert!(!tracker.compaction_pending());
}

#[test]
fn a_hit_clears_the_compaction_marker() {
    let current = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::new(Some(current.clone()));
    tracker.mark_compaction();
    assert_eq!(tracker.observe(&current, 512), None);
    assert!(!tracker.compaction_pending());
    assert_eq!(
        tracker.observe(&current, 0),
        Some(CacheMissReason::TtlOrProviderMiss)
    );
}

#[test]
fn fingerprint_reads_legacy_and_new_event_keys() {
    let payload = serde_json::json!({
        "prefix_hash": "prefix",
        "core_hash": "core",
        "tools_hash": "tools",
    });
    let fingerprint = CacheCallFingerprint::from_event_payload(&payload).unwrap();
    assert_eq!(fingerprint.prefix_hash, "prefix");
    assert_eq!(fingerprint.core_hash, "core");
    assert_eq!(fingerprint.tools_hash, "tools");
    assert_eq!(fingerprint.project_hash, "");
    let new_payload = serde_json::json!({
        "prompt_prefix_hash": "new-prefix",
        "project_hash": "project",
    });
    assert_eq!(
        CacheCallFingerprint::from_event_payload(&new_payload)
            .unwrap()
            .prefix_hash,
        "new-prefix"
    );
    assert!(CacheCallFingerprint::from_event_payload(&serde_json::json!({})).is_none());
}

#[test]
fn savings_math_prices_cache_reads_as_billed_not_free() {
    // 1M input at $3, 60% read at $0.3, 10% write at $3.75.
    let savings = estimated_cache_savings_usd(1_000_000, 0, 600_000, 100_000, 3.0, 0.0, 0.3, 3.75);
    // No-cache $3.00; billed 0.3M*$3 + 0.6M*$0.3 + 0.1M*$3.75 = $1.455.
    assert!((savings - 1.545).abs() < 1e-9, "{savings}");
}

#[test]
fn savings_can_be_negative_when_cache_writes_cost_more_than_reads_save() {
    let savings = estimated_cache_savings_usd(100_000, 0, 0, 100_000, 3.0, 0.0, 0.3, 6.0);
    assert!(savings < 0.0, "{savings}");
    assert!((savings + 0.3).abs() < 1e-9, "{savings}");
}

#[test]
fn savings_are_zero_when_the_provider_did_not_use_cache() {
    assert_eq!(
        estimated_cache_savings_usd(1_000, 500, 0, 0, 3.0, 15.0, 0.3, 3.75),
        0.0
    );
}

#[test]
fn conversation_generation_changes_after_a_compaction_boundary() {
    let prefix = "stable-prefix";
    let before = vec![
        ChatMessage::user("one"),
        ChatMessage::assistant_tool_calls("", Vec::new()),
        ChatMessage::user("two"),
    ];
    let after = vec![ChatMessage::user("Earlier conversation summary")];
    assert_ne!(
        conversation_generation(prefix, &before),
        conversation_generation(prefix, &after)
    );
    assert_eq!(
        conversation_generation(prefix, &before),
        conversation_generation(prefix, &before)
    );
}

#[test]
fn cache_call_record_tolerates_legacy_payloads() {
    let record = cache_call_record(&serde_json::json!({"input_tokens": 100}), "now");
    assert_eq!(record.input_tokens, 100);
    assert_eq!(record.cache_breakpoints, 0);
    assert!(!record.warm);
    assert_eq!(record.at, "now");
}

#[test]
fn cache_call_record_reads_new_telemetry() {
    let payload = serde_json::json!({
        "agent_name": "Leader",
        "agent_role": "leader",
        "model": "claude",
        "input_tokens": 1000,
        "output_tokens": 50,
        "cache_read_tokens": 600,
        "cache_write_tokens": 100,
        "cache_hit_ratio": 0.6,
        "cache_breakpoints": 4,
        "cache_ttl": "1h",
        "first_token_ms": 321,
        "core_hash": "core",
        "project_hash": "project",
        "tools_hash": "tools",
        "volatile_hash": "volatile",
        "prompt_prefix_hash": "prefix",
        "estimated_savings_usd": 0.25,
        "miss_reason": "ttl_or_provider_miss",
        "warm": false,
        "canonical_version": 1,
        "previous_message_prefix_hash": "previous",
        "message_prefix_hash": "chain",
        "append_only": true,
        "message_count": 7,
        "head_prefix_hash": "head",
        "tail_prefix_hash": "tail",
        "request_prefix_hash": "request",
        "tail_memory_mode": "embedded",
        "provider_tail_system": true,
        "tail_system_capability": "supported",
        "cache_break_reason": "message_edited",
        "message_sequence_issue_count": 2,
        "message_sequence_issues": ["orphan_tool_result", "unanswered_tool_call"],
    });
    let record = cache_call_record(&payload, "now");
    assert_eq!(record.cache_breakpoints, 4);
    assert_eq!(record.cache_ttl.as_deref(), Some("1h"));
    assert_eq!(record.miss_reason.as_deref(), Some("ttl_or_provider_miss"));
    assert_eq!(record.estimated_savings_usd, 0.25);
    assert_eq!(record.first_token_ms, Some(321));
    assert_eq!(record.canonical_version, 1);
    assert_eq!(
        record.previous_message_prefix_hash.as_deref(),
        Some("previous")
    );
    assert_eq!(record.message_prefix_hash.as_deref(), Some("chain"));
    assert_eq!(record.append_only, Some(true));
    assert_eq!(record.message_count, 7);
    assert_eq!(record.tail_memory_mode.as_deref(), Some("embedded"));
    assert_eq!(record.provider_tail_system, Some(true));
    assert_eq!(record.cache_break_reason.as_deref(), Some("message_edited"));
    assert_eq!(record.message_sequence_issue_count, 2);
    assert_eq!(record.message_sequence_issues.len(), 2);
    assert_eq!(record.request_prefix_hash.as_deref(), Some("request"));
}

#[test]
fn cache_break_record_tolerates_legacy_payloads() {
    let record = cache_break_record(&serde_json::json!({}), "now");
    assert_eq!(record.reason, "unknown");
    assert_eq!(record.message_count, 0);
    assert!(record.first_differing_index.is_none());
    let record = cache_break_record(
        &serde_json::json!({
            "reason": "tool_bundle_changed",
            "agent_name": "Leader",
            "agent_role": "leader",
            "provider": "deepseek",
            "model": "deepseek-flash",
            "previous_message_count": 9,
            "message_count": 10,
            "previous_message_prefix_hash": "previous",
            "message_prefix_hash": "chain",
            "warm": false
        }),
        "now",
    );
    assert_eq!(record.reason, "tool_bundle_changed");
    assert_eq!(record.role.as_deref(), Some("leader"));
    assert_eq!(record.provider.as_deref(), Some("deepseek"));
    assert_eq!(record.previous_message_count, 9);
    assert_eq!(record.message_count, 10);
    assert_eq!(
        record.previous_message_prefix_hash.as_deref(),
        Some("previous")
    );
}

fn event(kind: &str, payload: serde_json::Value) -> vp_protocol::types::Event {
    vp_protocol::types::Event {
        session_id: "ses-1".into(),
        seq: 1,
        kind: kind.into(),
        payload,
        created_at: "2026-11-11T00:00:00Z".into(),
    }
}

#[test]
fn aggregate_orders_buckets_and_separates_warm_calls() {
    let events = vec![
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "worker",
                "cache_ttl": "1h",
                "cache_breakpoints": 4,
                "miss_reason": "tools_changed",
                "estimated_savings_usd": 0.5,
                "first_token_ms": 100,
                "warm": false
            }),
        ),
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "leader",
                "cache_ttl": "5m",
                "cache_breakpoints": 4,
                "miss_reason": "first_call",
                "estimated_savings_usd": -0.1,
                "first_token_ms": 300,
                "warm": false
            }),
        ),
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "leader",
                "cache_ttl": "5m",
                "cache_breakpoints": 3,
                "estimated_savings_usd": 0.0,
                "first_token_ms": 200,
                "warm": true
            }),
        ),
    ];
    let aggregate = aggregate_cache_events(&events, &[]);
    assert_eq!(aggregate.calls, 2);
    assert_eq!(aggregate.warm_calls, 1);
    assert_eq!(aggregate.first_token_p50_ms, Some(200));
    assert_eq!(aggregate.first_token_p95_ms, Some(300));
    assert_eq!(
        aggregate.miss_reason_counts,
        vec![
            vp_protocol::types::CacheCountBucket {
                key: "first_call".into(),
                calls: 1
            },
            vp_protocol::types::CacheCountBucket {
                key: "tools_changed".into(),
                calls: 1
            }
        ]
    );
    assert_eq!(
        aggregate.ttl_counts,
        vec![
            vp_protocol::types::CacheCountBucket {
                key: "1h".into(),
                calls: 1
            },
            vp_protocol::types::CacheCountBucket {
                key: "5m".into(),
                calls: 2
            }
        ]
    );
    assert_eq!(
        aggregate.breakpoint_counts,
        vec![
            vp_protocol::types::CacheCountBucket {
                key: "3".into(),
                calls: 1
            },
            vp_protocol::types::CacheCountBucket {
                key: "4".into(),
                calls: 2
            }
        ]
    );
    assert_eq!(aggregate.savings_by_role.len(), 2);
    assert_eq!(aggregate.savings_by_role[0].role, "leader");
    assert!((aggregate.savings_by_role[0].estimated_savings_usd + 0.1).abs() < 1e-9);
    assert_eq!(aggregate.savings_by_role[1].role, "worker");
    assert!((aggregate.savings_by_role[1].estimated_savings_usd - 0.5).abs() < 1e-9);
}

#[test]
fn aggregate_ignores_missing_fields_and_counts_compaction_resets() {
    let cache = vec![event("context.cache", serde_json::json!({}))];
    let compactions = vec![
        event(
            "context.compaction",
            serde_json::json!({
                "cache_reset_reason": "compaction",
                "cache_invalidation_tokens": 700,
                "cache_invalidation_estimated_usd": 0.0063
            }),
        ),
        event("context.compaction", serde_json::json!({})),
    ];
    let aggregate = aggregate_cache_events(&cache, &compactions);
    assert_eq!(aggregate.calls, 1);
    assert_eq!(aggregate.warm_calls, 0);
    assert!(aggregate.miss_reason_counts.is_empty());
    assert!(aggregate.ttl_counts.is_empty());
    assert!(aggregate.breakpoint_counts.is_empty());
    assert_eq!(aggregate.savings_by_role.len(), 1);
    assert_eq!(aggregate.savings_by_role[0].role, "(unassigned)");
    assert_eq!(aggregate.first_token_p50_ms, None);
    assert_eq!(aggregate.compaction_resets, 1);
    assert_eq!(aggregate.compaction_invalidation_tokens, 700);
    assert!((aggregate.compaction_invalidation_estimated_usd - 0.0063).abs() < 1e-9);
}

#[test]
fn nearest_rank_is_empty_safe_and_within_bounds() {
    assert_eq!(nearest_rank(&[], 50), None);
    assert_eq!(nearest_rank(&[10], 95), Some(10));
    assert_eq!(nearest_rank(&[10, 20, 30, 40], 50), Some(20));
    assert_eq!(nearest_rank(&[10, 20, 30, 40], 95), Some(40));
    assert_eq!(nearest_rank(&[10, 20, 30, 40], 100), Some(40));
}

#[test]
fn same_epoch_low_hit_is_a_provider_miss_not_a_prefix_change() {
    let mut tracker = CacheCallTracker::default();
    let epoch = "a".repeat(64);
    let current = sections()
        .hashes("model", &[])
        .fingerprint_with_epoch(&epoch);
    assert_eq!(
        tracker.observe_epoch(
            &current,
            CacheEpochObservation {
                input_tokens: 1_000,
                cache_read_tokens: 400,
                first_session_call: true,
                prior_sessions: 0,
            }
        ),
        Some(CacheMissReason::FirstCall),
        "a brand-new epoch with a partial cold hit is a first call"
    );
    assert_eq!(
        tracker.observe_epoch(
            &current,
            CacheEpochObservation {
                input_tokens: 1_000,
                cache_read_tokens: 400,
                first_session_call: false,
                prior_sessions: 0,
            }
        ),
        Some(CacheMissReason::ProviderCacheMiss),
        "the same epoch must not be reported as our prefix changing"
    );
    assert_eq!(
        tracker.observe_epoch(
            &current,
            CacheEpochObservation {
                input_tokens: 1_000,
                cache_read_tokens: 900,
                first_session_call: false,
                prior_sessions: 0,
            }
        ),
        None,
        "a normal hit is not a miss"
    );
}

#[test]
fn known_epoch_with_zero_reads_is_a_provider_cache_miss() {
    let mut tracker = CacheCallTracker::default();
    let epoch = "b".repeat(64);
    let current = sections()
        .hashes("model", &[])
        .fingerprint_with_epoch(&epoch);
    assert_eq!(
        tracker.observe_epoch(
            &current,
            CacheEpochObservation {
                input_tokens: 1_000,
                cache_read_tokens: 0,
                first_session_call: true,
                prior_sessions: 3,
            }
        ),
        Some(CacheMissReason::ProviderCacheMiss),
        "the epoch is known in the project, so a cold call is provider eviction"
    );
}

#[test]
fn epoch_change_with_same_sections_is_not_a_provider_miss() {
    let mut tracker = CacheCallTracker::default();
    let first = sections()
        .hashes("model-a", &[])
        .fingerprint_with_epoch_and_model(&"a".repeat(64), "model-a");
    tracker.observe_epoch(
        &first,
        CacheEpochObservation {
            input_tokens: 1_000,
            cache_read_tokens: 900,
            first_session_call: true,
            prior_sessions: 0,
        },
    );
    let second = sections()
        .hashes("model-b", &[])
        .fingerprint_with_epoch_and_model(&"b".repeat(64), "model-b");
    assert_eq!(
        tracker.observe_epoch(
            &second,
            CacheEpochObservation {
                input_tokens: 1_000,
                cache_read_tokens: 0,
                first_session_call: false,
                prior_sessions: 0,
            }
        ),
        Some(CacheMissReason::ModelChanged),
        "a model switch is a new epoch, not provider eviction"
    );
}

#[test]
fn aggregate_counts_epoch_reuse_and_provider_misses() {
    let events = vec![
        vp_protocol::types::Event {
            session_id: "ses".into(),
            seq: 1,
            kind: "context.cache".into(),
            payload: serde_json::json!({
                "input_tokens": 1_000,
                "cache_read_tokens": 900,
                "warm": false,
                "cache_epoch": "a".repeat(64),
                "cross_session_first_call": true,
                "cross_session_cache_read_tokens": 900,
                "miss_reason": null,
            }),
            created_at: "2026-11-12T00:00:01Z".into(),
        },
        vp_protocol::types::Event {
            session_id: "ses".into(),
            seq: 2,
            kind: "context.cache".into(),
            payload: serde_json::json!({
                "input_tokens": 1_000,
                "cache_read_tokens": 100,
                "warm": false,
                "cache_epoch": "a".repeat(64),
                "miss_reason": "provider_cache_miss",
            }),
            created_at: "2026-11-12T00:00:02Z".into(),
        },
    ];
    let aggregate = aggregate_cache_events(&events, &[]);
    assert_eq!(aggregate.calls, 2);
    assert_eq!(aggregate.cross_session_hit_tokens, 900);
    assert_eq!(aggregate.cross_session_first_calls, 1);
    assert_eq!(aggregate.provider_cache_misses, 1);
    assert_eq!(aggregate.prefix_changes, 0);
    assert_eq!(aggregate.cache_epoch_counts.len(), 1);
    assert_eq!(aggregate.cache_epoch_counts[0].calls, 2);
}

#[test]
fn aggregate_reads_l4_reset_events_and_legacy_compaction_fields() {
    let reset = vp_protocol::types::Event {
        session_id: "ses".into(),
        seq: 3,
        kind: "context.compaction.cache_reset".into(),
        payload: serde_json::json!({
            "reset_reason": "compaction",
            "invalidated_tokens": 4_000,
            "estimated_lost_cache_read_usd": 0.01,
        }),
        created_at: "2026-11-12T00:00:03Z".into(),
    };
    let legacy = vp_protocol::types::Event {
        session_id: "ses".into(),
        seq: 4,
        kind: "context.compaction".into(),
        payload: serde_json::json!({
            "cache_reset_reason": "compaction",
            "cache_invalidation_tokens": 2_000,
            "cache_invalidation_estimated_usd": 0.005,
        }),
        created_at: "2026-11-12T00:00:04Z".into(),
    };
    let with_reset = aggregate_cache_events(&[], std::slice::from_ref(&reset));
    assert_eq!(with_reset.compaction_resets, 1);
    assert_eq!(with_reset.compaction_invalidation_tokens, 4_000);
    assert!((with_reset.compaction_lost_cache_usd - 0.01).abs() < 1e-9);
    let with_legacy = aggregate_cache_events(&[], std::slice::from_ref(&legacy));
    assert_eq!(with_legacy.compaction_resets, 1);
    assert_eq!(with_legacy.compaction_invalidation_tokens, 2_000);
    assert!((with_legacy.compaction_lost_cache_usd - 0.005).abs() < 1e-9);
}

#[test]
fn miss_reason_strings_round_trip() {
    for reason in [
        CacheMissReason::FirstCall,
        CacheMissReason::TailDelta,
        CacheMissReason::PrefixChanged,
        CacheMissReason::ModelChanged,
        CacheMissReason::ToolsChanged,
        CacheMissReason::ProjectChanged,
        CacheMissReason::ProviderCacheMiss,
        CacheMissReason::TtlOrProviderMiss,
        CacheMissReason::ProviderCacheMiss,
        CacheMissReason::CompactionReset,
        CacheMissReason::Unknown,
    ] {
        assert_eq!(CacheMissReason::parse(reason.as_str()), Some(reason));
    }
    assert_eq!(CacheMissReason::parse("provider_said_no"), None);
}

#[test]
fn cache_metric_math_is_zero_safe_and_clamped() {
    assert_eq!(cache_miss_tokens(100, 40), 60);
    assert_eq!(cache_miss_tokens(100, 100), 0);
    assert_eq!(cache_miss_tokens(100, 400), 0);
    assert_eq!(cache_miss_tokens(0, 0), 0);
    assert_eq!(cache_read_ratio(0, 0), 0.0);
    assert_eq!(cache_read_ratio(100, 200), 1.0);
    assert!((cache_read_ratio(1_000, 250) - 0.25).abs() < 1e-12);
    assert_eq!(theoretical_max_hit_ratio(0, 1_000), 0.0);
    assert_eq!(theoretical_max_hit_ratio(1_000, 0), 0.0);
    assert!((theoretical_max_hit_ratio(1_000, 2_000) - 0.5).abs() < 1e-12);
    assert_eq!(theoretical_max_hit_ratio(2_000, 1_000), 1.0);
    assert_eq!(clamp_ratio(f64::NAN), 0.0);
    assert_eq!(clamp_ratio(f64::INFINITY), 0.0);
    assert_eq!(clamp_ratio(1.4), 1.0);
    assert_eq!(clamp_ratio(-0.2), 0.0);
    assert_eq!(clamp_ratio(0.75), 0.75);
}

#[test]
fn append_only_proof_detects_edits_and_reordering() {
    let messages = vec![
        ChatMessage::user("first"),
        ChatMessage::assistant_tool_calls("second", Vec::new()),
        ChatMessage::user("third"),
    ];
    let previous_hash = message_prefix_hash(&messages[..2]);
    let mut extended = messages.clone();
    extended.push(ChatMessage::user("fourth"));
    assert!(message_list_is_append_only(&previous_hash, 2, &extended));
    assert!(message_list_is_append_only(&previous_hash, 2, &messages));
    assert!(!message_list_is_append_only(
        &previous_hash,
        2,
        &messages[..1]
    ));

    let mut edited = messages.clone();
    edited[1].content = "edited".to_string();
    assert!(!message_list_is_append_only(&previous_hash, 2, &edited));

    let mut reordered = messages.clone();
    reordered.swap(0, 1);
    assert!(!message_list_is_append_only(&previous_hash, 2, &reordered));

    assert!(!message_list_is_append_only("", 0, &messages));
    assert!(!message_list_is_append_only(&previous_hash, 5, &messages));
    assert_eq!(
        message_prefix_hash(&messages),
        message_prefix_hash(&messages)
    );
    assert_ne!(message_prefix_hash(&messages), message_prefix_hash(&edited));
}

fn observation<'a>(
    fingerprint: &'a CacheCallFingerprint,
    messages: &'a [ChatMessage],
    input: u64,
    read: u64,
) -> CacheCallObservation<'a> {
    CacheCallObservation {
        fingerprint,
        messages,
        input_tokens: input,
        cache_read_tokens: read,
        cache_write_tokens: 0,
        cache_expected: true,
        cache_epoch: Some("epoch-1"),
        cache_epoch_source: Some("prompt_prefix_v3"),
    }
}

#[test]
fn observe_call_attributes_tail_delta_and_provider_cache_miss() {
    let fingerprint = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::default();
    let mut messages = vec![ChatMessage::user("first")];
    let first = tracker.observe_call(observation(&fingerprint, &messages, 1_000, 0));
    assert_eq!(first.miss_reason, Some(CacheMissReason::FirstCall));
    assert_eq!(first.cache_miss_tokens, 1_000);
    assert_eq!(first.theoretical_max_hit_ratio, 0.0);
    assert_eq!(first.append_only, None);

    messages.push(ChatMessage::user("second"));
    let second = tracker.observe_call(observation(&fingerprint, &messages, 1_200, 1_000));
    assert_eq!(second.append_only, Some(true));
    assert_eq!(second.miss_reason, Some(CacheMissReason::TailDelta));
    assert!((second.theoretical_max_hit_ratio - 1_000.0 / 1_200.0).abs() < 1e-12);

    messages.push(ChatMessage::user("third"));
    let third = tracker.observe_call(observation(&fingerprint, &messages, 1_500, 1_000));
    assert_eq!(third.append_only, Some(true));
    assert_eq!(third.miss_reason, Some(CacheMissReason::ProviderCacheMiss));
    assert_eq!(third.cache_miss_tokens, 500);
}

#[test]
fn observe_call_detects_message_edits_tools_and_compaction() {
    let fingerprint = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::default();
    let mut messages = vec![ChatMessage::user("first"), ChatMessage::user("second")];
    tracker.observe_call(observation(&fingerprint, &messages, 1_000, 1_000));
    messages[1].content = "edited".to_string();
    let edited = tracker.observe_call(observation(&fingerprint, &messages, 1_100, 900));
    assert_eq!(edited.append_only, Some(false));
    assert_eq!(edited.miss_reason, Some(CacheMissReason::PrefixChanged));

    let changed_tools = sections()
        .hashes("model", &[tool("write_file")])
        .fingerprint();
    let tools = tracker.observe_call(observation(&changed_tools, &messages, 1_200, 0));
    assert_eq!(tools.miss_reason, Some(CacheMissReason::ToolsChanged));

    tracker.mark_compaction();
    let compacted = tracker.observe_call(observation(&changed_tools, &messages, 1_300, 0));
    assert_eq!(
        compacted.miss_reason,
        Some(CacheMissReason::CompactionReset)
    );

    let no_cache = CacheCallObservation {
        cache_expected: false,
        ..observation(&changed_tools, &messages, 1_400, 0)
    };
    assert_eq!(tracker.observe_call(no_cache).miss_reason, None);
}

#[test]
fn observe_call_attributes_identity_generation_changes() {
    let base = sections().hashes("model", &[]).fingerprint();
    let mut promoted = base.clone();
    promoted.identity_hash = "a".repeat(64);
    let mut tracker = CacheCallTracker::new(Some(base));
    let messages = vec![ChatMessage::user("first")];
    let telemetry = tracker.observe_call(observation(&promoted, &messages, 1_000, 0));
    assert_eq!(
        telemetry.miss_reason,
        Some(CacheMissReason::IdentityChanged)
    );
    assert!(telemetry.miss_reason.unwrap().is_prefix_break());
    assert_eq!(
        CacheMissReason::parse("identity_changed"),
        Some(CacheMissReason::IdentityChanged)
    );
    assert_eq!(
        CacheMissReason::IdentityChanged.as_str(),
        "identity_changed"
    );
}

#[test]
fn removing_an_identity_is_attributed_as_an_identity_break() {
    let base = sections().hashes("model", &[]).fingerprint();
    let mut with_identity = base.clone();
    with_identity.identity_hash = "a".repeat(64);
    let mut tracker = CacheCallTracker::new(Some(with_identity));
    let messages = vec![ChatMessage::user("first")];
    let telemetry = tracker.observe_call(observation(&base, &messages, 1_000, 0));
    assert_eq!(
        telemetry.miss_reason,
        Some(CacheMissReason::IdentityChanged)
    );
    assert!(telemetry.miss_reason.unwrap().is_prefix_change());
}

#[test]
fn tracker_seeds_continuity_and_previous_input_from_a_persisted_event() {
    let messages = vec![ChatMessage::user("one"), ChatMessage::user("two")];
    let hashes = sections().hashes("model", &[]);
    let payload = serde_json::json!({
        "prompt_prefix_hash": hashes.prefix_hash,
        "core_hash": hashes.core_hash,
        "project_hash": hashes.project_hash,
        "tools_hash": hashes.tools_hash,
        "input_tokens": 4_000,
        "message_prefix_hash": message_prefix_hash(&messages),
        "message_prefix_count": 2,
    });
    let mut tracker = CacheCallTracker::from_event(Some(&payload));
    assert_eq!(tracker.previous_input_tokens(), 4_000);
    assert_eq!(tracker.previous_message_prefix_count(), 2);
    let mut next = messages;
    next.push(ChatMessage::user("three"));
    let fingerprint = sections().hashes("model", &[]).fingerprint();
    let telemetry = tracker.observe_call(observation(&fingerprint, &next, 4_400, 4_000));
    assert_eq!(telemetry.append_only, Some(true));
    assert_eq!(telemetry.previous_input_tokens, 4_000);
    assert_eq!(telemetry.miss_reason, Some(CacheMissReason::TailDelta));
}

#[test]
fn aggregate_l5_fields_compute_ratios_epochs_roles_and_breaks() {
    let events = vec![
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "leader",
                "input_tokens": 1_000,
                "cache_read_tokens": 0,
                "output_tokens": 50,
                "cache_epoch": "e1",
                "cache_epoch_source": "prompt_prefix_v3",
                "miss_reason": "first_call",
                "append_only": false,
                "previous_message_prefix_count": 0,
                "previous_input_tokens": 0,
                "first_token_ms": 100
            }),
        ),
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "leader",
                "input_tokens": 2_000,
                "cache_read_tokens": 1_500,
                "output_tokens": 60,
                "cache_epoch": "e1",
                "cache_epoch_source": "prompt_prefix_v3",
                "miss_reason": "tail_delta",
                "append_only": true,
                "previous_message_prefix_count": 2,
                "previous_input_tokens": 1_000,
                "theoretical_max_hit_ratio": 0.5,
                "first_token_ms": 200
            }),
        ),
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "worker",
                "input_tokens": 3_000,
                "cache_read_tokens": 2_900,
                "output_tokens": 70,
                "cache_epoch": "e2",
                "cache_epoch_source": "prompt_prefix_v3",
                "miss_reason": "provider_cache_miss",
                "append_only": false,
                "previous_message_prefix_count": 3,
                "previous_input_tokens": 2_000,
                "theoretical_max_hit_ratio": 0.67,
                "first_token_ms": 300
            }),
        ),
        event(
            "context.cache",
            serde_json::json!({
                "agent_role": "cache_warm",
                "input_tokens": 500,
                "cache_read_tokens": 500,
                "output_tokens": 5,
                "cache_epoch": "e2",
                "warm": true
            }),
        ),
    ];
    let aggregate = aggregate_cache_events(&events, &[]);
    assert_eq!(aggregate.calls, 3);
    assert_eq!(aggregate.warm_calls, 1);
    assert_eq!(aggregate.input_tokens, 6_500);
    assert_eq!(aggregate.cache_read_tokens, 4_900);
    assert_eq!(aggregate.cache_miss_tokens, 1_600);
    assert!((aggregate.hit_ratio - 4_900.0 / 6_500.0).abs() < 1e-12);
    assert_eq!(aggregate.append_only_calls, 1);
    assert_eq!(aggregate.append_only_breaks, 1);
    assert_eq!(aggregate.last_append_only, Some(false));
    assert_eq!(aggregate.cache_epoch_timeline.len(), 2);
    assert_eq!(aggregate.cache_epoch_timeline[0].epoch, "e1");
    assert_eq!(aggregate.cache_epoch_timeline[0].calls, 2);
    assert_eq!(aggregate.cache_epoch_timeline[1].epoch, "e2");
    assert_eq!(aggregate.cache_epoch_timeline[1].calls, 2);
    assert_eq!(aggregate.per_role.len(), 3);
    let leader = aggregate
        .per_role
        .iter()
        .find(|bucket| bucket.role == "leader")
        .unwrap();
    assert_eq!(leader.calls, 2);
    assert_eq!(leader.input_tokens, 3_000);
    assert_eq!(leader.cache_miss_tokens, 1_500);
    assert_eq!(aggregate.top_miss_reasons[0].key, "first_call");
    assert_eq!(aggregate.top_miss_reasons[0].calls, 1);
    assert_eq!(aggregate.hit_ratio_p50, Some(0.75));
    assert_eq!(aggregate.first_token_p50_ms, Some(200));
}

#[test]
fn first_cross_session_hit_is_not_labelled_a_provider_miss() {
    let fingerprint = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::default();
    let messages = vec![ChatMessage::user("first")];
    let telemetry = tracker.observe_call(observation(&fingerprint, &messages, 1_000, 600));
    assert_eq!(telemetry.miss_reason, None);
    assert_eq!(telemetry.cache_miss_tokens, 400);
    assert_eq!(telemetry.append_only, None);
    assert_eq!(telemetry.theoretical_max_hit_ratio, 0.0);
    // The next call can now compare against the persisted local prompt.
    let mut next = messages;
    next.push(ChatMessage::user("second"));
    let second = tracker.observe_call(observation(&fingerprint, &next, 1_200, 1_000));
    assert_eq!(second.append_only, Some(true));
    assert_eq!(second.miss_reason, Some(CacheMissReason::TailDelta));
    assert!((second.theoretical_max_hit_ratio - 1_000.0 / 1_200.0).abs() < 1e-12);
}

#[test]
fn no_cache_expected_suppresses_reasons_but_keeps_token_math() {
    let fingerprint = sections().hashes("model", &[]).fingerprint();
    let mut tracker = CacheCallTracker::default();
    let messages = vec![ChatMessage::user("first")];
    let telemetry = tracker.observe_call(CacheCallObservation {
        cache_expected: false,
        ..observation(&fingerprint, &messages, 1_000, 0)
    });
    assert_eq!(telemetry.miss_reason, None);
    assert_eq!(telemetry.cache_miss_tokens, 1_000);
    assert_eq!(telemetry.cache_hit_ratio, 0.0);
}

#[test]
fn aggregate_clamps_inconsistent_counts_and_bounds_epochs_and_reasons() {
    let mut events = Vec::new();
    for index in 0..25u64 {
        events.push(event(
            "context.cache",
            serde_json::json!({
                "agent_role": if index % 2 == 0 { "leader" } else { "worker" },
                "input_tokens": 100,
                // Deliberately inconsistent: more reads than input.
                "cache_read_tokens": if index == 0 { 250 } else { 90 },
                "cache_write_tokens": 500,
                "cache_epoch": format!("epoch-{index:02}"),
                "miss_reason": format!("reason-{index:02}"),
                "append_only": true,
                "previous_message_prefix_count": 1,
                "previous_input_tokens": 100
            }),
        ));
    }
    let aggregate = aggregate_cache_events(&events, &[]);
    assert_eq!(aggregate.input_tokens, 2_500);
    assert_eq!(aggregate.cache_read_tokens, 2_260);
    assert_eq!(aggregate.cache_miss_tokens, 240);
    assert!(aggregate.hit_ratio <= 1.0);
    assert_eq!(aggregate.cache_epoch_timeline.len(), 20);
    assert_eq!(aggregate.cache_epoch_timeline[0].epoch, "epoch-05");
    assert_eq!(aggregate.cache_epoch_timeline[19].epoch, "epoch-24");
    assert_eq!(aggregate.top_miss_reasons.len(), 5);
    assert_eq!(aggregate.top_miss_reasons[0].key, "reason-00");
    assert_eq!(aggregate.per_role.len(), 2);
    assert!(
        aggregate
            .per_role
            .iter()
            .all(|bucket| bucket.hit_ratio <= 1.0)
    );
}

#[test]
fn aggregate_handles_zero_input_without_nan() {
    let events = vec![event(
        "context.cache",
        serde_json::json!({
            "input_tokens": 0,
            "cache_read_tokens": 0,
            "cache_miss_tokens": 0,
            "cache_hit_ratio": serde_json::Value::Null,
            "theoretical_max_hit_ratio": serde_json::Value::Null,
            "append_only": false,
            "previous_message_prefix_count": 0,
            "previous_input_tokens": 0
        }),
    )];
    let aggregate = aggregate_cache_events(&events, &[]);
    assert_eq!(aggregate.hit_ratio, 0.0);
    assert_eq!(aggregate.hit_ratio_p50, None);
    assert_eq!(aggregate.latest_theoretical_max_hit_ratio, 0.0);
    assert_eq!(aggregate.append_only_breaks, 0);
}

#[test]
fn cache_call_record_reads_l5_fields_and_derives_missing_miss_tokens() {
    let record = cache_call_record(
        &serde_json::json!({
            "input_tokens": 1_000,
            "cache_read_tokens": 900,
            "message_prefix_hash": "message",
            "previous_message_prefix_hash": "previous",
            "message_prefix_count": 4,
            "previous_message_prefix_count": 2,
            "append_only": true,
            "cache_epoch": "epoch",
            "cache_epoch_source": "prompt_prefix_v3",
            "theoretical_max_hit_ratio": 0.91,
            "previous_input_tokens": 910
        }),
        "now",
    );
    assert_eq!(record.cache_miss_tokens, 100);
    assert_eq!(record.message_prefix_hash.as_deref(), Some("message"));
    assert_eq!(record.previous_message_prefix_count, 2);
    assert_eq!(record.append_only, Some(true));
    assert_eq!(record.cache_epoch.as_deref(), Some("epoch"));
    assert_eq!(record.theoretical_max_hit_ratio, 0.91);

    let legacy = cache_call_record(&serde_json::json!({"input_tokens": 10}), "now");
    assert_eq!(legacy.cache_miss_tokens, 10);
    assert_eq!(legacy.append_only, None);
}
