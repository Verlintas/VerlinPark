#[derive(Default)]
struct GraphBuilder {
    nodes: BTreeMap<String, ProvenanceNode>,
    edges: BTreeMap<(String, String, String), ProvenanceEdge>,
    truncated: bool,
}

impl GraphBuilder {
    fn add_node(&mut self, mut node: ProvenanceNode) {
        if node.id.is_empty() {
            return;
        }
        if let Some(existing) = self.nodes.get_mut(&node.id) {
            if node.at_seq > 0 && (existing.at_seq == 0 || node.at_seq < existing.at_seq) {
                existing.at_seq = node.at_seq;
                existing.at = node.at.clone();
            }
            if node.status.is_some() {
                existing.status = node.status;
            }
            for evidence in node.evidence {
                push_evidence(&mut existing.evidence, evidence);
            }
            return;
        }
        if self.nodes.len() >= MAX_GRAPH_NODES {
            self.truncated = true;
            return;
        }
        node.evidence.truncate(MAX_EVIDENCE);
        self.nodes.insert(node.id.clone(), node);
    }

    fn add_edge(&mut self, from: String, to: String, kind: &str, at_seq: u64) {
        if from.is_empty() || to.is_empty() || from == to {
            return;
        }
        if !self.nodes.contains_key(&from) || !self.nodes.contains_key(&to) {
            return;
        }
        let key = (from.clone(), to.clone(), kind.to_string());
        if self.edges.contains_key(&key) {
            return;
        }
        if self.edges.len() >= MAX_GRAPH_EDGES {
            self.truncated = true;
            return;
        }
        self.edges.insert(
            key,
            ProvenanceEdge {
                from,
                to,
                kind: kind.to_string(),
                at_seq,
            },
        );
    }

    fn finish(self, session_id: &str) -> ProvenanceGraph {
        let mut nodes = self.nodes.into_values().collect::<Vec<_>>();
        for node in &mut nodes {
            node.evidence.sort_by(|left, right| {
                left.event_seq
                    .cmp(&right.event_seq)
                    .then_with(|| left.kind.cmp(&right.kind))
                    .then_with(|| left.reference.cmp(&right.reference))
                    .then_with(|| left.hash.cmp(&right.hash))
            });
            node.evidence.dedup();
            node.evidence.truncate(MAX_EVIDENCE);
        }
        nodes.sort_by(|left, right| {
            left.at_seq
                .cmp(&right.at_seq)
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut edges = self.edges.into_values().collect::<Vec<_>>();
        edges.sort_by(|left, right| {
            left.at_seq
                .cmp(&right.at_seq)
                .then_with(|| left.from.cmp(&right.from))
                .then_with(|| left.to.cmp(&right.to))
                .then_with(|| left.kind.cmp(&right.kind))
        });
        ProvenanceGraph {
            session_id: session_id.to_string(),
            roots: Vec::new(),
            nodes,
            edges,
            truncated: self.truncated,
        }
    }
}

fn summarize_graph(
    session_id: &str,
    graph: &mut ProvenanceGraph,
    input: &DiagnosisInput,
    report_truncated: bool,
    depth_limited_before_prune: bool,
) -> ProvenanceSummary {
    let mut summary = ProvenanceSummary {
        nodes: graph.nodes.len() as u32,
        edges: graph.edges.len() as u32,
        scanned_events: input.events.len() as u32,
        total_events: input.total_events,
        window_start_seq: input.events.first().map(|event| event.seq).unwrap_or(0),
        window_end_seq: input.events.last().map(|event| event.seq).unwrap_or(0),
        truncated: graph.truncated || report_truncated,
        ..ProvenanceSummary::default()
    };
    for node in &graph.nodes {
        match node.kind.as_str() {
            node_kinds::TASK => summary.tasks += 1,
            node_kinds::AGENT => summary.agents += 1,
            node_kinds::ARTIFACT => summary.artifacts += 1,
            node_kinds::COMMIT => summary.commits += 1,
            node_kinds::TOOL_CALL => summary.tool_calls += 1,
            node_kinds::TEST_EVIDENCE => summary.test_evidence += 1,
            node_kinds::VERIFICATION => summary.verifications += 1,
            node_kinds::MERGE => summary.merges += 1,
            _ => {}
        }
    }
    let (depth, limited) = dependency_depth(graph);
    summary.max_depth = depth;
    summary.depth_limited = limited || depth_limited_before_prune;
    summary.digest = graph_digest(session_id, graph);
    summary
}

fn dependency_depth(graph: &ProvenanceGraph) -> (u32, bool) {
    let deps = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == edge_kinds::DEPENDS_ON)
        .fold(HashMap::<String, Vec<String>>::new(), |mut map, edge| {
            map.entry(edge.from.clone())
                .or_default()
                .push(edge.to.clone());
            map
        });
    let tasks = graph
        .nodes
        .iter()
        .filter(|node| node.kind == node_kinds::TASK)
        .map(|node| node.id.clone())
        .collect::<Vec<_>>();
    let mut depths = tasks
        .iter()
        .map(|task| (task.clone(), 0u32))
        .collect::<HashMap<_, _>>();
    for _ in 0..(MAX_GRAPH_DEPTH.saturating_add(2)) {
        let mut changed = false;
        for task in &tasks {
            let mut depth = 0u32;
            if let Some(upstream) = deps.get(task) {
                for dep in upstream {
                    let candidate = depths.get(dep).copied().unwrap_or(0).saturating_add(1);
                    depth = depth.max(candidate);
                }
            }
            if depth > MAX_GRAPH_DEPTH {
                return (MAX_GRAPH_DEPTH, true);
            }
            if depths.get(task).copied().unwrap_or(0) != depth {
                depths.insert(task.clone(), depth);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let max = depths
        .values()
        .copied()
        .max()
        .unwrap_or(0)
        .min(MAX_GRAPH_DEPTH);
    (max, depths.values().any(|depth| *depth > MAX_GRAPH_DEPTH))
}

fn prune_graph_depth(graph: &mut ProvenanceGraph, target_task: &str, max_depth: u32) -> bool {
    let target = node_id(node_kinds::TASK, target_task);
    if !graph.nodes.iter().any(|node| node.id == target) {
        return false;
    }
    let deps = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == edge_kinds::DEPENDS_ON)
        .fold(HashMap::<String, Vec<String>>::new(), |mut map, edge| {
            map.entry(edge.from.clone())
                .or_default()
                .push(edge.to.clone());
            map
        });
    let mut allowed = HashSet::new();
    let mut exceeded = false;
    let mut queue = VecDeque::from([(target.clone(), 0u32)]);
    while let Some((task, depth)) = queue.pop_front() {
        if depth > max_depth {
            exceeded = true;
            continue;
        }
        if !allowed.insert(task.clone()) {
            continue;
        }
        if let Some(upstream) = deps.get(&task) {
            for dep in upstream {
                queue.push_back((dep.clone(), depth.saturating_add(1)));
            }
        }
    }
    if !exceeded {
        return false;
    }
    let before_nodes = graph.nodes.len();
    let before_edges = graph.edges.len();
    let allowed_tasks = allowed.clone();
    graph.nodes.retain(|node| {
        if node.kind == node_kinds::TASK {
            allowed_tasks.contains(&node.id)
                || node
                    .task_id
                    .as_deref()
                    .is_some_and(|task| allowed_tasks.contains(&node_id(node_kinds::TASK, task)))
        } else if let Some(task_id) = node.task_id.as_deref() {
            allowed_tasks.contains(&node_id(node_kinds::TASK, task_id))
        } else {
            true
        }
    });
    let remaining = graph
        .nodes
        .iter()
        .map(|node| node.id.clone())
        .collect::<HashSet<_>>();
    graph
        .edges
        .retain(|edge| remaining.contains(&edge.from) && remaining.contains(&edge.to));
    graph.roots.retain(|root| remaining.contains(root));
    let pruned = graph.nodes.len() != before_nodes || graph.edges.len() != before_edges;
    if pruned {
        graph.truncated = true;
    }
    pruned
}

fn graph_digest(session_id: &str, graph: &ProvenanceGraph) -> String {
    let mut nodes = graph.nodes.clone();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    let edges = graph.edges.clone();
    let value = json!({
        "session_id": session_id,
        "nodes": nodes,
        "edges": edges,
    });
    let bytes = serde_json::to_vec(&value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

fn select_target(scan: &Scan, task_id: Option<&str>) -> Option<Symptom> {
    let mut candidates = scan
        .symptoms
        .iter()
        .filter(|symptom| task_id.is_none_or(|task| symptom.task_id.as_deref() == Some(task)))
        .cloned()
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        left.seq
            .cmp(&right.seq)
            .then_with(|| symptom_priority(&left.kind).cmp(&symptom_priority(&right.kind)))
            .then_with(|| left.id.cmp(&right.id))
    });
    candidates.pop()
}

fn symptom_priority(kind: &str) -> u8 {
    match kind {
        "merge_queue" => 5,
        "integration" => 4,
        "verification" => 3,
        "task" => 2,
        "agent" => 1,
        _ => 0,
    }
}

fn attribute(
    scan: &Scan,
    target: &DiagnosisTarget,
    symptom: &Symptom,
) -> (
    Vec<AttributionFinding>,
    Option<AttributionFinding>,
    Vec<CascadeStep>,
    Vec<AttributionAgent>,
) {
    let mut findings = Vec::new();
    let mut candidates = Vec::new();
    let target_task = target.task_id.clone();

    if let Some(task_id) = &target_task {
        let ancestors = ancestor_tasks(scan, task_id);
        for (ancestor_id, _depth) in &ancestors {
            let Some(ancestor) = scan.tasks.get(ancestor_id) else {
                continue;
            };
            if matches!(
                ancestor.status.as_str(),
                "failed" | "blocked" | "interrupted"
            ) && let Some(seq) = ancestor.failure_seq
            {
                let node = scan
                    .symptoms
                    .iter()
                    .find(|candidate| {
                        candidate.task_id.as_deref() == Some(ancestor_id)
                            && candidate.seq == seq
                            && candidate.kind == "task"
                    })
                    .map(|candidate| node_id(node_kinds::FAILURE, &candidate.id))
                    .unwrap_or_else(|| node_id(node_kinds::TASK, ancestor_id));
                let mut finding = finding(
                    &format!("cascade:{}:{}", ancestor_id, seq),
                    reason_codes::CASCADE_UPSTREAM,
                    "root",
                    &node,
                    Some(ancestor_id),
                    seq,
                    ancestor.failure_at.clone().unwrap_or_default(),
                    "an upstream task failed before the downstream result",
                    agent_list(ancestor.result_agent.as_ref(), "root"),
                    ancestor_evidence(scan, ancestor, "upstream failure"),
                    vec!["cascade".to_string()],
                );
                push_evidence(
                    &mut finding.evidence,
                    evidence_for_target(target, "downstream failure"),
                );
                push_unique_finding(&mut findings, &mut candidates, finding, 0);
            } else if ancestor.status == "completed"
                && ancestor.produced_hashes.is_empty()
                && ancestor.artifact_ids.is_empty()
            {
                let seq = ancestor.result_seq.unwrap_or(ancestor.status_seq);
                let mut finding = finding(
                    &format!("missing:upstream:{}:{}", ancestor_id, seq),
                    reason_codes::MISSING_EVIDENCE,
                    "root",
                    &node_id(node_kinds::TASK, ancestor_id),
                    Some(ancestor_id),
                    seq,
                    ancestor.result_at.clone().unwrap_or_default(),
                    "an upstream task result has no commit or artifact hash",
                    agent_list(ancestor.result_agent.as_ref(), "root"),
                    ancestor_evidence(scan, ancestor, "upstream result"),
                    vec!["missing_evidence".to_string(), "upstream".to_string()],
                );
                push_evidence(
                    &mut finding.evidence,
                    evidence_for_target(target, "downstream failure"),
                );
                push_unique_finding(&mut findings, &mut candidates, finding, 1);
            }
        }
    }

    if let Some(task_id) = &target_task
        && let Some(task) = scan.tasks.get(task_id)
    {
        if let Some(handoff) = handoff_finding(scan, task) {
            push_unique_finding(&mut findings, &mut candidates, handoff, 2);
        }
        if let Some(stale) = stale_finding(scan, task, target) {
            push_unique_finding(&mut findings, &mut candidates, stale, 3);
        }
        if let Some(false_consensus) = false_consensus_findings(scan, task, target) {
            for (index, finding) in false_consensus.into_iter().enumerate() {
                push_unique_finding(&mut findings, &mut candidates, finding, 4 + index as u8);
            }
        }
        if task.status == "completed" && task.produced_hashes.is_empty() {
            let seq = task.result_seq.unwrap_or(task.status_seq);
            let finding = finding(
                &format!("missing:result:{task_id}:{seq}"),
                reason_codes::MISSING_EVIDENCE,
                "contributing",
                &node_id(node_kinds::TASK, task_id),
                Some(task_id),
                seq,
                task.result_at
                    .clone()
                    .unwrap_or_else(|| task.status_at.clone()),
                "the task reports completion without a commit or artifact hash",
                agent_list(task.result_agent.as_ref(), "contributing"),
                ancestor_evidence(scan, task, "task result"),
                vec!["missing_evidence".to_string()],
            );
            push_unique_finding(&mut findings, &mut candidates, finding, 5);
        }
    }

    if candidates.is_empty() {
        let mut evidence = symptom.evidence.clone();
        if let Some(task_id) = symptom.task_id.as_deref()
            && let Some(task) = scan.tasks.get(task_id)
        {
            for item in task.evidence.iter().take(6) {
                if matches!(
                    item.kind.as_str(),
                    "contract" | "effect" | "intent_decision"
                ) {
                    push_evidence(&mut evidence, item.clone());
                }
            }
        }
        let agents = symptom
            .agent
            .as_ref()
            .map(|agent| vec![responsible(agent, "symptom")])
            .unwrap_or_default();
        let symptom_finding = finding(
            &format!("symptom:{}:{}", symptom.id, symptom.seq),
            &symptom.reason_code,
            "root",
            &node_id(node_kinds::FAILURE, &symptom.id),
            symptom.task_id.as_deref(),
            symptom.seq,
            symptom.at.clone(),
            "the recorded failure is the earliest supported failure in this window",
            agents,
            evidence,
            vec!["symptom".to_string()],
        );
        push_unique_finding(&mut findings, &mut candidates, symptom_finding, 9);
        let missing = finding(
            &format!("missing:window:{}:{}", symptom.id, symptom.seq),
            reason_codes::MISSING_EVIDENCE,
            "missing_evidence",
            &node_id(node_kinds::FAILURE, &symptom.id),
            symptom.task_id.as_deref(),
            symptom.seq,
            symptom.at.clone(),
            "no earlier unsupported claim is evidenced in the bounded window",
            Vec::new(),
            vec![evidence_for_target(target, "failure symptom")],
            vec!["missing_evidence".to_string()],
        );
        push_unique_finding(&mut findings, &mut candidates, missing, 10);
    }

    candidates.sort_by(|left, right| {
        left.1
            .at_seq
            .cmp(&right.1.at_seq)
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.finding_id.cmp(&right.1.finding_id))
    });
    let earliest = candidates
        .iter()
        .find(|(_, finding)| finding.severity == "root")
        .map(|(_, finding)| finding.clone())
        .or_else(|| candidates.first().map(|(_, finding)| finding.clone()));

    findings.sort_by(|left, right| {
        severity_rank(&left.severity)
            .cmp(&severity_rank(&right.severity))
            .then_with(|| left.at_seq.cmp(&right.at_seq))
            .then_with(|| left.finding_id.cmp(&right.finding_id))
    });
    findings.dedup_by(|left, right| left.finding_id == right.finding_id);

    let cascade = earliest
        .as_ref()
        .and_then(|finding| cascade_path(scan, finding, target, symptom))
        .unwrap_or_default();
    let responsible_agents = collect_responsible(&findings);
    (findings, earliest, cascade, responsible_agents)
}

fn push_unique_finding(
    findings: &mut Vec<AttributionFinding>,
    candidates: &mut Vec<(u8, AttributionFinding)>,
    finding: AttributionFinding,
    rank: u8,
) {
    if findings
        .iter()
        .any(|current| current.finding_id == finding.finding_id)
    {
        return;
    }
    candidates.push((rank, finding.clone()));
    findings.push(finding);
}

fn handoff_finding(scan: &Scan, task: &TaskState) -> Option<AttributionFinding> {
    if task.deps.is_empty() {
        return None;
    }
    let result_seq = task
        .result_seq
        .or(task.failure_seq)
        .unwrap_or(task.status_seq);
    let result_at = task
        .result_at
        .clone()
        .or(task.failure_at.clone())
        .unwrap_or_else(|| task.status_at.clone());
    let mut upstream_hashes = BTreeSet::new();
    let mut upstream_artifacts = BTreeSet::new();
    let mut has_upstream_evidence = false;
    let mut evidence = Vec::new();
    for dep in &task.deps {
        let Some(upstream) = scan.tasks.get(dep) else {
            evidence.push(DiagnosisEvidence {
                kind: "missing_task".to_string(),
                reference: dep.clone(),
                event_seq: None,
                event_kind: Some("plan_task".to_string()),
                note: Some("declared dependency has no task event".to_string()),
                ..DiagnosisEvidence::default()
            });
            continue;
        };
        if !upstream.produced_hashes.is_empty() || !upstream.artifact_ids.is_empty() {
            has_upstream_evidence = true;
        }
        upstream_hashes.extend(upstream.produced_hashes.clone());
        upstream_artifacts.extend(upstream.artifact_ids.clone());
        evidence.push(DiagnosisEvidence {
            kind: "dependency".to_string(),
            reference: dep.clone(),
            hash: upstream.produced_hashes.iter().next().cloned(),
            event_seq: upstream.result_seq.or(upstream.failure_seq),
            event_kind: Some("plan_task.finished".to_string()),
            note: Some(format!("upstream status {}", upstream.status)),
        });
    }
    if !has_upstream_evidence {
        return Some(finding(
            &format!("missing:handoff:{}:{}", task.id, result_seq),
            reason_codes::MISSING_EVIDENCE,
            "root",
            &node_id(node_kinds::TASK, &task.id),
            Some(&task.id),
            result_seq,
            result_at,
            "the task depends on upstream work that has no commit or artifact hash",
            agent_list(task.result_agent.as_ref(), "contributing"),
            evidence,
            vec!["missing_evidence".to_string(), "handoff".to_string()],
        ));
    }
    let cited_hashes = task
        .cited_hashes
        .iter()
        .filter(|hash| is_hex_hash(hash))
        .cloned()
        .collect::<Vec<_>>();
    let artifact_read = task
        .read_artifact_ids
        .iter()
        .any(|artifact| upstream_artifacts.contains(artifact));
    let hash_match = cited_hashes
        .iter()
        .any(|cited| upstream_hashes.iter().any(|hash| hash_matches(cited, hash)));
    if artifact_read || hash_match {
        return None;
    }
    let mut evidence_out = evidence;
    for item in task.evidence.iter().take(4) {
        if matches!(
            item.kind.as_str(),
            "contract" | "effect" | "intent_decision"
        ) {
            push_evidence(&mut evidence_out, item.clone());
        }
    }
    for hash in cited_hashes.iter().take(MAX_EVIDENCE) {
        evidence_out.push(DiagnosisEvidence {
            kind: "cited_hash".to_string(),
            reference: "worker_result".to_string(),
            hash: Some(truncate_ref(hash, 64)),
            event_seq: task.result_seq.or(task.failure_seq),
            event_kind: Some("plan_task.finished".to_string()),
            note: Some("hash did not match an upstream result".to_string()),
        });
    }
    if cited_hashes.is_empty() {
        evidence_out.push(DiagnosisEvidence {
            kind: "cited_hash".to_string(),
            reference: "worker_result".to_string(),
            hash: None,
            event_seq: task.result_seq.or(task.failure_seq),
            event_kind: Some("plan_task.finished".to_string()),
            note: Some("no hash citation present".to_string()),
        });
    }
    Some(finding(
        &format!("handoff:{}:{}", task.id, result_seq),
        reason_codes::UNSUBSTANTIATED_HANDOFF,
        "root",
        &node_id(node_kinds::TASK, &task.id),
        Some(&task.id),
        result_seq,
        result_at,
        "the Worker result does not cite an upstream commit or artifact hash it used",
        agent_list(task.result_agent.as_ref(), "root"),
        evidence_out,
        vec!["handoff".to_string(), "worker".to_string()],
    ))
}

fn stale_finding(
    scan: &Scan,
    task: &TaskState,
    target: &DiagnosisTarget,
) -> Option<AttributionFinding> {
    let mut commits = task.commits.clone();
    for merge in scan.merges.values().filter(|merge| {
        merge.task_id.as_deref() == Some(task.id.as_str()) && !merge.commit.is_empty()
    }) {
        if !commits.iter().any(|(_, hash)| hash == &merge.commit) {
            commits.push((merge.seq, merge.commit.clone()));
        }
    }
    commits.sort_by_key(|(seq, _)| *seq);
    commits.dedup_by(|left, right| left.1 == right.1);
    let verifier = scan
        .verifications
        .iter()
        .filter(|verification| verification.task_id.as_deref() == Some(task.id.as_str()))
        .max_by_key(|verification| verification.seq);
    let tests = scan
        .tests
        .iter()
        .filter(|test| test.task_id.as_deref() == Some(task.id.as_str()) && test.passed)
        .collect::<Vec<_>>();

    // A verdict or check that belongs to a previous commit is stale when a
    // newer commit for the same task exists and no later evidence covers it.
    if commits.len() >= 2 {
        let (previous_seq, previous_hash) = &commits[commits.len() - 2];
        let (latest_seq, latest_hash) = &commits[commits.len() - 1];
        let test_for_previous = tests
            .iter()
            .filter(|test| test.seq >= *previous_seq && test.seq < *latest_seq)
            .max_by_key(|test| test.seq);
        let test_after_latest = tests.iter().any(|test| test.seq > *latest_seq);
        let verifier_for_previous = verifier.as_ref().filter(|verification| {
            verification.seq >= *previous_seq && verification.seq < *latest_seq
        });
        let verifier_after_latest = verifier
            .as_ref()
            .is_some_and(|verification| verification.seq > *latest_seq);
        if (test_for_previous.is_some() && !test_after_latest)
            || (verifier_for_previous.is_some() && !verifier_after_latest)
        {
            let mut evidence = vec![
                DiagnosisEvidence {
                    kind: "commit".to_string(),
                    reference: truncate_ref(previous_hash, 12),
                    hash: Some(previous_hash.clone()),
                    event_seq: Some(*previous_seq),
                    event_kind: Some("commit".to_string()),
                    note: Some("commit covered by the earlier check".to_string()),
                },
                DiagnosisEvidence {
                    kind: "commit".to_string(),
                    reference: truncate_ref(latest_hash, 12),
                    hash: Some(latest_hash.clone()),
                    event_seq: Some(*latest_seq),
                    event_kind: Some("commit".to_string()),
                    note: Some("later commit without a covering check".to_string()),
                },
            ];
            if let Some(test) = test_for_previous {
                evidence.push(DiagnosisEvidence {
                    kind: "test".to_string(),
                    reference: "run_project_task".to_string(),
                    event_seq: Some(test.seq),
                    event_kind: Some("tool.finished".to_string()),
                    note: Some("check predates the latest commit".to_string()),
                    ..DiagnosisEvidence::default()
                });
            }
            if let Some(verification) = verifier_for_previous {
                evidence.push(DiagnosisEvidence {
                    kind: "verification".to_string(),
                    reference: truncate_ref(&verification.id, 120),
                    event_seq: Some(verification.seq),
                    event_kind: Some("agent.finished".to_string()),
                    note: Some("verdict predates the latest commit".to_string()),
                    ..DiagnosisEvidence::default()
                });
            }
            let agent = verifier_for_previous
                .map(|verification| verification.agent.clone())
                .or_else(|| test_for_previous.map(|test| test.agent.clone()))
                .or_else(|| task.result_agent.clone());
            return Some(finding(
                &format!("stale:{}:{}", task.id, latest_seq),
                reason_codes::STALE_EVIDENCE,
                "root",
                &node_id(node_kinds::COMMIT, latest_hash),
                Some(&task.id),
                *latest_seq,
                commit_at(scan, latest_hash).unwrap_or_else(|| target_at(scan, target)),
                "the latest commit has no test or Verifier evidence that covers it",
                agent_list(agent.as_ref(), "root"),
                evidence,
                vec!["stale".to_string()],
            ));
        }
    }
    if let Some(verification) = &verifier
        && let Some(latest) = commits.last()
        && let Some(verified_commit) = &verification.verified_commit
        && verified_commit != &latest.1
        && verification.seq < latest.0
    {
        return Some(finding(
            &format!("stale:verdict:{}:{}", task.id, latest.0),
            reason_codes::STALE_EVIDENCE,
            "root",
            &node_id(node_kinds::COMMIT, &latest.1),
            Some(&task.id),
            latest.0,
            commit_at(scan, &latest.1).unwrap_or_else(|| target_at(scan, target)),
            "the Verifier verdict refers to a different commit than the latest task commit",
            agent_list(Some(&verification.agent), "root"),
            vec![
                DiagnosisEvidence {
                    kind: "commit".to_string(),
                    reference: truncate_ref(&latest.1, 12),
                    hash: Some(latest.1.clone()),
                    event_seq: Some(latest.0),
                    event_kind: Some("commit".to_string()),
                    note: Some("latest task commit".to_string()),
                },
                DiagnosisEvidence {
                    kind: "verification".to_string(),
                    reference: truncate_ref(&verification.id, 120),
                    hash: Some(verified_commit.clone()),
                    event_seq: Some(verification.seq),
                    event_kind: Some("agent.finished".to_string()),
                    note: Some("verdict covered another commit".to_string()),
                },
            ],
            vec!["stale".to_string()],
        ));
    }
    None
}

fn false_consensus_findings(
    scan: &Scan,
    task: &TaskState,
    target: &DiagnosisTarget,
) -> Option<Vec<AttributionFinding>> {
    let merge_failure = target.kind == "merge_queue" || target.kind == "integration";
    let merge_for_task = scan
        .merges
        .values()
        .filter(|merge| {
            merge.task_id.as_deref() == Some(task.id.as_str())
                && matches!(merge.status.as_str(), "conflict" | "failed" | "interrupted")
        })
        .max_by_key(|merge| merge.seq);
    if !merge_failure && merge_for_task.is_none() {
        return None;
    }
    let failure_seq = merge_for_task
        .map(|merge| merge.seq)
        .unwrap_or(target.at_seq);
    // A failed-then-retried-and-merged task is not false consensus. Only a
    // failure that remains the latest merge outcome counts.
    if scan.merges.values().any(|merge| {
        merge.task_id.as_deref() == Some(task.id.as_str())
            && merge.status == "merged"
            && merge.seq > failure_seq
    }) {
        return None;
    }
    let verifier = scan
        .verifications
        .iter()
        .filter(|verification| {
            verification.task_id.as_deref() == Some(task.id.as_str())
                && verification.approved
                && verification.seq < failure_seq
        })
        .max_by_key(|verification| verification.seq)?;
    let test = scan
        .tests
        .iter()
        .filter(|test| {
            test.task_id.as_deref() == Some(task.id.as_str())
                && test.passed
                && test.seq < failure_seq
        })
        .max_by_key(|test| test.seq)?;
    let failure_evidence = merge_for_task
        .map(|merge| DiagnosisEvidence {
            kind: "merge".to_string(),
            reference: truncate_ref(&merge.id, 120),
            hash: (!merge.commit.is_empty()).then(|| merge.commit.clone()),
            event_seq: Some(merge.seq),
            event_kind: Some("merge_queue.updated".to_string()),
            note: Some(format!("status {}", merge.status)),
        })
        .unwrap_or_else(|| evidence_for_target(target, "integration failure"));
    let worker_finding = finding(
        &format!("false:worker:{}:{}", task.id, test.seq),
        reason_codes::FALSE_CONSENSUS,
        "root",
        &node_id(node_kinds::TEST_EVIDENCE, &test.id),
        Some(&task.id),
        test.seq,
        test.at.clone(),
        "the Worker project-task check and the Verifier verdict accepted work that integration later failed",
        agent_list(Some(&test.agent), "flag"),
        vec![
            DiagnosisEvidence {
                kind: "test".to_string(),
                reference: truncate_ref(&test.id, 120),
                event_seq: Some(test.seq),
                event_kind: Some("tool.finished".to_string()),
                note: Some("Worker check passed".to_string()),
                ..DiagnosisEvidence::default()
            },
            DiagnosisEvidence {
                kind: "verification".to_string(),
                reference: truncate_ref(&verifier.id, 120),
                event_seq: Some(verifier.seq),
                event_kind: Some("agent.finished".to_string()),
                note: Some("Verifier approved".to_string()),
                ..DiagnosisEvidence::default()
            },
            failure_evidence.clone(),
        ],
        vec!["worker".to_string(), "false_consensus".to_string()],
    );
    let verifier_finding = finding(
        &format!("false:verifier:{}:{}", task.id, verifier.seq),
        reason_codes::FALSE_CONSENSUS,
        "flag",
        &node_id(node_kinds::VERIFICATION, &verifier.id),
        Some(&task.id),
        verifier.seq,
        verifier.at.clone(),
        "the Worker project-task check and the Verifier verdict accepted work that integration later failed",
        agent_list(Some(&verifier.agent), "flag"),
        vec![
            DiagnosisEvidence {
                kind: "verification".to_string(),
                reference: truncate_ref(&verifier.id, 120),
                event_seq: Some(verifier.seq),
                event_kind: Some("agent.finished".to_string()),
                note: Some("Verifier approved".to_string()),
                ..DiagnosisEvidence::default()
            },
            DiagnosisEvidence {
                kind: "test".to_string(),
                reference: truncate_ref(&test.id, 120),
                event_seq: Some(test.seq),
                event_kind: Some("tool.finished".to_string()),
                note: Some("Worker check passed".to_string()),
                ..DiagnosisEvidence::default()
            },
            failure_evidence,
        ],
        vec!["verifier".to_string(), "false_consensus".to_string()],
    );
    Some(vec![worker_finding, verifier_finding])
}

fn cascade_path(
    scan: &Scan,
    earliest: &AttributionFinding,
    target: &DiagnosisTarget,
    symptom: &Symptom,
) -> Option<Vec<CascadeStep>> {
    let target_task = target.task_id.as_ref()?;
    let root_task = earliest
        .task_id
        .clone()
        .or_else(|| symptom.task_id.clone())?;
    if root_task == *target_task {
        return Some(vec![CascadeStep {
            node_id: earliest.node_id.clone(),
            kind: "task".to_string(),
            task_id: Some(root_task.clone()),
            status: scan
                .tasks
                .get(&root_task)
                .map(|task| task.status.clone())
                .or_else(|| Some(symptom.status.clone())),
            at_seq: earliest.at_seq,
            relation: "root".to_string(),
        }]);
    }
    let mut children = HashMap::<String, Vec<String>>::new();
    for task in scan.tasks.values() {
        for dep in &task.deps {
            children
                .entry(dep.clone())
                .or_default()
                .push(task.id.clone());
        }
    }
    for values in children.values_mut() {
        values.sort();
        values.dedup();
    }
    let mut queue = VecDeque::from([root_task.clone()]);
    let mut previous = HashMap::new();
    let mut found = false;
    while let Some(task) = queue.pop_front() {
        if task == *target_task {
            found = true;
            break;
        }
        if previous.len() > 512 {
            break;
        }
        if let Some(next) = children.get(&task) {
            for child in next {
                if previous.contains_key(child) || *child == root_task {
                    continue;
                }
                previous.insert(child.clone(), task.clone());
                queue.push_back(child.clone());
            }
        }
    }
    if !found {
        return None;
    }
    let mut path = vec![target_task.clone()];
    let mut cursor = target_task.clone();
    while let Some(parent) = previous.get(&cursor) {
        path.push(parent.clone());
        cursor = parent.clone();
    }
    path.reverse();
    let mut steps = Vec::new();
    for (index, task_id) in path.iter().enumerate() {
        let task = scan.tasks.get(task_id);
        let (seq, relation) = if index == 0 {
            (earliest.at_seq, "root")
        } else if index + 1 == path.len() {
            (symptom.seq, "failure")
        } else {
            (
                task.and_then(|task| task.result_seq.or(task.failure_seq))
                    .unwrap_or_else(|| task.map(|task| task.status_seq).unwrap_or(0)),
                "task_dependency",
            )
        };
        steps.push(CascadeStep {
            node_id: node_id(node_kinds::TASK, task_id),
            kind: if index == 0 {
                earliest
                    .node_id
                    .split(':')
                    .next()
                    .unwrap_or("task")
                    .to_string()
            } else {
                "task".to_string()
            },
            task_id: Some(task_id.clone()),
            status: task.map(|task| task.status.clone()),
            at_seq: seq,
            relation: relation.to_string(),
        });
    }
    Some(steps)
}

fn collect_responsible(findings: &[AttributionFinding]) -> Vec<AttributionAgent> {
    let mut seen = HashSet::new();
    let mut agents = Vec::new();
    for finding in findings {
        for agent in &finding.agents {
            let key = format!(
                "{}:{}:{}",
                agent.agent_id.as_deref().unwrap_or(""),
                agent.agent_name.as_deref().unwrap_or(""),
                agent.role.as_deref().unwrap_or("")
            );
            if seen.insert(key) {
                agents.push(agent.clone());
            }
            if agents.len() >= MAX_RESPONSIBLE_AGENTS {
                return agents;
            }
        }
    }
    agents
}

fn ancestor_tasks(scan: &Scan, target: &str) -> Vec<(String, u32)> {
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from([(target.to_string(), 0u32)]);
    let mut out = Vec::new();
    while let Some((task_id, depth)) = queue.pop_front() {
        if depth > MAX_GRAPH_DEPTH || !seen.insert(task_id.clone()) {
            continue;
        }
        let Some(task) = scan.tasks.get(&task_id) else {
            continue;
        };
        if task_id != target {
            out.push((task_id.clone(), depth));
        }
        for dep in &task.deps {
            queue.push_back((dep.clone(), depth.saturating_add(1)));
        }
    }
    out
}

fn task_evidence_kind(task: &TaskState) -> &'static str {
    if task.result_seq.is_some() {
        return "plan_task.finished";
    }
    match task.failure_status.as_deref() {
        Some("blocked") => "plan_task.blocked",
        Some("cancelled") => "plan_task.cancelled",
        Some("interrupted") => "plan_task.interrupted",
        Some("failed") => "plan_task.finished",
        _ => "plan_task.started",
    }
}

fn ancestor_evidence(scan: &Scan, task: &TaskState, note: &str) -> Vec<DiagnosisEvidence> {
    let status_kind = task_evidence_kind(task);
    let mut evidence = vec![DiagnosisEvidence {
        kind: "task".to_string(),
        reference: task.id.clone(),
        event_seq: task
            .result_seq
            .or(task.failure_seq)
            .or(Some(task.status_seq)),
        event_kind: Some(status_kind.to_string()),
        note: Some(note.to_string()),
        ..DiagnosisEvidence::default()
    }];
    for hash in task.produced_hashes.iter().take(4) {
        evidence.push(DiagnosisEvidence {
            kind: "hash".to_string(),
            reference: truncate_ref(hash, 12),
            hash: Some(hash.clone()),
            event_seq: task.result_seq.or(task.failure_seq),
            event_kind: Some(status_kind.to_string()),
            note: Some("task result evidence".to_string()),
        });
    }
    for artifact in task.artifact_ids.iter().take(4) {
        let known = scan.artifacts.contains_key(artifact);
        evidence.push(DiagnosisEvidence {
            kind: "artifact".to_string(),
            reference: truncate_ref(artifact, 120),
            hash: scan
                .artifacts
                .get(artifact)
                .map(|artifact| artifact.sha256.clone())
                .filter(|value| !value.is_empty()),
            event_seq: task.result_seq.or(task.failure_seq),
            event_kind: known.then(|| "artifact.published".to_string()),
            note: Some("task artifact".to_string()),
        });
    }
    if let Some(intent) = scan.intent_evidence.get(&task.id) {
        for item in intent.iter().take(2) {
            push_evidence(&mut evidence, item.clone());
        }
    }
    for item in task.evidence.iter().take(4) {
        if matches!(
            item.kind.as_str(),
            "contract" | "effect" | "intent_decision"
        ) {
            push_evidence(&mut evidence, item.clone());
        }
    }
    evidence
}

#[allow(clippy::too_many_arguments)]
fn finding(
    finding_id: &str,
    reason_code: &str,
    severity: &str,
    node_id: &str,
    task_id: Option<&str>,
    at_seq: u64,
    at: String,
    summary: &str,
    agents: Vec<AttributionAgent>,
    evidence: Vec<DiagnosisEvidence>,
    flags: Vec<String>,
) -> AttributionFinding {
    let mut bounded = evidence;
    bounded.truncate(MAX_EVIDENCE);
    AttributionFinding {
        finding_id: finding_id.to_string(),
        reason_code: reason_code.to_string(),
        severity: severity.to_string(),
        node_id: node_id.to_string(),
        task_id: task_id.map(str::to_string),
        at_seq,
        at,
        summary: summary.to_string(),
        agents,
        evidence: bounded,
        flags,
    }
}

fn agent_list(agent: Option<&AgentRef>, responsibility: &str) -> Vec<AttributionAgent> {
    agent
        .map(|agent| vec![responsible(agent, responsibility)])
        .unwrap_or_default()
}

fn responsible(agent: &AgentRef, responsibility: &str) -> AttributionAgent {
    AttributionAgent {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        role: agent.role.clone(),
        task_id: agent.task_id.clone(),
        identity_id: agent.identity_id.clone(),
        responsibility: responsibility.to_string(),
    }
}

fn evidence_for_event(event: &Event, note: &str) -> DiagnosisEvidence {
    DiagnosisEvidence {
        kind: "event".to_string(),
        reference: truncate_ref(&event.kind, 120),
        hash: None,
        event_seq: Some(event.seq),
        event_kind: Some(event.kind.clone()),
        note: Some(note.to_string()),
    }
}

fn evidence_for_target(target: &DiagnosisTarget, note: &str) -> DiagnosisEvidence {
    DiagnosisEvidence {
        kind: "target".to_string(),
        reference: truncate_ref(&target.id, 120),
        hash: None,
        event_seq: Some(target.at_seq),
        event_kind: Some(target.kind.clone()),
        note: Some(note.to_string()),
    }
}

fn commit_at(scan: &Scan, hash: &str) -> Option<String> {
    scan.commits.get(hash).map(|commit| commit.at.clone())
}

fn target_at(scan: &Scan, target: &DiagnosisTarget) -> String {
    target
        .task_id
        .as_deref()
        .and_then(|task| scan.tasks.get(task))
        .map(|task| task.status_at.clone())
        .unwrap_or_default()
}

fn other_failure_count(scan: &Scan, target: Option<&DiagnosisTarget>) -> u32 {
    let mut seen = HashSet::new();
    for symptom in &scan.symptoms {
        if target.is_some_and(|target| {
            target.id == symptom.id
                || (target.task_id.is_some() && target.task_id == symptom.task_id)
        }) {
            continue;
        }
        seen.insert(symptom.id.clone());
    }
    seen.len().min(999) as u32
}

fn severity_rank(severity: &str) -> u8 {
    match severity {
        "root" => 0,
        "flag" => 1,
        "contributing" => 2,
        "missing_evidence" => 3,
        _ => 4,
    }
}

fn push_evidence(list: &mut Vec<DiagnosisEvidence>, evidence: DiagnosisEvidence) {
    if list.len() >= MAX_EVIDENCE {
        return;
    }
    if !list.iter().any(|current| {
        current.kind == evidence.kind
            && current.reference == evidence.reference
            && current.hash == evidence.hash
            && current.event_seq == evidence.event_seq
    }) {
        list.push(evidence);
    }
}

fn agent_ref(payload: &Value) -> AgentRef {
    AgentRef {
        id: text(payload, "agent_id").map(str::to_string),
        name: text(payload, "agent_name").map(str::to_string),
        role: text(payload, "agent_role")
            .or_else(|| text(payload, "role"))
            .map(str::to_string),
        task_id: text(payload, "task_id").map(str::to_string),
        identity_id: text(payload, "identity_id").map(str::to_string),
    }
}

fn agent_key(agent: &AgentRef) -> Option<String> {
    agent
        .id
        .clone()
        .or_else(|| agent.name.clone())
        .filter(|value| !value.is_empty())
}

fn artifact_ids_from_input(payload: &Value) -> Vec<String> {
    let Some(input) = payload.get("input") else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    if let Some(id) = input.get("artifact_id").and_then(Value::as_str) {
        ids.push(id.to_string());
    }
    if let Some(values) = input.get("artifact_ids").and_then(Value::as_array) {
        for value in values.iter().filter_map(Value::as_str).take(16) {
            ids.push(value.to_string());
        }
    }
    ids
}

fn string_array(payload: &Value, key: &str, limit: usize) -> Vec<String> {
    payload
        .get(key)
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .take(limit)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn text<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn node_id(kind: &str, value: &str) -> String {
    let value = truncate_ref(value.trim(), 160);
    format!("{kind}:{value}")
}

fn truncate_ref(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        value.chars().take(max).collect()
    }
}

fn is_hex_hash(value: &str) -> bool {
    let value = value.trim();
    (7..=64).contains(&value.len()) && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// Extract bounded hexadecimal hash tokens without retaining surrounding
/// prose. This is the only content-derived operation in the module: it copies
/// hash-shaped tokens, never summaries, commands, or output.
fn hash_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars().take(16_000) {
        if ch.is_ascii_hexdigit() {
            current.push(ch.to_ascii_lowercase());
        } else {
            if (12..=64).contains(&current.len()) && !tokens.contains(&current) {
                tokens.push(current.clone());
            }
            current.clear();
            if tokens.len() >= 32 {
                return tokens;
            }
        }
    }
    if (12..=64).contains(&current.len()) && !tokens.contains(&current) {
        tokens.push(current);
    }
    tokens
}

fn hash_matches(cited: &str, evidence: &str) -> bool {
    let cited = cited.trim().to_ascii_lowercase();
    let evidence = evidence.trim().to_ascii_lowercase();
    cited.len() >= 12 && (evidence.starts_with(&cited) || cited.starts_with(&evidence))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
