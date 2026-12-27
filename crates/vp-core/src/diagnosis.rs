//! Failure attribution and the bounded error-cascade ledger (ADR-0198).
//!
//! Everything in this module is derived from existing session events. The
//! builder reads an allowlist of structural fields (ids, statuses, commits,
//! artifact hashes, changed paths, contract/effect identifiers, event
//! sequence numbers) and deliberately ignores prompts, message bodies, tool
//! arguments, tool output, file contents, command text, and provider keys.
//!
//! The report is advisory. It never retries, cancels, merges, reassigns,
//! approves, blocks, or changes a budget or capacity. A diagnosis may record
//! one bounded `failure.attribution` audit event when the caller explicitly
//! asks for it; the default read path only reads events.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vp_protocol::diagnosis::{
    AttributionAgent, AttributionFinding, CascadeStep, DIAGNOSIS_SCHEMA_VERSION,
    DiagnosisAssignment, DiagnosisEvidence, DiagnosisTarget, FAILURE_ATTRIBUTION_EVENT,
    FailureAttributionRecord, ProvenanceEdge, ProvenanceGraph, ProvenanceNode, ProvenanceSummary,
    RecordedAttribution, SessionAttributionsParams, SessionAttributionsResult,
    SessionDiagnosisParams, SessionDiagnosisRecordParams, SessionDiagnosisResult, edge_kinds,
    node_kinds, reason_codes,
};
use vp_protocol::types::Event;

/// Default bounded event window for one diagnosis.
pub const DEFAULT_EVENT_WINDOW: u32 = 20_000;
/// Minimum accepted event window.
pub const MIN_EVENT_WINDOW: u32 = 500;
/// Maximum accepted event window.
pub const MAX_EVENT_WINDOW: u32 = 50_000;
/// Maximum graph nodes retained after truncation.
pub const MAX_GRAPH_NODES: usize = 2_000;
/// Maximum graph edges retained after truncation.
pub const MAX_GRAPH_EDGES: usize = 4_000;
/// Maximum dependency depth shown from the target backwards.
pub const MAX_GRAPH_DEPTH: u32 = 64;
/// Maximum findings returned in one report.
pub const MAX_FINDINGS: usize = 16;
/// Maximum cascade steps returned in one report.
pub const MAX_CASCADE_STEPS: usize = 24;
/// Maximum evidence pointers on one node or finding.
pub const MAX_EVIDENCE: usize = 12;
/// Maximum responsible agents returned in one report.
pub const MAX_RESPONSIBLE_AGENTS: usize = 16;
/// Maximum ledger rows parsed from a bounded event window.
pub const MAX_LEDGER_ROWS: usize = 200;

/// Stable Q3-style diagnosis error codes.
pub mod codes {
    pub const DIAGNOSIS_SESSION_NOT_FOUND: &str = "DIAGNOSIS_SESSION_NOT_FOUND";
    pub const DIAGNOSIS_INVALID_WINDOW: &str = "DIAGNOSIS_INVALID_WINDOW";
    pub const DIAGNOSIS_RECORD_INVALID: &str = "DIAGNOSIS_RECORD_INVALID";
}

/// A typed, bounded diagnosis error. Message text never contains prompts,
/// tool output, command text, or secrets.
#[derive(Debug, Clone)]
pub struct DiagnosisError {
    pub code: &'static str,
    pub message: String,
}

impl DiagnosisError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn data(&self) -> Value {
        let (hint, retryable) = error_hint(self.code);
        json!({
            "code": self.code,
            "message": self.message,
            "retryable": retryable,
            "hint": hint,
            "advisory": true,
        })
    }
}

impl std::fmt::Display for DiagnosisError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "error[{}]: {}", self.code, self.message)
    }
}

impl std::error::Error for DiagnosisError {}

fn error_hint(code: &str) -> (&'static str, bool) {
    match code {
        codes::DIAGNOSIS_SESSION_NOT_FOUND => (
            "Refresh the session id; the diagnosis reads an existing session event log only.",
            false,
        ),
        codes::DIAGNOSIS_INVALID_WINDOW => (
            "Use an event window between 500 and 50,000 events and retry.",
            true,
        ),
        codes::DIAGNOSIS_RECORD_INVALID => (
            "Use `session.diagnosis` without `record` for a read-only report, then record a bounded snapshot explicitly.",
            false,
        ),
        _ => (
            "Run `vp diagnose <session>` again after the session log is available.",
            true,
        ),
    }
}

include!("diagnosis/scan.rs");
pub fn build_provenance_graph(session_id: &str, events: &[Event]) -> ProvenanceGraph {
    let scan = scan_events(events);
    build_graph(session_id, &scan)
}

/// Read-only deterministic diagnosis. The caller supplies the bounded event
/// window; this function does not touch SQLite, Git, providers, approvals, or
/// the merge queue.
pub fn diagnose(input: &DiagnosisInput) -> SessionDiagnosisResult {
    let mut scan = scan_events(&input.events);
    if !input.session_active {
        for task in scan.tasks.values_mut() {
            if task.status == "running" {
                task.status = "interrupted".to_string();
            }
        }
    }
    let mut graph = build_graph(&input.session_id, &scan);
    let mut warnings = Vec::new();
    let mut truncated = false;
    if input.total_events > input.events.len() as u64 {
        truncated = true;
        warnings.push(format!(
            "event window contains {} of {} events; older evidence is not attributed",
            input.events.len(),
            input.total_events
        ));
    }

    let target_symptom = select_target(&scan, input.target_task_id.as_deref());
    let target = target_symptom
        .as_ref()
        .map(|symptom| DiagnosisTarget {
            kind: symptom.kind.clone(),
            id: symptom.id.clone(),
            task_id: symptom.task_id.clone(),
            status: symptom.status.clone(),
            at_seq: symptom.seq,
        })
        .or_else(|| {
            input.target_task_id.as_deref().and_then(|task_id| {
                scan.tasks.get(task_id).map(|task| DiagnosisTarget {
                    kind: "task".to_string(),
                    id: task.id.clone(),
                    task_id: Some(task.id.clone()),
                    status: task.status.clone(),
                    at_seq: task.status_seq,
                })
            })
        });

    if input.target_task_id.is_some() && target.is_none() {
        warnings.push("target task was not found in the bounded event window".to_string());
    }

    let (mut findings, earliest, mut cascade, responsible_agents) = match (&target, target_symptom)
    {
        (Some(target), Some(symptom)) => attribute(&scan, target, &symptom),
        _ => (Vec::new(), None, Vec::new(), Vec::new()),
    };

    if findings.len() > MAX_FINDINGS {
        findings.truncate(MAX_FINDINGS);
        truncated = true;
        warnings.push("finding list was truncated at the report cap".to_string());
    }
    if cascade.len() > MAX_CASCADE_STEPS {
        cascade.truncate(MAX_CASCADE_STEPS);
        truncated = true;
        warnings.push("cascade path was truncated at the report cap".to_string());
    }

    let mut depth_limited = false;
    if let Some(target) = &target
        && let Some(task_id) = target.task_id.as_deref()
    {
        depth_limited = prune_graph_depth(&mut graph, task_id, MAX_GRAPH_DEPTH);
        if depth_limited {
            truncated = true;
            warnings.push(format!(
                "provenance graph was limited to {MAX_GRAPH_DEPTH} dependency levels from the target task"
            ));
        }
    }
    if graph.truncated {
        truncated = true;
        warnings.push("provenance graph hit a node or edge cap".to_string());
    }

    let graph_summary = summarize_graph(
        &input.session_id,
        &mut graph,
        input,
        truncated,
        depth_limited,
    );

    let status = match (&target, &earliest) {
        (None, _) => "no_failure",
        (Some(_), Some(finding))
            if finding.severity == "missing_evidence"
                || finding.reason_code == reason_codes::MISSING_EVIDENCE =>
        {
            "missing_evidence"
        }
        (Some(_), Some(_)) => "attributed",
        (Some(_), None) => "missing_evidence",
    }
    .to_string();

    let other_failures = other_failure_count(&scan, target.as_ref());
    SessionDiagnosisResult {
        schema_version: DIAGNOSIS_SCHEMA_VERSION,
        session_id: input.session_id.clone(),
        generated_at: vp_protocol::now_rfc3339(),
        status,
        target,
        earliest,
        findings,
        responsible_agents,
        cascade,
        graph: input.include_graph.then_some(graph),
        graph_summary,
        other_failures,
        assignments: input.assignments.clone(),
        advisory: true,
        truncated,
        warnings,
        recorded_event_seq: None,
    }
}

/// Parse the bounded ledger rows carried by `failure.attribution` events.
/// Malformed rows are skipped rather than turned into synthetic evidence.
pub fn attributions_from_events(events: &[Event]) -> Vec<RecordedAttribution> {
    let mut rows = Vec::new();
    for event in events {
        if event.kind != FAILURE_ATTRIBUTION_EVENT {
            continue;
        }
        let Some(value) = event.payload.get("attribution") else {
            continue;
        };
        let Ok(attribution) = serde_json::from_value::<FailureAttributionRecord>(value.clone())
        else {
            continue;
        };
        if attribution.session_id != event.session_id {
            continue;
        }
        rows.push(RecordedAttribution {
            event_seq: event.seq,
            recorded_at: event.created_at.clone(),
            attribution,
        });
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.event_seq));
    rows
}

/// Convert a report into the bounded record persisted by `failure.attribution`.
/// The record never carries graph node/edge bodies, prompt text, tool output,
/// or file content.
pub fn attribution_record(
    report: &SessionDiagnosisResult,
    created_at: &str,
) -> FailureAttributionRecord {
    let earliest = report.earliest.as_ref();
    let mut findings = report.findings.iter().take(8).cloned().collect::<Vec<_>>();
    for finding in &mut findings {
        finding.evidence.truncate(6);
        finding.agents.truncate(4);
        finding.flags.truncate(8);
    }
    let mut responsible_agents = report
        .responsible_agents
        .iter()
        .take(8)
        .cloned()
        .collect::<Vec<_>>();
    responsible_agents.truncate(8);
    let mut cascade = report.cascade.iter().take(16).cloned().collect::<Vec<_>>();
    cascade.truncate(16);
    let reason_code = earliest
        .map(|finding| finding.reason_code.clone())
        .unwrap_or_else(|| {
            report
                .target
                .as_ref()
                .map(|target| target.status.clone())
                .unwrap_or_else(|| reason_codes::NO_FAILURE.to_string())
        });
    let attribution_id = {
        let mut hasher = Sha256::new();
        for part in [
            report.session_id.as_str(),
            report
                .target
                .as_ref()
                .map(|target| target.kind.as_str())
                .unwrap_or(""),
            report
                .target
                .as_ref()
                .map(|target| target.id.as_str())
                .unwrap_or(""),
            reason_code.as_str(),
            earliest
                .map(|finding| finding.node_id.as_str())
                .unwrap_or(""),
            report.graph_summary.digest.as_str(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        format!("fattr_{}", hex(&hasher.finalize()))
    };
    FailureAttributionRecord {
        schema_version: DIAGNOSIS_SCHEMA_VERSION,
        attribution_id,
        session_id: report.session_id.clone(),
        target: report.target.clone(),
        status: report.status.clone(),
        reason_code,
        earliest_node_id: earliest
            .map(|finding| finding.node_id.clone())
            .unwrap_or_default(),
        earliest_seq: earliest.map(|finding| finding.at_seq).unwrap_or(0),
        responsible_agents,
        findings,
        cascade,
        graph_digest: report.graph_summary.digest.clone(),
        graph_nodes: report.graph_summary.nodes,
        graph_edges: report.graph_summary.edges,
        truncated: report.truncated,
        advisory: true,
        created_at: created_at.to_string(),
    }
}

impl crate::Engine {
    /// Read-only session diagnosis. This call never appends an event or
    /// mutates a task, session, approval, effect, budget, or merge row.
    pub async fn session_diagnosis(
        &self,
        params: SessionDiagnosisParams,
    ) -> Result<SessionDiagnosisResult> {
        self.diagnose_session(
            &params.session_id,
            params.target_task_id,
            params.limit,
            params.include_graph,
        )
        .await
    }

    /// Explicitly record one bounded attribution snapshot. This is the only
    /// diagnosis path that appends an event; it never performs remediation.
    pub async fn record_session_diagnosis(
        &self,
        params: SessionDiagnosisRecordParams,
    ) -> Result<SessionDiagnosisResult> {
        let session_id = params.session_id.clone();
        let store = self.store.clone();
        let imported = tokio::task::spawn_blocking({
            let session_id = session_id.clone();
            move || -> Result<bool> {
                Ok(store
                    .get_session(&session_id)?
                    .is_some_and(|session| session.status == "imported"))
            }
        })
        .await??;
        if imported {
            return Err(DiagnosisError::new(
                codes::DIAGNOSIS_RECORD_INVALID,
                "imported sessions are read-only archives; diagnosis remains read-only",
            )
            .into());
        }
        let mut report = self
            .diagnose_session(
                &session_id,
                params.target_task_id,
                params.limit,
                params.include_graph,
            )
            .await?;
        let record = attribution_record(&report, &vp_protocol::now_rfc3339());
        let event = self
            .append_event(
                &session_id,
                FAILURE_ATTRIBUTION_EVENT,
                json!({"attribution": record, "advisory": true}),
            )
            .await?;
        report.recorded_event_seq = Some(event.seq);
        Ok(report)
    }

    async fn diagnose_session(
        &self,
        session_id: &str,
        target_task_id: Option<String>,
        requested_limit: Option<u32>,
        include_graph: bool,
    ) -> Result<SessionDiagnosisResult> {
        let limit = requested_limit.unwrap_or(DEFAULT_EVENT_WINDOW);
        if !(MIN_EVENT_WINDOW..=MAX_EVENT_WINDOW).contains(&limit) {
            return Err(DiagnosisError::new(
                codes::DIAGNOSIS_INVALID_WINDOW,
                format!(
                    "event window must be {MIN_EVENT_WINDOW}..={MAX_EVENT_WINDOW}, got {limit}"
                ),
            )
            .into());
        }
        let session_id = session_id.to_string();
        let store = self.store.clone();
        let (events, total_events, assignments, session_active) = tokio::task::spawn_blocking({
            let session_id = session_id.clone();
            move || -> Result<(Vec<Event>, u64, Vec<DiagnosisAssignment>, bool)> {
                let session = store.get_session(&session_id)?.ok_or_else(|| {
                    DiagnosisError::new(
                        codes::DIAGNOSIS_SESSION_NOT_FOUND,
                        format!("session not found: {session_id}"),
                    )
                })?;
                let session_active = matches!(
                    session.status.as_str(),
                    "running" | "queued" | "paused" | "waiting_input"
                );
                let events = store.list_recent_events_window(&session_id, limit)?;
                let total_events = store.event_count(&session_id)?;
                let assignments = store
                    .list_session_agent_assignments(Some(&session_id), None, None, None, Some(50))?
                    .into_iter()
                    .map(|assignment| DiagnosisAssignment {
                        identity_id: assignment.identity_id,
                        role: Some(assignment.role),
                        status: assignment.status,
                        assigned_at: assignment.assigned_at,
                        lease_expires_at: assignment.lease_expires_at,
                    })
                    .collect();
                Ok((events, total_events, assignments, session_active))
            }
        })
        .await??;
        let input = DiagnosisInput {
            session_id,
            events,
            total_events,
            target_task_id,
            include_graph,
            assignments,
            session_active,
        };
        Ok(diagnose(&input))
    }

    /// Bounded read-only ledger of explicitly recorded attributions.
    pub async fn session_attributions(
        &self,
        params: SessionAttributionsParams,
    ) -> Result<SessionAttributionsResult> {
        let limit = params.limit.unwrap_or(50).clamp(1, MAX_LEDGER_ROWS as u32);
        let session_id = params.session_id.clone();
        let store = self.store.clone();
        let (events, total) = tokio::task::spawn_blocking({
            let session_id = session_id.clone();
            move || -> Result<(Vec<Event>, u64)> {
                if store.get_session(&session_id)?.is_none() {
                    return Err(DiagnosisError::new(
                        codes::DIAGNOSIS_SESSION_NOT_FOUND,
                        format!("session not found: {session_id}"),
                    )
                    .into());
                }
                let events = store.list_recent_events_by_kind(
                    &session_id,
                    FAILURE_ATTRIBUTION_EVENT,
                    limit + 1,
                )?;
                let total = store.event_count_by_kind(&session_id, FAILURE_ATTRIBUTION_EVENT)?;
                Ok((events, total))
            }
        })
        .await??;
        let truncated = events.len() > limit as usize;
        let mut attributions = attributions_from_events(&events);
        attributions.truncate(limit as usize);
        Ok(SessionAttributionsResult {
            session_id,
            attributions,
            total,
            truncated,
        })
    }
}

fn build_graph(session_id: &str, scan: &Scan) -> ProvenanceGraph {
    let mut builder = GraphBuilder::default();
    for (task_id, task) in &scan.tasks {
        let mut node = ProvenanceNode {
            id: node_id(node_kinds::TASK, task_id),
            kind: node_kinds::TASK.to_string(),
            label: format!("task {task_id}"),
            task_id: Some(task.id.clone()),
            status: Some(task.status.clone()),
            at_seq: task.plan_seq.max(1),
            at: task.plan_at.clone(),
            evidence: task.evidence.clone(),
            ..ProvenanceNode::default()
        };
        if node.evidence.is_empty() {
            node.evidence.push(DiagnosisEvidence {
                kind: "task".to_string(),
                reference: task_id.clone(),
                ..DiagnosisEvidence::default()
            });
        }
        builder.add_node(node);
    }
    for task in scan.tasks.values() {
        let from = node_id(node_kinds::TASK, &task.id);
        for dep in &task.deps {
            let to = node_id(node_kinds::TASK, dep);
            builder.add_edge(from.clone(), to, edge_kinds::DEPENDS_ON, task.plan_seq);
        }
    }
    for (key, agent) in &scan.agents {
        let id = node_id(node_kinds::AGENT, key);
        builder.add_node(ProvenanceNode {
            id: id.clone(),
            kind: node_kinds::AGENT.to_string(),
            label: format!(
                "agent {}",
                agent.agent.name.as_deref().unwrap_or(key.as_str())
            ),
            task_id: agent.agent.task_id.clone(),
            agent_id: agent.agent.id.clone(),
            agent_name: agent.agent.name.clone(),
            role: agent.agent.role.clone(),
            identity_id: agent.agent.identity_id.clone(),
            status: Some(agent.status.clone()),
            at_seq: agent.seq.max(1),
            at: agent.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "agent".to_string(),
                reference: key.clone(),
                hash: None,
                event_seq: Some(agent.seq),
                event_kind: Some("agent.finished".to_string()),
                note: Some("agent result".to_string()),
            }],
        });
        if let Some(identity_id) = &agent.agent.identity_id {
            let identity_node = node_id(node_kinds::IDENTITY, identity_id);
            builder.add_node(ProvenanceNode {
                id: identity_node.clone(),
                kind: node_kinds::IDENTITY.to_string(),
                label: format!("identity {identity_id}"),
                identity_id: Some(identity_id.clone()),
                at_seq: agent.seq.max(1),
                at: agent.at.clone(),
                ..ProvenanceNode::default()
            });
            builder.add_edge(identity_node, id, edge_kinds::PRODUCED, agent.seq);
        }
    }
    for (id, artifact) in &scan.artifacts {
        let node = node_id(node_kinds::ARTIFACT, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::ARTIFACT.to_string(),
            label: format!("artifact {}", truncate_ref(id, 32)),
            task_id: artifact.task_id.clone(),
            agent_id: artifact.agent.id.clone(),
            agent_name: artifact.agent.name.clone(),
            role: artifact.agent.role.clone(),
            identity_id: artifact.agent.identity_id.clone(),
            status: Some(format!("version {}", artifact.version.max(1))),
            at_seq: artifact.seq.max(1),
            at: artifact.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "artifact_sha256".to_string(),
                reference: id.clone(),
                hash: (!artifact.sha256.is_empty()).then(|| artifact.sha256.clone()),
                event_seq: Some(artifact.seq),
                event_kind: Some("artifact.published".to_string()),
                note: None,
            }],
        });
        if let Some(task_id) = &artifact.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node.clone(),
                edge_kinds::PRODUCED,
                artifact.seq,
            );
        }
        if let Some(key) = agent_key(&artifact.agent) {
            builder.add_edge(
                node_id(node_kinds::AGENT, &key),
                node,
                edge_kinds::PRODUCED,
                artifact.seq,
            );
        }
    }
    for (hash, commit) in &scan.commits {
        let node = node_id(node_kinds::COMMIT, hash);
        let mut evidence = vec![DiagnosisEvidence {
            kind: "commit".to_string(),
            reference: truncate_ref(hash, 64),
            hash: Some(hash.clone()),
            event_seq: Some(commit.seq),
            event_kind: Some("commit".to_string()),
            note: None,
        }];
        for (index, path) in commit.changed_paths.iter().take(MAX_EVIDENCE).enumerate() {
            evidence.push(DiagnosisEvidence {
                kind: "changed_path".to_string(),
                reference: truncate_ref(path, 200),
                event_seq: Some(commit.seq),
                note: Some(format!("path {}", index + 1)),
                ..DiagnosisEvidence::default()
            });
        }
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::COMMIT.to_string(),
            label: format!("commit {}", truncate_ref(hash, 12)),
            task_id: commit.task_id.clone(),
            agent_id: commit.agent.id.clone(),
            agent_name: commit.agent.name.clone(),
            role: commit.agent.role.clone(),
            identity_id: commit.agent.identity_id.clone(),
            status: None,
            at_seq: commit.seq.max(1),
            at: commit.at.clone(),
            evidence,
        });
        if let Some(task_id) = &commit.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node.clone(),
                edge_kinds::PRODUCED,
                commit.seq,
            );
        }
        if let Some(key) = agent_key(&commit.agent) {
            builder.add_edge(
                node_id(node_kinds::AGENT, &key),
                node,
                edge_kinds::PRODUCED,
                commit.seq,
            );
        }
    }
    for (key, tool) in &scan.tools {
        let (kind, node) = if tool.name == "run_project_task" {
            (
                node_kinds::TEST_EVIDENCE,
                node_id(node_kinds::TEST_EVIDENCE, key),
            )
        } else {
            (node_kinds::TOOL_CALL, node_id(node_kinds::TOOL_CALL, key))
        };
        let status = match tool.is_error {
            Some(true) => "failed",
            Some(false) => "ok",
            None => "started",
        };
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: kind.to_string(),
            label: format!("tool {}", truncate_ref(&tool.name, 48)),
            task_id: tool.task_id.clone(),
            agent_id: tool.agent.id.clone(),
            agent_name: tool.agent.name.clone(),
            role: tool.agent.role.clone(),
            identity_id: tool.agent.identity_id.clone(),
            status: Some(status.to_string()),
            at_seq: tool.started_seq.max(1),
            at: tool.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "tool".to_string(),
                reference: truncate_ref(&tool.name, 80),
                hash: None,
                event_seq: tool.finished_seq.or(Some(tool.started_seq)),
                event_kind: Some(if tool.finished_seq.is_some() {
                    "tool.finished".to_string()
                } else {
                    "tool.started".to_string()
                }),
                note: tool
                    .error_code
                    .clone()
                    .map(|code| format!("error code {}", truncate_ref(&code, 64))),
            }],
        });
        if let Some(task_id) = &tool.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node.clone(),
                edge_kinds::PRODUCED,
                tool.started_seq,
            );
        }
        if let Some(key) = agent_key(&tool.agent) {
            builder.add_edge(
                node_id(node_kinds::AGENT, &key),
                node,
                edge_kinds::PRODUCED,
                tool.started_seq,
            );
        }
    }
    for test in &scan.tests {
        let node = node_id(node_kinds::TEST_EVIDENCE, &test.id);
        let status = if test.passed { "passed" } else { "failed" };
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::TEST_EVIDENCE.to_string(),
            label: format!("check {}", truncate_ref(&test.source, 32)),
            task_id: test.task_id.clone(),
            agent_id: test.agent.id.clone(),
            agent_name: test.agent.name.clone(),
            role: test.agent.role.clone(),
            identity_id: test.agent.identity_id.clone(),
            status: Some(status.to_string()),
            at_seq: test.seq.max(1),
            at: test.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "test".to_string(),
                reference: truncate_ref(&test.id, 120),
                hash: test.inputs_hash.clone(),
                event_seq: Some(test.seq),
                event_kind: Some("test_result".to_string()),
                note: Some(test.source.clone()),
            }],
        });
        if let Some(task_id) = &test.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node.clone(),
                edge_kinds::PRODUCED,
                test.seq,
            );
        }
        if let Some(key) = agent_key(&test.agent) {
            builder.add_edge(
                node_id(node_kinds::AGENT, &key),
                node,
                edge_kinds::PRODUCED,
                test.seq,
            );
        }
    }
    for verification in &scan.verifications {
        let node = node_id(node_kinds::VERIFICATION, &verification.id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::VERIFICATION.to_string(),
            label: format!(
                "verification {}",
                if verification.approved {
                    "approved"
                } else {
                    "rejected"
                }
            ),
            task_id: verification.task_id.clone(),
            agent_id: verification.agent.id.clone(),
            agent_name: verification.agent.name.clone(),
            role: verification.agent.role.clone(),
            identity_id: verification.agent.identity_id.clone(),
            status: Some(if verification.approved {
                "approved".to_string()
            } else {
                "rejected".to_string()
            }),
            at_seq: verification.seq.max(1),
            at: verification.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "verification".to_string(),
                reference: truncate_ref(&verification.id, 120),
                hash: None,
                event_seq: Some(verification.seq),
                event_kind: Some("agent.finished".to_string()),
                note: verification.verified_worker.clone(),
            }],
        });
        if let Some(key) = agent_key(&verification.agent) {
            builder.add_edge(
                node_id(node_kinds::AGENT, &key),
                node.clone(),
                edge_kinds::PRODUCED,
                verification.seq,
            );
        }
        if let Some(task_id) = &verification.task_id {
            builder.add_edge(
                node.clone(),
                node_id(node_kinds::TASK, task_id),
                edge_kinds::VERIFIED,
                verification.seq,
            );
        }
        if let Some(commit) = &verification.verified_commit {
            builder.add_edge(
                node,
                node_id(node_kinds::COMMIT, commit),
                edge_kinds::VERIFIED,
                verification.seq,
            );
        }
    }
    for (id, merge) in &scan.merges {
        let node = node_id(node_kinds::MERGE, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::MERGE.to_string(),
            label: format!("merge {}", truncate_ref(id, 32)),
            task_id: merge.task_id.clone(),
            agent_id: merge.agent_id.clone(),
            agent_name: merge.agent_name.clone(),
            role: Some("worker".to_string()),
            status: Some(merge.status.clone()),
            at_seq: merge.seq.max(1),
            at: merge.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "merge".to_string(),
                reference: truncate_ref(id, 120),
                hash: (!merge.commit.is_empty()).then(|| merge.commit.clone()),
                event_seq: Some(merge.seq),
                event_kind: Some("merge_queue.updated".to_string()),
                note: Some(format!("attempt {}", merge.attempt)),
            }],
            ..ProvenanceNode::default()
        });
        if !merge.commit.is_empty() {
            builder.add_edge(
                node.clone(),
                node_id(node_kinds::COMMIT, &merge.commit),
                edge_kinds::MERGED,
                merge.seq,
            );
        }
        if let Some(task_id) = &merge.task_id {
            builder.add_edge(
                node.clone(),
                node_id(node_kinds::TASK, task_id),
                edge_kinds::MERGED,
                merge.seq,
            );
        }
    }
    for (id, contract) in &scan.contracts {
        let node = node_id(node_kinds::CONTRACT, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::CONTRACT.to_string(),
            label: format!("contract {}", truncate_ref(id, 32)),
            task_id: contract.task_id.clone(),
            role: contract.role.clone(),
            status: None,
            at_seq: contract.seq.max(1),
            at: contract.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "contract_hash".to_string(),
                reference: truncate_ref(id, 120),
                hash: (!contract.hash.is_empty()).then(|| contract.hash.clone()),
                event_seq: Some(contract.seq),
                event_kind: Some("contract.derived".to_string()),
                note: None,
            }],
            ..ProvenanceNode::default()
        });
        if let Some(task_id) = &contract.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node,
                edge_kinds::USED,
                contract.seq,
            );
        }
    }
    for (id, effect) in &scan.effects {
        let node = node_id(node_kinds::EFFECT, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::EFFECT.to_string(),
            label: format!("effect {}", truncate_ref(&effect.tool, 32)),
            task_id: effect.task_id.clone(),
            status: Some(effect.state.clone()),
            at_seq: effect.seq.max(1),
            at: effect.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "effect".to_string(),
                reference: truncate_ref(id, 120),
                hash: effect.evidence_hash.clone(),
                event_seq: Some(effect.seq),
                event_kind: Some("effect.receipt".to_string()),
                note: Some(format!("state {}", effect.state)),
            }],
            ..ProvenanceNode::default()
        });
        if let Some(task_id) = &effect.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node,
                edge_kinds::PRODUCED,
                effect.seq,
            );
        }
    }
    for (id, workspace) in &scan.workspaces {
        let node = node_id(node_kinds::WORKSPACE, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::WORKSPACE.to_string(),
            label: format!("workspace {}", truncate_ref(id, 32)),
            status: Some(workspace.status.clone()),
            at_seq: workspace.seq.max(1),
            at: workspace.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "workspace".to_string(),
                reference: truncate_ref(id, 120),
                hash: workspace.commit.clone(),
                event_seq: Some(workspace.seq),
                event_kind: Some("agent.workspace".to_string()),
                note: None,
            }],
            ..ProvenanceNode::default()
        });
        if let Some(commit) = &workspace.commit {
            builder.add_edge(
                node,
                node_id(node_kinds::COMMIT, commit),
                edge_kinds::PRODUCED,
                workspace.seq,
            );
        }
    }
    for (id, integration) in &scan.integrations {
        let node = node_id(node_kinds::WORKSPACE, id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::WORKSPACE.to_string(),
            label: "remote integration".to_string(),
            task_id: integration.task_id.clone(),
            status: Some(integration.status.clone()),
            at_seq: integration.seq.max(1),
            at: integration.at.clone(),
            evidence: vec![DiagnosisEvidence {
                kind: "remote_integration".to_string(),
                reference: truncate_ref(id, 120),
                hash: integration.bundle_sha256.clone(),
                event_seq: Some(integration.seq),
                event_kind: Some("remote.integration".to_string()),
                note: integration
                    .host
                    .as_deref()
                    .map(|host| format!("host {}", truncate_ref(host, 80)))
                    .or_else(|| integration.branch.clone()),
            }],
            ..ProvenanceNode::default()
        });
        if let Some(task_id) = &integration.task_id {
            builder.add_edge(
                node_id(node_kinds::TASK, task_id),
                node,
                edge_kinds::USED,
                integration.seq,
            );
        }
    }
    for (task_id, task) in &scan.tasks {
        for dep in &task.deps {
            let Some(_upstream) = scan.tasks.get(dep) else {
                continue;
            };
            for cited in &task.cited_hashes {
                for commit in scan
                    .commits
                    .values()
                    .filter(|commit| commit.task_id.as_deref() == Some(dep.as_str()))
                {
                    if hash_matches(cited, &commit.hash) {
                        builder.add_edge(
                            node_id(node_kinds::TASK, task_id),
                            node_id(node_kinds::COMMIT, &commit.hash),
                            edge_kinds::USED,
                            task.result_seq.unwrap_or(task.status_seq),
                        );
                    }
                }
                for artifact in scan
                    .artifacts
                    .values()
                    .filter(|artifact| artifact.task_id.as_deref() == Some(dep.as_str()))
                {
                    if !artifact.sha256.is_empty() && hash_matches(cited, &artifact.sha256) {
                        builder.add_edge(
                            node_id(node_kinds::TASK, task_id),
                            node_id(node_kinds::ARTIFACT, &artifact.id),
                            edge_kinds::USED,
                            task.result_seq.unwrap_or(task.status_seq),
                        );
                    }
                }
            }
        }
        for artifact_id in &task.read_artifact_ids {
            if scan.artifacts.contains_key(artifact_id) {
                builder.add_edge(
                    node_id(node_kinds::TASK, task_id),
                    node_id(node_kinds::ARTIFACT, artifact_id),
                    edge_kinds::USED,
                    task.status_seq,
                );
            }
        }
    }
    for symptom in &scan.symptoms {
        let node = node_id(node_kinds::FAILURE, &symptom.id);
        builder.add_node(ProvenanceNode {
            id: node.clone(),
            kind: node_kinds::FAILURE.to_string(),
            label: format!("failure {}", truncate_ref(&symptom.reason_code, 48)),
            task_id: symptom.task_id.clone(),
            agent_id: symptom.agent.as_ref().and_then(|agent| agent.id.clone()),
            agent_name: symptom.agent.as_ref().and_then(|agent| agent.name.clone()),
            role: symptom.agent.as_ref().and_then(|agent| agent.role.clone()),
            identity_id: symptom
                .agent
                .as_ref()
                .and_then(|agent| agent.identity_id.clone()),
            status: Some(symptom.status.clone()),
            at_seq: symptom.seq.max(1),
            at: symptom.at.clone(),
            evidence: symptom.evidence.clone(),
        });
        if let Some(task_id) = &symptom.task_id {
            builder.add_edge(
                node,
                node_id(node_kinds::TASK, task_id),
                edge_kinds::FAILED,
                symptom.seq,
            );
        }
    }
    let mut graph = builder.finish(session_id);
    graph.roots = scan
        .tasks
        .values()
        .filter(|task| task.deps.is_empty())
        .map(|task| node_id(node_kinds::TASK, &task.id))
        .collect();
    graph.roots.sort();
    graph
}

include!("diagnosis/graph.rs");
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vp_protocol::diagnosis::{SessionDiagnosisResult, reason_codes};

    const C1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const C2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C3: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const ART1: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

    fn at(seq: u64) -> String {
        format!("2026-11-13T00:{:02}:{:02}Z", (seq / 60) % 60, seq % 60)
    }

    fn event(seq: u64, kind: &str, payload: Value) -> Event {
        Event {
            session_id: "ses-1".into(),
            seq,
            kind: kind.into(),
            payload,
            created_at: at(seq),
        }
    }

    fn plan(seq: u64, tasks: &[(&str, &[&str])]) -> Event {
        let tasks = tasks
            .iter()
            .map(|(id, deps)| {
                json!({
                    "id": id,
                    "department": "engineering",
                    "title": format!("task {id}"),
                    "kind": "coding",
                    "deps": deps,
                    "write_scope": [],
                    "acceptance": [],
                })
            })
            .collect::<Vec<_>>();
        event(
            seq,
            "team_plan.submitted",
            json!({"goal": "fixture", "departments": [], "tasks": tasks}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_finish(
        seq: u64,
        id: &str,
        name: &str,
        role: &str,
        task: Option<&str>,
        status: &str,
        commit: Option<&str>,
        approved: Option<bool>,
        merged: bool,
        verified: bool,
        summary: &str,
        changed_paths: &[&str],
    ) -> Event {
        let mut payload = json!({
            "status": status,
            "summary": summary,
            "merged": merged,
            "verified": verified,
            "agent_id": id,
            "agent_name": name,
            "agent_role": role,
            "changed_paths": changed_paths,
        });
        if let Some(commit) = commit {
            payload["commit"] = json!(commit);
        }
        if let Some(approved) = approved {
            payload["approved"] = json!(approved);
        }
        if role == "verifier" {
            payload["verified_worker"] = json!("Worker 1");
        }
        if let Some(task) = task {
            payload["task_id"] = json!(task);
        }
        event(seq, "agent.finished", payload)
    }

    fn task_finish(seq: u64, task: &str, status: &str, summary: &str) -> Event {
        event(
            seq,
            "plan_task.finished",
            json!({
                "task_id": task,
                "task_status": status,
                "summary": summary,
                "agent_id": format!("worker-{task}"),
                "agent_name": format!("Worker {task}"),
                "agent_role": "worker",
            }),
        )
    }

    fn task_start(seq: u64, task: &str) -> Event {
        event(
            seq,
            "plan_task.started",
            json!({
                "task_id": task,
                "agent_id": format!("worker-{task}"),
                "agent_name": format!("Worker {task}"),
                "agent_role": "worker",
            }),
        )
    }

    fn check(seq: u64, task: &str, passed: bool) -> Event {
        event(
            seq,
            "tool.finished",
            json!({
                "tool_call_id": format!("tool-{task}-{seq}"),
                "name": "run_project_task",
                "task_id": task,
                "agent_id": format!("worker-{task}"),
                "agent_name": format!("Worker {task}"),
                "agent_role": "worker",
                "is_error": !passed,
                "structured": {"kind": "test", "command": "cargo test"},
            }),
        )
    }

    fn merge(seq: u64, id: &str, task: &str, commit: &str, status: &str, agent: &str) -> Event {
        event(
            seq,
            "merge_queue.updated",
            json!({
                "entry": {
                    "id": id,
                    "session_id": "ses-1",
                    "agent_id": format!("worker-{task}"),
                    "agent_name": agent,
                    "task_id": task,
                    "branch": format!("task/{task}"),
                    "commit": commit,
                    "base_commit": C1,
                    "status": status,
                    "attempt": 1,
                    "source": "local",
                }
            }),
        )
    }

    fn artifact(seq: u64, id: &str, task: &str, sha256: &str) -> Event {
        event(
            seq,
            "artifact.published",
            json!({
                "artifact_id": id,
                "task_id": task,
                "agent_id": format!("worker-{task}"),
                "agent_name": format!("Worker {task}"),
                "agent_role": "worker",
                "sha256": sha256,
                "mime_type": "text/plain",
                "version": 1,
            }),
        )
    }

    fn input(events: Vec<Event>, target: Option<&str>, include_graph: bool) -> DiagnosisInput {
        let total = events.len() as u64;
        let mut input = DiagnosisInput {
            session_id: "ses-1".into(),
            events,
            total_events: total,
            target_task_id: target.map(str::to_string),
            include_graph,
            assignments: Vec::new(),
            session_active: true,
        };
        input.total_events = input.events.len() as u64;
        input
    }

    fn report_for(events: Vec<Event>, target: Option<&str>) -> SessionDiagnosisResult {
        diagnose(&input(events, target, true))
    }

    #[test]
    fn cited_hashes_only_keep_known_evidence() {
        let known = "a".repeat(64);
        let secret = "b".repeat(64);
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            artifact(3, "artifact-1", "t1", &known),
            task_finish(
                4,
                "t1",
                "failed",
                &format!("used {known} and pasted {secret}"),
            ),
            task_start(5, "t2"),
            task_finish(6, "t2", "failed", "downstream"),
        ];
        let scan = scan_events(&events);
        let cited = &scan.tasks.get("t1").expect("t1").cited_hashes;
        assert!(
            cited.iter().any(|hash| hash.starts_with(&known[..12])),
            "a known artifact hash should remain cited"
        );
        assert!(
            !cited.iter().any(|hash| hash.starts_with(&secret[..12])),
            "an unrelated hex token must not become diagnosis evidence"
        );
    }

    #[test]
    fn upstream_failure_is_blamed_before_the_downstream_failure() {
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"]), ("t3", &[])]),
            task_start(2, "t1"),
            task_finish(3, "t1", "failed", "upstream failed"),
            task_start(4, "t2"),
            task_finish(5, "t2", "failed", "downstream failed"),
            task_start(6, "t3"),
            task_finish(7, "t3", "failed", "sibling failed"),
        ];
        let report = report_for(events, Some("t2"));
        let earliest = report.earliest.expect("root finding");
        assert_eq!(earliest.reason_code, reason_codes::CASCADE_UPSTREAM);
        assert_eq!(earliest.task_id.as_deref(), Some("t1"));
        assert_eq!(report.cascade.len(), 2);
        assert_eq!(report.cascade[0].task_id.as_deref(), Some("t1"));
        assert_eq!(report.cascade[1].task_id.as_deref(), Some("t2"));
        assert!(
            !report
                .cascade
                .iter()
                .any(|step| step.task_id.as_deref() == Some("t3")),
            "a sibling failure must not be copied into the cascade path"
        );
        assert_eq!(report.other_failures, 2);
    }

    #[test]
    fn missing_citation_is_an_unsubstantiated_handoff() {
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            agent_finish(
                3,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C1),
                None,
                true,
                true,
                "produced work",
                &["src/a.rs"],
            ),
            task_finish(4, "t1", "completed", "t1 result"),
            task_start(5, "t2"),
            agent_finish(
                6,
                "worker-t2",
                "Worker t2",
                "worker",
                Some("t2"),
                "idle",
                Some(C2),
                None,
                false,
                false,
                "used deadbeefdeadbeef but not the upstream hash",
                &["src/b.rs"],
            ),
            task_finish(7, "t2", "completed", "t2 used deadbeefdeadbeef"),
            merge(8, "mq-1", "t2", C2, "failed", "Worker t2"),
            task_finish(9, "t2", "failed", "integration failed"),
        ];
        let report = report_for(events, Some("t2"));
        let earliest = report.earliest.expect("root finding");
        assert_eq!(earliest.reason_code, reason_codes::UNSUBSTANTIATED_HANDOFF);
        assert_eq!(earliest.task_id.as_deref(), Some("t2"));
        assert!(earliest.flags.contains(&"worker".to_string()));
        assert!(report.findings.iter().any(|finding| {
            finding
                .evidence
                .iter()
                .any(|evidence| evidence.hash.as_deref() == Some(C1))
        }));
    }

    #[test]
    fn matching_upstream_hash_substantiates_the_handoff() {
        let cited = format!("used {C1}");
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            agent_finish(
                3,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C1),
                None,
                true,
                true,
                "produced work",
                &[],
            ),
            task_finish(4, "t1", "completed", "t1 result"),
            task_start(5, "t2"),
            agent_finish(
                6,
                "worker-t2",
                "Worker t2",
                "worker",
                Some("t2"),
                "idle",
                Some(C2),
                None,
                false,
                false,
                &cited,
                &[],
            ),
            task_finish(7, "t2", "completed", &cited),
            merge(8, "mq-1", "t2", C2, "failed", "Worker t2"),
            task_finish(9, "t2", "failed", "integration failed"),
        ];
        let report = report_for(events, Some("t2"));
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.reason_code == reason_codes::UNSUBSTANTIATED_HANDOFF),
            "a matching cited hash is evidence, not a finding"
        );
        let graph = report.graph.expect("graph");
        assert!(graph.edges.iter().any(|edge| {
            edge.kind == edge_kinds::USED
                && edge.from == "task:t2"
                && edge.to.starts_with("commit:")
        }));
    }

    #[test]
    fn reading_an_upstream_artifact_substantiates_the_handoff() {
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            artifact(3, "art-1", "t1", ART1),
            task_finish(4, "t1", "completed", "artifact result"),
            task_start(5, "t2"),
            event(
                6,
                "tool.started",
                json!({
                    "tool_call_id": "read-1",
                    "name": "read_artifact",
                    "task_id": "t2",
                    "agent_id": "worker-t2",
                    "agent_name": "Worker t2",
                    "agent_role": "worker",
                    "input": {"artifact_id": "art-1"},
                }),
            ),
            agent_finish(
                7,
                "worker-t2",
                "Worker t2",
                "worker",
                Some("t2"),
                "idle",
                Some(C3),
                None,
                false,
                false,
                "used the upstream artifact",
                &[],
            ),
            task_finish(8, "t2", "failed", "downstream failed"),
        ];
        let report = report_for(events, Some("t2"));
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.reason_code == reason_codes::UNSUBSTANTIATED_HANDOFF)
        );
        let graph = report.graph.expect("graph");
        assert!(graph.edges.iter().any(|edge| {
            edge.kind == edge_kinds::USED && edge.from == "task:t2" && edge.to == "artifact:art-1"
        }));
        assert!(graph.nodes.iter().any(|node| {
            node.kind == node_kinds::ARTIFACT
                && node
                    .evidence
                    .iter()
                    .any(|evidence| evidence.hash.as_deref() == Some(ART1))
        }));
    }

    #[test]
    fn stale_test_evidence_is_reported_before_the_latest_commit() {
        let events = vec![
            plan(1, &[("t1", &[])]),
            task_start(2, "t1"),
            agent_finish(
                3,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C1),
                None,
                false,
                false,
                "first attempt",
                &[],
            ),
            check(4, "t1", true),
            agent_finish(
                5,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C2),
                None,
                false,
                false,
                "second attempt",
                &[],
            ),
            merge(6, "mq-1", "t1", C2, "failed", "Worker t1"),
            task_finish(7, "t1", "failed", "integration failed"),
        ];
        let report = report_for(events, Some("t1"));
        let earliest = report.earliest.expect("root finding");
        assert_eq!(earliest.reason_code, reason_codes::STALE_EVIDENCE);
        assert_eq!(earliest.node_id, format!("commit:{C2}"));
        assert!(earliest.evidence.iter().any(|evidence| {
            evidence.hash.as_deref() == Some(C1) || evidence.hash.as_deref() == Some(C2)
        }));
    }

    #[test]
    fn worker_and_verifier_false_consensus_flags_both_agents() {
        let events = vec![
            plan(1, &[("t1", &[])]),
            task_start(2, "t1"),
            agent_finish(
                3,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C1),
                None,
                true,
                true,
                "worker done",
                &["src/lib.rs"],
            ),
            check(4, "t1", true),
            agent_finish(
                5,
                "verifier-1",
                "Verifier 1",
                "verifier",
                Some("t1"),
                "idle",
                None,
                Some(true),
                false,
                false,
                "approved",
                &[],
            ),
            merge(6, "mq-1", "t1", C1, "failed", "Worker t1"),
            task_finish(7, "t1", "failed", "integration failed"),
        ];
        let report = report_for(events, Some("t1"));
        let earliest = report.earliest.expect("root finding");
        assert_eq!(earliest.reason_code, reason_codes::FALSE_CONSENSUS);
        let consensus = report
            .findings
            .iter()
            .filter(|finding| finding.reason_code == reason_codes::FALSE_CONSENSUS)
            .collect::<Vec<_>>();
        assert_eq!(consensus.len(), 2);
        assert!(
            consensus
                .iter()
                .any(|finding| finding.flags.contains(&"worker".to_string()))
        );
        assert!(
            consensus
                .iter()
                .any(|finding| finding.flags.contains(&"verifier".to_string()))
        );
        assert!(
            report
                .responsible_agents
                .iter()
                .any(|agent| agent.role.as_deref() == Some("verifier"))
        );
        assert!(
            report
                .responsible_agents
                .iter()
                .any(|agent| agent.role.as_deref() == Some("worker"))
        );
    }

    #[test]
    fn completed_upstream_without_evidence_is_a_missing_evidence_finding() {
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            task_finish(3, "t1", "completed", "nothing recorded"),
            task_start(4, "t2"),
            task_finish(5, "t2", "failed", "downstream failed"),
        ];
        let report = report_for(events, Some("t2"));
        let earliest = report.earliest.expect("root finding");
        assert_eq!(earliest.reason_code, reason_codes::MISSING_EVIDENCE);
        assert_eq!(earliest.task_id.as_deref(), Some("t1"));
        assert_eq!(report.status, "missing_evidence");
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.summary.contains("no commit or artifact hash"))
        );
    }

    #[test]
    fn graph_is_bounded_by_nodes_edges_and_depth() {
        let tasks = (0..2_300)
            .map(|index| {
                let id = format!("t{index:04}");
                let deps = if index == 0 {
                    Vec::new()
                } else {
                    vec![format!("t{:04}", index - 1)]
                };
                (id, deps)
            })
            .collect::<Vec<_>>();
        let tasks_json = tasks
            .iter()
            .map(|(id, deps)| {
                json!({"id": id, "deps": deps, "department": "engineering", "kind": "coding"})
            })
            .collect::<Vec<_>>();
        let mut events = vec![event(
            1,
            "team_plan.submitted",
            json!({"goal": "long", "departments": [], "tasks": tasks_json}),
        )];
        events.push(task_finish(2, "t2299", "failed", "end failed"));
        let graph = build_provenance_graph("ses-1", &events);
        assert!(graph.nodes.len() <= MAX_GRAPH_NODES);
        assert!(graph.edges.len() <= MAX_GRAPH_EDGES);
        assert!(graph.truncated);
        let report = report_for(events, Some("t2299"));
        assert!(report.truncated);
        assert!(report.graph_summary.depth_limited);
        assert!(report.graph_summary.max_depth <= MAX_GRAPH_DEPTH);
        if let Some(graph) = report.graph {
            assert!(graph.nodes.len() < 2_300);
        }
    }

    #[test]
    fn report_never_contains_prompt_tool_or_file_content() {
        let events = vec![
            plan(1, &[("t1", &[])]),
            event(
                2,
                "agent.started",
                json!({
                    "agent_id": "worker-t1",
                    "agent_name": "Worker t1",
                    "agent_role": "worker",
                    "task_id": "t1",
                    "prompt": "SECRET_PROMPT_TEXT",
                    "goal": "SECRET_GOAL_TEXT",
                }),
            ),
            event(
                3,
                "tool.started",
                json!({
                    "tool_call_id": "tool-secret",
                    "name": "write_file",
                    "task_id": "t1",
                    "agent_id": "worker-t1",
                    "agent_name": "Worker t1",
                    "agent_role": "worker",
                    "input": {"path": "src/secret.rs", "content": "SECRET_FILE_CONTENT"},
                }),
            ),
            event(
                4,
                "tool.finished",
                json!({
                    "tool_call_id": "tool-secret",
                    "name": "write_file",
                    "task_id": "t1",
                    "agent_id": "worker-t1",
                    "agent_name": "Worker t1",
                    "agent_role": "worker",
                    "is_error": true,
                    "output": "SECRET_TOOL_OUTPUT",
                    "error_code": "TOOL_FAILED",
                }),
            ),
            agent_finish(
                5,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "failed",
                None,
                None,
                false,
                false,
                "SECRET_SUMMARY_TEXT",
                &[],
            ),
            task_finish(6, "t1", "failed", "SECRET_REASON_TEXT"),
        ];
        let report = report_for(events, Some("t1"));
        let encoded = serde_json::to_string(&report).unwrap();
        for secret in [
            "SECRET_PROMPT_TEXT",
            "SECRET_GOAL_TEXT",
            "SECRET_FILE_CONTENT",
            "SECRET_TOOL_OUTPUT",
            "SECRET_SUMMARY_TEXT",
            "SECRET_REASON_TEXT",
        ] {
            assert!(!encoded.contains(secret), "{secret} leaked into diagnosis");
        }
        let record = attribution_record(&report, "2026-11-13T00:00:00Z");
        let record_json = serde_json::to_string(&record).unwrap();
        for secret in [
            "SECRET_PROMPT_TEXT",
            "SECRET_FILE_CONTENT",
            "SECRET_TOOL_OUTPUT",
        ] {
            assert!(!record_json.contains(secret));
        }
        assert!(record.advisory);
    }

    #[test]
    fn attribution_is_deterministic_and_evidence_only() {
        let events = vec![
            plan(1, &[("t1", &[]), ("t2", &["t1"])]),
            task_start(2, "t1"),
            agent_finish(
                3,
                "worker-t1",
                "Worker t1",
                "worker",
                Some("t1"),
                "idle",
                Some(C1),
                None,
                true,
                true,
                "produced",
                &[],
            ),
            task_finish(4, "t1", "completed", "result"),
            task_start(5, "t2"),
            task_finish(6, "t2", "failed", "failed"),
        ];
        let first = report_for(events.clone(), Some("t2"));
        let second = report_for(events, Some("t2"));
        assert_eq!(first.graph_summary.digest, second.graph_summary.digest);
        assert_eq!(first.earliest, second.earliest);
        assert_eq!(first.findings, second.findings);
        assert_eq!(first.cascade, second.cascade);
        assert!(first.advisory);
        assert!(
            !first
                .findings
                .iter()
                .any(|finding| finding.summary == "result")
        );
    }

    #[test]
    fn ledger_events_parse_without_synthetic_rows() {
        let record = FailureAttributionRecord {
            schema_version: DIAGNOSIS_SCHEMA_VERSION,
            attribution_id: "fattr-1".into(),
            session_id: "ses-1".into(),
            status: "attributed".into(),
            advisory: true,
            created_at: "2026-11-13T00:00:00Z".into(),
            ..FailureAttributionRecord::default()
        };
        let events = vec![
            event(
                1,
                FAILURE_ATTRIBUTION_EVENT,
                json!({"attribution": record.clone()}),
            ),
            event(
                2,
                FAILURE_ATTRIBUTION_EVENT,
                json!({"attribution": "not a record"}),
            ),
        ];
        let rows = attributions_from_events(&events);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_seq, 1);
        assert_eq!(rows[0].attribution.attribution_id, "fattr-1");
    }

    #[test]
    fn contract_and_effect_pointers_are_evidence_not_verdicts() {
        let contract_hash = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let events = vec![
            plan(1, &[("t1", &[])]),
            event(
                2,
                "contract.derived",
                json!({"contract": {
                    "contract_id": "ctr-1",
                    "hash": contract_hash,
                    "task_id": "t1",
                    "role": "worker"
                }}),
            ),
            event(
                3,
                "effect.unknown",
                json!({"receipt": {
                    "id": "eff-1",
                    "task_id": "t1",
                    "tool": "remote_write",
                    "state": "unknown",
                    "response_hash": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                }}),
            ),
            task_finish(4, "t1", "failed", "remote write failed"),
        ];
        let report = report_for(events, Some("t1"));
        let earliest = report.earliest.expect("root finding");
        assert!(earliest.evidence.iter().any(|evidence| {
            evidence.kind == "contract" && evidence.hash.as_deref() == Some(contract_hash)
        }));
        assert!(
            earliest
                .evidence
                .iter()
                .any(|evidence| evidence.kind == "effect" && evidence.reference == "eff-1")
        );
        let graph = report.graph.expect("graph");
        let effect = graph
            .nodes
            .iter()
            .find(|node| node.id == "effect:eff-1")
            .expect("effect node");
        assert!(effect.evidence.iter().any(|evidence| {
            evidence.hash.as_deref()
                == Some("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff")
        }));
        let contract = graph
            .nodes
            .iter()
            .find(|node| node.id == "contract:ctr-1")
            .expect("contract node");
        assert!(
            contract
                .evidence
                .iter()
                .any(|evidence| { evidence.hash.as_deref() == Some(contract_hash) })
        );
    }

    #[test]
    fn unrelated_events_do_not_create_failure_attribution() {
        let events = vec![plan(1, &[("t1", &[])]), task_start(2, "t1")];
        let report = report_for(events, None);
        assert_eq!(report.status, "no_failure");
        assert!(report.target.is_none());
        assert!(report.earliest.is_none());
        assert!(report.findings.is_empty());
        assert!(report.advisory);
    }
}
