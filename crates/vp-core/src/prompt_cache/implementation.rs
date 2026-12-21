use serde_json::Value;
use vp_protocol::types::{CachePolicy, PromptSectionRef, SessionCacheCall};
use vp_providers::{
    CacheBreakpointPlan, CacheTtl, ChatMessage, PromptCacheConfig, SystemSection,
    plan_cache_breakpoints,
};

use crate::instruction::{
    InstructionSectionKey, MaterializedInstructions, PROMPT_LAYOUT_V2, PROMPT_LAYOUT_V3,
    normalize_prompt_layout,
};
use crate::sha256_hex;

pub const PROMPT_SECTION_VERSION: u32 = 2;
/// Prompt identity version emitted by the v3 instruction layout. It is
/// deliberately distinct from the wire `context.prompt_prefix.version` field
/// for backwards compatibility with older clients.
pub const PROMPT_SECTION_VERSION_V3: u32 = 3;

pub const CORE_SECTION: &str = "core";
pub const PROJECT_SECTION: &str = "project";
pub const VOLATILE_SECTION: &str = "volatile";
pub const TAIL_MEMORY_SECTION: &str = "tail/memory";

/// One ordered head/tail section with its exact text. The key is the stable
/// instruction key (`core/charter`, `run/task`, ...); the text is never copied
/// into telemetry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptHeading {
    pub key: String,
    pub text: String,
    pub ordinal: u32,
    pub tail: bool,
}

impl PromptHeading {
    pub fn new(key: impl Into<String>, text: impl Into<String>, ordinal: u32, tail: bool) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
            ordinal,
            tail,
        }
    }
}

/// Deterministic system-prompt sections. `render()` is the backward-compatible
/// combined `system` string; adapters receive the exact boundaries separately.
///
/// Layout v2 populates only `core`, `project`, and `volatile`. Layout v3
/// populates `head`/`tail` in deterministic ordinal order, while `core` and
/// `project` remain joined compatibility views for older telemetry and tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSections {
    pub core: String,
    pub project: String,
    pub volatile: String,
    /// `2` (legacy combined) or `3` (ordered instruction store).
    pub layout: u32,
    /// Ordered head sections sent before the conversation.
    pub head: Vec<PromptHeading>,
    /// Ordered tail sections sent after the conversation. `tail/memory` only.
    pub tail: Vec<PromptHeading>,
    /// Stable project-identity marker for S3. It is `None` for legacy sessions,
    /// Labour/Verifier/Scout runs, and layout v2. The marker never contains
    /// prompt text beyond metadata already present in the head section.
    pub identity: Option<PromptIdentityMarker>,
}

/// Bounded identity metadata that travels with prompt-section hashes and cache
/// telemetry. It contains no memory, inbox, session, or secret material.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptIdentityMarker {
    pub identity_id: String,
    pub generation: u64,
    /// Hash of the rendered `agent/identity` section.
    pub hash: String,
}

impl Default for PromptSections {
    fn default() -> Self {
        Self {
            core: String::new(),
            project: String::new(),
            volatile: String::new(),
            layout: PROMPT_LAYOUT_V2,
            head: Vec::new(),
            tail: Vec::new(),
            identity: None,
        }
    }
}

impl PromptSections {
    pub fn new(
        core: impl Into<String>,
        project: impl Into<String>,
        volatile: impl Into<String>,
    ) -> Self {
        Self {
            core: core.into(),
            project: project.into(),
            volatile: volatile.into(),
            layout: PROMPT_LAYOUT_V2,
            head: Vec::new(),
            tail: Vec::new(),
            identity: None,
        }
    }

    /// Build the v3 view from a materialized instruction scope. The
    /// compatibility `core`/`project` fields are joined views; they are never
    /// sent ahead of the ordered head sections.
    pub fn from_materialized(materialized: &MaterializedInstructions) -> Self {
        let head = materialized
            .head
            .iter()
            .map(|section| {
                PromptHeading::new(
                    section.key.key(),
                    section.text.clone(),
                    section.ordinal,
                    false,
                )
            })
            .collect::<Vec<_>>();
        let tail = materialized
            .tail
            .iter()
            .map(|section| {
                PromptHeading::new(
                    section.key.key(),
                    section.text.clone(),
                    section.ordinal,
                    true,
                )
            })
            .collect::<Vec<_>>();
        let core = join_headings(
            head.iter()
                .filter(|heading| heading.key.starts_with("core/")),
        );
        let project = join_headings(
            head.iter()
                .filter(|heading| heading.key.starts_with("project/")),
        );
        Self {
            core,
            project,
            volatile: String::new(),
            layout: PROMPT_LAYOUT_V3,
            head,
            tail,
            identity: None,
        }
    }

    pub fn is_v3(&self) -> bool {
        normalize_prompt_layout(self.layout) == PROMPT_LAYOUT_V3
    }

    pub fn has_core(&self) -> bool {
        !self.core.is_empty()
    }

    pub fn has_project(&self) -> bool {
        !self.project.is_empty()
    }

    pub fn has_volatile(&self) -> bool {
        !self.volatile.is_empty()
    }

    pub fn has_tail(&self) -> bool {
        self.tail.iter().any(|heading| !heading.text.is_empty())
    }

    /// Combined compatibility string. In v2 the stable sections always come
    /// first and the volatile section is never moved ahead of them. In v3 the
    /// head sections are joined in ordinal order; tail memory is deliberately
    /// excluded.
    pub fn render(&self) -> String {
        if self.is_v3() {
            return join_headings(self.head.iter());
        }
        let mut rendered = String::new();
        if self.has_core() {
            rendered.push_str(&self.core);
        }
        if self.has_project() {
            if !rendered.is_empty() {
                rendered.push_str("\n\n");
            }
            rendered.push_str(&self.project);
        }
        if self.has_volatile() {
            if !rendered.is_empty() {
                rendered.push_str("\n\n");
            }
            rendered.push_str(&self.volatile);
        }
        rendered
    }

    /// The stable prefix marker retained for older adapters and for the
    /// Anthropic legacy fallback. In v2 it is `core + project`, never volatile.
    /// In v3 it is every ordered head section, including session/run context,
    /// because those are stable for the scope and precede the conversation.
    pub fn stable_prefix(&self) -> String {
        if self.is_v3() {
            return join_headings(self.head.iter());
        }
        let mut stable = String::new();
        if self.has_core() {
            stable.push_str(&self.core);
        }
        if self.has_project() {
            if !stable.is_empty() {
                stable.push_str("\n\n");
            }
            stable.push_str(&self.project);
        }
        stable
    }

    /// Head sections for the provider. V2 keeps its three historical section
    /// kinds. V3 maps exact keys to breakpoint-safe provider kinds: only the
    /// last core section and the last project section carry the explicit
    /// `core`/`project` kind so the Anthropic four-breakpoint cap is preserved.
    pub fn provider_sections(&self) -> Vec<SystemSection> {
        if self.is_v3() {
            let last_core = self
                .head
                .iter()
                .rposition(|heading| heading.key.starts_with("core/"));
            let last_project = self
                .head
                .iter()
                .rposition(|heading| heading.key.starts_with("project/"));
            return self
                .head
                .iter()
                .enumerate()
                .filter(|(_, heading)| !heading.text.is_empty())
                .map(|(index, heading)| {
                    let kind = if Some(index) == last_project {
                        PROJECT_SECTION
                    } else if heading.key.starts_with("project/") {
                        "project-stable"
                    } else if Some(index) == last_core {
                        CORE_SECTION
                    } else if heading.key.starts_with("core/") {
                        "core-stable"
                    } else if heading.key == InstructionSectionKey::SessionContext.key() {
                        "session"
                    } else if heading.key == InstructionSectionKey::AgentIdentity.key() {
                        "identity"
                    } else if heading.key == InstructionSectionKey::RunTask.key() {
                        "task"
                    } else {
                        "instruction"
                    };
                    SystemSection::new(kind, heading.text.clone())
                })
                .collect();
        }
        let mut sections = Vec::with_capacity(3);
        if self.has_core() {
            sections.push(SystemSection::new(CORE_SECTION, self.core.clone()));
        }
        if self.has_project() {
            sections.push(SystemSection::new(PROJECT_SECTION, self.project.clone()));
        }
        if self.has_volatile() {
            sections.push(SystemSection::new(VOLATILE_SECTION, self.volatile.clone()));
        }
        sections
    }

    /// Tail sections. V3 returns memory only; the provider adapter decides
    /// whether it can be a trailing system message or must be a `[memory]`
    /// user message.
    pub fn tail_sections(&self) -> Vec<SystemSection> {
        self.tail
            .iter()
            .filter(|heading| !heading.text.is_empty())
            .map(|heading| SystemSection::new(heading.key.clone(), heading.text.clone()))
            .collect()
    }

    pub fn section_chars(&self) -> std::collections::BTreeMap<String, u64> {
        if self.is_v3() {
            return self
                .head
                .iter()
                .chain(self.tail.iter())
                .map(|heading| (heading.key.clone(), heading.text.chars().count() as u64))
                .collect();
        }
        let mut chars = std::collections::BTreeMap::new();
        if !self.core.is_empty() {
            chars.insert(CORE_SECTION.to_string(), self.core.chars().count() as u64);
        }
        if !self.project.is_empty() {
            chars.insert(
                PROJECT_SECTION.to_string(),
                self.project.chars().count() as u64,
            );
        }
        if !self.volatile.is_empty() {
            chars.insert(
                VOLATILE_SECTION.to_string(),
                self.volatile.chars().count() as u64,
            );
        }
        chars
    }

    pub fn hashes(&self, model: &str, tools: &[vp_providers::ToolSchema]) -> PromptSectionHashes {
        PromptSectionHashes::compute(self, model, tools)
    }

    /// Test-only exact bytes for one heading, used to assert byte identity and
    /// tail isolation without exposing prompt text through telemetry.
    #[cfg(test)]
    pub fn exact_text(&self, key: &str) -> Option<&str> {
        self.head
            .iter()
            .chain(self.tail.iter())
            .find(|heading| heading.key == key)
            .map(|heading| heading.text.as_str())
    }
}

fn join_headings<'a>(headings: impl Iterator<Item = &'a PromptHeading>) -> String {
    let mut rendered = String::new();
    for heading in headings {
        if heading.text.is_empty() {
            continue;
        }
        if !rendered.is_empty() {
            rendered.push_str("\n\n");
        }
        rendered.push_str(&heading.text);
    }
    rendered
}

/// Component hashes recorded on every prompt-prefix and cache event. They are
/// SHA-256 hex strings; no prompt text is persisted in cache telemetry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptSectionHashes {
    pub core_hash: String,
    pub project_hash: String,
    pub tools_hash: String,
    pub volatile_hash: String,
    pub stable_system_hash: String,
    /// Hash of `(version, model, tools, core, project)` in v2, or the ordered
    /// `(layout, model, tools, key/hash)` identity in v3. Volatile content and
    /// tail memory are intentionally excluded so memory changes cannot
    /// invalidate the shared head prefix.
    pub prefix_hash: String,
    /// `2` or `3`; the persisted layout that produced these hashes.
    pub prompt_layout: u32,
    /// Hash of the exact ordered head text. In v2 this equals
    /// `stable_system_hash`; in v3 it includes session/run context.
    pub stable_prefix_hash: String,
    /// Ordered head section references (key/hash/ordinal/tail=false).
    pub head_sections: Vec<PromptSectionRef>,
    /// Ordered tail section references (key/hash/ordinal/tail=true).
    pub tail_sections: Vec<PromptSectionRef>,
    /// Hash of the stable `agent/identity` head section, or empty for legacy,
    /// Labour/Verifier/Scout, and layout-v2 prompts.
    pub identity_hash: String,
    pub identity_id: Option<String>,
    pub identity_generation: Option<u64>,
    /// Ordered identity head refs (at most one in S3). Kept separate from
    /// `core_sections`/`project_sections` so the cache epoch can attribute an
    /// identity generation change without reclassifying it as a project edit.
    pub identity_sections: Vec<PromptSectionRef>,
    pub section_chars: std::collections::BTreeMap<String, u64>,
}

impl PromptSectionHashes {
    pub fn compute(
        sections: &PromptSections,
        model: &str,
        tools: &[vp_providers::ToolSchema],
    ) -> Self {
        // Canonical schema serialization is owned by `tool_bundle`: tools are
        // name-sorted, parameter objects are recursively key-sorted, and every
        // selected schema is deduplicated. Session data is never included, so
        // the same bundle produces the same bytes in another session.
        let tools_hash = crate::tool_bundle::canonical_tools_hash(tools);
        let core_hash = sha256_hex(sections.core.as_bytes());
        let project_hash = sha256_hex(sections.project.as_bytes());
        let stable_prefix = sections.stable_prefix();
        let stable_system_hash = sha256_hex(stable_prefix.as_bytes());
        let stable_prefix_hash = stable_system_hash.clone();
        if sections.is_v3() {
            let head_sections = sections
                .head
                .iter()
                .filter(|heading| !heading.text.is_empty())
                .map(|heading| {
                    PromptSectionRef::new(
                        heading.key.clone(),
                        sha256_hex(heading.text.as_bytes()),
                        heading.ordinal,
                        false,
                    )
                })
                .collect::<Vec<_>>();
            let tail_sections = sections
                .tail
                .iter()
                .filter(|heading| !heading.text.is_empty())
                .map(|heading| {
                    PromptSectionRef::new(
                        heading.key.clone(),
                        sha256_hex(heading.text.as_bytes()),
                        heading.ordinal,
                        true,
                    )
                })
                .collect::<Vec<_>>();
            let volatile_hash = v3_volatile_hash(sections);
            let prefix_hash = prefix_hash_v3(model, &tools_hash, &head_sections);
            let identity_sections = head_sections
                .iter()
                .filter(|section| section.key == InstructionSectionKey::AgentIdentity.key())
                .cloned()
                .collect::<Vec<_>>();
            let (identity_hash, identity_id, identity_generation) =
                match (&sections.identity, identity_sections.first()) {
                    (Some(marker), Some(section)) => (
                        section.hash.clone(),
                        Some(marker.identity_id.clone()),
                        Some(marker.generation),
                    ),
                    (None, Some(section)) => (section.hash.clone(), None, None),
                    _ => (String::new(), None, None),
                };
            return Self {
                core_hash,
                project_hash,
                tools_hash,
                volatile_hash,
                stable_system_hash,
                prefix_hash,
                prompt_layout: PROMPT_LAYOUT_V3,
                stable_prefix_hash,
                head_sections,
                tail_sections,
                identity_hash,
                identity_id,
                identity_generation,
                identity_sections,
                section_chars: sections.section_chars(),
            };
        }
        let volatile_hash = sha256_hex(sections.volatile.as_bytes());
        let prefix_hash = prefix_hash_from_parts(model, &tools_hash, &core_hash, &project_hash);
        let mut head_sections = Vec::new();
        if sections.has_core() {
            head_sections.push(PromptSectionRef::new(
                CORE_SECTION,
                core_hash.clone(),
                10,
                false,
            ));
        }
        if sections.has_project() {
            head_sections.push(PromptSectionRef::new(
                PROJECT_SECTION,
                project_hash.clone(),
                20,
                false,
            ));
        }
        Self {
            core_hash,
            project_hash,
            tools_hash,
            volatile_hash,
            stable_system_hash,
            prefix_hash,
            prompt_layout: PROMPT_LAYOUT_V2,
            stable_prefix_hash,
            head_sections,
            tail_sections: Vec::new(),
            identity_hash: String::new(),
            identity_id: None,
            identity_generation: None,
            identity_sections: Vec::new(),
            section_chars: sections.section_chars(),
        }
    }

    pub fn payload(&self) -> Value {
        serde_json::json!({
            "core_hash": self.core_hash,
            "project_hash": self.project_hash,
            "tools_hash": self.tools_hash,
            "volatile_hash": self.volatile_hash,
            "stable_system_hash": self.stable_system_hash,
            "prefix_hash": self.prefix_hash,
            "prompt_layout": self.prompt_layout,
            "stable_prefix_hash": self.stable_prefix_hash,
            "head_sections": self.head_sections,
            "tail_sections": self.tail_sections,
            "identity_hash": self.identity_hash,
            "identity_id": self.identity_id,
            "identity_generation": self.identity_generation,
            "identity_sections": self.identity_sections,
            "section_chars": self.section_chars,
        })
    }

    /// Fingerprint used by miss attribution. `stable_system_hash` is omitted:
    /// it is a function of core+project and would be redundant.
    pub fn fingerprint(&self) -> CacheCallFingerprint {
        CacheCallFingerprint {
            core_hash: self.core_hash.clone(),
            project_hash: self.project_hash.clone(),
            tools_hash: self.tools_hash.clone(),
            volatile_hash: self.volatile_hash.clone(),
            prefix_hash: self.prefix_hash.clone(),
            identity_hash: self.identity_hash.clone(),
            cache_epoch: String::new(),
            model: String::new(),
        }
    }

    /// Fingerprint including the finalized L4 epoch. Callers that have an
    /// epoch must use this variant so same-epoch provider misses are not
    /// confused with local prefix changes.
    pub fn fingerprint_with_epoch(&self, cache_epoch: &str) -> CacheCallFingerprint {
        let mut fingerprint = self.fingerprint();
        fingerprint.cache_epoch = cache_epoch.to_string();
        fingerprint
    }

    /// Fingerprint including the finalized epoch and provider model.
    pub fn fingerprint_with_epoch_and_model(
        &self,
        cache_epoch: &str,
        model: &str,
    ) -> CacheCallFingerprint {
        let mut fingerprint = self.fingerprint_with_epoch(cache_epoch);
        fingerprint.model = model.to_string();
        fingerprint
    }
}

/// Hash of the reusable stable prefix. Version and model are included so a
/// model switch or an intentional prompt-layout revision creates a new
/// generation instead of silently reusing an incompatible prefix.
pub fn prefix_hash_from_parts(
    model: &str,
    tools_hash: &str,
    core_hash: &str,
    project_hash: &str,
) -> String {
    sha256_hex(
        format!("{PROMPT_SECTION_VERSION}\n{model}\n{tools_hash}\n{core_hash}\n{project_hash}")
            .as_bytes(),
    )
}

/// Ordered v3 prefix identity. The key name and ordinal travel with each hash
/// so a section reorder or key rename cannot accidentally reuse a provider
/// cache entry that represents different bytes.
pub fn prefix_hash_v3(model: &str, tools_hash: &str, head_sections: &[PromptSectionRef]) -> String {
    let mut material = format!("{PROMPT_SECTION_VERSION_V3}\n{model}\n{tools_hash}\n");
    for section in head_sections {
        material.push_str(&section.key);
        material.push('\u{1f}');
        material.push_str(&section.ordinal.to_string());
        material.push('\u{1f}');
        material.push_str(&section.hash);
        material.push('\u{1e}');
    }
    sha256_hex(material.as_bytes())
}

/// Volatile identity for v3: session/run head content plus tail memory. It
/// changes when a task or memory update changes, without changing the head
/// prefix hash.
fn v3_volatile_hash(sections: &PromptSections) -> String {
    let mut material = String::new();
    for heading in sections.head.iter().filter(|heading| {
        matches!(
            heading.key.as_str(),
            "session/context" | "session/contract" | "run/task"
        )
    }) {
        material.push_str(&heading.key);
        material.push('\u{1f}');
        material.push_str(&sha256_hex(heading.text.as_bytes()));
        material.push('\u{1f}');
    }
    for heading in &sections.tail {
        material.push_str(&heading.key);
        material.push('\u{1f}');
        material.push_str(&sha256_hex(heading.text.as_bytes()));
        material.push('\u{1f}');
    }
    sha256_hex(material.as_bytes())
}

/// Map a project policy and role to the provider request policy.
pub fn prompt_cache_config(policy: &CachePolicy, role: &str) -> PromptCacheConfig {
    PromptCacheConfig::new(
        policy.enabled,
        CacheTtl::parse(policy.ttl_for(role)).unwrap_or_default(),
        policy.automatic_caching,
    )
}

/// Compute the actual provider plan for one request. The runtime records this
/// before the provider call; adapter tests assert the same wire shape.
pub fn request_cache_plan(
    provider_name: &str,
    sections: &PromptSections,
    tool_count: usize,
    message_count: usize,
    policy: &CachePolicy,
    role: &str,
) -> CacheBreakpointPlan {
    let config = prompt_cache_config(policy, role);
    plan_cache_breakpoints(
        provider_name,
        &sections.provider_sections(),
        tool_count,
        message_count,
        config,
    )
}

/// Cache-call identity for miss attribution. This is deliberately narrower
/// than the full prompt: only components that can invalidate the reusable
/// prefix take part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheCallFingerprint {
    pub core_hash: String,
    pub project_hash: String,
    pub tools_hash: String,
    pub volatile_hash: String,
    pub prefix_hash: String,
    /// Hash of the stable `agent/identity` section. Empty for legacy and
    /// non-identity runs.
    pub identity_hash: String,
    /// Finalized L4 epoch. Legacy events leave this empty; attribution then
    /// falls back to the prefix hash and never invents a cross-session reuse.
    pub cache_epoch: String,
    /// Provider-facing model. A model switch changes the epoch even when the
    /// text and tool schemas are byte-identical, so attribution names it
    /// explicitly instead of collapsing it into `unknown`.
    pub model: String,
}

impl CacheCallFingerprint {
    pub fn from_event_payload(payload: &Value) -> Option<Self> {
        let get = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
        let prefix_hash = get("prompt_prefix_hash").or_else(|| get("prefix_hash"))?;
        Some(Self {
            core_hash: get("core_hash").unwrap_or_default(),
            project_hash: get("project_hash").unwrap_or_default(),
            tools_hash: get("tools_hash").unwrap_or_default(),
            volatile_hash: get("volatile_hash").unwrap_or_default(),
            prefix_hash,
            identity_hash: get("identity_hash").unwrap_or_default(),
            cache_epoch: get("cache_epoch").unwrap_or_default(),
            model: get("model").unwrap_or_default(),
        })
    }
}

/// Derived miss attribution.
///
/// A reason is recorded when the call left prompt tokens uncached, or when the
/// provider reported zero reads for an expected cache call. `None` means the
/// call fully hit (or caching was not expected). `tail_delta` is the expected
/// uncached suffix of an append-only turn, not a cache failure;
/// `provider_cache_miss` describes a provider-side eviction or a gap larger
/// than the new suffix. `ttl_or_provider_miss` is retained for legacy events
/// that predate the split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMissReason {
    FirstCall,
    TailDelta,
    PrefixChanged,
    ModelChanged,
    ToolsChanged,
    ProjectChanged,
    IdentityChanged,
    /// Same epoch, same tools/project, but the provider reported a low or zero
    /// cache hit. This is a provider/TTL observation, not local prefix churn.
    ProviderCacheMiss,
    /// Legacy attribution for events that predate component hashes.
    TtlOrProviderMiss,
    CompactionReset,
    Unknown,
}

impl CacheMissReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstCall => "first_call",
            Self::TailDelta => "tail_delta",
            Self::PrefixChanged => "prefix_changed",
            Self::ModelChanged => "model_changed",
            Self::ToolsChanged => "tools_changed",
            Self::ProjectChanged => "project_changed",
            Self::IdentityChanged => "identity_changed",
            Self::ProviderCacheMiss => "provider_cache_miss",
            Self::TtlOrProviderMiss => "ttl_or_provider_miss",
            Self::CompactionReset => "compaction_reset",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "first_call" => Self::FirstCall,
            "tail_delta" => Self::TailDelta,
            "prefix_changed" => Self::PrefixChanged,
            "model_changed" => Self::ModelChanged,
            "tools_changed" => Self::ToolsChanged,
            "project_changed" => Self::ProjectChanged,
            "identity_changed" => Self::IdentityChanged,
            "provider_cache_miss" => Self::ProviderCacheMiss,
            "ttl_or_provider_miss" => Self::TtlOrProviderMiss,
            "compaction_reset" => Self::CompactionReset,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }

    /// True when the reason points at a local identity change rather than at
    /// provider eviction or a cold start.
    pub fn is_prefix_change(self) -> bool {
        matches!(
            self,
            Self::PrefixChanged
                | Self::ModelChanged
                | Self::ToolsChanged
                | Self::ProjectChanged
                | Self::IdentityChanged
        )
    }
    /// True for reasons that indicate our own prefix bytes changed rather than
    /// a provider eviction or the expected new tail.
    pub fn is_prefix_break(self) -> bool {
        matches!(
            self,
            Self::PrefixChanged
                | Self::ToolsChanged
                | Self::ProjectChanged
                | Self::IdentityChanged
                | Self::CompactionReset
        )
    }
}

/// Provider input tokens that were not served from cache. `input_tokens`
/// already includes cache reads, so the subtraction is clamped at zero for
/// inconsistent or legacy provider metadata.
pub fn cache_miss_tokens(input_tokens: u64, cache_read_tokens: u64) -> u64 {
    input_tokens.saturating_sub(cache_read_tokens.min(input_tokens))
}

/// Best achievable in-session cache-read ratio from the previous prompt size.
///
/// The previous prompt is the longest prefix the provider could have cached
/// locally. `min(previous, current) / current` is therefore an upper bound on
/// this call's hit ratio; it is not a provider TTL, block-size, or hit
/// guarantee. A zero or smaller previous prompt yields `0.0` rather than a
/// fabricated value.
pub fn theoretical_max_hit_ratio(previous_input_tokens: u64, input_tokens: u64) -> f64 {
    if input_tokens == 0 {
        return 0.0;
    }
    let readable = previous_input_tokens.min(input_tokens);
    (readable as f64 / input_tokens as f64).clamp(0.0, 1.0)
}

/// Share of provider input served from cache, using the same denominator as
/// [`theoretical_max_hit_ratio`]: total input. Clamped and zero-safe.
pub fn cache_read_ratio(input_tokens: u64, cache_read_tokens: u64) -> f64 {
    if input_tokens == 0 {
        return 0.0;
    }
    (cache_read_tokens.min(input_tokens) as f64 / input_tokens as f64).clamp(0.0, 1.0)
}

/// Canonical hash of a conversation message list. It is intentionally narrower
/// than [`conversation_generation`]: no stable prefix and no message index
/// outside the list, so it can be compared across calls and sessions. Tool
/// calls serialize in their stored order; the provider adapter owns canonical
/// wire ordering (L2).
pub fn message_prefix_hash(messages: &[ChatMessage]) -> String {
    let mut material = String::new();
    for message in messages {
        message_material(&mut material, message);
        material.push('\u{1e}');
    }
    sha256_hex(material.as_bytes())
}

fn message_material(material: &mut String, message: &ChatMessage) {
    material.push_str(&message.role);
    material.push('\u{1f}');
    material.push_str(&message.content.len().to_string());
    material.push('\u{1f}');
    material.push_str(&message.content);
    material.push('\u{1f}');
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            material.push_str(&call.id);
            material.push('\u{1d}');
            material.push_str(&call.name);
            material.push('\u{1d}');
            material.push_str(&call.arguments);
            material.push('\u{1d}');
        }
    }
    material.push('\u{1f}');
    if let Some(call_id) = &message.tool_call_id {
        material.push_str(call_id);
    }
}

/// Whether a previous canonical message list is an exact prefix of the current
/// list. The previous call stores a hash over its first `previous_count`
/// messages; recomputing that hash over the current prefix proves continuity
/// without storing prompt text or the full message list in telemetry.
pub fn message_list_is_append_only(
    previous_hash: &str,
    previous_count: u64,
    messages: &[ChatMessage],
) -> bool {
    if previous_hash.is_empty() {
        return false;
    }
    let Ok(previous_count) = usize::try_from(previous_count) else {
        return false;
    };
    if previous_count > messages.len() {
        return false;
    }
    // An empty previous list is a prefix of everything, but it carries no
    // continuity evidence; callers treat it as unknown, not as a break.
    if previous_count == 0 {
        return true;
    }
    message_prefix_hash(&messages[..previous_count]) == previous_hash
}

/// One provider call observed by the cache tracker. The canonical message
/// list is borrowed only for the duration of the observation; no prompt text
/// is persisted.
#[derive(Debug, Clone, Copy)]
pub struct CacheCallObservation<'a> {
    pub fingerprint: &'a CacheCallFingerprint,
    pub messages: &'a [ChatMessage],
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// True when the provider/policy is expected to report prefix cache
    /// reads. A provider without prompt caching must not be labeled as a
    /// provider miss on every call.
    pub cache_expected: bool,
    pub cache_epoch: Option<&'a str>,
    pub cache_epoch_source: Option<&'a str>,
}

/// Epoch-projection context for the legacy miss-attribution path. It is
/// separate from [`CacheCallObservation`] because it carries no conversation
/// bytes and is used by callers that only have provider token counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheEpochObservation {
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub first_session_call: bool,
    pub prior_sessions: u64,
}

/// Derived per-call telemetry. All ratio fields are clamped and zero-safe; the
/// values are derived from provider-reported token counts plus the canonical
/// message continuity proof, never from prompt text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheCallTelemetry {
    pub cache_miss_tokens: u64,
    pub theoretical_max_hit_ratio: f64,
    pub cache_hit_ratio: f64,
    pub message_prefix_hash: String,
    pub previous_message_prefix_hash: Option<String>,
    pub message_prefix_count: u64,
    pub previous_message_prefix_count: u64,
    pub append_only: Option<bool>,
    pub cache_epoch: Option<String>,
    pub cache_epoch_source: Option<String>,
    pub previous_input_tokens: u64,
    pub miss_reason: Option<CacheMissReason>,
}

/// In-run miss tracker. It is seeded from the latest persisted cache call so a
/// resumed run can still attribute a tool/project change correctly, and it
/// marks the next observation after a successful compaction.
#[derive(Debug, Clone, Default)]
pub struct CacheCallTracker {
    last: Option<CacheCallFingerprint>,
    compaction_pending: bool,
    previous_message_prefix_hash: Option<String>,
    previous_message_prefix_count: u64,
    previous_input_tokens: u64,
    first_session_call: bool,
    prior_sessions: u64,
}

impl CacheCallTracker {
    pub fn new(last: Option<CacheCallFingerprint>) -> Self {
        Self {
            last,
            compaction_pending: false,
            previous_message_prefix_hash: None,
            previous_message_prefix_count: 0,
            previous_input_tokens: 0,
            first_session_call: false,
            prior_sessions: 0,
        }
    }

    pub fn from_event(payload: Option<&Value>) -> Self {
        let mut tracker = Self::new(payload.and_then(CacheCallFingerprint::from_event_payload));
        if let Some(payload) = payload {
            tracker.previous_message_prefix_hash = payload
                .get("message_prefix_hash")
                .and_then(Value::as_str)
                .map(str::to_string);
            tracker.previous_message_prefix_count = payload
                .get("message_prefix_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            tracker.previous_input_tokens = payload
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        tracker
    }

    pub fn last(&self) -> Option<&CacheCallFingerprint> {
        self.last.as_ref()
    }

    pub fn previous_input_tokens(&self) -> u64 {
        self.previous_input_tokens
    }

    pub fn previous_message_prefix_hash(&self) -> Option<&str> {
        self.previous_message_prefix_hash.as_deref()
    }

    pub fn previous_message_prefix_count(&self) -> u64 {
        self.previous_message_prefix_count
    }

    pub fn mark_compaction(&mut self) {
        self.compaction_pending = true;
    }

    pub fn compaction_pending(&self) -> bool {
        self.compaction_pending
    }

    /// Seed the epoch-projection context for the next observation. The caller
    /// reads these values from persisted observations; they are never guessed
    /// from the in-memory tracker.
    pub fn set_epoch_context(&mut self, first_session_call: bool, prior_sessions: u64) {
        self.first_session_call = first_session_call;
        self.prior_sessions = prior_sessions;
    }

    /// Observe one call and produce the L5 per-call telemetry. A hit or an
    /// expected tail clears the compaction marker because the following call
    /// compares against the new observation.
    pub fn observe_call(&mut self, observation: CacheCallObservation<'_>) -> CacheCallTelemetry {
        let current_hash = message_prefix_hash(observation.messages);
        let current_count = observation.messages.len() as u64;
        let previous_hash = self.previous_message_prefix_hash.clone();
        let previous_count = self.previous_message_prefix_count;
        let append_only = match previous_hash.as_deref() {
            Some(hash) if previous_count > 0 => Some(message_list_is_append_only(
                hash,
                previous_count,
                observation.messages,
            )),
            Some(_) => None,
            None => None,
        };
        let input_tokens = observation.input_tokens;
        let cache_read_tokens = observation.cache_read_tokens.min(input_tokens);
        let miss_tokens = cache_miss_tokens(input_tokens, cache_read_tokens);
        let theoretical = theoretical_max_hit_ratio(self.previous_input_tokens, input_tokens);

        let structural = self.last.as_ref().and_then(|last| {
            if !last.model.is_empty()
                && !observation.fingerprint.model.is_empty()
                && last.model != observation.fingerprint.model
            {
                Some(CacheMissReason::ModelChanged)
            } else if last.tools_hash != observation.fingerprint.tools_hash {
                Some(CacheMissReason::ToolsChanged)
            } else if last.project_hash != observation.fingerprint.project_hash {
                Some(CacheMissReason::ProjectChanged)
            } else if last.identity_hash != observation.fingerprint.identity_hash
                && (!last.identity_hash.is_empty()
                    || !observation.fingerprint.identity_hash.is_empty())
            {
                Some(CacheMissReason::IdentityChanged)
            } else if last.core_hash != observation.fingerprint.core_hash
                || (last.prefix_hash != observation.fingerprint.prefix_hash
                    && last.cache_epoch == observation.fingerprint.cache_epoch)
            {
                Some(CacheMissReason::PrefixChanged)
            } else {
                None
            }
        });

        let miss_reason = if !observation.cache_expected {
            None
        } else if let Some(reason) = structural {
            Some(reason)
        } else if self.compaction_pending && miss_tokens > 0 {
            Some(CacheMissReason::CompactionReset)
        } else if append_only == Some(false) {
            if miss_tokens > 0 {
                Some(CacheMissReason::PrefixChanged)
            } else {
                None
            }
        } else if cache_read_tokens == 0 {
            if self.last.is_none() && self.previous_input_tokens == 0 {
                if self.prior_sessions > 0 {
                    // The epoch existed in this project, so a cold provider
                    // cache is an eviction observation, not a new session.
                    Some(CacheMissReason::ProviderCacheMiss)
                } else {
                    Some(CacheMissReason::FirstCall)
                }
            } else {
                Some(CacheMissReason::ProviderCacheMiss)
            }
        } else if self.last.is_none() && self.previous_input_tokens == 0 {
            // A first local observation can still read a prefix populated by
            // another session. There is no local prompt to compare, so this is
            // cross-session reuse rather than a provider miss.
            None
        } else if miss_tokens == 0 {
            None
        } else if append_only == Some(true) {
            // The provider could read the previous prompt; anything beyond
            // that plus block rounding is the new append-only tail. A larger
            // gap means the provider did not serve a prefix it had seen.
            let readable = self.previous_input_tokens.min(input_tokens);
            let tail = input_tokens.saturating_sub(readable);
            let tolerance = CACHE_BLOCK_TOKENS;
            if miss_tokens <= tail.saturating_add(tolerance) {
                Some(CacheMissReason::TailDelta)
            } else {
                Some(CacheMissReason::ProviderCacheMiss)
            }
        } else {
            // Continuity is unknown (legacy event or no previous message hash),
            // but a partial read with an unchanged stable prefix is still a
            // provider-side gap rather than our own prefix change.
            Some(CacheMissReason::ProviderCacheMiss)
        };

        let telemetry = CacheCallTelemetry {
            cache_miss_tokens: miss_tokens,
            theoretical_max_hit_ratio: theoretical,
            cache_hit_ratio: cache_read_ratio(input_tokens, cache_read_tokens),
            message_prefix_hash: current_hash.clone(),
            previous_message_prefix_hash: previous_hash,
            message_prefix_count: current_count,
            previous_message_prefix_count: previous_count,
            append_only,
            cache_epoch: observation.cache_epoch.map(str::to_string),
            cache_epoch_source: observation.cache_epoch_source.map(str::to_string),
            previous_input_tokens: self.previous_input_tokens,
            miss_reason,
        };

        self.last = Some(observation.fingerprint.clone());
        self.previous_message_prefix_hash = Some(current_hash);
        self.previous_message_prefix_count = current_count;
        self.previous_input_tokens = input_tokens;
        // The marker describes the next observation only. Whether that call
        // hit or missed, a later call compares against the new fingerprint and
        // must not keep reporting the same compaction reset.
        self.compaction_pending = false;
        telemetry
    }

    /// Legacy observation path kept for callers and tests that only have a
    /// fingerprint and a read count. New code should use [`Self::observe_call`].
    pub fn observe(
        &mut self,
        current: &CacheCallFingerprint,
        cache_read_tokens: u64,
    ) -> Option<CacheMissReason> {
        self.observe_epoch(
            current,
            CacheEpochObservation {
                // A zero-read call must still be classified. With no input
                // count, one token is the smallest honest denominator.
                input_tokens: cache_read_tokens.max(1),
                cache_read_tokens,
                first_session_call: false,
                prior_sessions: 0,
            },
        )
    }

    /// Observe one provider call and return a miss reason when the reported
    /// hit is low.
    ///
    /// Attribution order:
    ///
    /// 1. a changed tool hash → `tools_changed`;
    /// 2. a changed project hash → `project_changed`;
    /// 3. a changed core hash or full prefix hash (with the same epoch) →
    ///    `prefix_changed`;
    /// 4. the first call after compaction → `compaction_reset`;
    /// 5. same epoch with a low hit → `provider_cache_miss`;
    /// 6. no previous call and no known session for the epoch → `first_call`;
    /// 7. legacy/no component hashes → `ttl_or_provider_miss`.
    ///
    /// A hit clears the compaction marker because the following call's prefix
    /// is no longer the pre-compaction generation.
    pub fn observe_epoch(
        &mut self,
        current: &CacheCallFingerprint,
        observation: CacheEpochObservation,
    ) -> Option<CacheMissReason> {
        if !crate::cache_epoch::is_low_cache_hit(
            observation.input_tokens,
            observation.cache_read_tokens,
        ) {
            self.last = Some(current.clone());
            self.compaction_pending = false;
            return None;
        }
        let reason = if let Some(last) = self.last.as_ref() {
            if !last.model.is_empty() && !current.model.is_empty() && last.model != current.model {
                Some(CacheMissReason::ModelChanged)
            } else if last.tools_hash != current.tools_hash {
                Some(CacheMissReason::ToolsChanged)
            } else if last.project_hash != current.project_hash {
                Some(CacheMissReason::ProjectChanged)
            } else if last.core_hash != current.core_hash
                || (last.prefix_hash != current.prefix_hash
                    && last.cache_epoch == current.cache_epoch)
            {
                Some(CacheMissReason::PrefixChanged)
            } else if self.compaction_pending {
                Some(CacheMissReason::CompactionReset)
            } else if !current.cache_epoch.is_empty() && last.cache_epoch == current.cache_epoch {
                Some(CacheMissReason::ProviderCacheMiss)
            } else if current.cache_epoch.is_empty() {
                Some(CacheMissReason::TtlOrProviderMiss)
            } else {
                Some(CacheMissReason::Unknown)
            }
        } else if self.compaction_pending {
            Some(CacheMissReason::CompactionReset)
        } else if observation.prior_sessions > 0 && !current.cache_epoch.is_empty() {
            // The epoch existed in this project, so a cold provider cache is
            // an eviction observation rather than a brand-new session miss.
            Some(CacheMissReason::ProviderCacheMiss)
        } else if observation.first_session_call || current.cache_epoch.is_empty() {
            Some(CacheMissReason::FirstCall)
        } else {
            Some(CacheMissReason::ProviderCacheMiss)
        };
        self.last = Some(current.clone());
        // The marker describes the next observation only. Whether that call
        // hit or missed, a later call compares against the new fingerprint and
        // must not keep reporting the same compaction reset.
        self.compaction_pending = false;
        reason
    }
}

/// Provider block granularity used only as a tolerance when deciding whether
/// an uncached suffix is the expected append-only tail. It is not a claim
/// about any provider's cache block size.
pub const CACHE_BLOCK_TOKENS: u64 = 64;

/// Estimated no-cache cost minus billed cost for one call. `input` already
/// includes cache reads and writes. Negative values are valid when cache
/// writes cost more than the reads they save; the runtime reports them honestly
/// instead of clamping the per-call number to look good.
#[allow(clippy::too_many_arguments)]
pub fn estimated_cache_savings_usd(
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    input_price: f64,
    output_price: f64,
    cache_read_price: f64,
    cache_write_price: f64,
) -> f64 {
    let cache_read = cache_read.min(input);
    let cache_write = cache_write.min(input.saturating_sub(cache_read));
    let uncached = input.saturating_sub(cache_read).saturating_sub(cache_write);
    let no_cache = per_million(input, input_price) + per_million(output, output_price);
    let billed = per_million(uncached, input_price)
        + per_million(cache_read, cache_read_price)
        + per_million(cache_write, cache_write_price)
        + per_million(output, output_price);
    let savings = no_cache - billed;
    if savings.is_finite() { savings } else { 0.0 }
}

fn per_million(tokens: u64, price: f64) -> f64 {
    tokens as f64 * price / 1_000_000.0
}

/// Hash of the active conversation generation at one instant. Compaction
/// changes this even when the stable system/tool prefix is unchanged.
pub fn conversation_generation(prefix_hash: &str, messages: &[ChatMessage]) -> String {
    let mut material = String::with_capacity(prefix_hash.len() + messages.len() * 32);
    material.push_str(prefix_hash);
    material.push('\u{1f}');
    for message in messages {
        material.push_str(&message.role);
        material.push('\u{1f}');
        material.push_str(&message.content.len().to_string());
        material.push('\u{1f}');
        material.push_str(&message.content);
        material.push('\u{1f}');
        if let Some(calls) = &message.tool_calls {
            material.push_str(&serde_json::to_string(calls).unwrap_or_default());
        }
        material.push('\u{1f}');
        if let Some(call_id) = &message.tool_call_id {
            material.push_str(call_id);
        }
        material.push('\u{1e}');
    }
    sha256_hex(material.as_bytes())
}

/// Round a USD estimate for persisted telemetry without pretending to have
/// invoice precision.
pub fn round_usd(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 1_000_000.0).round() / 1_000_000.0
}

/// Build the bounded protocol record for one `context.cache` event payload.
pub fn cache_call_record(payload: &Value, created_at: &str) -> SessionCacheCall {
    let u64 = |key: &str| payload.get(key).and_then(Value::as_u64).unwrap_or(0);
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    SessionCacheCall {
        at: created_at.to_string(),
        agent_name: text("agent_name"),
        role: text("agent_role"),
        model: text("model"),
        input_tokens: u64("input_tokens"),
        output_tokens: u64("output_tokens"),
        cache_read_tokens: u64("cache_read_tokens"),
        cache_write_tokens: u64("cache_write_tokens"),
        cache_hit_ratio: payload
            .get("cache_hit_ratio")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        cache_breakpoints: payload
            .get("cache_breakpoints")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_ttl: text("cache_ttl"),
        first_token_ms: payload.get("first_token_ms").and_then(Value::as_u64),
        core_hash: text("core_hash"),
        project_hash: text("project_hash"),
        tools_hash: text("tools_hash"),
        tool_bundle: text("tool_bundle"),
        tool_bundle_hash: text("tool_bundle_hash"),
        volatile_hash: text("volatile_hash"),
        prompt_prefix_hash: text("prompt_prefix_hash"),
        canonical_version: payload
            .get("canonical_version")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        previous_message_prefix_hash: text("previous_message_prefix_hash")
            .filter(|hash| !hash.is_empty()),
        message_prefix_hash: text("message_prefix_hash"),
        append_only: payload.get("append_only").and_then(Value::as_bool),
        message_count: u64("message_count"),
        head_prefix_hash: text("head_prefix_hash"),
        tail_prefix_hash: text("tail_prefix_hash"),
        request_prefix_hash: text("request_prefix_hash"),
        tail_memory_mode: text("tail_memory_mode"),
        provider_tail_system: payload.get("provider_tail_system").and_then(Value::as_bool),
        tail_system_capability: text("tail_system_capability"),
        cache_break_reason: text("cache_break_reason"),
        message_sequence_issue_count: payload
            .get("message_sequence_issue_count")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| {
                payload
                    .get("message_sequence_issues")
                    .and_then(Value::as_array)
                    .map_or(0, |issues| issues.len() as u64)
            }),
        message_sequence_issues: payload
            .get("message_sequence_issues")
            .and_then(Value::as_array)
            .map(|issues| {
                issues
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        cache_epoch: text("cache_epoch"),
        cache_epoch_reused_from_sessions: u64("cache_epoch_reused_from_sessions"),
        cross_session_cache_read_tokens: u64("cross_session_cache_read_tokens"),
        cross_session_first_call: payload
            .get("cross_session_first_call")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        estimated_savings_usd: payload
            .get("estimated_savings_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        miss_reason: text("miss_reason"),
        warm: payload
            .get("warm")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cache_miss_tokens: payload
            .get("cache_miss_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| cache_miss_tokens(u64("input_tokens"), u64("cache_read_tokens"))),
        theoretical_max_hit_ratio: payload
            .get("theoretical_max_hit_ratio")
            .and_then(Value::as_f64)
            .map(clamp_ratio)
            .unwrap_or(0.0),
        message_prefix_count: u64("message_prefix_count"),
        previous_message_prefix_count: u64("previous_message_prefix_count"),
        cache_epoch_source: text("cache_epoch_source"),
        previous_input_tokens: u64("previous_input_tokens"),
    }
}

/// Clamp a ratio from persisted or provider telemetry. Non-finite values
/// collapse to zero; the caller never fabricates a percentage.
pub fn clamp_ratio(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Decode one bounded `context.cache_break` event for the protocol projection.
pub fn cache_break_record(
    payload: &Value,
    created_at: &str,
) -> vp_protocol::types::SessionCacheBreak {
    use vp_protocol::types::SessionCacheBreak;
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    let u64 = |key: &str| payload.get(key).and_then(Value::as_u64).unwrap_or(0);
    SessionCacheBreak {
        at: created_at.to_string(),
        reason: text("reason").unwrap_or_else(|| "unknown".to_string()),
        agent_name: text("agent_name"),
        role: text("agent_role").or_else(|| text("role")),
        model: text("model"),
        provider: text("provider"),
        first_differing_index: payload.get("first_differing_index").and_then(Value::as_u64),
        first_differing_role: text("first_differing_role"),
        first_differing_tool_call_id: text("first_differing_tool_call_id"),
        previous_message_count: u64("previous_message_count"),
        message_count: u64("message_count"),
        previous_message_prefix_hash: text("previous_message_prefix_hash")
            .filter(|hash| !hash.is_empty()),
        message_prefix_hash: text("message_prefix_hash"),
        warm: payload
            .get("warm")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// Aggregates a bounded window of cache and compaction events for the
/// `session.cache` projection. All values are derived from persisted telemetry;
/// missing or legacy payloads contribute zero rather than a fabricated fact.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheTelemetryAggregate {
    pub calls: u64,
    pub warm_calls: u64,
    pub miss_reason_counts: Vec<vp_protocol::types::CacheCountBucket>,
    pub ttl_counts: Vec<vp_protocol::types::CacheCountBucket>,
    pub breakpoint_counts: Vec<vp_protocol::types::CacheCountBucket>,
    pub savings_by_role: Vec<vp_protocol::types::CacheSavingsBucket>,
    pub first_token_p50_ms: Option<u64>,
    pub first_token_p95_ms: Option<u64>,
    pub compaction_resets: u64,
    pub compaction_invalidation_tokens: u64,
    pub compaction_invalidation_estimated_usd: f64,
    /// Epochs observed in the bounded cache window, sorted by epoch hash.
    pub cache_epoch_counts: Vec<vp_protocol::types::CacheCountBucket>,
    /// Provider-reported first-call reuse attributed to another session.
    pub cross_session_hit_tokens: u64,
    pub cross_session_first_calls: u64,
    /// Same-epoch low-hit calls attributed to provider eviction/TTL.
    pub provider_cache_misses: u64,
    /// Calls attributed to a local model/tools/project/prefix change.
    pub prefix_changes: u64,
    /// Always-computed lost cache-read estimate from reset events.
    pub compaction_lost_cache_usd: f64,
    // L5 aggregation. Token totals include warm calls because warm calls are
    // real provider input; `calls`/`warm_calls` remain separate so a dashboard
    // can show the ordinary-call count without hiding warm cost.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_miss_tokens: u64,
    pub hit_ratio: f64,
    pub hit_ratio_p50: Option<f64>,
    pub hit_ratio_p95: Option<f64>,
    pub theoretical_max_p50: Option<f64>,
    pub theoretical_max_p95: Option<f64>,
    pub latest_theoretical_max_hit_ratio: f64,
    pub latest_cache_epoch: Option<String>,
    pub latest_cache_epoch_source: Option<String>,
    pub append_only_calls: u64,
    pub append_only_breaks: u64,
    pub last_append_only: Option<bool>,
    pub cache_epoch_timeline: Vec<vp_protocol::types::CacheEpochBucket>,
    pub per_role: Vec<vp_protocol::types::CacheRoleBucket>,
    pub top_miss_reasons: Vec<vp_protocol::types::CacheCountBucket>,
}

/// Bounded cross-session observation of one cache epoch. This is provider-
/// reported reuse in other sessions, not a guarantee that a new session will
/// hit; the scan window is recorded so the caller can label it honestly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheEpochReuse {
    pub sessions: u64,
    pub hit_tokens: u64,
    pub calls: u64,
}

#[derive(Default)]
struct RoleAccumulator {
    calls: u64,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_miss_tokens: u64,
    theoretical_sum: f64,
    theoretical_calls: u64,
}

#[derive(Default)]
struct EpochAccumulator {
    source: Option<String>,
    calls: u64,
    first_at: String,
    last_at: String,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_miss_tokens: u64,
    append_only_breaks: u64,
}

/// Nearest-rank percentile for floating ratios. `None` for an empty sample;
/// values are clamped before they enter the sample.
fn nearest_rank_f64(sorted: &[f64], percentile: u64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (percentile as f64 / 100.0 * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted.get(index).copied().map(clamp_ratio)
}

/// Nearest-rank percentile over a small sorted sample. Returns `None` for an
/// empty sample; never invents a latency for missing telemetry.
fn nearest_rank(sorted: &[u64], percentile: u64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (percentile as f64 / 100.0 * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[index])
}

/// Aggregate cache calls and compaction resets. Buckets are sorted by key so
/// repeated calls produce byte-identical protocol output.
pub fn aggregate_cache_events(
    cache_events: &[vp_protocol::types::Event],
    compaction_events: &[vp_protocol::types::Event],
) -> CacheTelemetryAggregate {
    use std::collections::BTreeMap;

    let mut aggregate = CacheTelemetryAggregate::default();
    let mut misses: BTreeMap<String, u64> = BTreeMap::new();
    let mut ttls: BTreeMap<String, u64> = BTreeMap::new();
    let mut breakpoints: BTreeMap<String, u64> = BTreeMap::new();
    let mut savings: BTreeMap<String, (u64, f64)> = BTreeMap::new();
    let mut roles: BTreeMap<String, RoleAccumulator> = BTreeMap::new();
    let mut epochs: BTreeMap<String, EpochAccumulator> = BTreeMap::new();
    let mut first_tokens = Vec::new();
    let mut hit_ratios = Vec::new();
    let mut theoretical_ratios = Vec::new();
    let mut previous_ordinary_input: Option<u64> = None;
    for event in cache_events {
        let payload = &event.payload;
        let warm = payload
            .get("warm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if warm {
            aggregate.warm_calls = aggregate.warm_calls.saturating_add(1);
        } else {
            aggregate.calls = aggregate.calls.saturating_add(1);
        }
        if !warm {
            if let Some(reason) = payload.get("miss_reason").and_then(Value::as_str)
                && let Some(reason) = CacheMissReason::parse(reason)
            {
                if reason == CacheMissReason::ProviderCacheMiss {
                    aggregate.provider_cache_misses =
                        aggregate.provider_cache_misses.saturating_add(1);
                }
                if reason.is_prefix_change() {
                    aggregate.prefix_changes = aggregate.prefix_changes.saturating_add(1);
                }
            }
            if payload
                .get("cross_session_first_call")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                aggregate.cross_session_first_calls =
                    aggregate.cross_session_first_calls.saturating_add(1);
            }
            aggregate.cross_session_hit_tokens = aggregate.cross_session_hit_tokens.saturating_add(
                payload
                    .get("cross_session_cache_read_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        }
        if let Some(reason) = payload.get("miss_reason").and_then(Value::as_str) {
            *misses.entry(reason.to_string()).or_default() += 1;
        }
        if let Some(ttl) = payload.get("cache_ttl").and_then(Value::as_str) {
            *ttls.entry(ttl.to_string()).or_default() += 1;
        }
        if let Some(count) = payload.get("cache_breakpoints").and_then(Value::as_u64) {
            *breakpoints.entry(count.to_string()).or_default() += 1;
        }
        let role = payload
            .get("agent_role")
            .and_then(Value::as_str)
            .unwrap_or("(unassigned)")
            .to_string();
        let value = payload
            .get("estimated_savings_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let entry = savings.entry(role.clone()).or_insert((0, 0.0));
        entry.0 = entry.0.saturating_add(1);
        entry.1 += value;
        if let Some(latency) = payload.get("first_token_ms").and_then(Value::as_u64)
            && latency > 0
        {
            first_tokens.push(latency);
        }

        let input_tokens = payload
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read_tokens = payload
            .get("cache_read_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(input_tokens);
        let cache_write_tokens = payload
            .get("cache_write_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(input_tokens.saturating_sub(cache_read_tokens));
        let miss_tokens = payload
            .get("cache_miss_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| cache_miss_tokens(input_tokens, cache_read_tokens))
            .min(input_tokens);
        let hit_ratio = payload
            .get("cache_hit_ratio")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .map(clamp_ratio)
            .unwrap_or_else(|| cache_read_ratio(input_tokens, cache_read_tokens));
        aggregate.input_tokens = aggregate.input_tokens.saturating_add(input_tokens);
        aggregate.output_tokens = aggregate.output_tokens.saturating_add(
            payload
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        aggregate.cache_read_tokens = aggregate
            .cache_read_tokens
            .saturating_add(cache_read_tokens);
        aggregate.cache_write_tokens = aggregate
            .cache_write_tokens
            .saturating_add(cache_write_tokens);
        aggregate.cache_miss_tokens = aggregate.cache_miss_tokens.saturating_add(miss_tokens);

        let recorded_theoretical = payload
            .get("theoretical_max_hit_ratio")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite());
        let theoretical = if warm {
            recorded_theoretical.map(clamp_ratio).unwrap_or(0.0)
        } else if let Some(recorded) = recorded_theoretical {
            clamp_ratio(recorded)
        } else if let Some(previous) = previous_ordinary_input {
            theoretical_max_hit_ratio(previous, input_tokens)
        } else {
            0.0
        };
        if input_tokens > 0 {
            hit_ratios.push(hit_ratio);
            theoretical_ratios.push(theoretical);
        }
        if !warm {
            previous_ordinary_input = Some(input_tokens);
            if input_tokens > 0 {
                aggregate.latest_theoretical_max_hit_ratio = theoretical;
            }
        }
        if let Some(epoch) = payload
            .get("cache_epoch")
            .and_then(Value::as_str)
            .or_else(|| payload.get("prompt_prefix_hash").and_then(Value::as_str))
        {
            aggregate.latest_cache_epoch = Some(epoch.to_string());
            if let Some(source) = payload.get("cache_epoch_source").and_then(Value::as_str) {
                aggregate.latest_cache_epoch_source = Some(source.to_string());
            }
        }

        if let Some(append_only) = payload.get("append_only").and_then(Value::as_bool) {
            aggregate.last_append_only = Some(append_only);
            if append_only {
                aggregate.append_only_calls = aggregate.append_only_calls.saturating_add(1);
            } else {
                let previous_count = payload
                    .get("previous_message_prefix_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let previous_input = payload
                    .get("previous_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                // A first observation has no previous list; it is not a break.
                if previous_count > 0 || previous_input > 0 {
                    aggregate.append_only_breaks = aggregate.append_only_breaks.saturating_add(1);
                }
            }
        }

        let role_entry = roles.entry(role).or_default();
        role_entry.calls = role_entry.calls.saturating_add(1);
        role_entry.input_tokens = role_entry.input_tokens.saturating_add(input_tokens);
        role_entry.cache_read_tokens = role_entry
            .cache_read_tokens
            .saturating_add(cache_read_tokens);
        role_entry.cache_miss_tokens = role_entry.cache_miss_tokens.saturating_add(miss_tokens);
        role_entry.theoretical_sum += theoretical;
        role_entry.theoretical_calls = role_entry.theoretical_calls.saturating_add(1);

        if let Some(epoch) = payload
            .get("cache_epoch")
            .and_then(Value::as_str)
            .or_else(|| payload.get("prompt_prefix_hash").and_then(Value::as_str))
        {
            let epoch_entry = epochs.entry(epoch.to_string()).or_default();
            if epoch_entry.first_at.is_empty() {
                epoch_entry.first_at = event.created_at.clone();
            }
            epoch_entry.last_at = event.created_at.clone();
            epoch_entry.calls = epoch_entry.calls.saturating_add(1);
            epoch_entry.input_tokens = epoch_entry.input_tokens.saturating_add(input_tokens);
            epoch_entry.cache_read_tokens = epoch_entry
                .cache_read_tokens
                .saturating_add(cache_read_tokens);
            epoch_entry.cache_miss_tokens =
                epoch_entry.cache_miss_tokens.saturating_add(miss_tokens);
            if epoch_entry.source.is_none() {
                epoch_entry.source = payload
                    .get("cache_epoch_source")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            if payload.get("append_only").and_then(Value::as_bool) == Some(false) {
                let previous_count = payload
                    .get("previous_message_prefix_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let previous_input = payload
                    .get("previous_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if previous_count > 0 || previous_input > 0 {
                    epoch_entry.append_only_breaks =
                        epoch_entry.append_only_breaks.saturating_add(1);
                }
            }
        }
    }
    first_tokens.sort_unstable();
    aggregate.first_token_p50_ms = nearest_rank(&first_tokens, 50);
    aggregate.first_token_p95_ms = nearest_rank(&first_tokens, 95);
    hit_ratios.sort_by(|left, right| left.total_cmp(right));
    theoretical_ratios.sort_by(|left, right| left.total_cmp(right));
    aggregate.hit_ratio_p50 = nearest_rank_f64(&hit_ratios, 50);
    aggregate.hit_ratio_p95 = nearest_rank_f64(&hit_ratios, 95);
    aggregate.theoretical_max_p50 = nearest_rank_f64(&theoretical_ratios, 50);
    aggregate.theoretical_max_p95 = nearest_rank_f64(&theoretical_ratios, 95);
    aggregate.hit_ratio = cache_read_ratio(aggregate.input_tokens, aggregate.cache_read_tokens);
    let mut top_misses = misses
        .iter()
        .map(|(key, calls)| vp_protocol::types::CacheCountBucket {
            key: key.clone(),
            calls: *calls,
        })
        .collect::<Vec<_>>();
    top_misses.sort_by(|left, right| {
        right
            .calls
            .cmp(&left.calls)
            .then_with(|| left.key.cmp(&right.key))
    });
    top_misses.truncate(5);
    aggregate.top_miss_reasons = top_misses;
    aggregate.miss_reason_counts = misses
        .into_iter()
        .map(|(key, calls)| vp_protocol::types::CacheCountBucket { key, calls })
        .collect();
    aggregate.ttl_counts = ttls
        .into_iter()
        .map(|(key, calls)| vp_protocol::types::CacheCountBucket { key, calls })
        .collect();
    aggregate.breakpoint_counts = breakpoints
        .into_iter()
        .map(|(key, calls)| vp_protocol::types::CacheCountBucket { key, calls })
        .collect();
    aggregate.cache_epoch_counts = epochs
        .iter()
        .map(|(key, bucket)| vp_protocol::types::CacheCountBucket {
            key: key.clone(),
            calls: bucket.calls,
        })
        .collect();
    aggregate.savings_by_role = savings
        .into_iter()
        .map(
            |(role, (calls, estimated_savings_usd))| vp_protocol::types::CacheSavingsBucket {
                role,
                calls,
                estimated_savings_usd: round_usd(estimated_savings_usd),
            },
        )
        .collect();
    aggregate.per_role = roles
        .into_iter()
        .map(|(role_name, role)| {
            let theoretical_max_hit_ratio = if role.theoretical_calls == 0 {
                0.0
            } else {
                clamp_ratio(role.theoretical_sum / role.theoretical_calls as f64)
            };
            vp_protocol::types::CacheRoleBucket {
                role: role_name,
                calls: role.calls,
                input_tokens: role.input_tokens,
                cache_read_tokens: role.cache_read_tokens,
                cache_miss_tokens: role.cache_miss_tokens,
                hit_ratio: cache_read_ratio(role.input_tokens, role.cache_read_tokens),
                theoretical_max_hit_ratio,
                cost_usd: 0.0,
            }
        })
        .collect();
    let mut epoch_timeline = epochs
        .into_iter()
        .map(|(epoch, bucket)| vp_protocol::types::CacheEpochBucket {
            epoch,
            source: bucket.source,
            calls: bucket.calls,
            first_at: bucket.first_at,
            last_at: bucket.last_at,
            input_tokens: bucket.input_tokens,
            cache_read_tokens: bucket.cache_read_tokens,
            cache_miss_tokens: bucket.cache_miss_tokens,
            hit_ratio: cache_read_ratio(bucket.input_tokens, bucket.cache_read_tokens),
            append_only_breaks: bucket.append_only_breaks,
        })
        .collect::<Vec<_>>();
    epoch_timeline.sort_by(|left, right| {
        left.last_at
            .cmp(&right.last_at)
            .then_with(|| left.epoch.cmp(&right.epoch))
    });
    if epoch_timeline.len() > 20 {
        epoch_timeline = epoch_timeline.split_off(epoch_timeline.len() - 20);
    }
    aggregate.cache_epoch_timeline = epoch_timeline;
    for event in compaction_events {
        let reason = event
            .payload
            .get("cache_reset_reason")
            .or_else(|| event.payload.get("reset_reason"))
            .and_then(Value::as_str);
        if reason == Some("compaction") {
            aggregate.compaction_resets = aggregate.compaction_resets.saturating_add(1);
        }
        let invalidated = event
            .payload
            .get("cache_invalidation_tokens")
            .or_else(|| event.payload.get("invalidated_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        aggregate.compaction_invalidation_tokens = aggregate
            .compaction_invalidation_tokens
            .saturating_add(invalidated);
        let lost = event
            .payload
            .get("cache_invalidation_estimated_usd")
            .or_else(|| event.payload.get("estimated_lost_cache_read_usd"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        aggregate.compaction_invalidation_estimated_usd += lost;
        aggregate.compaction_lost_cache_usd += lost;
    }
    aggregate.compaction_invalidation_estimated_usd =
        round_usd(aggregate.compaction_invalidation_estimated_usd);
    aggregate.compaction_lost_cache_usd = round_usd(aggregate.compaction_lost_cache_usd);
    aggregate
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "v3_tests.rs"]
mod v3_tests;
