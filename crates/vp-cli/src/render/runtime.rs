//! Human renderers for LSP, scaling, and remote workspace surfaces.

use super::*;

pub(crate) fn lsp_status_lines(value: &Value) -> Option<Vec<String>> {
    let languages = value.get("languages")?.as_array()?;
    value.get("supported_languages")?;
    let mut lines = vec![format!(
        "code intelligence · {} · {} running · {} installed",
        value["root"].as_str().unwrap_or("?"),
        value["running"].as_u64().unwrap_or(0),
        value["installed"].as_u64().unwrap_or(0)
    )];
    for language in languages {
        let state = if language["running"].as_bool().unwrap_or(false) {
            "running"
        } else if language["installed"].as_bool().unwrap_or(false) {
            "installed"
        } else {
            "missing"
        };
        let server = language["server"].as_str().unwrap_or("—");
        let capabilities = language["capabilities"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "—".to_string());
        lines.push(format!(
            "  {:<12} {:<10} {:<20} {}",
            language["display"].as_str().unwrap_or("?"),
            state,
            server,
            capabilities
        ));
        if state == "missing"
            && let Some(hint) = language["install_hint"].as_str()
            && !hint.is_empty()
        {
            lines.push(format!("    {hint}"));
        }
    }
    Some(lines)
}

pub(crate) fn scaling_lines(value: &Value) -> Option<Vec<String>> {
    if let Some(decision) = value
        .get("decision")
        .filter(|decision| decision.is_object())
    {
        let mut lines = Vec::new();
        let session = value
            .get("session_id")
            .and_then(Value::as_str)
            .or_else(|| decision.get("session_id").and_then(Value::as_str))
            .unwrap_or("?");
        lines.push(format!(
            "scaling preview  {session}  action={}  Workers {}→{}  Labour {}→{}",
            decision
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("hold"),
            decision
                .get("current_workers")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("target_workers")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("current_labour")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("target_labour")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ));
        lines.push(format!(
            "  ready {} · running {} · active Workers {} · active Labour {} · revision {} · applied {}",
            decision
                .get("ready_tasks")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("running_tasks")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("active_workers")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("active_labour")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("plan_revision")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            decision
                .get("applied")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        ));
        if let Some(reasons) = decision.get("reasons").and_then(Value::as_array) {
            lines.push(format!(
                "  reasons: {}",
                reasons
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
        if let Some(hash) = decision.get("inputs_hash").and_then(Value::as_str) {
            let prefix = hash.get(..12).unwrap_or(hash);
            lines.push(format!("  inputs {prefix}…"));
        }
        if let Some(evidence) = decision.get("manager_evidence").and_then(Value::as_str) {
            lines.push(format!("  manager evidence: {evidence}"));
        }
        return Some(lines);
    }
    if value.get("global_worker_cap").is_some()
        && let Some(projects) = value.get("projects").and_then(Value::as_array)
    {
        let mut lines = vec![format!(
            "scaling  global Workers {}/{} available · Labour {}/{} available",
            value
                .get("global_worker_available")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value
                .get("global_worker_cap")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value
                .get("global_labour_available")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value
                .get("global_labour_cap")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )];
        if projects.is_empty() {
            lines.push("  no projects".to_string());
            return Some(lines);
        }
        for project in projects {
            let name = project
                .get("project_name")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let policy = project.get("policy").unwrap_or(&Value::Null);
            lines.push(format!(
                "{name}  scaling={}  Workers {}-{}  Labour {}-{}  threshold {}  cooldown {}s  step {}  budget {}",
                if policy
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    "on"
                } else {
                    "off"
                },
                policy
                    .get("min_workers")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("max_workers")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("min_labour")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("max_labour")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("expand_ready_threshold")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("cooldown_secs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("max_step")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                policy
                    .get("budget_headroom_ratio")
                    .and_then(Value::as_f64)
                    .map(|ratio| format!("≥{:.0}%", ratio * 100.0))
                    .unwrap_or_else(|| "off".to_string())
            ));
            for session in project
                .get("sessions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let latest = session.get("latest").unwrap_or(&Value::Null);
                let action = latest
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("none");
                lines.push(format!(
                    "  {}  {:<10}  rev {}  tasks {}/{} ready  slots {}W/{}L  active {}W/{}L  latest {}  {}",
                    session
                        .get("session_id")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                    session
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                    session
                        .get("plan_revision")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("ready_tasks")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("plan_tasks")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("current_workers")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("current_labour")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("active_workers")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    session
                        .get("active_labour")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    action,
                    session
                        .get("goal")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                ));
                if latest.is_object()
                    && let Some(reasons) = latest.get("reasons").and_then(Value::as_array)
                    && !reasons.is_empty()
                {
                    lines.push(format!(
                        "    {}",
                        reasons
                            .iter()
                            .filter_map(Value::as_str)
                            .take(6)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    ));
                }
            }
        }
        return Some(lines);
    }
    if let Some(policy) = value
        .get("policy")
        .filter(|policy| policy.get("max_workers").is_some() && policy.get("max_labour").is_some())
    {
        let mut lines = vec![format!(
            "scaling policy  {}  enabled={}",
            value
                .get("project_id")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            policy
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        )];
        lines.push(format!(
            "  Workers {}-{}  Labour {}-{}  threshold {}  critical delay {}s  idle {}s  cooldown {}s  step {}",
            policy
                .get("min_workers")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("max_workers")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("min_labour")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("max_labour")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("expand_ready_threshold")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("expand_critical_delay_secs")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("scale_down_idle_secs")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("cooldown_secs")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            policy
                .get("max_step")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        ));
        lines.push(format!(
            "  budget headroom: {}",
            policy
                .get("budget_headroom_ratio")
                .and_then(Value::as_f64)
                .map(|ratio| format!("≥{:.0}%", ratio * 100.0))
                .unwrap_or_else(|| "check disabled".to_string())
        ));
        return Some(lines);
    }
    None
}

pub(crate) fn remote_bootstrap_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("used_sudo").is_some()
        && value.get("sha256").is_some()
        && value.get("host").is_some()
    {
        let mut lines = vec![format!(
            "remote bootstrap {}  {}:{}  {}",
            if value["replaced"].as_bool().unwrap_or(false) {
                "replaced"
            } else {
                "installed"
            },
            value["host"].as_str().unwrap_or("?"),
            value["install_path"].as_str().unwrap_or("?"),
            value["helper_version"].as_str().unwrap_or("?")
        )];
        lines.push(format!(
            "  sha256 {}  bytes {}  protocol {}  target {}/{}  sudo {}",
            value["sha256"].as_str().unwrap_or("?"),
            value["bytes"].as_u64().unwrap_or(0),
            value["protocol_version"].as_u64().unwrap_or(0),
            value["target_os"].as_str().unwrap_or("?"),
            value["target_arch"].as_str().unwrap_or("?"),
            value["used_sudo"].as_bool().unwrap_or(true)
        ));
        lines.push(format!(
            "  risk {}  confirmation required  chunks {}  duration {}ms",
            value["risk"].as_str().unwrap_or("host_state"),
            value["chunks"].as_u64().unwrap_or(0),
            value["duration_ms"].as_u64().unwrap_or(0)
        ));
        if value["host_path_mismatch"].as_bool().unwrap_or(false) {
            lines.push(
                "  note: ExecutionHost.helper_path does not name the installed file; update the host config explicitly"
                    .to_string(),
            );
        }
        if let Some(caveat) = value["environment_caveat"].as_str() {
            lines.push(format!("  caveat: {caveat}"));
        }
        return Some(lines);
    }
    if value.get("configured").is_some() && value.get("configured_helper_path").is_some() {
        let mut lines = vec![format!(
            "remote bootstrap status for {}: configured={} path={}",
            value["project_id"].as_str().unwrap_or("?"),
            value["configured"].as_bool().unwrap_or(false),
            value["install_path"].as_str().unwrap_or("?")
        )];
        lines.push(format!(
            "  helper config {}  path matches install {}  risk {}",
            value["configured_helper_path"].as_str().unwrap_or("?"),
            value["path_matches_config"].as_bool().unwrap_or(false),
            value["risk"].as_str().unwrap_or("host_state")
        ));
        if let Some(record) = value.get("record").filter(|record| !record.is_null()) {
            lines.push(format!(
                "  installed {}  version {}  protocol {}  sha256 {}  target {}/{}",
                record["installed_at"].as_str().unwrap_or("?"),
                record["helper_version"].as_str().unwrap_or("?"),
                record["protocol_version"].as_u64().unwrap_or(0),
                record["sha256"].as_str().unwrap_or("?"),
                record["target_os"].as_str().unwrap_or("?"),
                record["target_arch"].as_str().unwrap_or("?")
            ));
        } else {
            lines.push("  no bootstrap record for this host".to_string());
        }
        if let Some(caveat) = value["environment_caveat"].as_str() {
            lines.push(format!("  caveat: {caveat}"));
        }
        return Some(lines);
    }
    None
}

pub(crate) fn remote_test_lines(value: &Value) -> Option<Vec<String>> {
    if let Some(evidence) = value
        .get("evidence")
        .filter(|evidence| evidence.get("digest").is_some())
    {
        let mut lines = vec![format!(
            "remote test {}  {}  {}:{}  {}",
            evidence["status"].as_str().unwrap_or("?"),
            evidence["profile"].as_str().unwrap_or("?"),
            evidence["host"].as_str().unwrap_or("?"),
            evidence["commit"].as_str().unwrap_or("?"),
            evidence["command"].as_str().unwrap_or("?")
        )];
        lines.push(format!(
            "  exit {}  duration {}ms  digest {}",
            evidence["exit_code"]
                .as_i64()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "none".to_string()),
            evidence["duration_ms"].as_u64().unwrap_or(0),
            evidence["digest"].as_str().unwrap_or("?")
        ));
        if let Some(output) = evidence["output_ref"].as_str() {
            lines.push(format!(
                "  output {}  sha256 {}  bytes {}  truncated {}",
                output,
                evidence["output_sha256"].as_str().unwrap_or("?"),
                evidence["output_bytes"].as_u64().unwrap_or(0),
                evidence["output_truncated"].as_bool().unwrap_or(false)
            ));
        }
        if value
            .get("supplemental")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            lines.push(
                "  supplemental: local Verifier and deterministic Integrator remain mandatory; the merge gate is unchanged"
                    .to_string(),
            );
        }
        if let Some(entry) = value.get("entry").filter(|entry| !entry.is_null()) {
            lines.push(format!(
                "  attached to queue entry {}  verifier {}  status {}",
                entry["id"].as_str().unwrap_or("?"),
                entry["verifier_approved"]
                    .as_bool()
                    .map(|approved| if approved { "approved" } else { "rejected" })
                    .unwrap_or("not yet run"),
                entry["status"].as_str().unwrap_or("?")
            ));
        }
        if let Some(caveat) = value["environment_caveat"].as_str() {
            lines.push(format!("  caveat: {caveat}"));
        }
        return Some(lines);
    }
    if value.get("passed").is_some()
        && value.get("timed_out").is_some()
        && value.get("evidence").is_some()
    {
        let mut lines = vec![format!(
            "remote test evidence for {}: {} total · {} passed · {} failed · {} timeout",
            value["project_id"].as_str().unwrap_or("?"),
            value["total"].as_u64().unwrap_or(0),
            value["passed"].as_u64().unwrap_or(0),
            value["failed"].as_u64().unwrap_or(0),
            value["timed_out"].as_u64().unwrap_or(0)
        )];
        if let Some(policy) = value.get("policy") {
            lines.push(format!(
                "  policy enabled={} default={} profiles={}",
                policy["enabled"].as_bool().unwrap_or(false),
                policy["default_profile"].as_str().unwrap_or("-"),
                policy["profiles"].as_array().map(Vec::len).unwrap_or(0)
            ));
        }
        for row in value["evidence"].as_array().cloned().unwrap_or_default() {
            lines.push(format!(
                "  {}  {}  {}  {}  digest {}",
                row["status"].as_str().unwrap_or("?"),
                row["profile"].as_str().unwrap_or("?"),
                row["commit"].as_str().unwrap_or("?"),
                row["command"].as_str().unwrap_or("?"),
                row["digest"]
                    .as_str()
                    .map(|digest| &digest[..digest.len().min(12)])
                    .unwrap_or("?")
            ));
        }
        lines.push(
            "  supplemental only: remote evidence never bypasses the local Verifier or deterministic Integrator"
                .to_string(),
        );
        return Some(lines);
    }
    if let Some(policy) = value
        .get("policy")
        .filter(|policy| policy.get("profiles").is_some())
    {
        let mut lines = vec![format!(
            "remote test policy for {}: enabled={} default={} timeout={}s output_cap={}B",
            value["project_id"].as_str().unwrap_or("?"),
            policy["enabled"].as_bool().unwrap_or(false),
            policy["default_profile"].as_str().unwrap_or("-"),
            policy["timeout_secs"].as_u64().unwrap_or(0),
            policy["output_cap_bytes"].as_u64().unwrap_or(0)
        )];
        for profile in policy["profiles"].as_array().cloned().unwrap_or_default() {
            lines.push(format!(
                "  {}  {}  {}",
                profile["name"].as_str().unwrap_or("?"),
                profile["kind"].as_str().unwrap_or("?"),
                profile["command"].as_str().unwrap_or("?")
            ));
        }
        return Some(lines);
    }
    None
}

pub(crate) fn remote_integration_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("removed_refs").is_some() && value.get("skipped").is_some() {
        let refs = value["removed_refs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let worktrees = value["removed_worktrees"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let skipped = value["skipped"].as_array().cloned().unwrap_or_default();
        let mut lines = vec![format!(
            "remote integration cleanup for {}: examined {} · removed {} ref(s) · {} worktree(s) · {} skipped",
            value["project_id"].as_str().unwrap_or("?"),
            value["entries_examined"].as_u64().unwrap_or(0),
            refs.len(),
            worktrees.len(),
            skipped.len()
        )];
        for reference in refs {
            if let Some(reference) = reference.as_str() {
                lines.push(format!("  removed {reference}"));
            }
        }
        for worktree in worktrees {
            if let Some(worktree) = worktree.as_str() {
                lines.push(format!("  removed worktree {worktree}"));
            }
        }
        for reason in skipped {
            if let Some(reason) = reason.as_str() {
                lines.push(format!("  skipped {reason}"));
            }
        }
        return Some(lines);
    }
    if let (Some(entry), Some(bundle), Some(verification)) = (
        value.get("entry"),
        value.get("bundle"),
        value.get("verification"),
    ) {
        let mut lines = Vec::new();
        lines.push(format!(
            "remote integration {}  {}  {}:{}",
            entry["status"].as_str().unwrap_or("?"),
            entry["id"].as_str().unwrap_or("?"),
            bundle["host"].as_str().unwrap_or("?"),
            bundle["branch"].as_str().unwrap_or("?")
        ));
        lines.push(format!(
            "  commit {}  bundle sha256 {}  bytes {}",
            entry["commit"].as_str().unwrap_or("?"),
            bundle["sha256"].as_str().unwrap_or("?"),
            bundle["bytes"].as_u64().unwrap_or(0)
        ));
        lines.push(format!(
            "  verifier required={} performed={} approved={}",
            verification["required"].as_bool().unwrap_or(false),
            verification["performed"].as_bool().unwrap_or(false),
            verification["approved"]
                .as_bool()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".into())
        ));
        if let Some(summary) = verification["summary"].as_str() {
            lines.push(format!("  verdict {summary}"));
        }
        lines.push(format!(
            "  imported_ref {}  refs_pruned {}",
            value["imported_ref"].as_str().unwrap_or("—"),
            value["refs_pruned"].as_bool().unwrap_or(false)
        ));
        if let Some(caveat) = value["environment_caveat"].as_str() {
            lines.push(format!("  caveat {caveat}"));
        }
        return Some(lines);
    }
    if let Some(policy) = value.get("policy")
        && let Some(entries) = value.get("entries").and_then(Value::as_array)
    {
        let mut lines = vec![format!(
            "remote integration policy enabled={} verifier_required={} max_bundle_bytes={} keep_refs={}",
            policy["enabled"].as_bool().unwrap_or(false),
            policy["require_verifier"].as_bool().unwrap_or(true),
            policy["max_bundle_bytes"].as_u64().unwrap_or(0),
            policy["keep_import_refs"].as_bool().unwrap_or(false)
        )];
        let hosts = policy["allowed_hosts"]
            .as_array()
            .map(|hosts| {
                hosts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        lines.push(format!(
            "  allowed hosts: {}",
            if hosts.is_empty() {
                "(none)".to_string()
            } else {
                hosts
            }
        ));
        lines.push(format!(
            "  queue total {} · pending {} · merged {} · conflicts {} · failed {} · refs retained {}",
            value["total"].as_u64().unwrap_or(0),
            value["pending"].as_u64().unwrap_or(0),
            value["merged"].as_u64().unwrap_or(0),
            value["conflicts"].as_u64().unwrap_or(0),
            value["failed"].as_u64().unwrap_or(0),
            value["retained_refs"].as_u64().unwrap_or(0)
        ));
        if entries.is_empty() {
            lines.push("  no remote queue entries".to_string());
        }
        for entry in entries {
            lines.push(format!(
                "  {}  {:<10}  {}  {}:{}  attempt {}  {}",
                entry["entry_id"].as_str().unwrap_or("?"),
                entry["status"].as_str().unwrap_or("?"),
                entry["commit"]
                    .as_str()
                    .unwrap_or("?")
                    .chars()
                    .take(12)
                    .collect::<String>(),
                entry["remote_host"].as_str().unwrap_or("?"),
                entry["remote_branch"].as_str().unwrap_or("?"),
                entry["attempt"].as_u64().unwrap_or(0),
                entry["imported_ref"].as_str().unwrap_or("—")
            ));
            if let Some(approved) = entry["verifier_approved"].as_bool() {
                lines.push(format!(
                    "    verifier {}: {}",
                    if approved { "approved" } else { "rejected" },
                    entry["verifier_summary"].as_str().unwrap_or("no summary")
                ));
            }
            if let Some(detail) = entry["detail"].as_str()
                && !detail.is_empty()
            {
                lines.push(format!("    {detail}"));
            }
        }
        if let Some(caveat) = value["environment_caveat"].as_str() {
            lines.push(format!("  caveat {caveat}"));
        }
        return Some(lines);
    }
    if let Some(policy) = value.get("policy")
        && value.get("project_id").is_some()
        && value.get("entries").is_none()
    {
        let hosts = policy["allowed_hosts"]
            .as_array()
            .map(|hosts| {
                hosts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        return Some(vec![
            format!(
                "remote integration policy for {} enabled={} verifier_required={}",
                value["project_id"].as_str().unwrap_or("?"),
                policy["enabled"].as_bool().unwrap_or(false),
                policy["require_verifier"].as_bool().unwrap_or(true)
            ),
            format!(
                "  max_bundle_bytes {} · keep_import_refs {} · allowed hosts {}",
                policy["max_bundle_bytes"].as_u64().unwrap_or(0),
                policy["keep_import_refs"].as_bool().unwrap_or(false),
                if hosts.is_empty() {
                    "(none)".to_string()
                } else {
                    hosts
                }
            ),
        ]);
    }
    None
}

/// Human-readable session reproduction manifest.
pub(crate) fn repro_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("schema").and_then(Value::as_str) != Some("verlinpark.session_repro/v1") {
        return None;
    }
    let session_id = value.get("session_id").and_then(Value::as_str)?;
    let prompt = value.get("prompt_prefix").filter(|value| value.is_object());
    let compatibility = value.get("compatibility").filter(|value| value.is_object());
    let budgets = value.get("budgets").filter(|value| value.is_object());
    let counts = value.get("counts").filter(|value| value.is_object());

    let mut lines = vec![format!(
        "repro: session={session_id} project={} status={} generated={}",
        value
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        value
            .get("session_status")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        value
            .get("generated_at")
            .and_then(Value::as_str)
            .unwrap_or("?")
    )];
    lines.push(format!(
        "  branch={} base={} head={} prompt_layout={} provider={}",
        value
            .get("branch")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("-"),
        short_repro_hash(value.get("base_commit")),
        short_repro_hash(value.get("worktree_head")),
        value
            .get("prompt_layout")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        value
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("unconfigured")
    ));
    if let Some(compatibility) = compatibility {
        lines.push(format!(
            "  runtime: compatibility={} plan_revision={} migration_required={}",
            compatibility
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            compatibility
                .get("plan_revision")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string()),
            compatibility
                .get("migration_required")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        ));
    }
    if let Some(prompt) = prompt {
        lines.push(format!(
            "  prompt: prefix={} epoch={} bundle={} tools={} mcp={} preamble~{}tok",
            short_repro_hash(prompt.get("prompt_prefix_hash")),
            short_repro_hash(prompt.get("cache_epoch")),
            prompt
                .get("tool_bundle")
                .and_then(Value::as_str)
                .unwrap_or("-"),
            repro_number(prompt.get("tool_count")),
            repro_number(prompt.get("mcp_tool_count")),
            repro_number(prompt.get("preamble_tokens_estimate"))
        ));
        lines.push(format!(
            "    core={} project={} tools={} volatile={}",
            short_repro_hash(prompt.get("core_hash")),
            short_repro_hash(prompt.get("project_hash")),
            short_repro_hash(prompt.get("tools_hash")),
            short_repro_hash(prompt.get("volatile_hash"))
        ));
    }
    if let Some(roles) = value.get("role_models").and_then(Value::as_array) {
        for role in roles.iter().take(6) {
            let Some(name) = role.get("role").and_then(Value::as_str) else {
                continue;
            };
            lines.push(format!(
                "  role {name}: model={} prices={}",
                role.get("model").and_then(Value::as_str).unwrap_or("unset"),
                if role
                    .get("prices_configured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    "configured"
                } else {
                    "missing"
                }
            ));
        }
    }
    if let Some(budgets) = budgets {
        lines.push(format!(
            "  budgets: tokens={} usd={} time={}s unlimited={}",
            repro_number(budgets.get("token_budget")),
            repro_number(budgets.get("cost_budget_usd")),
            repro_number(budgets.get("time_budget_secs")),
            budgets
                .get("unlimited")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        ));
    }
    if let Some(counts) = counts {
        lines.push(format!(
            "  counts: events={} usage={} artifacts={}",
            repro_number(counts.get("events")),
            repro_number(counts.get("usage_entries")),
            repro_number(counts.get("artifacts"))
        ));
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings.iter().take(12) {
            if let Some(warning) = warning.as_str() {
                lines.push(format!("  warning: {warning}"));
            }
        }
    }
    lines.push("  inputs only; not a deterministic replay".to_string());
    Some(lines)
}

fn short_repro_hash(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|value| value.chars().take(12).collect::<String>())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

fn repro_number(value: Option<&Value>) -> String {
    value
        .and_then(|value| {
            value
                .as_u64()
                .map(|value| value.to_string())
                .or_else(|| value.as_f64().map(|value| format!("{value:.4}")))
        })
        .unwrap_or_else(|| "-".to_string())
}

/// Read-only deliberation and team health ledger.
pub(crate) fn insight_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("schema").and_then(Value::as_str) != Some("verlinpark.session_insight/v1") {
        return None;
    }
    let session_id = value.get("session_id").and_then(Value::as_str)?;
    let deliberation = value.get("deliberation").filter(|value| value.is_object());
    let team = value.get("team").filter(|value| value.is_object());
    let mut lines = vec![format!(
        "insight: session={session_id} project={} events={} tools={} advisory={}",
        value
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        repro_number(value.get("event_count")),
        repro_number(value.get("tool_calls")),
        value
            .get("advisory_only")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    )];
    if let Some(deliberation) = deliberation {
        lines.push(format!(
            "  deliberation: roundtables={} rounds={} managers={} scouts={} progress={} assessment={}",
            repro_number(deliberation.get("roundtable_events")),
            repro_number(deliberation.get("roundtable_rounds")),
            repro_number(deliberation.get("roundtable_managers")),
            repro_number(deliberation.get("scout_completed")),
            repro_number(deliberation.get("progress_rounds")),
            deliberation
                .get("progress_assessment")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ));
        lines.push(format!(
            "    manager/scout tokens={} cost={} share={}",
            repro_number(deliberation.get("deliberation_tokens")),
            repro_usd(deliberation.get("deliberation_cost_usd")),
            repro_percent(deliberation.get("deliberation_token_share"))
        ));
        if let Some(receipts) = deliberation.get("round_receipts").and_then(Value::as_array)
            && !receipts.is_empty()
        {
            lines.push(format!(
                    "  round receipts: {} rounds · new={} repeated={} · tokens={} cost={} repeated_tokens={} tokens/changed={} · plan_after_last={}",
                    repro_number(deliberation.get("receipt_rounds")),
                    repro_number(deliberation.get("rounds_with_new_proposals")),
                    repro_number(deliberation.get("repeated_proposal_rounds")),
                    repro_number(deliberation.get("receipt_tokens")),
                    repro_usd(deliberation.get("receipt_cost_usd")),
                    repro_number(deliberation.get("repeated_round_tokens")),
                    repro_number(deliberation.get("tokens_per_changed_round")),
                    deliberation
                        .get("plan_submitted_after_last_round")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                ));
            for receipt in receipts.iter().take(10) {
                let tokens = receipt
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .saturating_add(
                        receipt
                            .get("output_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    );
                lines.push(format!(
                        "    r{} managers={} chars={} changed={} tokens={} cost={} plan_after={} hash={}",
                        repro_number(receipt.get("round")),
                        repro_number(receipt.get("managers")),
                        repro_number(receipt.get("position_chars")),
                        receipt
                            .get("changed_from_previous")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        tokens,
                        repro_usd(receipt.get("cost_usd")),
                        receipt
                            .get("plan_submitted_after")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        short_repro_hash(receipt.get("proposal_set_hash"))
                    ));
            }
        }
        if let Some(observations) = deliberation.get("observations").and_then(Value::as_array) {
            for observation in observations.iter().take(8) {
                if let Some(observation) = observation.as_str() {
                    lines.push(format!("    · {observation}"));
                }
            }
        }
    }
    if let Some(team) = team {
        lines.push(format!(
            "  team: merged={} failed={} blocked={} retries={} verifier=+{}/-{} conflicts={} cost/merged={}",
            repro_number(team.get("merged_tasks")),
            repro_number(team.get("failed_tasks")),
            repro_number(team.get("blocked_tasks")),
            repro_number(team.get("retries")),
            repro_number(team.get("verifier_approvals")),
            repro_number(team.get("verifier_rejections")),
            repro_number(team.get("merge_conflicts")),
            repro_usd(team.get("cost_per_merged_task_usd"))
        ));
        if let Some(flags) = team.get("health_flags").and_then(Value::as_array) {
            for flag in flags.iter().take(8) {
                if let Some(flag) = flag.as_str() {
                    lines.push(format!("    ! {flag}"));
                }
            }
        }
    }
    if let Some(proposals) = value.get("proposals").and_then(Value::as_array)
        && !proposals.is_empty()
    {
        lines.push(format!(
            "  proposals: {} (operator approval required; none auto-applied)",
            proposals.len()
        ));
        for proposal in proposals.iter().take(8) {
            lines.push(format!(
                "    [{}] {} — {}",
                proposal["risk"].as_str().unwrap_or("?"),
                proposal["title"].as_str().unwrap_or("?"),
                proposal["rationale"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings.iter().take(8) {
            if let Some(warning) = warning.as_str() {
                lines.push(format!("  warning: {warning}"));
            }
        }
    }
    lines.push("  advisory only; this ledger does not approve or change work".to_string());
    Some(lines)
}

/// Read-only recipe candidates.
pub(crate) fn recipe_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("schema").and_then(Value::as_str) != Some("verlinpark.session_recipes/v1") {
        return None;
    }
    let session_id = value.get("session_id").and_then(Value::as_str)?;
    let mut lines = vec![format!(
        "recipes: session={session_id} scanned={} truncated={} min_support={} candidates={}",
        repro_number(value.get("scanned_tool_calls")),
        value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        repro_number(value.get("min_support")),
        value
            .get("candidates")
            .and_then(Value::as_array)
            .map(|rows| rows.len().to_string())
            .unwrap_or_else(|| "0".to_string())
    )];
    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        for (index, candidate) in candidates.iter().take(20).enumerate() {
            let steps = candidate
                .get("steps")
                .and_then(Value::as_array)
                .map(|steps| {
                    steps
                        .iter()
                        .map(|step| {
                            let tool = step.get("tool").and_then(Value::as_str).unwrap_or("?");
                            let keys = step
                                .get("argument_keys")
                                .and_then(Value::as_array)
                                .map(|keys| {
                                    keys.iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(",")
                                })
                                .unwrap_or_default();
                            if keys.is_empty() {
                                tool.to_string()
                            } else {
                                format!("{tool}({keys})")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" → ")
                })
                .unwrap_or_default();
            lines.push(format!(
                "  [{}] support={} score={} seq={} roles={}",
                index + 1,
                repro_number(candidate.get("support")),
                repro_number(candidate.get("score")),
                repro_number(candidate.get("first_seq")),
                candidate
                    .get("roles")
                    .and_then(Value::as_array)
                    .map(|roles| {
                        roles
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default()
            ));
            lines.push(format!("      {steps}"));
        }
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings.iter().take(8) {
            if let Some(warning) = warning.as_str() {
                lines.push(format!("  warning: {warning}"));
            }
        }
    }
    lines.push("  proposals only; nothing was registered".to_string());
    Some(lines)
}

fn repro_usd(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_f64)
        .map(|value| format!("${value:.4}"))
        .unwrap_or_else(|| "-".to_string())
}

fn repro_percent(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_f64)
        .map(|value| format!("{:.1}%", value * 100.0))
        .unwrap_or_else(|| "-".to_string())
}

/// Read-only source freshness audit.
pub(crate) fn source_freshness_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("volatile_days").is_none() || value.get("advisory_only").is_none() {
        return None;
    }
    let sources = value.get("sources").and_then(Value::as_array)?;
    let mut lines = vec![format!(
        "source freshness · project={} · total={} volatile={} stable={} immutable={} stale={} unknown_age={} missing_uri={} truncated={}",
        value["project_id"].as_str().unwrap_or("?"),
        value["total_sources"].as_u64().unwrap_or(0),
        value["volatile_sources"].as_u64().unwrap_or(0),
        value["stable_sources"].as_u64().unwrap_or(0),
        value["immutable_sources"].as_u64().unwrap_or(0),
        value["stale_sources"].as_u64().unwrap_or(0),
        value["unknown_age_sources"].as_u64().unwrap_or(0),
        value["missing_uri_sources"].as_u64().unwrap_or(0),
        value["truncated"].as_bool().unwrap_or(false),
    )];
    for source in sources.iter().take(100) {
        let stale = match source["stale"].as_bool() {
            Some(true) => "STALE",
            Some(false) => "fresh",
            None => "age?",
        };
        lines.push(format!(
            "  {:<5} {:<9} age={}d/{}d  {:<8} {}  ({})",
            stale,
            source["freshness_class"].as_str().unwrap_or("?"),
            source["age_days"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string()),
            source["threshold_days"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            source["kind"].as_str().unwrap_or("?"),
            source["title"].as_str().unwrap_or(""),
            source["source_id"].as_str().unwrap_or("?"),
        ));
    }
    if sources.len() > 100 {
        lines.push(format!("  … {} more source(s)", sources.len() - 100));
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings.iter().filter_map(Value::as_str) {
            lines.push(format!("  warning: {warning}"));
        }
    }
    Some(lines)
}

/// Project claim ledger and lifecycle results.
pub(crate) fn claim_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("superseded").is_some() && value.get("replacement").is_some() {
        let old = &value["superseded"];
        let new = &value["replacement"];
        return Some(vec![
            format!(
                "claim superseded: {} ({}) -> {} ({})",
                old["id"].as_str().unwrap_or("?"),
                old["status"].as_str().unwrap_or("?"),
                new["id"].as_str().unwrap_or("?"),
                new["status"].as_str().unwrap_or("?")
            ),
            format!(
                "  key={} replacement_supersedes={}",
                new["key"].as_str().unwrap_or("?"),
                new["supersedes"]
                    .as_array()
                    .map(|rows| rows
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default()
            ),
        ]);
    }
    if let Some(claims) = value.get("claims").and_then(Value::as_array)
        && value.get("counts").is_some()
        && value.get("project_id").is_some()
    {
        let counts = &value["counts"];
        let mut lines = vec![format!(
            "claims: project={} total={} active={} stale={} superseded={} archived={} unverified={} expiring_soon={} source_stale={} truncated={}",
            value["project_id"].as_str().unwrap_or("?"),
            counts["total"].as_u64().unwrap_or(0),
            counts["active"].as_u64().unwrap_or(0),
            counts["stale"].as_u64().unwrap_or(0),
            counts["superseded"].as_u64().unwrap_or(0),
            counts["archived"].as_u64().unwrap_or(0),
            counts["unverified"].as_u64().unwrap_or(0),
            counts["expiring_soon"].as_u64().unwrap_or(0),
            counts["source_stale"].as_u64().unwrap_or(0),
            value["truncated"].as_bool().unwrap_or(false),
        )];
        for claim in claims.iter().take(100) {
            let stale = if claim["stale"].as_bool().unwrap_or(false) {
                "STALE"
            } else {
                "     "
            };
            lines.push(format!(
                "  {} {:<10} {:<10} key={} valid_until={} source={}  {}",
                stale,
                claim["status"].as_str().unwrap_or("?"),
                claim["confidence"].as_str().unwrap_or("?"),
                claim["key"].as_str().unwrap_or("?"),
                claim["valid_until"].as_str().unwrap_or("-"),
                match claim["source_stale"].as_bool() {
                    Some(true) => "stale",
                    Some(false) => "fresh",
                    None => "-",
                },
                claim["statement"].as_str().unwrap_or("")
            ));
        }
        if claims.len() > 100 {
            lines.push(format!("  … {} more claim(s)", claims.len() - 100));
        }
        if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
            for warning in warnings.iter().filter_map(Value::as_str) {
                lines.push(format!("  warning: {warning}"));
            }
        }
        return Some(lines);
    }
    if let Some(conflicts) = value.get("conflicts").and_then(Value::as_array)
        && value.get("counts").is_some()
        && value.get("active_claims").is_some()
    {
        let counts = &value["counts"];
        let mut lines = vec![format!(
            "claim conflicts: project={} active={}/{} keys_with_multiple={} duplicate_groups={} competing_groups={} truncated={}",
            value["project_id"].as_str().unwrap_or("?"),
            value["active_claims"].as_u64().unwrap_or(0),
            value["total_claims"].as_u64().unwrap_or(0),
            counts["keys_with_multiple_active"].as_u64().unwrap_or(0),
            counts["duplicate_groups"].as_u64().unwrap_or(0),
            counts["competing_groups"].as_u64().unwrap_or(0),
            value["truncated"].as_bool().unwrap_or(false)
        )];
        for group in conflicts.iter().take(50) {
            lines.push(format!(
                "  [{}] key={} claims={} newest={}",
                group["kind"].as_str().unwrap_or("?"),
                group["key"].as_str().unwrap_or("?"),
                group["claims"]
                    .as_array()
                    .map(|rows| rows.len().to_string())
                    .unwrap_or_else(|| "0".to_string()),
                group["newest_at"].as_str().unwrap_or("?")
            ));
            for claim in group["claims"].as_array().into_iter().flatten().take(5) {
                lines.push(format!(
                    "      {} {:<10} {:<7} stale={} source_stale={}  {}",
                    claim["id"].as_str().unwrap_or("?"),
                    claim["status"].as_str().unwrap_or("?"),
                    claim["confidence"].as_str().unwrap_or("?"),
                    claim["stale"].as_bool().unwrap_or(false),
                    match claim["source_stale"].as_bool() {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "-",
                    },
                    claim["statement"].as_str().unwrap_or("")
                ));
            }
        }
        if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
            for warning in warnings.iter().filter_map(Value::as_str) {
                lines.push(format!("  warning: {warning}"));
            }
        }
        lines.push(
            "  grouping is by operator key, not semantic contradiction detection".to_string(),
        );
        return Some(lines);
    }
    if value.get("claim_id").is_some()
        && value.get("events").is_some()
        && value.get("truncated").is_some()
    {
        let events = value["events"].as_array()?;
        let mut lines = vec![format!(
            "claim history: {} · project={} · {} event(s) · truncated={}",
            value["claim_id"].as_str().unwrap_or("?"),
            value["project_id"].as_str().unwrap_or("?"),
            events.len(),
            value["truncated"].as_bool().unwrap_or(false)
        )];
        for event in events.iter().take(50) {
            lines.push(format!(
                "  #{} {:<12} {}  {}",
                event["id"].as_u64().unwrap_or(0),
                event["kind"].as_str().unwrap_or("?"),
                event["created_at"].as_str().unwrap_or("?"),
                event["payload"]
                    .as_object()
                    .map(|payload| {
                        payload
                            .iter()
                            .take(4)
                            .map(|(key, value)| {
                                format!("{key}={}", value.as_str().unwrap_or(&value.to_string()))
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default()
            ));
        }
        if events.len() > 50 {
            lines.push(format!("  … {} more event(s)", events.len() - 50));
        }
        return Some(lines);
    }
    if value.get("claim_id").is_some()
        && value.get("checked").is_some()
        && value.get("reason").is_some()
    {
        let found = match value["found"].as_bool() {
            Some(true) => "found",
            Some(false) => "not found",
            None => "undetermined",
        };
        let mut lines = vec![format!(
            "claim check: {} · {} · checked={} · quote_chars={} scanned_chars={} chunks={}/{} truncated={}",
            value["claim_id"].as_str().unwrap_or("?"),
            found,
            value["checked"].as_bool().unwrap_or(false),
            value["quote_chars"].as_u64().unwrap_or(0),
            value["scanned_chars"].as_u64().unwrap_or(0),
            value["chunks_scanned"].as_u64().unwrap_or(0),
            value["total_chunks"].as_u64().unwrap_or(0),
            value["truncated"].as_bool().unwrap_or(false)
        )];
        lines.push(format!(
            "  reason={} source={} first_chunk={}",
            value["reason"].as_str().unwrap_or("?"),
            value["source_id"].as_str().unwrap_or("-"),
            value["first_chunk_no"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string())
        ));
        if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
            for warning in warnings.iter().filter_map(Value::as_str) {
                lines.push(format!("  warning: {warning}"));
            }
        }
        return Some(lines);
    }
    if value.get("key").is_some()
        && value.get("statement").is_some()
        && value.get("status").is_some()
        && value.get("id").is_some()
    {
        let claim = value;
        let mut lines = vec![format!(
            "claim: id={} key={} status={} stale={} confidence={}",
            claim["id"].as_str().unwrap_or("?"),
            claim["key"].as_str().unwrap_or("?"),
            claim["status"].as_str().unwrap_or("?"),
            claim["stale"].as_bool().unwrap_or(false),
            claim["confidence"].as_str().unwrap_or("?")
        )];
        lines.push(format!(
            "  source={} valid_until={} verified={}",
            claim["source_url"]
                .as_str()
                .or_else(|| claim["source_id"].as_str())
                .unwrap_or("-"),
            claim["valid_until"].as_str().unwrap_or("-"),
            claim["last_verified_at"].as_str().unwrap_or("-")
        ));
        lines.push(format!(
            "  source_freshness={} age_days={} stale={}",
            claim["source_freshness_class"].as_str().unwrap_or("-"),
            claim["source_age_days"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            match claim["source_stale"].as_bool() {
                Some(true) => "true",
                Some(false) => "false",
                None => "-",
            }
        ));
        lines.push(format!("  {}", claim["statement"].as_str().unwrap_or("")));
        return Some(lines);
    }
    None
}

/// Read-only recipe promotion preview.
pub(crate) fn recipe_preview_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("schema").and_then(Value::as_str) != Some("verlinpark.recipe_promotion/v1") {
        return None;
    }
    let mut lines = vec![format!(
        "recipe promotion: status={} auto_register={} requires_operator_approval={}",
        value["status"].as_str().unwrap_or("?"),
        value["auto_register"].as_bool().unwrap_or(false),
        value["requires_operator_approval"]
            .as_bool()
            .unwrap_or(true)
    )];
    if let Some(tools) = value.get("tools").and_then(Value::as_array) {
        for tool in tools {
            lines.push(format!(
                "  {:<24} known={} control={}  {}",
                tool["name"].as_str().unwrap_or("?"),
                tool["known"].as_bool().unwrap_or(false),
                tool["control"].as_bool().unwrap_or(false),
                tool["description"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(missing) = value.get("missing_tools").and_then(Value::as_array)
        && !missing.is_empty()
    {
        lines.push(format!(
            "  missing: {}",
            missing
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(control) = value.get("control_tools").and_then(Value::as_array)
        && !control.is_empty()
    {
        lines.push(format!(
            "  control: {}",
            control
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(reasons) = value.get("blocked_reasons").and_then(Value::as_array) {
        for reason in reasons.iter().filter_map(Value::as_str) {
            lines.push(format!("  blocked: {reason}"));
        }
    }
    if let Some(checklist) = value.get("checklist").and_then(Value::as_array) {
        for (index, item) in checklist.iter().filter_map(Value::as_str).enumerate() {
            lines.push(format!("  gate {}: {item}", index + 1));
        }
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings.iter().filter_map(Value::as_str) {
            lines.push(format!("  warning: {warning}"));
        }
    }
    lines.push("  preview only; nothing was registered or executed".to_string());
    Some(lines)
}
