use super::*;
use crate::instruction::{InstructionCandidate, InstructionSectionKey, PROMPT_LAYOUT_V3, preview};
use vp_providers::ToolSchema;

fn tool(name: &str) -> ToolSchema {
    ToolSchema {
        name: name.to_string(),
        description: format!("{name} tool"),
        parameters: serde_json::json!({"type": "object"}),
    }
}

fn v3_sections(memory: &str) -> PromptSections {
    let candidates = vec![
        InstructionCandidate::new(InstructionSectionKey::CoreCharter, "charter bytes"),
        InstructionCandidate::new(InstructionSectionKey::CoreRecipes, "recipe bytes"),
        InstructionCandidate::new(InstructionSectionKey::ProjectSources, "source bytes"),
        InstructionCandidate::new(InstructionSectionKey::ProjectSkills, "skill bytes"),
        InstructionCandidate::new(InstructionSectionKey::SessionContext, "session bytes"),
        InstructionCandidate::new(InstructionSectionKey::RunTask, "task bytes"),
        InstructionCandidate::new(InstructionSectionKey::TailMemory, memory),
    ];
    let materialized = preview("ses-1", &candidates, true).unwrap();
    PromptSections::from_materialized(&materialized)
}

#[test]
fn v3_renders_head_only_and_keeps_tail_out_of_the_prefix() {
    let sections = v3_sections("memory bytes");
    assert!(sections.is_v3());
    assert_eq!(sections.layout, PROMPT_LAYOUT_V3);
    assert!(sections.render().contains("charter bytes"));
    assert!(sections.render().contains("task bytes"));
    assert!(!sections.render().contains("memory bytes"));
    assert_eq!(sections.stable_prefix(), sections.render());
    assert_eq!(sections.tail_sections().len(), 1);
    assert_eq!(sections.tail_sections()[0].kind, "tail/memory");
    assert_eq!(sections.tail_sections()[0].text, "memory bytes");
}

#[test]
fn v3_hashing_excludes_memory_and_records_ordered_sections() {
    let tools = vec![tool("read_file")];
    let first = v3_sections("memory one").hashes("model", &tools);
    let second = v3_sections("memory two").hashes("model", &tools);
    assert_eq!(first.prompt_layout, 3);
    assert_eq!(first.prefix_hash, second.prefix_hash);
    assert_eq!(first.stable_prefix_hash, second.stable_prefix_hash);
    assert_eq!(first.head_sections, second.head_sections);
    assert_eq!(first.head_sections.len(), 6);
    assert_eq!(first.tail_sections.len(), 1);
    assert_eq!(first.tail_sections[0].key, "tail/memory");
    assert_ne!(first.volatile_hash, second.volatile_hash);
    assert_eq!(first.section_chars.get("core/charter"), Some(&13));
    assert_eq!(first.section_chars.get("tail/memory"), Some(&10));
    let keys = first
        .head_sections
        .iter()
        .map(|section| section.key.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        vec![
            "core/charter",
            "core/recipes",
            "project/sources",
            "project/skills",
            "session/context",
            "run/task",
        ]
    );
    assert!(first.head_sections.iter().all(|section| !section.tail));
    assert!(first.tail_sections.iter().all(|section| section.tail));
}

#[test]
fn v3_project_change_moves_the_prefix_and_a_prompt_does_not() {
    let tools = vec![tool("read_file")];
    let base = v3_sections("memory");
    let mut changed_project = v3_sections("memory");
    changed_project.head[2].text = "different source bytes".to_string();
    let base_hash = base.hashes("model", &tools);
    let project_hash = changed_project.hashes("model", &tools);
    assert_ne!(base_hash.prefix_hash, project_hash.prefix_hash);
    assert_eq!(base_hash.head_sections[0], project_hash.head_sections[0]);

    // A user prompt is not represented in PromptSections at all; adding a
    // user message cannot change the head hash.
    let messages_before = vec![ChatMessage::user("first prompt")];
    let messages_after = vec![
        ChatMessage::user("first prompt"),
        ChatMessage::assistant_tool_calls("", Vec::new()),
        ChatMessage::user("second prompt"),
    ];
    assert_eq!(
        conversation_generation(&base_hash.prefix_hash, &messages_before),
        conversation_generation(&base_hash.prefix_hash, &messages_before)
    );
    assert_ne!(
        conversation_generation(&base_hash.prefix_hash, &messages_before),
        conversation_generation(&base_hash.prefix_hash, &messages_after)
    );
    assert_eq!(
        base_hash.prefix_hash,
        base.hashes("model", &tools).prefix_hash
    );
}

#[test]
fn v3_provider_sections_keep_one_core_and_one_project_breakpoint_kind() {
    let sections = v3_sections("memory");
    let provider = sections.provider_sections();
    assert_eq!(provider.len(), 6);
    assert_eq!(
        provider
            .iter()
            .filter(|section| section.kind == "core")
            .count(),
        1
    );
    assert_eq!(
        provider
            .iter()
            .filter(|section| section.kind == "project")
            .count(),
        1
    );
    assert_eq!(provider.last().unwrap().kind, "task");
    let policy = CachePolicy::default();
    let plan = request_cache_plan("anthropic", &sections, 12, 4, &policy, "leader");
    assert_eq!(plan.breakpoints, 4);
    assert!(plan.core_breakpoint);
    assert!(plan.project_breakpoint);
    let openai = request_cache_plan("openai-compatible", &sections, 12, 4, &policy, "leader");
    assert_eq!(openai.breakpoints, 0);
}

#[test]
fn v2_hashing_keeps_the_legacy_prefix_identity() {
    let sections = PromptSections::new("core", "project", "volatile");
    let hashes = sections.hashes("model", &[tool("read_file")]);
    assert_eq!(hashes.prompt_layout, 2);
    assert_eq!(hashes.head_sections.len(), 2);
    assert!(hashes.tail_sections.is_empty());
    assert_eq!(hashes.stable_prefix_hash, hashes.stable_system_hash);
    assert_eq!(
        hashes.prefix_hash,
        prefix_hash_from_parts(
            "model",
            &hashes.tools_hash,
            &hashes.core_hash,
            &hashes.project_hash
        )
    );
    assert!(hashes.identity_hash.is_empty());
    assert!(hashes.identity_sections.is_empty());
    assert!(hashes.identity_generation.is_none());
}

fn v3_identity_sections(generation: u64, memory: &str) -> PromptSections {
    let candidates = vec![
        InstructionCandidate::new(InstructionSectionKey::CoreCharter, "charter bytes"),
        InstructionCandidate::new(
            InstructionSectionKey::AgentIdentity,
            format!(
                "Agent identity (stable for this identity generation; not a session goal, conversation, or authorization):\nIdentity: agt-worker\nGeneration: {generation}\nRole: worker"
            ),
        ),
        InstructionCandidate::new(InstructionSectionKey::CoreRecipes, "recipe bytes"),
        InstructionCandidate::new(InstructionSectionKey::ProjectSources, "source bytes"),
        InstructionCandidate::new(InstructionSectionKey::ProjectSkills, "skill bytes"),
        InstructionCandidate::new(InstructionSectionKey::SessionContext, "session bytes"),
        InstructionCandidate::new(InstructionSectionKey::RunTask, "task bytes"),
        InstructionCandidate::new(
            InstructionSectionKey::AgentMemory,
            format!("Identity/department memory:\n{memory}"),
        ),
        InstructionCandidate::new(InstructionSectionKey::TailMemory, "run memory"),
    ];
    let materialized = preview("ses-1", &candidates, true).unwrap();
    let mut sections = PromptSections::from_materialized(&materialized);
    let identity = materialized
        .section(InstructionSectionKey::AgentIdentity)
        .expect("identity section");
    sections.identity = Some(PromptIdentityMarker {
        identity_id: "agt-worker".to_string(),
        generation,
        hash: identity.hash.clone(),
    });
    sections
}

#[test]
fn identity_section_is_hashed_separately_and_does_not_change_core_or_project() {
    let tools = vec![tool("read_file")];
    let base = v3_identity_sections(1, "auth memory").hashes("model", &tools);
    assert_eq!(base.identity_hash.len(), 64);
    assert_eq!(base.identity_id.as_deref(), Some("agt-worker"));
    assert_eq!(base.identity_generation, Some(1));
    assert_eq!(base.identity_sections.len(), 1);
    assert_eq!(base.identity_sections[0].key, "agent/identity");
    assert_eq!(base.identity_sections[0].ordinal, 15);
    assert!(!base.identity_sections[0].tail);
    assert_eq!(
        base.core_hash,
        v3_sections("memory").hashes("model", &tools).core_hash
    );
    assert_eq!(
        base.project_hash,
        v3_sections("memory").hashes("model", &tools).project_hash
    );
    // The identity section is part of the ordered v3 prefix and therefore
    // moves the prefix identity even though the core/project components do
    // not change.
    assert_ne!(
        base.prefix_hash,
        v3_sections("memory").hashes("model", &tools).prefix_hash
    );
}

#[test]
fn identity_generation_and_memory_have_distinct_cache_effects() {
    let tools = vec![tool("read_file")];
    let first = v3_identity_sections(1, "memory one").hashes("model", &tools);
    let same = v3_identity_sections(1, "memory two").hashes("model", &tools);
    assert_eq!(first.prefix_hash, same.prefix_hash);
    assert_eq!(first.stable_prefix_hash, same.stable_prefix_hash);
    assert_eq!(first.identity_hash, same.identity_hash);
    assert_eq!(first.identity_generation, same.identity_generation);
    assert_ne!(first.volatile_hash, same.volatile_hash);
    assert_eq!(first.tail_sections.len(), 2);
    assert_eq!(first.tail_sections[0].key, "agent/memory");
    assert_eq!(first.tail_sections[1].key, "tail/memory");

    let promoted = v3_identity_sections(2, "memory one").hashes("model", &tools);
    assert_ne!(first.prefix_hash, promoted.prefix_hash);
    assert_ne!(first.identity_hash, promoted.identity_hash);
    assert_eq!(promoted.identity_generation, Some(2));
    assert_eq!(first.core_hash, promoted.core_hash);
    assert_eq!(first.project_hash, promoted.project_hash);
}

#[test]
fn identity_provider_kind_is_explicit_and_keeps_breakpoint_budget() {
    let sections = v3_identity_sections(1, "memory");
    let provider = sections.provider_sections();
    assert_eq!(
        provider
            .iter()
            .filter(|section| section.kind == "identity")
            .count(),
        1
    );
    let identity = provider
        .iter()
        .find(|section| section.kind == "identity")
        .unwrap();
    assert!(identity.text.contains("Generation: 1"));
    assert_eq!(
        provider
            .iter()
            .filter(|section| section.kind == "core")
            .count(),
        1
    );
    assert_eq!(
        provider
            .iter()
            .filter(|section| section.kind == "project")
            .count(),
        1
    );
    let policy = CachePolicy::default();
    let plan = request_cache_plan("anthropic", &sections, 12, 4, &policy, "worker");
    assert_eq!(plan.breakpoints, 4);
    assert!(plan.core_breakpoint);
    assert!(plan.project_breakpoint);
    assert_eq!(sections.tail_sections().len(), 2);
    assert_eq!(sections.tail_sections()[0].kind, "agent/memory");
}

#[test]
fn identity_render_and_section_chars_include_head_and_exclude_memory() {
    let sections = v3_identity_sections(3, "auth memory bytes");
    let rendered = sections.render();
    assert!(rendered.contains("Agent identity"));
    assert!(rendered.contains("Generation: 3"));
    assert!(!rendered.contains("auth memory bytes"));
    assert!(sections.stable_prefix().contains("Generation: 3"));
    assert!(!sections.stable_prefix().contains("auth memory bytes"));
    assert_eq!(sections.tail_sections().len(), 2);
    assert!(
        sections.tail_sections().iter().all(|section| {
            section.kind != "identity" && !section.text.contains("Generation: 3")
        })
    );
    let chars = sections.section_chars();
    assert!(chars.contains_key("agent/identity"));
    assert!(chars.contains_key("agent/memory"));
    assert_eq!(
        chars.get("agent/identity").copied().unwrap_or(0),
        sections
            .head
            .iter()
            .find(|heading| heading.key == "agent/identity")
            .map(|heading| heading.text.chars().count() as u64)
            .unwrap_or(0)
    );
    assert_eq!(
        sections.identity.as_ref().map(|marker| marker.generation),
        Some(3)
    );
    assert_eq!(
        sections
            .identity
            .as_ref()
            .map(|marker| marker.identity_id.as_str()),
        Some("agt-worker")
    );
    let hashes = sections.hashes("model", &[tool("read_file")]);
    assert_eq!(
        hashes.identity_hash,
        sections
            .identity
            .as_ref()
            .map(|marker| marker.hash.clone())
            .unwrap_or_default()
    );
}

#[test]
fn identity_marker_is_absent_for_v2_and_tokenless_sections() {
    let v2 = PromptSections::new("core", "project", "volatile");
    assert!(v2.identity.is_none());
    assert!(v2.hashes("model", &[]).identity_hash.is_empty());
    let plain = v3_sections("memory");
    assert!(plain.identity.is_none());
    assert!(plain.hashes("model", &[]).identity_hash.is_empty());
}

#[test]
fn identity_prompt_text_never_appears_in_section_metadata() {
    let sections = v3_identity_sections(7, "auth memory do-not-leak");
    let hashes = sections.hashes("model", &[tool("read_file")]);
    let encoded = serde_json::to_string(&hashes.payload()).unwrap();
    assert!(!encoded.contains("Agent identity"));
    assert!(!encoded.contains("auth memory"));
    assert!(!encoded.contains("do-not-leak"));
    assert!(!encoded.contains("Generation: 7"));
    assert!(encoded.contains("agent/identity"));
    assert!(encoded.contains(&hashes.identity_hash));
}
