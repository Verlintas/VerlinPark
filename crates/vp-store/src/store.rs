use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;
use vp_protocol::custos::ProjectCustosPolicy;
use vp_protocol::now_rfc3339;
use vp_protocol::progress::{MAX_PROGRESS_ROUNDS, ProgressRound};
use vp_protocol::types::{
    AcpAgent, AcpAgentConfig, AcpTransport, AgentAssignment, AgentCoordinationEvent, AgentIdentity,
    AgentIdentityError, AgentIdentityEvent, AgentIdentityPolicy, AgentInboxMessage, AgentMessage,
    AgentRecord, AgentWorkspace, AgentWorkspaceEvent, Approval, ApprovalAuditEvent, ApprovalGrant,
    ApprovalTemplate, Artifact, ArtifactPolicy, ArtifactProvenance, ArtifactVersion,
    AttentionPolicy, AutoBudgetCaps, AutoBudgetPolicy, BudgetMode, BudgetValidationError,
    CacheEpochBundleBucket, CacheEpochReuseSession, CachePolicy, CheckpointRetentionPolicy,
    ContextCheckpoint, ContextCheckpointPolicy, ContinuationOutcome, ContractPolicy,
    CriticalPathPolicy, EffectEvidence, EffectPolicy, EffectReceipt, EffectState, EffectTarget,
    Event, GatePolicy, GateRecord, GuiActionInfo, GuiPolicy, InstructionBlob, IntakeTask,
    IntegrationPolicy, MailboxPolicy, McpServer, McpServerConfig, McpTask, McpToolPin,
    McpTransport, MemoryConflict, MemoryEmbeddingJobStatus, MemoryEmbeddingPolicy,
    MemoryEmbeddingUsage, MemoryEmbeddingsStatusResult, MemoryEvidence, MemoryHealthResult,
    MemoryItem, MemoryPolicy, MemoryStatCount, MergeQueueEntry, MergeQueueSource, MetricCount,
    ModelPreset, OrchestrationDecision, OrchestrationNote, OrchestrationPolicy,
    OrchestrationRecovery, PlanTaskProgress, PreemptionPolicy, PreemptionSessionSummary,
    ProcessPolicy, Program, ProgramEvent, ProgramMilestone, ProgramMilestoneStatus, ProgramPolicy,
    ProgramStatus, ProgramUsage, Project, ProjectAutoBudgetEvent, ProjectBudget, ProjectRunPolicy,
    ProjectTeamTemplate, ProjectUsageSession, PromptPrefixAggregate, PromptPrefixObservation,
    PromptPrefixRecord, PromptSectionRef, Question, RunCheckpoint, RunStep, RunToolCall,
    ScheduledTask, SearchHit, Session, SessionAutoBudgetRecord, SessionBundle, SessionContinuation,
    SessionInstructionState, SessionRun, SessionRunPolicy, SessionWorkerWorkspace, ShellPolicy,
    Skill, Source, SourceChunk, SourceCollection, SourceEmbeddingIntegrity,
    SourceEmbeddingJobStatus, SourceEmbeddingPolicy, SourceEmbeddingStatusResult,
    SourceEmbeddingUsage, SourceRetrievalPolicy, SourceSearchHit, SourceStats, SteeringMessage,
    StoredMessage, SupervisedProcess, TaskSchedulerPolicy, TaskStall, TeamPlan, TeamTemplateEvent,
    TeamTemplateRecord, TodoItem, ToolOutputAuditResult, ToolOutputPolicy, ToolOutputToolStat,
    UsageEntry, WorktreeRetentionPolicy, WriteLease, cache_hit_ratio,
};

use vp_protocol::types::{
    AGENT_ASSIGNMENT_STATUSES, AGENT_HIRE_REQUEST_STATUSES, AGENT_IDENTITY_EVENT_KINDS,
    AGENT_IDENTITY_MAX_COMPONENT_CHARS, AGENT_IDENTITY_MAX_DEPARTMENT_CHARS,
    AGENT_IDENTITY_MAX_ID_CHARS, AGENT_IDENTITY_MAX_MODEL_CHARS, AGENT_IDENTITY_MAX_POLICY_BYTES,
    AGENT_IDENTITY_MAX_TITLE_CHARS, AGENT_IDENTITY_PROFILE_VALUES, AGENT_IDENTITY_STATUSES,
    AGENT_INBOX_KINDS, AGENT_INBOX_STATUSES, AGENT_RETIREMENT_PROPOSAL_STATUSES,
    AGENT_WORKSPACE_EVENT_KINDS, AGENT_WORKSPACE_STATUSES, CreateAgentIdentityParams,
    RetireAgentIdentityParams, UpdateAgentIdentityParams, agent_identity_codes,
    agent_identity_role,
};

use vp_protocol::otel::OtelPolicy;
use vp_protocol::remote::{
    ExecutionHost, RemoteBootstrapRecord, RemoteIntegrationPolicy, RemoteTestEvidence,
    RemoteTestPolicy,
};
use vp_protocol::scaling::{ScalingDecision, ScalingPolicy};
use vp_protocol::test_cache::{TestCacheEntry, TestCachePolicy, TestCacheStats};

use crate::paths;

include!("store/split_part1.rs");
include!("store/split_part2.rs");
include!("store/split_part3.rs");
mod acp;
mod agent_events;
mod agents;
mod approvals;
mod artifacts;
pub mod auto_budget;
mod backup;
mod cache;
mod claims;
mod context;
mod contracts;
mod effects;
mod events;
mod identity;
mod intake;
mod mailbox;
mod mcp;
mod memory;
mod merge;
mod orchestration;
mod plans;
mod processes;
mod programs;
mod projects;
mod remote;
mod remote_imports;
mod runs;
mod runtime;
mod scheduler;
mod schema;
mod schema_claims;
mod schema_custos_action;
mod schema_custos_containment;
mod schema_custos_policy;
mod schema_guard;
mod schema_run_policy;
mod schema_runtime;
mod sessions;
mod sources;
mod test_cache;
mod tool_outputs;
mod usage;
mod worktrees;

mod continuation_lease;
mod coordination;
mod custos_containment;
mod custos_project_action;
mod custos_receipt_mirror;
pub mod employment;
mod gate;
pub mod identity_memory;
mod lease;
pub mod team_template;
pub mod workspaces;

pub use auto_budget::SessionBudgetUpdate;
pub use continuation_lease::{
    ContinuationAckLostReason, ContinuationClaimToken, SessionContinuationAckError,
    SessionContinuationClaim, SessionContinuationClaimStatus,
};
pub use coordination::{AGENT_COORDINATION_EVENT_LIMIT, AssignmentMutation};
pub use custos_project_action::{
    CustosDaemonActionRequest, CustosProjectActionOutcome, CustosProjectActionRequest,
};
pub use gate::{GateTransition, gates_from_events};
pub use identity_memory::{MemorySupersede, MemorySweep};
pub use lease::{
    CustosActionReclaimOutcome, CustosActionReclaimRequest, CustosActionStoreError,
    CustosScopedActionRequest, CustosSessionActionOutcome, CustosSessionActionRequest,
    CustosTaskClaimReleaseOutcome, CustosTaskClaimReleaseRequest, DaemonIdentity, LeaseLostReason,
    MAX_RUNTIME_LEASE_TTL_SECS, RuntimeLeaseAcquisition, RuntimeLeaseAuditEntry, RuntimeLeaseError,
    RuntimeLeaseState, RuntimeLeaseToken,
};

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;

#[cfg(test)]
mod schema_hardening_tests;

#[cfg(test)]
mod critical_mapper_tests {
    use super::decode_row_json;

    #[test]
    fn malformed_stored_json_is_rejected_with_field_context() {
        let error = decode_row_json::<Vec<String>>(8, "{broken", "agent message payload")
            .expect_err("malformed projection JSON must not become a default");
        assert!(
            error
                .to_string()
                .contains("malformed stored agent message payload JSON")
        );
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn project_manifest_enforces_line_and_total_size_caps() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("projects.jsonl");
        let long_line = format!("{{\"padding\":\"{}\"}}", "x".repeat(200));
        std::fs::write(&path, format!("{long_line}\n")).unwrap();
        let error = read_project_manifest_bounded(dir.path(), 32, 1024).unwrap_err();
        assert!(
            format!("{error:#}").contains("line limit"),
            "unexpected error: {error:#}"
        );
        let error = read_project_manifest_bounded(dir.path(), 1024, 32).unwrap_err();
        assert!(
            format!("{error:#}").contains("size") || format!("{error:#}").contains("limit"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn search_snippet_maps_unicode_case_folding_offsets() {
        let text = format!("{} important needle tail", "İ".repeat(20));
        let snippet = search_snippet(&text, "needle");
        assert!(snippet.contains("needle"), "snippet: {snippet}");
        let snippet = search_snippet(&text, "important");
        assert!(snippet.contains("important"), "snippet: {snippet}");
    }

    #[test]
    fn search_merges_fts_and_substring_hits() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("search merge"))
            .unwrap();
        let session = store.create_session(&project.id, "search merge").unwrap();
        store
            .append_message(
                &session.id,
                "user",
                "alpha token starts here",
                &serde_json::json!([]),
                None,
            )
            .unwrap();
        store
            .append_message(
                &session.id,
                "user",
                "xalpha appears only mid-token",
                &serde_json::json!([]),
                None,
            )
            .unwrap();
        let hits = store.search("alpha", Some(&project.id), 10).unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(hits.iter().any(|hit| hit.snippet.contains("token starts")));
        assert!(hits.iter().any(|hit| hit.snippet.contains("mid-token")));

        let unicode_text = format!("{} important unicode needle", "İ".repeat(12));
        store
            .append_message(
                &session.id,
                "assistant",
                &unicode_text,
                &serde_json::json!([]),
                None,
            )
            .unwrap();
        let hits = store.search("important", Some(&project.id), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].snippet.contains("important"),
            "{:?}",
            hits[0].snippet
        );
    }

    #[test]
    fn per_project_manifest_recording_preserves_other_projects_and_snapshots_consistently() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let other_repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("one"))
            .unwrap();
        let other = store
            .add_project(other_repo.path().to_str().unwrap(), Some("two"))
            .unwrap();
        store
            .set_preemption_policy(
                &project.id,
                &vp_protocol::types::PreemptionPolicy {
                    provider_grace_ms: 123,
                    ..Default::default()
                },
            )
            .unwrap();
        store.record_project_manifest().unwrap();
        let snapshots = read_project_manifest(data.path()).unwrap();
        assert_eq!(snapshots.len(), 2);

        store
            .set_preemption_policy(
                &other.id,
                &vp_protocol::types::PreemptionPolicy {
                    provider_grace_ms: 456,
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .record_project_manifest_for_project(&other.id)
            .unwrap();
        let snapshots = read_project_manifest(data.path()).unwrap();
        assert_eq!(snapshots.len(), 2);
        let one = snapshots
            .iter()
            .find(|snapshot| snapshot.project.id == project.id)
            .unwrap();
        let two = snapshots
            .iter()
            .find(|snapshot| snapshot.project.id == other.id)
            .unwrap();
        assert_eq!(one.preemption_policy.provider_grace_ms, 123);
        assert_eq!(two.preemption_policy.provider_grace_ms, 456);
    }
}
