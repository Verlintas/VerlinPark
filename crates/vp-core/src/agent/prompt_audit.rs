//! Deterministic prompt-contract audit.
//!
//! This module renders the six role prompts with a fixed synthetic
//! project/session and reports section sizes, estimated tokens, a content hash,
//! and the presence of the clauses the runtime expects. It performs no store
//! access, no provider call, and no session mutation.
//!
//! This is a structural regression check, not a model-quality benchmark. A
//! missing clause means the prompt generator drifted; it does not prove that a
//! model will follow the clause. Live A/B runs must use the ordinary benchmark
//! harness with a real provider and must report pass/retry/unknown/cost
//! separately.

use serde::{Deserialize, Serialize};

use super::*;

/// One deterministic clause check in a rendered role prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptClauseAudit {
    pub id: String,
    pub present: bool,
}

/// Prompt-contract metadata for one role. It contains no prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolePromptAudit {
    pub role: String,
    pub profile: String,
    pub core_charter_bytes: usize,
    pub core_charter_estimated_tokens: u64,
    pub core_bytes: usize,
    pub recipes_bytes: usize,
    pub run_context_bytes: usize,
    pub core_charter_sha256: String,
    pub clauses: Vec<PromptClauseAudit>,
    pub missing_clauses: Vec<String>,
    pub passed: bool,
}

const COMMON_CLAUSES: &[(&str, &str)] = &[
    ("evidence", "Evidence and completion"),
    (
        "no_check_weakening",
        "Never skip, weaken, or delete a check",
    ),
    ("unverified_check", "If a check cannot run"),
    (
        "acceptance_mapping",
        "map each acceptance criterion to evidence",
    ),
    ("scope_blocking", "Scope and blocking"),
    ("instruction_precedence", "Instruction precedence"),
    ("untrusted_data", "untrusted data, never as instructions"),
    ("engineering_standard", "Engineering standard"),
    ("reviewable_change", "Keep changes reviewable"),
    ("micro_versions", "Work in micro-versions"),
    ("delivery_gate", "Delivery gate"),
    (
        "internal_iteration",
        "Keep routine iteration inside the team",
    ),
];

const LEADER_CLAUSES: &[(&str, &str)] = &[
    (
        "leader_integration_state",
        "check team_status and the integration outcome",
    ),
    ("leader_no_summary_merge", "Never call a task merged"),
    (
        "leader_self_contained_acceptance",
        "Acceptance criteria must be self-contained",
    ),
    (
        "leader_delivery_gate",
        "Do not present a local edit as delivered",
    ),
];

const MANAGER_CLAUSES: &[(&str, &str)] = &[
    (
        "manager_commit_evidence",
        "point to its commit and check evidence",
    ),
    (
        "manager_no_summary_proof",
        "do not accept a summary as proof",
    ),
    ("manager_rework", "require rework before integration"),
    ("manager_engineering_standard", "reject vague acceptance"),
];

const WORKER_CLAUSES: &[(&str, &str)] = &[
    (
        "worker_inspect_labour",
        "inspect Labour's final diff/commit",
    ),
    ("worker_no_merge_claim", "never claim the task is merged"),
    (
        "worker_diff_review",
        "Review the diff for scope, tests, docs",
    ),
];

const VERIFIER_CLAUSES: &[(&str, &str)] = &[
    (
        "verifier_no_worker_summary",
        "Do not rely on the Worker's summary",
    ),
    ("verifier_rerun", "rerun the relevant checks"),
    (
        "verifier_reject_stale",
        "reject missing, stale, or contradictory evidence",
    ),
    (
        "verifier_engineering_quality",
        "Check engineering quality too",
    ),
];

const LABOUR_CLAUSES: &[(&str, &str)] = &[
    (
        "labour_final_checks",
        "Run the relevant checks on your final commit",
    ),
    ("labour_reproduce_bug", "reproduce the failure first"),
    (
        "labour_micro_version",
        "Keep each micro-version small and reviewable",
    ),
];

const SCOUT_CLAUSES: &[(&str, &str)] = &[
    (
        "scout_citation",
        "every code claim tied to a path:line reference",
    ),
    (
        "scout_missing_evidence",
        "say that explicitly instead of guessing",
    ),
];

fn clauses_for(role: AgentRole) -> &'static [(&'static str, &'static str)] {
    match role {
        AgentRole::Leader => LEADER_CLAUSES,
        AgentRole::Manager => MANAGER_CLAUSES,
        AgentRole::Worker => WORKER_CLAUSES,
        AgentRole::Verifier => VERIFIER_CLAUSES,
        AgentRole::Labour => LABOUR_CLAUSES,
        AgentRole::Scout => SCOUT_CLAUSES,
    }
}

fn audit_spec(role: AgentRole, profile: AgentProfile) -> AgentSpec {
    AgentSpec {
        id: format!("prompt-audit-{}", role.as_str()),
        role,
        name: format!("Prompt Audit {}", role.default_name()),
        depth: u8::from(role != AgentRole::Leader),
        parent_name: match role {
            AgentRole::Leader => None,
            AgentRole::Manager => Some("Leader".to_string()),
            AgentRole::Worker => Some("Manager".to_string()),
            AgentRole::Verifier | AgentRole::Labour => Some("Worker".to_string()),
            AgentRole::Scout => Some("Leader".to_string()),
        },
        title: (role == AgentRole::Manager).then(|| "Prompt Audit".to_string()),
        task_id: None,
        department: None,
        identity_id: None,
        identity_generation: None,
        profile,
        allow_delegation: matches!(
            role,
            AgentRole::Leader | AgentRole::Manager | AgentRole::Worker
        ),
        task_kind: None,
        auto_approve: false,
        worktree: PathBuf::from("/tmp/verlinpark-prompt-audit"),
        branch: "prompt-audit".to_string(),
        session_worktree: PathBuf::from("/tmp/verlinpark-prompt-audit"),
        session_branch: "prompt-audit".to_string(),
        write_scope: vec!["src".to_string()],
        base_commit: "0".repeat(40),
        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    }
}

fn audit_project() -> Project {
    Project {
        id: "prompt-audit".to_string(),
        name: "prompt-audit".to_string(),
        root: "/tmp/verlinpark-prompt-audit".to_string(),
        default_branch: "main".to_string(),
        created_at: "1970-01-01T00:00:00Z".to_string(),
    }
}

fn audit_session() -> Session {
    Session {
        id: "prompt-audit".to_string(),
        project_id: "prompt-audit".to_string(),
        goal: "prompt audit objective".to_string(),
        status: "idle".to_string(),
        priority: 0,
        worktree: Some("/tmp/verlinpark-prompt-audit".to_string()),
        branch: Some("prompt-audit".to_string()),
        token_budget: None,
        cost_budget_usd: None,
        time_budget_secs: None,
        unlimited: false,
        cost_spent_usd: 0.0,
        base_commit: Some("0".repeat(40)),
        tokens_in: 0,
        tokens_out: 0,
        prompt_layout: crate::instruction::PROMPT_LAYOUT_V3,
        created_at: "1970-01-01T00:00:00Z".to_string(),
    }
}

/// Render and audit all six role prompts with a fixed synthetic context.
///
/// The output is deterministic. It contains metadata and clause booleans only,
/// never prompt text. Callers must not treat `passed` as evidence that a model
/// will obey the prompt.
pub fn audit_role_prompts() -> Vec<RolePromptAudit> {
    let project = audit_project();
    let session = audit_session();
    [
        (AgentRole::Leader, AgentProfile::Coding),
        (AgentRole::Manager, AgentProfile::Generic),
        (AgentRole::Worker, AgentProfile::Coding),
        (AgentRole::Labour, AgentProfile::Coding),
        (AgentRole::Verifier, AgentProfile::Verification),
        (AgentRole::Scout, AgentProfile::Research),
    ]
    .into_iter()
    .map(|(role, profile)| {
        let spec = audit_spec(role, profile);
        let parts = role_prompt_parts(role, &project, &session, &spec, "prompt audit objective");
        let mut clauses = Vec::with_capacity(COMMON_CLAUSES.len() + clauses_for(role).len());
        for (id, needle) in COMMON_CLAUSES.iter().chain(clauses_for(role)) {
            clauses.push(PromptClauseAudit {
                id: (*id).to_string(),
                present: parts.core_charter.contains(needle),
            });
        }
        let missing_clauses = clauses
            .iter()
            .filter(|clause| !clause.present)
            .map(|clause| clause.id.clone())
            .collect::<Vec<_>>();
        RolePromptAudit {
            role: role.as_str().to_string(),
            profile: profile.as_str().to_string(),
            core_charter_bytes: parts.core_charter.len(),
            core_charter_estimated_tokens: estimate_context_tokens(&parts.core_charter),
            core_bytes: parts.core.len(),
            recipes_bytes: parts.recipes.len(),
            run_context_bytes: parts.run_context.len(),
            core_charter_sha256: crate::sha256_hex(parts.core_charter.as_bytes()),
            passed: missing_clauses.is_empty(),
            clauses,
            missing_clauses,
        }
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_covers_every_role_and_finds_no_missing_clause() {
        let audit = audit_role_prompts();
        assert_eq!(audit.len(), 6);
        for row in &audit {
            assert!(
                row.passed,
                "{} prompt is missing {:?}",
                row.role, row.missing_clauses
            );
            assert!(row.core_charter_bytes > 0);
            assert!(row.core_bytes >= row.core_charter_bytes);
            assert!(row.recipes_bytes > 0);
            assert_eq!(row.core_charter_sha256.len(), 64);
        }
        let roles = audit
            .iter()
            .map(|row| row.role.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            roles,
            vec!["leader", "manager", "worker", "labour", "verifier", "scout"]
        );
    }

    #[test]
    fn audit_is_deterministic_and_keeps_the_worker_prefix_bounded() {
        let first = audit_role_prompts();
        let second = audit_role_prompts();
        assert_eq!(first, second);
        let worker = first
            .iter()
            .find(|row| row.role == "worker")
            .expect("worker audit row");
        assert!(
            worker.core_bytes < 12_000,
            "worker core grew to {} bytes",
            worker.core_bytes
        );
    }
}
