/// Input for the pure, deterministic diagnosis function.
#[derive(Debug, Clone)]
pub struct DiagnosisInput {
    pub session_id: String,
    pub events: Vec<Event>,
    pub total_events: u64,
    pub target_task_id: Option<String>,
    pub include_graph: bool,
    pub assignments: Vec<DiagnosisAssignment>,
    /// A task that started but never finished is `running` only while the
    /// session is live; after a crash it is `interrupted`, not an eternal
    /// in-flight task.
    pub session_active: bool,
}

#[derive(Debug, Clone, Default)]
struct AgentRef {
    id: Option<String>,
    name: Option<String>,
    role: Option<String>,
    task_id: Option<String>,
    identity_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct TaskState {
    id: String,
    deps: Vec<String>,
    plan_seq: u64,
    plan_at: String,
    status: String,
    status_seq: u64,
    status_at: String,
    result_seq: Option<u64>,
    result_at: Option<String>,
    result_status: Option<String>,
    result_agent: Option<AgentRef>,
    failure_seq: Option<u64>,
    failure_at: Option<String>,
    failure_status: Option<String>,
    cited_hashes: BTreeSet<String>,
    produced_hashes: BTreeSet<String>,
    artifact_ids: BTreeSet<String>,
    read_artifact_ids: BTreeSet<String>,
    commits: Vec<(u64, String)>,
    evidence: Vec<DiagnosisEvidence>,
}

#[derive(Debug, Clone, Default)]
struct AgentState {
    agent: AgentRef,
    status: String,
    seq: u64,
    at: String,
    commit: Option<String>,
    changed_paths: Vec<String>,
    approved: Option<bool>,
    merged: bool,
    verified: bool,
}

#[derive(Debug, Clone, Default)]
struct ArtifactState {
    id: String,
    sha256: String,
    task_id: Option<String>,
    agent: AgentRef,
    seq: u64,
    at: String,
    version: u32,
}

#[derive(Debug, Clone, Default)]
struct CommitState {
    hash: String,
    task_id: Option<String>,
    agent: AgentRef,
    seq: u64,
    at: String,
    changed_paths: BTreeSet<String>,
    sources: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
struct ToolState {
    id: String,
    name: String,
    task_id: Option<String>,
    agent: AgentRef,
    started_seq: u64,
    finished_seq: Option<u64>,
    at: String,
    is_error: Option<bool>,
    error_code: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct TestState {
    id: String,
    task_id: Option<String>,
    agent: AgentRef,
    seq: u64,
    at: String,
    passed: bool,
    source: String,
    inputs_hash: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct VerificationState {
    id: String,
    task_id: Option<String>,
    agent: AgentRef,
    seq: u64,
    at: String,
    approved: bool,
    verified_worker: Option<String>,
    verified_commit: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct MergeState {
    id: String,
    task_id: Option<String>,
    agent_id: Option<String>,
    agent_name: Option<String>,
    commit: String,
    base_commit: String,
    status: String,
    attempt: u64,
    source: String,
    seq: u64,
    at: String,
    verifier_approved: Option<bool>,
    remote_host: Option<String>,
    bundle_sha256: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct ContractState {
    hash: String,
    task_id: Option<String>,
    role: Option<String>,
    seq: u64,
    at: String,
}

#[derive(Debug, Clone, Default)]
struct EffectState {
    task_id: Option<String>,
    tool: String,
    state: String,
    evidence_hash: Option<String>,
    seq: u64,
    at: String,
}

#[derive(Debug, Clone, Default)]
struct WorkspaceState {
    status: String,
    commit: Option<String>,
    seq: u64,
    at: String,
}

#[derive(Debug, Clone, Default)]
struct IntegrationState {
    task_id: Option<String>,
    status: String,
    seq: u64,
    at: String,
    host: Option<String>,
    branch: Option<String>,
    bundle_sha256: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Symptom {
    id: String,
    kind: String,
    task_id: Option<String>,
    status: String,
    seq: u64,
    at: String,
    agent: Option<AgentRef>,
    reason_code: String,
    evidence: Vec<DiagnosisEvidence>,
}

#[derive(Debug, Clone, Default)]
struct Scan {
    tasks: BTreeMap<String, TaskState>,
    agents: BTreeMap<String, AgentState>,
    artifacts: BTreeMap<String, ArtifactState>,
    commits: BTreeMap<String, CommitState>,
    tools: BTreeMap<String, ToolState>,
    tests: Vec<TestState>,
    verifications: Vec<VerificationState>,
    merges: BTreeMap<String, MergeState>,
    contracts: BTreeMap<String, ContractState>,
    effects: BTreeMap<String, EffectState>,
    workspaces: BTreeMap<String, WorkspaceState>,
    integrations: BTreeMap<String, IntegrationState>,
    symptoms: Vec<Symptom>,
    intent_evidence: BTreeMap<String, Vec<DiagnosisEvidence>>,
}

/// Build a deterministic, bounded provenance graph from the allowlisted event
/// fields. No event body is copied into the graph.
fn scan_events(events: &[Event]) -> Scan {
    let mut scan = Scan::default();
    for event in events {
        match event.kind.as_str() {
            "team_plan.submitted" | "team_plan.revised" => {
                scan_plan_event(&mut scan, event);
            }
            "plan_task.started" => {
                if let Some(task_id) = text(&event.payload, "task_id") {
                    let agent = agent_ref(&event.payload);
                    set_task_status(&mut scan, task_id, "running", event, Some(agent), false);
                }
            }
            "plan_task.finished" => scan_plan_task_finished(&mut scan, event),
            "plan_task.blocked" | "plan_task.cancelled" | "plan_task.interrupted" => {
                let Some(task_id) = text(&event.payload, "task_id") else {
                    continue;
                };
                let status = event.kind.strip_prefix("plan_task.").unwrap_or("failed");
                set_task_status(
                    &mut scan,
                    task_id,
                    status,
                    event,
                    Some(agent_ref(&event.payload)),
                    true,
                );
            }
            "plan_task.retry_scheduled" => {
                if let Some(task_id) = text(&event.payload, "task_id") {
                    set_task_status(
                        &mut scan,
                        task_id,
                        "pending",
                        event,
                        Some(agent_ref(&event.payload)),
                        false,
                    );
                }
            }
            "agent.started" | "agent.spawned" => scan_agent_started(&mut scan, event),
            "agent.finished" => scan_agent_finished(&mut scan, event),
            "tool.started" => scan_tool_started(&mut scan, event),
            "tool.finished" => scan_tool_finished(&mut scan, event),
            "artifact.published" => scan_artifact(&mut scan, event),
            "test_cache.stored" => scan_test_cache(&mut scan, event),
            "merge_queue.enqueued" | "merge_queue.updated" => scan_merge_queue(&mut scan, event),
            "remote.integration.failed"
            | "remote.integration.rejected"
            | "remote.integration.enqueued"
            | "remote.integration.finished" => scan_integration(&mut scan, event),
            "contract.derived" => scan_contract(&mut scan, event),
            "intent.decision" => scan_intent(&mut scan, event),
            "effect.intent" | "effect.settled" | "effect.failed" | "effect.unknown"
            | "effect.reconciled" => scan_effect(&mut scan, event),
            "agent.workspace.created"
            | "agent.workspace.updated"
            | "agent.workspace.landed"
            | "agent.workspace.archived"
            | "agent.workspace.retired"
            | "agent.workspace.released" => scan_workspace(&mut scan, event),
            _ => {}
        }
    }
    pair_verifications(&mut scan);
    filter_cited_hashes(&mut scan);
    scan
}

/// Keep only cited hash tokens that match a known commit/artifact/test/merge
/// hash in this scan. Arbitrary hex-looking secrets copied into a summary are
/// dropped instead of becoming diagnosis evidence.
fn filter_cited_hashes(scan: &mut Scan) {
    let mut known = Vec::new();
    for artifact in scan.artifacts.values() {
        known.push(artifact.id.clone());
        known.push(artifact.sha256.clone());
    }
    for commit in scan.commits.values() {
        known.push(commit.hash.clone());
    }
    for merge in scan.merges.values() {
        known.push(merge.commit.clone());
        known.push(merge.base_commit.clone());
    }
    for verification in &scan.verifications {
        if let Some(commit) = &verification.verified_commit {
            known.push(commit.clone());
        }
    }
    for test in &scan.tests {
        if let Some(hash) = &test.inputs_hash {
            known.push(hash.clone());
        }
    }
    known.retain(|hash| is_hex_hash(hash));
    for task in scan.tasks.values_mut() {
        task.cited_hashes
            .retain(|cited| known.iter().any(|hash| hash_matches(cited, hash)));
    }
}

fn pair_verifications(scan: &mut Scan) {
    let mut pairs = Vec::new();
    for (index, verification) in scan.verifications.iter().enumerate() {
        let Some(task_id) = verification.task_id.as_deref() else {
            continue;
        };
        let mut commits = scan
            .tasks
            .get(task_id)
            .map(|task| task.commits.clone())
            .unwrap_or_default();
        commits.sort_by_key(|(seq, _)| *seq);
        let candidate = commits
            .iter()
            .find(|(seq, _)| *seq > verification.seq)
            .or_else(|| commits.last());
        if let Some((_, hash)) = candidate {
            pairs.push((index, hash.clone()));
        }
    }
    for (index, hash) in pairs {
        scan.verifications[index].verified_commit = Some(hash);
    }
}

fn scan_plan_event(scan: &mut Scan, event: &Event) {
    let plan = event.payload.get("plan").unwrap_or(&event.payload);
    let Some(tasks) = plan.get("tasks").and_then(Value::as_array) else {
        return;
    };
    for task in tasks.iter().take(2_000) {
        let Some(id) = text(task, "id") else {
            continue;
        };
        let deps = string_array(task, "deps", 64);
        let entry = scan.tasks.entry(id.to_string()).or_default();
        entry.id = id.to_string();
        entry.deps = deps;
        entry.plan_seq = event.seq;
        entry.plan_at = event.created_at.clone();
        if entry.status.is_empty() {
            entry.status = "pending".to_string();
            entry.status_seq = event.seq;
            entry.status_at = event.created_at.clone();
        }
        push_evidence(
            &mut entry.evidence,
            evidence_for_event(event, "plan task definition"),
        );
    }
}

fn scan_plan_task_finished(scan: &mut Scan, event: &Event) {
    let Some(task_id) = text(&event.payload, "task_id") else {
        return;
    };
    let status = text(&event.payload, "task_status").unwrap_or("failed");
    let agent = agent_ref(&event.payload);
    set_task_status(
        scan,
        task_id,
        status,
        event,
        Some(agent.clone()),
        matches!(status, "failed" | "blocked" | "interrupted"),
    );
    let Some(task) = scan.tasks.get_mut(task_id) else {
        return;
    };
    if status == "completed" {
        task.result_seq = Some(event.seq);
        task.result_at = Some(event.created_at.clone());
        task.result_status = Some(status.to_string());
        task.result_agent = Some(agent.clone());
    }
    for hash in hash_tokens(text(&event.payload, "summary").unwrap_or_default()) {
        task.cited_hashes.insert(hash);
    }
    if matches!(status, "failed" | "blocked" | "interrupted") {
        let mut evidence = vec![evidence_for_event(event, "task failure")];
        if text(&event.payload, "reason").is_some() {
            evidence.push(DiagnosisEvidence {
                kind: "reason".to_string(),
                reference: "bounded_reason_present".to_string(),
                ..DiagnosisEvidence::default()
            });
        }
        add_symptom(
            scan,
            Symptom {
                id: format!("task:{task_id}:{}", event.seq),
                kind: "task".to_string(),
                task_id: Some(task_id.to_string()),
                status: status.to_string(),
                seq: event.seq,
                at: event.created_at.clone(),
                agent: Some(agent),
                reason_code: reason_codes::TASK_FAILURE.to_string(),
                evidence,
            },
        );
    }
}

fn set_task_status(
    scan: &mut Scan,
    task_id: &str,
    status: &str,
    event: &Event,
    agent: Option<AgentRef>,
    failed: bool,
) {
    let entry = scan.tasks.entry(task_id.to_string()).or_default();
    entry.id = task_id.to_string();
    if entry.plan_seq == 0 {
        entry.plan_seq = event.seq;
        entry.plan_at = event.created_at.clone();
    }
    entry.status = status.to_string();
    entry.status_seq = event.seq;
    entry.status_at = event.created_at.clone();
    push_evidence(
        &mut entry.evidence,
        evidence_for_event(event, "task status"),
    );
    if failed {
        entry.failure_seq = Some(event.seq);
        entry.failure_at = Some(event.created_at.clone());
        entry.failure_status = Some(status.to_string());
        if let Some(agent) = &agent {
            entry.result_agent = Some(agent.clone());
        }
    }
}

fn scan_agent_started(scan: &mut Scan, event: &Event) {
    let agent = agent_ref(&event.payload);
    let Some(key) = agent_key(&agent) else {
        return;
    };
    let entry = scan.agents.entry(key).or_default();
    entry.agent = agent;
    if entry.status.is_empty() || entry.status == "pending" {
        entry.status = "running".to_string();
    }
    if entry.seq == 0 {
        entry.seq = event.seq;
    }
    if entry.at.is_empty() {
        entry.at = event.created_at.clone();
    }
}

fn scan_agent_finished(scan: &mut Scan, event: &Event) {
    let agent = agent_ref(&event.payload);
    let Some(key) = agent_key(&agent) else {
        return;
    };
    let status = text(&event.payload, "status")
        .unwrap_or("unknown")
        .to_string();
    let commit = text(&event.payload, "commit")
        .filter(|value| is_hex_hash(value))
        .map(str::to_string);
    let changed_paths = string_array(&event.payload, "changed_paths", 64);
    let approved = event.payload.get("approved").and_then(Value::as_bool);
    let merged = event
        .payload
        .get("merged")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let verified = event
        .payload
        .get("verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(commit) = &commit {
        record_commit(scan, commit, &agent, event, "agent");
    }
    let entry = scan.agents.entry(key.clone()).or_default();
    entry.agent = agent.clone();
    entry.status = status.clone();
    entry.seq = if entry.seq == 0 { event.seq } else { entry.seq };
    if entry.at.is_empty() {
        entry.at = event.created_at.clone();
    }
    if let Some(commit) = &commit {
        entry.commit = Some(commit.clone());
    }
    entry.changed_paths = changed_paths;
    entry.approved = approved;
    entry.merged = merged;
    entry.verified = verified;

    if agent.role.as_deref() == Some("worker")
        && let Some(task_id) = agent.task_id.as_deref()
        && let Some(task) = scan.tasks.get_mut(task_id)
        && let Some(summary) = text(&event.payload, "summary")
    {
        for hash in hash_tokens(summary) {
            task.cited_hashes.insert(hash);
        }
    }

    if agent.role.as_deref() == Some("verifier")
        && let Some(approved) = approved
    {
        let verification = VerificationState {
            id: format!("{}:{}", key, event.seq),
            task_id: agent.task_id.clone(),
            agent: agent.clone(),
            seq: event.seq,
            at: event.created_at.clone(),
            approved,
            verified_worker: text(&event.payload, "verified_worker").map(str::to_string),
            verified_commit: None,
        };
        if !approved {
            add_symptom(
                scan,
                Symptom {
                    id: format!("verification:{}:{}", key, event.seq),
                    kind: "verification".to_string(),
                    task_id: agent.task_id.clone(),
                    status: "rejected".to_string(),
                    seq: event.seq,
                    at: event.created_at.clone(),
                    agent: Some(agent.clone()),
                    reason_code: reason_codes::VERIFIER_REJECTION.to_string(),
                    evidence: vec![evidence_for_event(event, "Verifier rejection")],
                },
            );
        }
        scan.verifications.push(verification);
    }
    if agent.role.as_deref() == Some("worker")
        && matches!(status.as_str(), "failed" | "changes_requested")
        && agent.task_id.is_some()
    {
        add_symptom(
            scan,
            Symptom {
                id: format!("agent:{}:{}", key, event.seq),
                kind: "agent".to_string(),
                task_id: agent.task_id.clone(),
                status: status.clone(),
                seq: event.seq,
                at: event.created_at.clone(),
                agent: Some(agent.clone()),
                reason_code: reason_codes::TASK_FAILURE.to_string(),
                evidence: vec![evidence_for_event(event, "Worker result failed")],
            },
        );
    }
}

fn scan_tool_started(scan: &mut Scan, event: &Event) {
    let tool_call_id = text(&event.payload, "tool_call_id").unwrap_or("");
    let name = text(&event.payload, "name").unwrap_or("unknown");
    if name.is_empty() {
        return;
    }
    let key = if tool_call_id.is_empty() {
        format!("{name}:{}", event.seq)
    } else {
        tool_call_id.to_string()
    };
    let agent = agent_ref(&event.payload);
    let task_id = agent
        .task_id
        .clone()
        .or_else(|| text(&event.payload, "task_id").map(str::to_string));
    let entry = scan.tools.entry(key.clone()).or_default();
    entry.id = key;
    entry.name = name.to_string();
    entry.task_id = task_id.clone();
    entry.agent = agent;
    entry.started_seq = event.seq;
    entry.at = event.created_at.clone();
    if matches!(name, "read_artifact" | "list_artifacts")
        && let Some(task_id) = task_id
        && let Some(task) = scan.tasks.get_mut(&task_id)
    {
        for artifact_id in artifact_ids_from_input(&event.payload) {
            task.read_artifact_ids.insert(artifact_id);
        }
    }
}

fn scan_tool_finished(scan: &mut Scan, event: &Event) {
    let tool_call_id = text(&event.payload, "tool_call_id").unwrap_or("");
    let name = text(&event.payload, "name").unwrap_or("unknown");
    if name.is_empty() {
        return;
    }
    let key = if tool_call_id.is_empty() {
        format!("{name}:{}", event.seq)
    } else {
        tool_call_id.to_string()
    };
    let agent = agent_ref(&event.payload);
    let task_id = agent
        .task_id
        .clone()
        .or_else(|| text(&event.payload, "task_id").map(str::to_string));
    let is_error = event.payload.get("is_error").and_then(Value::as_bool);
    let entry = scan.tools.entry(key.clone()).or_default();
    if entry.id.is_empty() {
        entry.id = key.clone();
    }
    entry.name = name.to_string();
    entry.task_id = task_id.clone();
    entry.agent = agent.clone();
    entry.started_seq = if entry.started_seq == 0 {
        event.seq
    } else {
        entry.started_seq
    };
    entry.finished_seq = Some(event.seq);
    if entry.at.is_empty() {
        entry.at = event.created_at.clone();
    }
    entry.is_error = is_error;
    entry.error_code = text(&event.payload, "error_code").map(str::to_string);
    if name == "run_project_task"
        && run_project_task_is_test(&event.payload)
        && let Some(task_id) = task_id
    {
        scan.tests.push(TestState {
            id: format!("check:{key}"),
            task_id: Some(task_id),
            agent,
            seq: event.seq,
            at: event.created_at.clone(),
            passed: !is_error.unwrap_or(false),
            source: "run_project_task".to_string(),
            inputs_hash: None,
        });
    }
}

/// A `run_project_task` is test evidence only when its structured result says
/// it was a test run (kind or command). A build/lint task must not become a
/// passing check that drives a false-consensus finding.
fn run_project_task_is_test(payload: &serde_json::Value) -> bool {
    let structured = payload.get("structured").unwrap_or(payload);
    let result = structured.get("result").unwrap_or(structured);
    if result.get("kind").and_then(serde_json::Value::as_str) == Some("test") {
        return true;
    }
    result
        .get("command")
        .and_then(serde_json::Value::as_str)
        .is_some_and(command_indicates_test)
}

fn command_indicates_test(command: &str) -> bool {
    command
        .to_ascii_lowercase()
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| {
            matches!(
                token,
                "test"
                    | "tests"
                    | "pytest"
                    | "vitest"
                    | "jest"
                    | "rspec"
                    | "phpunit"
                    | "ctest"
                    | "tox"
                    | "unittest"
            )
        })
}

fn scan_artifact(scan: &mut Scan, event: &Event) {
    let Some(artifact_id) = text(&event.payload, "artifact_id") else {
        return;
    };
    let sha256 = text(&event.payload, "sha256")
        .filter(|value| is_hex_hash(value))
        .unwrap_or("")
        .to_string();
    let task_id = text(&event.payload, "task_id").map(str::to_string);
    let agent = agent_ref(&event.payload);
    let entry = scan.artifacts.entry(artifact_id.to_string()).or_default();
    entry.id = artifact_id.to_string();
    entry.sha256 = sha256.clone();
    entry.task_id = task_id.clone();
    entry.agent = agent;
    entry.seq = if entry.seq == 0 { event.seq } else { entry.seq };
    entry.at = if entry.at.is_empty() {
        event.created_at.clone()
    } else {
        entry.at.clone()
    };
    entry.version = event
        .payload
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or(1) as u32;
    if let Some(task_id) = task_id
        && let Some(task) = scan.tasks.get_mut(&task_id)
    {
        task.artifact_ids.insert(artifact_id.to_string());
        if !sha256.is_empty() {
            task.produced_hashes.insert(sha256);
        }
    }
}

fn scan_test_cache(scan: &mut Scan, event: &Event) {
    let Some(entry) = event.payload.get("entry") else {
        return;
    };
    let Some(id) = text(entry, "id") else {
        return;
    };
    let status = text(entry, "status").unwrap_or("unknown");
    scan.tests.push(TestState {
        id: format!("testcache:{id}"),
        task_id: text(entry, "task_id").map(str::to_string),
        agent: AgentRef::default(),
        seq: event.seq,
        at: event.created_at.clone(),
        passed: status == "passed",
        source: "test_cache".to_string(),
        inputs_hash: text(entry, "inputs_hash").map(str::to_string),
    });
}

fn scan_merge_queue(scan: &mut Scan, event: &Event) {
    let Some(entry) = event.payload.get("entry") else {
        return;
    };
    let Some(id) = text(entry, "id") else {
        return;
    };
    let status = text(entry, "status").unwrap_or("unknown").to_string();
    let commit = text(entry, "commit")
        .or_else(|| text(entry, "commit_hash"))
        .filter(|value| is_hex_hash(value))
        .unwrap_or("")
        .to_string();
    let task_id = text(entry, "task_id").map(str::to_string);
    let agent_id = text(entry, "agent_id").map(str::to_string);
    let agent_name = text(entry, "agent_name").map(str::to_string);
    let attempt = entry.get("attempt").and_then(Value::as_u64).unwrap_or(0);
    let base_commit = text(entry, "base_commit")
        .filter(|value| is_hex_hash(value))
        .unwrap_or("")
        .to_string();
    let source = text(entry, "source").unwrap_or("local").to_string();
    let verifier_approved = entry.get("verifier_approved").and_then(Value::as_bool);
    let remote_host = text(entry, "remote_host").map(str::to_string);
    let bundle_sha256 = text(entry, "bundle_sha256")
        .filter(|value| is_hex_hash(value))
        .map(str::to_string);
    let state = scan.merges.entry(id.to_string()).or_default();
    state.id = id.to_string();
    state.task_id = task_id.clone();
    state.agent_id = agent_id.clone();
    state.agent_name = agent_name.clone();
    if !commit.is_empty() {
        state.commit = commit.clone();
    }
    state.base_commit = base_commit;
    state.status = status.clone();
    state.attempt = attempt;
    state.source = source;
    state.seq = event.seq;
    state.at = event.created_at.clone();
    state.verifier_approved = verifier_approved;
    state.remote_host = remote_host;
    state.bundle_sha256 = bundle_sha256;

    if !commit.is_empty() {
        let agent = AgentRef {
            id: agent_id.clone(),
            name: agent_name.clone(),
            role: Some("worker".to_string()),
            task_id: task_id.clone(),
            identity_id: None,
        };
        record_commit(scan, &commit, &agent, event, "merge_queue");
    }
    if matches!(status.as_str(), "conflict" | "failed" | "interrupted") {
        add_symptom(
            scan,
            Symptom {
                id: format!("merge:{id}:{}", event.seq),
                kind: "merge_queue".to_string(),
                task_id: task_id.clone(),
                status: status.clone(),
                seq: event.seq,
                at: event.created_at.clone(),
                agent: agent_name.clone().map(|name| AgentRef {
                    id: agent_id.clone(),
                    name: Some(name),
                    role: Some("worker".to_string()),
                    task_id: task_id.clone(),
                    identity_id: None,
                }),
                reason_code: if status == "conflict" {
                    reason_codes::MERGE_CONFLICT.to_string()
                } else {
                    reason_codes::INTEGRATION_FAILURE.to_string()
                },
                evidence: vec![evidence_for_event(event, "merge queue outcome")],
            },
        );
    }
}

fn scan_integration(scan: &mut Scan, event: &Event) {
    let status = event
        .kind
        .strip_prefix("remote.integration.")
        .unwrap_or("failed")
        .to_string();
    let id = format!("integration:{}", event.seq);
    let task_id = text(&event.payload, "task_id").map(str::to_string);
    let host = text(&event.payload, "host").map(str::to_string);
    let branch = text(&event.payload, "remote_branch")
        .or_else(|| text(&event.payload, "branch"))
        .map(str::to_string);
    let bundle_sha256 = text(&event.payload, "bundle_sha256")
        .filter(|value| is_hex_hash(value))
        .map(str::to_string);
    scan.integrations.insert(
        id.clone(),
        IntegrationState {
            task_id: task_id.clone(),
            status: status.clone(),
            seq: event.seq,
            at: event.created_at.clone(),
            host,
            branch,
            bundle_sha256,
        },
    );
    if matches!(status.as_str(), "failed" | "rejected") {
        add_symptom(
            scan,
            Symptom {
                id: format!("integration:{}", event.seq),
                kind: "integration".to_string(),
                task_id,
                status,
                seq: event.seq,
                at: event.created_at.clone(),
                agent: Some(agent_ref(&event.payload)),
                reason_code: reason_codes::INTEGRATION_FAILURE.to_string(),
                evidence: vec![evidence_for_event(event, "remote integration failure")],
            },
        );
    }
}

fn scan_contract(scan: &mut Scan, event: &Event) {
    let Some(contract) = event.payload.get("contract") else {
        return;
    };
    let Some(id) = text(contract, "contract_id") else {
        return;
    };
    let hash = text(contract, "hash")
        .filter(|value| is_hex_hash(value))
        .unwrap_or("")
        .to_string();
    let task_id = text(contract, "task_id").map(str::to_string);
    scan.contracts.insert(
        id.to_string(),
        ContractState {
            hash,
            task_id: task_id.clone(),
            role: text(contract, "role").map(str::to_string),
            seq: event.seq,
            at: event.created_at.clone(),
        },
    );
    if let Some(task_id) = task_id
        && let Some(task) = scan.tasks.get_mut(&task_id)
    {
        push_evidence(
            &mut task.evidence,
            DiagnosisEvidence {
                kind: "contract".to_string(),
                reference: id.to_string(),
                hash: (!text(contract, "hash").unwrap_or("").is_empty())
                    .then(|| text(contract, "hash").unwrap_or("").to_string()),
                event_seq: Some(event.seq),
                event_kind: Some(event.kind.clone()),
                note: Some("task contract".to_string()),
            },
        );
    }
}

fn scan_intent(scan: &mut Scan, event: &Event) {
    let Some(task_id) = text(&event.payload, "task_id") else {
        return;
    };
    let decision = text(&event.payload, "decision").unwrap_or("unknown");
    let code = text(&event.payload, "code").unwrap_or("");
    let tool = text(&event.payload, "tool").unwrap_or("");
    if decision == "allow" {
        return;
    }
    let evidence = DiagnosisEvidence {
        kind: "intent_decision".to_string(),
        reference: format!("{decision}:{code}"),
        hash: text(&event.payload, "contract_hash")
            .filter(|value| is_hex_hash(value))
            .map(str::to_string),
        event_seq: Some(event.seq),
        event_kind: Some(event.kind.clone()),
        note: (!tool.is_empty()).then(|| format!("tool {}", truncate_ref(tool, 80))),
    };
    scan.intent_evidence
        .entry(task_id.to_string())
        .or_default()
        .push(evidence);
}

fn scan_effect(scan: &mut Scan, event: &Event) {
    let Some(receipt) = event.payload.get("receipt") else {
        return;
    };
    let Some(id) = text(receipt, "id") else {
        return;
    };
    let state = text(receipt, "state").unwrap_or("unknown").to_string();
    let tool = text(receipt, "tool").unwrap_or("unknown").to_string();
    let task_id = text(receipt, "task_id").map(str::to_string);
    let evidence_hash = text(receipt, "response_hash")
        .filter(|value| is_hex_hash(value))
        .or_else(|| {
            receipt
                .get("evidence")
                .and_then(|evidence| {
                    evidence
                        .get("sha256")
                        .or_else(|| evidence.get("commit"))
                        .and_then(Value::as_str)
                })
                .filter(|value| is_hex_hash(value))
        })
        .map(str::to_string);
    scan.effects.insert(
        id.to_string(),
        EffectState {
            task_id: task_id.clone(),
            tool,
            state,
            evidence_hash,
            seq: event.seq,
            at: event.created_at.clone(),
        },
    );
    if let Some(task_id) = task_id
        && let Some(task) = scan.tasks.get_mut(&task_id)
    {
        push_evidence(
            &mut task.evidence,
            DiagnosisEvidence {
                kind: "effect".to_string(),
                reference: id.to_string(),
                hash: None,
                event_seq: Some(event.seq),
                event_kind: Some(event.kind.clone()),
                note: Some(format!(
                    "effect {}",
                    text(receipt, "state").unwrap_or("unknown")
                )),
            },
        );
    }
}

fn scan_workspace(scan: &mut Scan, event: &Event) {
    let Some(workspace) = event.payload.get("workspace") else {
        return;
    };
    let Some(id) = text(workspace, "id") else {
        return;
    };
    let commit = text(workspace, "commit")
        .or_else(|| text(workspace, "landed_commit"))
        .filter(|value| is_hex_hash(value))
        .map(str::to_string);
    scan.workspaces.insert(
        id.to_string(),
        WorkspaceState {
            status: text(workspace, "status").unwrap_or("unknown").to_string(),
            commit,
            seq: event.seq,
            at: event.created_at.clone(),
        },
    );
}

fn add_symptom(scan: &mut Scan, symptom: Symptom) {
    if scan.symptoms.iter().any(|current| current.id == symptom.id) {
        return;
    }
    scan.symptoms.push(symptom);
}

fn record_commit(scan: &mut Scan, hash: &str, agent: &AgentRef, event: &Event, source: &str) {
    if !is_hex_hash(hash) {
        return;
    }
    let entry = scan.commits.entry(hash.to_string()).or_default();
    entry.hash = hash.to_string();
    entry.task_id = agent.task_id.clone();
    entry.agent = agent.clone();
    entry.seq = if entry.seq == 0 { event.seq } else { entry.seq };
    entry.at = if entry.at.is_empty() {
        event.created_at.clone()
    } else {
        entry.at.clone()
    };
    entry.sources.insert(source.to_string());
    if let Some(task_id) = &agent.task_id
        && let Some(task) = scan.tasks.get_mut(task_id)
    {
        task.produced_hashes.insert(hash.to_string());
        if !task.commits.iter().any(|(_, existing)| existing == hash) {
            task.commits.push((event.seq, hash.to_string()));
        }
    }
}
