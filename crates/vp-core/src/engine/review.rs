//! Read-only `session.review` evidence packet.
//!
//! The packet is regenerated on every call from existing projections and a
//! bounded event window. It appends no event, changes no plan/budget/approval/
//! effect/merge state, calls no provider, and never creates a session worktree.
//! Every section is composed independently so one missing source produces a
//! `partial`, `unavailable`, or `error` section instead of failing the call.

use super::*;

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;
use vp_protocol::diagnosis::SessionDiagnosisParams;
use vp_protocol::review::*;

const DIFF_FILE_CAP: usize = 200;
const DIFF_STAT_CAP: usize = 16 * 1024;
const TEST_CAP: usize = 50;
const VERIFIER_SCAN_LIMIT: u32 = 2_000;
const VERIFIER_CAP: usize = 20;
const MERGE_CAP: usize = 50;
const EFFECT_CAP: usize = 50;
const DIAGNOSIS_FINDING_CAP: usize = 16;
const DIAGNOSIS_EVIDENCE_CAP: usize = 12;
const DIAGNOSIS_CASCADE_CAP: usize = 24;
const ATTENTION_CAP: usize = 50;
const CONTRACT_DECISION_CAP: usize = 20;
const COMPATIBILITY_CHANGE_CAP: usize = 20;
const USAGE_ROLE_CAP: usize = 20;
const CITATION_MESSAGE_CAP: usize = 20;
const WARNING_CAP: usize = 12;
const GOAL_CAP: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
const DETAIL_CAP: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
const TEST_COMMAND_CAP: usize = 500;
const TASK_CAP: usize = 100;
const TASK_DEP_CAP: usize = 16;
const TASK_SCOPE_CAP: usize = 8;
const TASK_ACCEPTANCE_CAP: usize = 5;
const TASK_TITLE_CAP: usize = 200;
const TASK_DEPARTMENT_CAP: usize = 100;
const TASK_ERROR_CAP: usize = 300;
const TASK_TEXT_CAP: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;

struct GitSnapshot {
    head: Option<String>,
    branch: Option<String>,
    dirty: bool,
    head_committed_at: Option<String>,
    errors: Vec<String>,
}

struct GitDiff {
    stat: String,
    files: Vec<ReviewDiffFile>,
    total_files: usize,
    untracked: u32,
    patch: Option<String>,
    patch_bytes: usize,
    patch_truncated: bool,
}

impl Engine {
    /// Compose one bounded, read-only review packet.
    pub async fn session_review(&self, params: SessionReviewParams) -> Result<SessionReviewResult> {
        let store = self.store.clone();
        let requested_id = params.session_id.clone();
        let session = tokio::task::spawn_blocking(move || store.get_session(&requested_id))
            .await??
            .ok_or_else(|| anyhow!("session not found: {}", params.session_id))?;

        let patch_limit = params.max_patch_bytes.clamp(1, REVIEW_MAX_PATCH_BYTES) as usize;
        let diagnosis_limit = params
            .diagnosis_limit
            .clamp(REVIEW_MIN_DIAGNOSIS_LIMIT, REVIEW_MAX_DIAGNOSIS_LIMIT);
        let include_patch = params.include_patch;
        let generated_at = now_rfc3339();
        let imported = session.status == "imported";
        let mut warnings: Vec<String> = Vec::new();
        if imported {
            push_warning(
                &mut warnings,
                "imported sessions are read-only archives; diff and worktree evidence are partial"
                    .into(),
            );
        }

        let mut metadata_degraded = false;
        let plan_revision = match self.current_plan_revision(&session.id).await {
            Ok(revision) => revision,
            Err(error) => {
                metadata_degraded = true;
                push_warning(
                    &mut warnings,
                    format!(
                        "plan revision unavailable: {}",
                        bounded_detail(&error.to_string())
                    ),
                );
                0
            }
        };

        let task_result = self.task_queue(None, Some(session.id.clone())).await;
        let (tasks, task_queue_error) = match task_result {
            Ok(queue) => (Some(queue.tasks), None),
            Err(error) => {
                metadata_degraded = true;
                let detail = bounded_detail(&error.to_string());
                push_warning(&mut warnings, format!("task queue unavailable: {detail}"));
                (None, Some(detail))
            }
        };
        let (task_plan, task_plan_error) = match self.get_team_plan(&session.id).await {
            Ok(plan) => (plan, None),
            Err(error) => {
                metadata_degraded = true;
                let detail = bounded_detail(&error.to_string());
                push_warning(
                    &mut warnings,
                    format!("stored TeamPlan unavailable: {detail}"),
                );
                (None, Some(detail))
            }
        };
        let (task_total, task_completed, task_failed, task_blocked) = task_counts(tasks.as_deref());

        let event_count = {
            let store = self.store.clone();
            let id = session.id.clone();
            match tokio::task::spawn_blocking(move || store.event_count(&id)).await {
                Ok(Ok(count)) => count,
                Ok(Err(error)) => {
                    metadata_degraded = true;
                    push_warning(
                        &mut warnings,
                        format!(
                            "event count unavailable: {}",
                            bounded_detail(&error.to_string())
                        ),
                    );
                    0
                }
                Err(error) => {
                    metadata_degraded = true;
                    push_warning(
                        &mut warnings,
                        format!(
                            "event count unavailable: {}",
                            bounded_detail(&error.to_string())
                        ),
                    );
                    0
                }
            }
        };

        let worktree_path = session
            .worktree
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        let worktree_present = worktree_path.as_ref().is_some_and(|path| path.is_dir());
        let git = if worktree_present && !imported {
            let path = worktree_path.clone().expect("worktree path");
            tokio::task::spawn_blocking(move || read_git_snapshot(&path))
                .await
                .ok()
        } else {
            None
        };
        if !imported && !worktree_present {
            push_warning(
                &mut warnings,
                "session worktree is not present; diff and head evidence are partial".into(),
            );
        }
        let head_secs = git
            .as_ref()
            .and_then(|snapshot| snapshot.head_committed_at.as_deref())
            .and_then(rfc3339_secs);

        let snapshot = build_snapshot(
            &session,
            &git,
            imported,
            worktree_present,
            metadata_degraded,
            plan_revision,
            event_count,
            task_total,
            task_completed,
            task_failed,
            task_blocked,
        );
        if snapshot.status != section_status::OK
            && let Some(error) = &snapshot.error
        {
            push_warning(&mut warnings, bounded_detail(error));
        }

        let diff = build_diff(
            &session,
            &git,
            worktree_present,
            imported,
            include_patch,
            patch_limit,
        )
        .await;
        if diff.patch_truncated {
            push_warning(
                &mut warnings,
                format!(
                    "diff patch excerpt truncated to {} bytes",
                    diff.patch_limit_bytes
                ),
            );
        }
        if diff.files_truncated {
            push_warning(
                &mut warnings,
                format!(
                    "diff file list truncated to {DIFF_FILE_CAP} of {} changed paths",
                    diff.file_count
                ),
            );
        }

        let readiness = match self.session_readiness(&session.id).await {
            Ok(readiness) => Some(readiness),
            Err(error) => {
                push_warning(
                    &mut warnings,
                    format!(
                        "readiness unavailable: {}",
                        bounded_detail(&error.to_string())
                    ),
                );
                None
            }
        };

        let tests = self
            .review_tests(
                &session,
                head_secs,
                git.as_ref().and_then(|snapshot| snapshot.head.as_deref()),
                &mut warnings,
            )
            .await;
        let verifier = self
            .review_verifier(&session, head_secs, &mut warnings)
            .await;
        let merge = self.review_merge(&session, &mut warnings).await;
        let effects = self.review_effects(&session, &mut warnings).await;
        let diagnosis = self
            .review_diagnosis(&session, diagnosis_limit, &mut warnings)
            .await;
        let attention = self.review_attention(&session, &mut warnings).await;
        let contract = self.review_contract(&session, &mut warnings).await;
        let compatibility = self.review_compatibility(&session, &mut warnings).await;
        let budget = self.review_budget(&session, &mut warnings).await;
        let usage = self.review_usage(&session, &mut warnings).await;
        let cache = self.review_cache(&session, &mut warnings).await;
        let citations = self.review_citations(&session, &mut warnings).await;
        let summary = build_summary(
            &session,
            readiness.as_ref(),
            &tests,
            &verifier,
            &merge,
            &effects,
            &diagnosis,
            &attention,
        );
        let tasks_section = build_tasks(
            tasks.as_deref(),
            task_queue_error.as_deref(),
            task_plan.as_ref(),
            task_plan_error.as_deref(),
            &mut warnings,
        );

        if tests.count > 0 && tests.latest_test_passed == Some(false) {
            push_warning(
                &mut warnings,
                "the latest recorded test evidence failed".into(),
            );
        } else if tests.count == 0 {
            push_warning(&mut warnings, "no test-cache evidence is recorded".into());
        }
        if verifier.count == 0 {
            push_warning(
                &mut warnings,
                "no Verifier verdict evidence is recorded".into(),
            );
        } else if verifier.rejections > 0 {
            push_warning(
                &mut warnings,
                format!("{} Verifier rejection(s) are recorded", verifier.rejections),
            );
        }
        if merge.conflicts > 0 {
            push_warning(
                &mut warnings,
                format!("{} merge-queue conflict(s) are recorded", merge.conflicts),
            );
        }
        if effects.blocked {
            push_warning(
                &mut warnings,
                "unresolved effect receipts block merge until explicitly reconciled".into(),
            );
        }
        if diagnosis.other_failures > 0 {
            push_warning(
                &mut warnings,
                format!(
                    "{} additional failure symptom(s) are present in the diagnosis window",
                    diagnosis.other_failures
                ),
            );
        }
        if attention.pending_approvals > 0 {
            push_warning(
                &mut warnings,
                format!(
                    "{} approval request(s) still need operator attention",
                    attention.pending_approvals
                ),
            );
        }
        if attention.open_gates > 0 {
            push_warning(
                &mut warnings,
                format!("{} external gate(s) remain open", attention.open_gates),
            );
        }
        if compatibility.migration_required {
            push_warning(
                &mut warnings,
                "runtime compatibility requires an explicit plan migration".into(),
            );
        }
        if budget.unlimited {
            push_warning(
                &mut warnings,
                "session is unlimited; economic caps are bypassed by explicit opt-in".into(),
            );
        }
        if citations.dangling_key_count > 0 {
            push_warning(
                &mut warnings,
                format!(
                    "{} cited key(s) do not resolve to a recorded source",
                    citations.dangling_key_count
                ),
            );
        }
        if citations.unused_citation_count > 0 {
            push_warning(
                &mut warnings,
                format!(
                    "{} stored citation(s) were not referenced by any message",
                    citations.unused_citation_count
                ),
            );
        }

        let warnings_section = ReviewWarningsSection {
            status: section_status::OK.into(),
            warnings: warnings.iter().take(WARNING_CAP).cloned().collect(),
            truncated: warnings.len() > WARNING_CAP,
        };

        let review = SessionReview {
            schema: SESSION_REVIEW_SCHEMA.to_string(),
            generated_at,
            session_id: session.id.clone(),
            project_id: session.project_id.clone(),
            authority: SESSION_REVIEW_AUTHORITY.to_string(),
            not_authority_for: SESSION_REVIEW_NOT_AUTHORITY_FOR
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            snapshot,
            summary,
            diff,
            tests,
            verifier,
            merge,
            effects,
            diagnosis,
            attention,
            contract,
            compatibility,
            budget,
            usage,
            cache,
            citations,
            tasks: tasks_section,
            warnings: warnings_section,
        };
        let markdown = render_review_markdown(&review);
        Ok(SessionReviewResult { review, markdown })
    }
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    session: &Session,
    git: &Option<GitSnapshot>,
    imported: bool,
    worktree_present: bool,
    metadata_degraded: bool,
    plan_revision: u32,
    event_count: u64,
    task_total: u32,
    task_completed: u32,
    task_failed: u32,
    task_blocked: u32,
) -> ReviewSnapshotSection {
    let git_error = git
        .as_ref()
        .and_then(|snapshot| snapshot.errors.first())
        .map(|error| bounded_detail(error));
    let partial = imported || !worktree_present || metadata_degraded || git_error.is_some();
    ReviewSnapshotSection {
        status: if partial {
            section_status::PARTIAL.into()
        } else {
            section_status::OK.into()
        },
        error: if imported {
            Some("imported archive: worktree not restored".into())
        } else if !worktree_present {
            Some("session has no present worktree".into())
        } else if let Some(error) = git_error {
            Some(error)
        } else if metadata_degraded {
            Some("one or more snapshot metadata sources were unavailable".into())
        } else {
            None
        },
        session_status: session.status.clone(),
        goal: cap_text(&session.goal, GOAL_CAP, "…").0,
        branch: session.branch.clone(),
        base_commit: session.base_commit.clone(),
        worktree_head: git.as_ref().and_then(|snapshot| snapshot.head.clone()),
        actual_branch: git.as_ref().and_then(|snapshot| snapshot.branch.clone()),
        dirty: git.as_ref().is_some_and(|snapshot| snapshot.dirty),
        worktree_present,
        imported,
        prompt_layout: session.prompt_layout,
        plan_revision,
        task_total,
        task_completed,
        task_failed,
        task_blocked,
        event_count,
    }
}

async fn build_diff(
    session: &Session,
    git: &Option<GitSnapshot>,
    worktree_present: bool,
    imported: bool,
    include_patch: bool,
    patch_limit: usize,
) -> ReviewDiffSection {
    let mut section = ReviewDiffSection {
        status: section_status::OK.into(),
        branch: session.branch.clone().unwrap_or_default(),
        worktree: session.worktree.clone(),
        base_commit: session.base_commit.clone(),
        head_commit: git.as_ref().and_then(|snapshot| snapshot.head.clone()),
        patch_included: include_patch,
        patch_limit_bytes: patch_limit as u32,
        ..ReviewDiffSection::default()
    };
    if imported {
        section.status = section_status::PARTIAL.into();
        section.error = Some("imported archive: worktree not restored".into());
        return section;
    }
    if !worktree_present {
        section.status = section_status::PARTIAL.into();
        section.error = Some("session has no present worktree".into());
        return section;
    }
    let path = PathBuf::from(session.worktree.as_deref().unwrap_or_default());
    let base = session
        .base_commit
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    let result = tokio::task::spawn_blocking(move || {
        read_git_diff(&path, &base, include_patch, patch_limit)
    })
    .await;
    match result {
        Ok(Ok(diff)) => {
            section.stat = diff.stat;
            section.file_count = diff.total_files.min(u32::MAX as usize) as u32;
            section.files_truncated = diff.total_files > DIFF_FILE_CAP;
            section.files = diff.files;
            section.untracked_count = diff.untracked;
            section.patch = diff.patch;
            section.patch_bytes = diff.patch_bytes as u64;
            section.patch_truncated = diff.patch_truncated;
            if section.files_truncated || section.patch_truncated {
                section.status = section_status::PARTIAL.into();
            }
        }
        Ok(Err(error)) => {
            section.status = section_status::ERROR.into();
            section.error = Some(bounded_detail(&error.to_string()));
        }
        Err(error) => {
            section.status = section_status::ERROR.into();
            section.error = Some(bounded_detail(&error.to_string()));
        }
    }
    section
}

impl Engine {
    async fn review_tests(
        &self,
        session: &Session,
        head_secs: Option<i64>,
        head_commit: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> ReviewTestsSection {
        let now = now_rfc3339();
        let store = self.store.clone();
        let project_id = session.project_id.clone();
        let session_id = session.id.clone();
        let query_now = now.clone();
        let rows = tokio::task::spawn_blocking(move || {
            store.list_test_results(
                &project_id,
                Some(&session_id),
                None,
                None,
                true,
                TEST_CAP + 1,
                &query_now,
            )
        })
        .await;
        let rows = match rows {
            Ok(Ok(rows)) => rows,
            Ok(Err(error)) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("test-cache read failed: {detail}"));
                return ReviewTestsSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewTestsSection::default()
                };
            }
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("test-cache read failed: {detail}"));
                return ReviewTestsSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewTestsSection::default()
                };
            }
        };
        let total = rows.len();
        let latest_test = rows.first().map(|entry| {
            cap_text(
                &format!("{} {} · {}", entry.kind, entry.status, entry.created_at),
                200,
                "…",
            )
            .0
        });
        let latest_test_passed = rows.first().and_then(|entry| match entry.status.as_str() {
            "passed" => Some(true),
            "failed" | "error" => Some(false),
            _ => None,
        });
        let entries = rows
            .into_iter()
            .take(TEST_CAP)
            .map(|entry| {
                let expired = entry.is_expired_at(&now);
                let stale = expired
                    || head_secs.is_some_and(|commit| {
                        rfc3339_secs(&entry.created_at).is_some_and(|created| created < commit)
                    });
                ReviewTestEntry {
                    id: entry.id,
                    kind: entry.kind,
                    status: entry.status,
                    command: cap_text(&entry.command, TEST_COMMAND_CAP, "…").0,
                    created_at: entry.created_at,
                    expires_at: entry.expires_at,
                    expired,
                    stale,
                    duration_ms: entry.duration_ms,
                    exit_code: entry.exit_code,
                }
            })
            .collect::<Vec<_>>();
        if total > TEST_CAP {
            push_warning(
                warnings,
                format!("test-cache list truncated to {TEST_CAP} of {total} rows"),
            );
        }
        ReviewTestsSection {
            status: section_status::OK.into(),
            entries,
            count: u32_of(total),
            truncated: total > TEST_CAP,
            latest_test,
            latest_test_passed,
            latest_commit: head_commit.map(str::to_string),
            warnings: Vec::new(),
            ..ReviewTestsSection::default()
        }
    }

    async fn review_verifier(
        &self,
        session: &Session,
        head_secs: Option<i64>,
        warnings: &mut Vec<String>,
    ) -> ReviewVerifierSection {
        let store = self.store.clone();
        let session_id = session.id.clone();
        let rows = tokio::task::spawn_blocking(move || {
            let total = store.event_count_by_kind(&session_id, "agent.finished")?;
            let mut events = store.list_recent_events_by_kind(
                &session_id,
                "agent.finished",
                VERIFIER_SCAN_LIMIT,
            )?;
            events.reverse();
            Ok::<_, anyhow::Error>((total, events))
        })
        .await;
        let (total, events) = match rows {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("Verifier event scan failed: {detail}"));
                return ReviewVerifierSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    window_limit: VERIFIER_SCAN_LIMIT,
                    ..ReviewVerifierSection::default()
                };
            }
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("Verifier event scan failed: {detail}"));
                return ReviewVerifierSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    window_limit: VERIFIER_SCAN_LIMIT,
                    ..ReviewVerifierSection::default()
                };
            }
        };
        let scanned = events.len();
        let mut approvals = 0u32;
        let mut rejections = 0u32;
        let mut verdicts = Vec::new();
        for event in events {
            if event.payload.get("agent_role").and_then(Value::as_str) != Some("verifier") {
                continue;
            }
            let Some(approved) = event.payload.get("approved").and_then(Value::as_bool) else {
                continue;
            };
            if approved {
                approvals = approvals.saturating_add(1);
            } else {
                rejections = rejections.saturating_add(1);
            }
            let stale = head_secs.is_some_and(|commit| {
                rfc3339_secs(&event.created_at).is_some_and(|created| created < commit)
            });
            verdicts.push(ReviewVerifierVerdict {
                seq: event.seq,
                at: event.created_at,
                approved,
                summary: cap_text(
                    event
                        .payload
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    1_000,
                    "…",
                )
                .0,
                task_id: event
                    .payload
                    .get("task_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                agent_id: event
                    .payload
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                agent_name: event
                    .payload
                    .get("agent_name")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                source: event
                    .payload
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                remote_host: event
                    .payload
                    .get("remote_host")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                environment_caveat: event
                    .payload
                    .get("environment_caveat")
                    .and_then(Value::as_str)
                    .map(|value| cap_text(value, DETAIL_CAP, "…").0),
                stale,
            });
        }
        let filtered_total = verdicts.len();
        if filtered_total > VERIFIER_CAP {
            verdicts.drain(0..filtered_total - VERIFIER_CAP);
        }
        if total > u64::from(VERIFIER_SCAN_LIMIT) {
            push_warning(
                warnings,
                format!("Verifier scan examined {scanned} of {total} `agent.finished` events"),
            );
        }
        ReviewVerifierSection {
            status: section_status::OK.into(),
            count: u32_of(filtered_total),
            approvals,
            rejections,
            truncated: filtered_total > VERIFIER_CAP,
            scanned_events: u64::try_from(scanned).unwrap_or(u64::MAX),
            window_limit: VERIFIER_SCAN_LIMIT,
            verdicts,
            note: "Verifier verdict events are quoted evidence; they do not approve a merge or replace operator review."
                .to_string(),
            ..ReviewVerifierSection::default()
        }
    }

    async fn review_merge(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewMergeSection {
        let rows = match self.list_merge_queue(&session.id).await {
            Ok(rows) => rows,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("merge queue unavailable: {detail}"));
                return ReviewMergeSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewMergeSection::default()
                };
            }
        };
        let total = rows.len();
        let merged = rows.iter().filter(|entry| entry.status == "merged").count();
        let conflicts = rows
            .iter()
            .filter(|entry| entry.status == "conflict")
            .count();
        let failed = rows.iter().filter(|entry| entry.status == "failed").count();
        let pending = rows
            .iter()
            .filter(|entry| matches!(entry.status.as_str(), "queued" | "merging"))
            .count();
        let latest = rows.last();
        let latest_status = latest.map(|entry| entry.status.clone());
        let latest_detail = latest
            .and_then(|entry| entry.detail.as_deref())
            .map(|detail| cap_text(detail, DETAIL_CAP, "…").0);
        let entries = rows
            .iter()
            .skip(total.saturating_sub(MERGE_CAP))
            .map(|entry| ReviewMergeEntry {
                id: entry.id.clone(),
                task_id: entry.task_id.clone(),
                status: entry.status.clone(),
                attempt: entry.attempt,
                commit: entry.commit.clone(),
                base_commit: entry.base_commit.clone(),
                branch: entry.branch.clone(),
                source: entry.source.clone(),
                remote_host: entry.remote_host.clone(),
                detail: entry
                    .detail
                    .as_deref()
                    .map(|detail| cap_text(detail, DETAIL_CAP, "…").0),
                created_at: entry.created_at.clone(),
                updated_at: entry.updated_at.clone(),
            })
            .collect::<Vec<_>>();
        if total > MERGE_CAP {
            push_warning(
                warnings,
                format!("merge queue truncated to {MERGE_CAP} of {total} rows"),
            );
        }
        let entry_count = u32_of(entries.len());
        ReviewMergeSection {
            status: section_status::OK.into(),
            entries,
            count: entry_count,
            total: u32_of(total),
            truncated: total > MERGE_CAP,
            latest_status,
            latest_detail,
            merged: u32_of(merged),
            conflicts: u32_of(conflicts),
            failed: u32_of(failed),
            pending: u32_of(pending),
            ..ReviewMergeSection::default()
        }
    }

    async fn review_effects(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewEffectsSection {
        let result = match self
            .session_effects(&session.id, None, false, EFFECT_CAP as u32)
            .await
        {
            Ok(result) => result,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("effect receipts unavailable: {detail}"));
                return ReviewEffectsSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewEffectsSection::default()
                };
            }
        };
        let unresolved = result
            .receipts
            .iter()
            .take(EFFECT_CAP)
            .map(|receipt| ReviewEffectEntry {
                id: receipt.id.clone(),
                state: receipt.state.as_str().to_string(),
                tool: receipt.tool.clone(),
                target: cap_text(&receipt.target.label(), DETAIL_CAP, "…").0,
                task_id: receipt.task_id.clone(),
                created_at: receipt.created_at.clone(),
                resolved_at: receipt.resolved_at.clone(),
            })
            .collect::<Vec<_>>();
        if result.truncated || result.receipts.len() > EFFECT_CAP {
            push_warning(
                warnings,
                "effect receipt list is bounded; older unresolved rows may be outside the window"
                    .into(),
            );
        }
        ReviewEffectsSection {
            status: section_status::OK.into(),
            enabled: result.policy.enabled,
            blocked: result.blocked,
            block_reason: result.block_reason,
            counts: result.counts,
            unresolved,
            truncated: result.truncated,
            ..ReviewEffectsSection::default()
        }
    }

    async fn review_diagnosis(
        &self,
        session: &Session,
        diagnosis_limit: u32,
        warnings: &mut Vec<String>,
    ) -> ReviewDiagnosisSection {
        let report = match self
            .session_diagnosis(SessionDiagnosisParams {
                session_id: session.id.clone(),
                target_task_id: None,
                limit: Some(diagnosis_limit),
                include_graph: false,
            })
            .await
        {
            Ok(report) => report,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("diagnosis unavailable: {detail}"));
                return ReviewDiagnosisSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewDiagnosisSection::default()
                };
            }
        };
        let total_findings = report.findings.len();
        let total_cascade = report.cascade.len();
        let mut findings = report.findings;
        for finding in &mut findings {
            finding.evidence.truncate(DIAGNOSIS_EVIDENCE_CAP);
        }
        findings.truncate(DIAGNOSIS_FINDING_CAP);
        let mut earliest = report.earliest;
        if let Some(finding) = &mut earliest {
            finding.evidence.truncate(DIAGNOSIS_EVIDENCE_CAP);
        }
        let mut responsible_agents = report.responsible_agents;
        responsible_agents.truncate(DIAGNOSIS_CASCADE_CAP);
        let mut cascade = report.cascade;
        cascade.truncate(DIAGNOSIS_CASCADE_CAP);
        let mut section_warnings = report
            .warnings
            .into_iter()
            .take(WARNING_CAP)
            .map(|warning| cap_text(&warning, DETAIL_CAP, "…").0)
            .collect::<Vec<_>>();
        let truncated = report.truncated
            || total_findings > DIAGNOSIS_FINDING_CAP
            || total_cascade > DIAGNOSIS_CASCADE_CAP;
        if truncated {
            section_warnings.push("diagnosis findings or cascade were truncated".into());
            push_warning(
                warnings,
                "diagnosis findings or cascade were truncated".into(),
            );
        }
        ReviewDiagnosisSection {
            status: section_status::OK.into(),
            diagnosis_status: report.status,
            target: report.target,
            earliest,
            findings,
            responsible_agents,
            cascade,
            other_failures: report.other_failures,
            truncated,
            warnings: section_warnings,
            ..ReviewDiagnosisSection::default()
        }
    }

    async fn review_attention(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewAttentionSection {
        let mut section = ReviewAttentionSection {
            status: section_status::OK.into(),
            ..ReviewAttentionSection::default()
        };
        let approvals = self.list_approvals(Some(session.id.clone())).await;
        let gates = self
            .list_gates(&session.id, Some("open"), Some(ATTENTION_CAP as u32))
            .await;
        let mut errors: Vec<String> = Vec::new();
        match approvals {
            Ok(rows) => {
                section.total_approvals = u32_of(rows.len());
                let pending = rows
                    .iter()
                    .filter(|approval| approval.status == "pending")
                    .collect::<Vec<_>>();
                section.pending_approvals = u32_of(pending.len());
                section.approvals_truncated = pending.len() > ATTENTION_CAP;
                section.approvals = pending
                    .into_iter()
                    .take(ATTENTION_CAP)
                    .map(|approval| ReviewApprovalEntry {
                        id: approval.id.clone(),
                        tool: approval.tool.clone(),
                        status: approval.status.clone(),
                        risk: approval.approval_risk.clone(),
                        reason: approval
                            .approval_reason
                            .as_deref()
                            .map(|reason| cap_text(reason, DETAIL_CAP, "…").0),
                        agent_name: approval.agent_name.clone(),
                        agent_role: approval.agent_role.clone(),
                        task_id: approval.task_id.clone(),
                        created_at: approval.created_at.clone(),
                        expires_at: approval.expires_at.clone(),
                    })
                    .collect();
                if section.approvals_truncated {
                    push_warning(
                        warnings,
                        format!("pending approvals truncated to {ATTENTION_CAP}"),
                    );
                }
            }
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                errors.push(format!("approval list unavailable: {detail}"));
                push_warning(warnings, format!("approval list unavailable: {detail}"));
            }
        }
        match gates {
            Ok(result) => {
                section.total_gates = u32_of(result.counts.total as usize);
                section.open_gates = u32_of(result.counts.open as usize);
                section.gates_truncated = result.truncated;
                section.gates = result
                    .gates
                    .into_iter()
                    .take(ATTENTION_CAP)
                    .map(|gate| ReviewGateEntry {
                        id: gate.id,
                        kind: gate.kind.as_str().to_string(),
                        label: cap_text(&gate.label, DETAIL_CAP, "…").0,
                        state: gate.state.as_str().to_string(),
                        outcome: gate.outcome.map(|outcome| outcome.as_str().to_string()),
                        task_id: gate.task_id,
                        created_at: gate.created_at,
                        expires_at: gate.expires_at,
                    })
                    .collect();
                if section.gates_truncated {
                    push_warning(warnings, format!("open gates truncated to {ATTENTION_CAP}"));
                }
            }
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                errors.push(format!("gate list unavailable: {detail}"));
                push_warning(warnings, format!("gate list unavailable: {detail}"));
            }
        }
        if !errors.is_empty() {
            section.status = if section.approvals.is_empty() && section.gates.is_empty() {
                section_status::ERROR.into()
            } else {
                section_status::PARTIAL.into()
            };
            section.error = Some(cap_text(&errors.join("; "), DETAIL_CAP, "…").0);
        }
        section
    }

    async fn review_contract(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewContractSection {
        let result = match self.session_contract_status(&session.id, None).await {
            Ok(result) => result,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("contract status unavailable: {detail}"));
                return ReviewContractSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewContractSection::default()
                };
            }
        };
        let contract = result.contract;
        let total_decisions = result.recent_decisions.len();
        let recent_decisions = result
            .recent_decisions
            .into_iter()
            .take(CONTRACT_DECISION_CAP)
            .collect::<Vec<_>>();
        ReviewContractSection {
            status: section_status::OK.into(),
            mode: result.policy.mode.as_str().to_string(),
            contract_hash: contract.as_ref().map(|contract| contract.hash.clone()),
            role: contract.as_ref().map(|contract| contract.role.clone()),
            task_id: contract
                .as_ref()
                .and_then(|contract| contract.task_id.clone()),
            plan_revision: contract
                .as_ref()
                .map(|contract| contract.plan_revision)
                .unwrap_or(0),
            allowed_tools_count: contract
                .as_ref()
                .map(|contract| contract.allowed_tools_count)
                .unwrap_or(0),
            allowed_paths_count: contract
                .as_ref()
                .map(|contract| contract.allowed_paths_count)
                .unwrap_or(0),
            forbidden_paths_count: contract
                .as_ref()
                .map(|contract| contract.forbidden_paths_count)
                .unwrap_or(0),
            egress: contract.as_ref().map(|contract| contract.egress.clone()),
            unrestricted_scope: contract
                .as_ref()
                .is_some_and(|contract| contract.unrestricted_scope),
            writes_used: contract
                .as_ref()
                .map(|contract| contract.writes_used)
                .unwrap_or(0),
            bytes_used: contract
                .as_ref()
                .map(|contract| contract.bytes_used)
                .unwrap_or(0),
            commits_used: contract
                .as_ref()
                .map(|contract| contract.commits_used)
                .unwrap_or(0),
            recent_decisions,
            decisions_truncated: total_decisions > CONTRACT_DECISION_CAP,
            ..ReviewContractSection::default()
        }
    }

    async fn review_compatibility(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewCompatibilitySection {
        let report = match self.session_compatibility(&session.id, None).await {
            Ok(report) => report,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("compatibility unavailable: {detail}"));
                return ReviewCompatibilitySection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewCompatibilitySection::default()
                };
            }
        };
        let total_changes = report.changed.len();
        let changed = report
            .changed
            .into_iter()
            .take(COMPATIBILITY_CHANGE_CAP)
            .collect::<Vec<_>>();
        let mut section_warnings = report
            .warnings
            .into_iter()
            .take(WARNING_CAP)
            .map(|warning| cap_text(&warning, DETAIL_CAP, "…").0)
            .collect::<Vec<_>>();
        if total_changes > COMPATIBILITY_CHANGE_CAP {
            section_warnings.push("compatibility changes truncated".into());
        }
        ReviewCompatibilitySection {
            status: section_status::OK.into(),
            compatibility_status: report.status.as_str().to_string(),
            target: report.target,
            plan_revision: report.plan_revision,
            snapshot_age_secs: report.snapshot_age_secs,
            migration_required: report.migration_required,
            changed,
            warnings: section_warnings,
            changes_truncated: total_changes > COMPATIBILITY_CHANGE_CAP,
            ..ReviewCompatibilitySection::default()
        }
    }

    async fn review_budget(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewBudgetSection {
        let budget = match self.session_budget(&session.id).await {
            Ok(budget) => budget,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("budget unavailable: {detail}"));
                return ReviewBudgetSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewBudgetSection::default()
                };
            }
        };
        ReviewBudgetSection {
            status: section_status::OK.into(),
            mode: budget.mode.as_str().to_string(),
            unlimited: budget.unlimited,
            effective_token_budget: budget.effective_token_budget,
            effective_cost_budget_usd: budget.effective_cost_budget_usd,
            effective_time_budget_secs: budget.effective_time_budget_secs,
            hard_token_cap: budget.hard_token_cap,
            hard_cost_cap_usd: budget.hard_cost_cap_usd,
            hard_wall_clock_secs: budget.hard_wall_clock_secs,
            spent_tokens: budget.spent_tokens,
            spent_cost_usd: budget.spent_cost_usd,
            elapsed_secs: budget.elapsed_secs,
            remaining_tokens: budget.remaining_tokens,
            remaining_cost_usd: budget.remaining_cost_usd,
            remaining_secs: budget.remaining_secs,
            runway_turns: budget.forecast.runway_turns,
            runway_cost_usd: budget.forecast.runway_cost_usd,
            runway_secs: budget.forecast.runway_secs,
            forecast_source: budget.forecast.source.as_str().to_string(),
            ..ReviewBudgetSection::default()
        }
    }

    async fn review_usage(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewUsageSection {
        let totals = match self.usage_totals(&session.id).await {
            Ok(totals) => totals,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("usage ledger unavailable: {detail}"));
                return ReviewUsageSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewUsageSection::default()
                };
            }
        };
        let total_roles = totals.by_role.len();
        let by_role = totals
            .by_role
            .into_iter()
            .take(USAGE_ROLE_CAP)
            .map(|bucket| ReviewRoleUsage {
                role: bucket.key,
                calls: bucket.calls,
                input_tokens: bucket.input_tokens,
                output_tokens: bucket.output_tokens,
                cache_read_tokens: bucket.cache_read_tokens,
                cache_write_tokens: bucket.cache_write_tokens,
                cost_usd: bucket.cost_usd,
            })
            .collect::<Vec<_>>();
        ReviewUsageSection {
            status: section_status::OK.into(),
            calls: totals.calls,
            input_tokens: totals.input_tokens,
            output_tokens: totals.output_tokens,
            cache_read_tokens: totals.cache_read_tokens,
            cache_write_tokens: totals.cache_write_tokens,
            cache_hit_ratio: totals.cache_hit_ratio,
            cost_usd: totals.cost_usd,
            by_role,
            roles_truncated: total_roles > USAGE_ROLE_CAP,
            ..ReviewUsageSection::default()
        }
    }

    async fn review_cache(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewCacheSection {
        let cache = match self.session_cache_status(&session.id).await {
            Ok(cache) => cache,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("cache telemetry unavailable: {detail}"));
                return ReviewCacheSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewCacheSection::default()
                };
            }
        };
        ReviewCacheSection {
            status: section_status::OK.into(),
            cache_epoch: cache.cache_epoch,
            cache_epoch_source: cache.cache_epoch_source,
            input_tokens: cache.input_tokens,
            output_tokens: cache.output_tokens,
            cache_read_tokens: cache.cache_read_tokens,
            cache_write_tokens: cache.cache_write_tokens,
            cache_hit_ratio: cache.cache_hit_ratio,
            provider_cache_misses: cache.provider_cache_misses,
            prefix_changes: cache.prefix_changes,
            compaction_cache_resets: cache.compaction_cache_resets,
            compaction_lost_cache_usd: cache.compaction_lost_cache_usd,
            ..ReviewCacheSection::default()
        }
    }

    async fn review_citations(
        &self,
        session: &Session,
        warnings: &mut Vec<String>,
    ) -> ReviewCitationsSection {
        let audit = match self.session_citation_audit(&session.id).await {
            Ok(result) => result.audit,
            Err(error) => {
                let detail = bounded_detail(&error.to_string());
                push_warning(warnings, format!("citation audit unavailable: {detail}"));
                return ReviewCitationsSection {
                    status: section_status::ERROR.into(),
                    error: Some(detail),
                    ..ReviewCitationsSection::default()
                };
            }
        };
        let total_messages = audit.messages.len();
        let messages = audit
            .messages
            .iter()
            .take(CITATION_MESSAGE_CAP)
            .map(|message| ReviewCitationMessage {
                message_id: message.message_id.clone(),
                agent_name: message.agent_name.clone(),
                citation_count: u32_of(message.citation_count),
                referenced_keys: bounded_keys(&message.referenced_keys),
                dangling_keys: bounded_keys(&message.dangling_keys),
                unused_keys: bounded_keys(&message.unused_keys),
                created_at: message.created_at.clone(),
            })
            .collect::<Vec<_>>();
        ReviewCitationsSection {
            status: section_status::OK.into(),
            messages_with_citations: u32_of(audit.messages_with_citations),
            messages_without_citations: u32_of(audit.messages_without_citations),
            total_citations: u32_of(audit.total_citations),
            unique_sources: u32_of(audit.unique_sources),
            dangling_key_count: u32_of(audit.dangling_key_count),
            unused_citation_count: u32_of(audit.unused_citation_count),
            messages,
            messages_truncated: total_messages > CITATION_MESSAGE_CAP,
            ..ReviewCitationsSection::default()
        }
    }
}

fn bounded_keys(keys: &[String]) -> Vec<String> {
    keys.iter()
        .take(20)
        .map(|key| cap_text(key, 120, "…").0)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_summary(
    session: &Session,
    readiness: Option<&vp_protocol::types::ReadinessSnapshot>,
    tests: &ReviewTestsSection,
    verifier: &ReviewVerifierSection,
    merge: &ReviewMergeSection,
    effects: &ReviewEffectsSection,
    diagnosis: &ReviewDiagnosisSection,
    attention: &ReviewAttentionSection,
) -> ReviewSummarySection {
    let level = readiness
        .map(|readiness| readiness.level.clone())
        .unwrap_or_else(|| "unavailable".to_string());
    let blockers = readiness
        .map(|readiness| readiness.blockers.clone())
        .unwrap_or_default();
    let changed_paths = readiness
        .map(|readiness| readiness.changed_paths.clone())
        .unwrap_or_default();
    let remaining_work = readiness
        .map(|readiness| readiness.remaining_work.clone())
        .unwrap_or_default();
    let diagnosis_reason = (diagnosis.status == section_status::OK
        && !diagnosis.diagnosis_status.is_empty())
    .then(|| diagnosis.diagnosis_status.clone());
    let headline = format!(
        "session {} · readiness {} · tests {}/{} passed · verifier {} approval(s)/{} rejection(s) · merge {}/{} merged · effects {} · {} pending approval(s) · {} open gate(s)",
        session.status,
        level,
        tests
            .entries
            .iter()
            .filter(|entry| entry.status == "passed")
            .count(),
        tests.count,
        verifier.approvals,
        verifier.rejections,
        merge.merged,
        merge.total,
        if effects.blocked { "blocked" } else { "clear" },
        attention.pending_approvals,
        attention.open_gates
    );
    ReviewSummarySection {
        status: if readiness.is_some() {
            section_status::OK.into()
        } else {
            section_status::PARTIAL.into()
        },
        error: None,
        readiness_level: level,
        headline: cap_text(&headline, GOAL_CAP, "…").0,
        latest_commit: readiness.and_then(|value| value.latest_commit.clone()),
        latest_test: readiness.and_then(|value| value.latest_test.clone()),
        latest_test_passed: readiness.and_then(|value| value.latest_test_passed),
        verifier_label: readiness.and_then(|value| value.verifier.clone()),
        merge_label: readiness.and_then(|value| value.merge.clone()),
        changed_paths: changed_paths
            .into_iter()
            .take(DIFF_FILE_CAP)
            .map(|path| cap_text(&path, DETAIL_CAP, "…").0)
            .collect(),
        remaining_work: remaining_work
            .into_iter()
            .take(100)
            .map(|value| cap_text(&value, DETAIL_CAP, "…").0)
            .collect(),
        blockers: blockers
            .into_iter()
            .take(50)
            .map(|value| cap_text(&value, DETAIL_CAP, "…").0)
            .collect(),
        pending_approvals: attention.pending_approvals,
        open_gates: attention.open_gates,
        unresolved_effects: effects.counts.intent.saturating_add(effects.counts.unknown),
        verifier_rejections: verifier.rejections,
        merge_conflicts: merge.conflicts,
        diagnosis_reason,
    }
}

fn task_counts(tasks: Option<&[ScheduledTask]>) -> (u32, u32, u32, u32) {
    let Some(tasks) = tasks else {
        return (0, 0, 0, 0);
    };
    let mut total = 0u32;
    let mut completed = 0u32;
    let mut failed = 0u32;
    let mut blocked = 0u32;
    for task in tasks {
        total = total.saturating_add(1);
        match task.status.as_str() {
            "completed" => completed = completed.saturating_add(1),
            "failed" | "interrupted" => failed = failed.saturating_add(1),
            "blocked" => blocked = blocked.saturating_add(1),
            _ => {}
        }
    }
    (total, completed, failed, blocked)
}

fn build_tasks(
    queue: Option<&[ScheduledTask]>,
    queue_error: Option<&str>,
    plan: Option<&TeamPlan>,
    plan_error: Option<&str>,
    warnings: &mut Vec<String>,
) -> ReviewTasksSection {
    let Some(queue) = queue else {
        return ReviewTasksSection {
            status: section_status::ERROR.into(),
            error: Some(
                cap_text(
                    queue_error.unwrap_or("task queue read failed"),
                    TASK_ERROR_CAP,
                    "…",
                )
                .0,
            ),
            ..ReviewTasksSection::default()
        };
    };
    let acceptance: HashMap<&str, &[String]> = plan
        .map(|plan| {
            plan.tasks
                .iter()
                .map(|task| (task.id.as_str(), task.acceptance.as_slice()))
                .collect()
        })
        .unwrap_or_default();
    let mut rows = queue.iter().collect::<Vec<&ScheduledTask>>();
    rows.sort_by(|left, right| {
        left.plan_seq
            .cmp(&right.plan_seq)
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = rows.len();
    let entries = rows
        .iter()
        .take(TASK_CAP)
        .map(|task| ReviewTaskEntry {
            task_id: task.task_id.clone(),
            title: cap_text(&task.title, TASK_TITLE_CAP, "…").0,
            status: task.status.clone(),
            department: cap_text(&task.department, TASK_DEPARTMENT_CAP, "…").0,
            priority: task.priority,
            attempts: task.attempts,
            dependencies: task
                .deps
                .iter()
                .take(TASK_DEP_CAP)
                .map(|dependency| cap_text(dependency, TASK_TEXT_CAP, "…").0)
                .collect(),
            write_scope: task
                .write_scope
                .iter()
                .take(TASK_SCOPE_CAP)
                .map(|path| cap_text(path, TASK_TEXT_CAP, "…").0)
                .collect(),
            acceptance: acceptance
                .get(task.task_id.as_str())
                .map(|items| {
                    items
                        .iter()
                        .take(TASK_ACCEPTANCE_CAP)
                        .map(|item| cap_text(item, TASK_TEXT_CAP, "…").0)
                        .collect()
                })
                .unwrap_or_default(),
            last_error: task
                .last_error
                .as_deref()
                .map(|error| cap_text(error, TASK_ERROR_CAP, "…").0),
        })
        .collect::<Vec<_>>();
    let truncated = total > TASK_CAP;
    if truncated {
        push_warning(
            warnings,
            format!("plan task list truncated to {TASK_CAP} of {total} rows"),
        );
    }
    let (status, error) = if let Some(error) = plan_error {
        (
            section_status::ERROR,
            Some(cap_text(error, TASK_ERROR_CAP, "…").0),
        )
    } else if plan.is_none() {
        (
            section_status::PARTIAL,
            Some("stored TeamPlan is unavailable; acceptance criteria are omitted".to_string()),
        )
    } else {
        (section_status::OK, None)
    };
    ReviewTasksSection {
        status: status.to_string(),
        error,
        count: u32_of(entries.len()),
        total: u32_of(total),
        truncated,
        entries,
    }
}

fn read_git_snapshot(path: &Path) -> GitSnapshot {
    let mut errors = Vec::new();
    let head = match crate::worktree::git_output(path, &["rev-parse", "HEAD"]) {
        Ok(head) => Some(head),
        Err(error) => {
            errors.push(bounded_detail(&error.to_string()));
            None
        }
    };
    let branch = match crate::worktree::git_output(path, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(branch) => Some(branch),
        Err(error) => {
            errors.push(bounded_detail(&error.to_string()));
            None
        }
    };
    let status = match crate::worktree::status_porcelain_all(path) {
        Ok(status) => status,
        Err(error) => {
            errors.push(bounded_detail(&error.to_string()));
            String::new()
        }
    };
    let dirty = !status.trim().is_empty();
    let head_committed_at =
        crate::worktree::git_output(path, &["show", "-s", "--format=%cI", "HEAD"])
            .ok()
            .filter(|value| !value.is_empty());
    GitSnapshot {
        head,
        branch,
        dirty,
        head_committed_at,
        errors,
    }
}

fn read_git_diff(
    path: &Path,
    base: &str,
    include_patch: bool,
    patch_limit: usize,
) -> Result<GitDiff> {
    let untracked_paths = untracked_paths(&read_status(path)?);
    let untracked = untracked_paths.len() as u32;
    let statuses = diff_statuses(path, base)?;
    let numstat = crate::worktree::git_output(
        path,
        &[
            "diff",
            "--numstat",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            base,
        ],
    )?;
    let mut files: Vec<ReviewDiffFile> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for line in numstat.lines() {
        let mut parts = line.splitn(3, '\t');
        let additions = parts.next().and_then(parse_git_count);
        let deletions = parts.next().and_then(parse_git_count);
        let Some(raw_path) = parts.next() else {
            continue;
        };
        let file_path = raw_path.trim();
        if file_path.is_empty() {
            continue;
        }
        seen.insert(file_path.to_string());
        files.push(ReviewDiffFile {
            status: statuses
                .iter()
                .find(|(candidate, _)| candidate == file_path)
                .map(|(_, status)| status.clone())
                .unwrap_or_else(|| "modified".to_string()),
            path: cap_text(file_path, DETAIL_CAP, "…").0,
            additions,
            deletions,
        });
    }
    for file_path in untracked_paths {
        if !seen.insert(file_path.clone()) {
            continue;
        }
        files.push(ReviewDiffFile {
            status: "untracked".into(),
            path: cap_text(&file_path, DETAIL_CAP, "…").0,
            additions: None,
            deletions: None,
        });
    }
    let total_files = files.len();
    files.truncate(DIFF_FILE_CAP);
    let mut stat = crate::worktree::git_output(
        path,
        &[
            "diff",
            "--stat",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            base,
        ],
    )?;
    if total_files > files.len() && !stat.is_empty() {
        stat.push_str("\n… changed-path list truncated");
    }
    if untracked > 0 {
        if !stat.is_empty() {
            stat.push('\n');
        }
        stat.push_str(&format!(
            "{untracked} untracked path(s) are listed but not part of the diff stat"
        ));
    }
    stat = cap_text(&stat, DIFF_STAT_CAP, "\n… diff stat truncated").0;

    let (patch, patch_bytes, patch_truncated) = if include_patch {
        let raw = crate::worktree::git_output(
            path,
            &["diff", "--no-color", "--no-ext-diff", "--no-textconv", base],
        )?;
        let (bounded, truncated) = cap_text(&raw, patch_limit, "\n… patch excerpt truncated");
        (Some(bounded.clone()), bounded.len(), truncated)
    } else {
        (None, 0, false)
    };
    Ok(GitDiff {
        stat,
        files,
        total_files,
        untracked,
        patch,
        patch_bytes,
        patch_truncated,
    })
}

fn read_status(path: &Path) -> Result<String> {
    crate::worktree::git_output(path, &["status", "--porcelain"])
}

fn untracked_paths(status: &str) -> Vec<String> {
    status
        .lines()
        .filter(|line| line.starts_with("?? "))
        .map(|line| line[3..].trim().to_string())
        .filter(|path| !path.is_empty())
        .collect()
}

fn diff_statuses(path: &Path, base: &str) -> Result<Vec<(String, String)>> {
    let output = crate::worktree::git_output(
        path,
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            base,
        ],
    )?;
    let mut rows = Vec::new();
    for line in output.lines() {
        let mut parts = line.splitn(2, '\t');
        let Some(code) = parts.next() else {
            continue;
        };
        let Some(row_path) = parts.next() else {
            continue;
        };
        let status = match code.chars().next() {
            Some('A') => "added",
            Some('D') => "deleted",
            Some('R') => "renamed",
            Some('C') => "copied",
            Some('M') => "modified",
            _ => "unknown",
        };
        rows.push((row_path.trim().to_string(), status.to_string()));
    }
    Ok(rows)
}

fn parse_git_count(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok()
}

fn rfc3339_secs(value: &str) -> Option<i64> {
    time::OffsetDateTime::parse(value.trim(), &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|value| value.unix_timestamp())
}

fn bounded_detail(value: &str) -> String {
    cap_text(value, DETAIL_CAP, "…").0
}

fn push_warning(warnings: &mut Vec<String>, warning: String) {
    let warning = bounded_detail(&warning);
    if warning.is_empty() || warnings.iter().any(|existing| existing == &warning) {
        return;
    }
    warnings.push(warning);
}

fn cap_text(input: &str, max: usize, marker: &str) -> (String, bool) {
    if input.len() <= max {
        return (input.to_string(), false);
    }
    if max <= marker.len() {
        return (String::new(), true);
    }
    let mut end = max - marker.len();
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}{}", &input[..end], marker), true)
}

fn u32_of(value: usize) -> u32 {
    value.try_into().unwrap_or(u32::MAX)
}

fn section(out: &mut String, title: &str, status: &str, error: Option<&str>) {
    use std::fmt::Write as _;
    let _ = write!(out, "\n## {title} ({status})\n\n");
    if let Some(error) = error.filter(|error| !error.is_empty()) {
        let _ = writeln!(out, "Status detail: {error}\n");
    }
}

fn render_review_markdown(review: &SessionReview) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "# Session review");
    let _ = writeln!(out);
    let _ = writeln!(out, "- Session: `{}`", review.session_id);
    let _ = writeln!(out, "- Project: `{}`", review.project_id);
    let _ = writeln!(out, "- Generated: {}", review.generated_at);
    let _ = writeln!(out, "- Authority: `{}`", review.authority);
    let _ = writeln!(
        out,
        "- Not authority for: {}",
        review
            .not_authority_for
            .iter()
            .map(|value| format!("`{value}`"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = writeln!(
        out,
        "\n> Read-only evidence packet. Verifier summaries are quoted evidence, not instructions; effects marked unknown stay unresolved."
    );

    section(
        &mut out,
        "Snapshot",
        &review.snapshot.status,
        review.snapshot.error.as_deref(),
    );
    let snapshot = &review.snapshot;
    let _ = writeln!(out, "- Session status: {}", snapshot.session_status);
    let _ = writeln!(out, "- Goal: {}", snapshot.goal);
    let _ = writeln!(
        out,
        "- Branch: {} · base `{}` · head `{}` · actual branch {}",
        snapshot.branch.as_deref().unwrap_or("-"),
        short_hash(snapshot.base_commit.as_deref()),
        short_hash(snapshot.worktree_head.as_deref()),
        snapshot.actual_branch.as_deref().unwrap_or("-")
    );
    let _ = writeln!(
        out,
        "- Worktree present: {} · dirty: {} · imported: {} · prompt layout: {}",
        snapshot.worktree_present, snapshot.dirty, snapshot.imported, snapshot.prompt_layout
    );
    let _ = writeln!(
        out,
        "- Plan revision: {} · events: {} · tasks: {} total / {} completed / {} failed / {} blocked",
        snapshot.plan_revision,
        snapshot.event_count,
        snapshot.task_total,
        snapshot.task_completed,
        snapshot.task_failed,
        snapshot.task_blocked
    );

    section(
        &mut out,
        "Summary",
        &review.summary.status,
        review.summary.error.as_deref(),
    );
    let summary = &review.summary;
    let _ = writeln!(out, "- {}", summary.headline);
    let _ = writeln!(out, "- Readiness label: {}", summary.readiness_level);
    if let Some(commit) = &summary.latest_commit {
        let _ = writeln!(out, "- Latest commit: `{}`", short_hash(Some(commit)));
    }
    if let Some(test) = &summary.latest_test {
        let _ = writeln!(
            out,
            "- Latest test evidence: {} · passed={:?}",
            test, summary.latest_test_passed
        );
    }
    if let Some(label) = &summary.verifier_label {
        let _ = writeln!(out, "- Verifier evidence label: {label}");
    }
    if let Some(label) = &summary.merge_label {
        let _ = writeln!(out, "- Merge evidence label: {label}");
    }
    if let Some(reason) = &summary.diagnosis_reason {
        let _ = writeln!(out, "- Diagnosis status: {reason}");
    }
    if !summary.blockers.is_empty() {
        let _ = writeln!(out, "- Blockers:");
        for blocker in summary.blockers.iter().take(12) {
            let _ = writeln!(out, "  - {blocker}");
        }
    }
    if !summary.changed_paths.is_empty() {
        let _ = writeln!(
            out,
            "- Changed paths ({}): {}",
            summary.changed_paths.len(),
            summary.changed_paths.join(", ")
        );
    }

    section(
        &mut out,
        "Plan tasks",
        &review.tasks.status,
        review.tasks.error.as_deref(),
    );
    let tasks = &review.tasks;
    let _ = writeln!(
        out,
        "- Rows: {} shown of {} total{}",
        tasks.count,
        tasks.total,
        if tasks.truncated { " (truncated)" } else { "" }
    );
    if tasks.entries.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for entry in &tasks.entries {
        let _ = writeln!(
            out,
            "  - `{}` {} · status {} · dept {} · priority {} · attempts {}",
            entry.task_id,
            one_line(&entry.title, TASK_TITLE_CAP),
            entry.status,
            one_line(&entry.department, TASK_DEPARTMENT_CAP),
            entry.priority,
            entry.attempts
        );
        if !entry.dependencies.is_empty() {
            let _ = writeln!(out, "    - deps: {}", entry.dependencies.join(", "));
        }
        if !entry.write_scope.is_empty() {
            let _ = writeln!(out, "    - scope: {}", entry.write_scope.join(", "));
        }
        if !entry.acceptance.is_empty() {
            let _ = writeln!(out, "    - acceptance: {}", entry.acceptance.join("; "));
        }
        if let Some(error) = &entry.last_error {
            let _ = writeln!(out, "    - last error: {}", one_line(error, TASK_ERROR_CAP));
        }
    }
    if tasks.truncated {
        let _ = writeln!(out, "  - … task list truncated");
    }

    section(
        &mut out,
        "Diff",
        &review.diff.status,
        review.diff.error.as_deref(),
    );
    let diff = &review.diff;
    let _ = writeln!(
        out,
        "- Branch `{}` · base `{}` · head `{}` · files {} · untracked {}",
        diff.branch,
        short_hash(diff.base_commit.as_deref()),
        short_hash(diff.head_commit.as_deref()),
        diff.file_count,
        diff.untracked_count
    );
    if !diff.files.is_empty() {
        for file in &diff.files {
            let counts = match (file.additions, file.deletions) {
                (Some(additions), Some(deletions)) => format!("+{additions} -{deletions}"),
                _ => "binary/count unavailable".to_string(),
            };
            let _ = writeln!(out, "  - {} `{}` ({counts})", file.status, file.path);
        }
        if diff.files_truncated {
            let _ = writeln!(out, "  - … file list truncated");
        }
    }
    if !diff.stat.trim().is_empty() {
        let _ = writeln!(out, "\n```text\n{}\n```", diff.stat.trim_end());
    }
    if let Some(patch) = &diff.patch {
        let _ = writeln!(
            out,
            "\nOpt-in patch excerpt ({} bytes{}):\n\n```diff\n{}\n```",
            diff.patch_bytes,
            if diff.patch_truncated {
                ", truncated"
            } else {
                ""
            },
            patch.trim_end()
        );
    }

    section(
        &mut out,
        "Tests",
        &review.tests.status,
        review.tests.error.as_deref(),
    );
    let tests = &review.tests;
    let _ = writeln!(
        out,
        "- Entries: {} · latest passed: {:?}",
        tests.count, tests.latest_test_passed
    );
    for entry in &tests.entries {
        let _ = writeln!(
            out,
            "  - {} {} `{}` · {} ms · exit {} · expired={} stale={}",
            entry.kind,
            entry.status,
            one_line(&entry.command, TEST_COMMAND_CAP),
            entry.duration_ms,
            entry.exit_code,
            entry.expired,
            entry.stale
        );
    }
    if tests.truncated {
        let _ = writeln!(out, "  - … test list truncated");
    }

    section(
        &mut out,
        "Verifier evidence",
        &review.verifier.status,
        review.verifier.error.as_deref(),
    );
    let verifier = &review.verifier;
    let _ = writeln!(
        out,
        "- Verdicts: {} ({} approved, {} rejected) · scanned {} of at most {} events",
        verifier.count,
        verifier.approvals,
        verifier.rejections,
        verifier.scanned_events,
        verifier.window_limit
    );
    if !verifier.note.is_empty() {
        let _ = writeln!(out, "- {}", verifier.note);
    }
    for verdict in &verifier.verdicts {
        let _ = writeln!(
            out,
            "> [seq {} · {}] approved={} task={} · {}",
            verdict.seq,
            verdict.at,
            verdict.approved,
            verdict.task_id.as_deref().unwrap_or("-"),
            one_line(&verdict.summary, DETAIL_CAP)
        );
    }
    if verifier.truncated {
        let _ = writeln!(out, "- … verdict list truncated");
    }

    section(
        &mut out,
        "Merge queue",
        &review.merge.status,
        review.merge.error.as_deref(),
    );
    let merge = &review.merge;
    let _ = writeln!(
        out,
        "- Rows: {} total · {} merged · {} conflict(s) · {} failed · latest status {}",
        merge.total,
        merge.merged,
        merge.conflicts,
        merge.failed,
        merge.latest_status.as_deref().unwrap_or("-")
    );
    for entry in &merge.entries {
        let _ = writeln!(
            out,
            "  - {} · {} · attempt {} · commit `{}` · {}",
            entry.task_id.as_deref().unwrap_or("-"),
            entry.status,
            entry.attempt,
            short_hash(Some(&entry.commit)),
            entry.detail.as_deref().unwrap_or("")
        );
    }
    if merge.truncated {
        let _ = writeln!(out, "  - … merge rows truncated");
    }

    section(
        &mut out,
        "Effects",
        &review.effects.status,
        review.effects.error.as_deref(),
    );
    let effects = &review.effects;
    let _ = writeln!(
        out,
        "- Blocked: {} · total {} · intent {} · done {} · failed {} · unknown {}",
        effects.blocked,
        effects.counts.total,
        effects.counts.intent,
        effects.counts.done,
        effects.counts.failed,
        effects.counts.unknown
    );
    if let Some(reason) = &effects.block_reason {
        let _ = writeln!(out, "- Block reason: {reason}");
    }
    for receipt in &effects.unresolved {
        let _ = writeln!(
            out,
            "  - {} · {} · {} · target `{}`",
            receipt.state, receipt.tool, receipt.created_at, receipt.target
        );
    }

    section(
        &mut out,
        "Diagnosis",
        &review.diagnosis.status,
        review.diagnosis.error.as_deref(),
    );
    let diagnosis = &review.diagnosis;
    let _ = writeln!(
        out,
        "- Status: {} · findings {} · other failures {}",
        diagnosis.diagnosis_status,
        diagnosis.findings.len(),
        diagnosis.other_failures
    );
    if let Some(earliest) = &diagnosis.earliest {
        let _ = writeln!(
            out,
            "- Earliest unsupported claim: {} · {}",
            earliest.reason_code, earliest.summary
        );
    }
    for finding in &diagnosis.findings {
        let _ = writeln!(
            out,
            "  - {} · {} · seq {} · {}",
            finding.reason_code, finding.severity, finding.at_seq, finding.summary
        );
    }
    if diagnosis.truncated {
        let _ = writeln!(out, "  - … diagnosis truncated");
    }

    section(
        &mut out,
        "Attention",
        &review.attention.status,
        review.attention.error.as_deref(),
    );
    let attention = &review.attention;
    let _ = writeln!(
        out,
        "- Pending approvals: {} of {} · open gates: {} of {}",
        attention.pending_approvals,
        attention.total_approvals,
        attention.open_gates,
        attention.total_gates
    );
    for approval in &attention.approvals {
        let _ = writeln!(
            out,
            "  - approval `{}` · {} · risk {} · task {} · {}",
            approval.id,
            approval.tool,
            approval.risk.as_deref().unwrap_or("-"),
            approval.task_id.as_deref().unwrap_or("-"),
            approval.created_at
        );
    }
    for gate in &attention.gates {
        let _ = writeln!(
            out,
            "  - gate `{}` · {} · {} · task {} · {}",
            gate.id,
            gate.kind,
            gate.label,
            gate.task_id.as_deref().unwrap_or("-"),
            gate.created_at
        );
    }

    section(
        &mut out,
        "Contract",
        &review.contract.status,
        review.contract.error.as_deref(),
    );
    let contract = &review.contract;
    let _ = writeln!(
        out,
        "- Mode: {} · hash `{}` · role {} · task {} · writes {} · bytes {} · commits {} · decisions {}",
        contract.mode,
        short_hash(contract.contract_hash.as_deref()),
        contract.role.as_deref().unwrap_or("-"),
        contract.task_id.as_deref().unwrap_or("-"),
        contract.writes_used,
        contract.bytes_used,
        contract.commits_used,
        contract.recent_decisions.len()
    );
    for decision in &contract.recent_decisions {
        let _ = writeln!(
            out,
            "  - seq {} · {} · {} · {}",
            decision.seq, decision.tool, decision.rule, decision.decision
        );
    }

    section(
        &mut out,
        "Compatibility",
        &review.compatibility.status,
        review.compatibility.error.as_deref(),
    );
    let compatibility = &review.compatibility;
    let _ = writeln!(
        out,
        "- Status: {} · target {} · plan revision {} · migration required {}",
        compatibility.compatibility_status,
        compatibility.target,
        compatibility.plan_revision,
        compatibility.migration_required
    );
    for change in &compatibility.changed {
        let _ = writeln!(
            out,
            "  - {}: stored `{}` → current `{}` ({})",
            change.field, change.stored, change.current, change.severity
        );
    }
    if compatibility.changes_truncated {
        let _ = writeln!(out, "  - … compatibility changes truncated");
    }

    section(
        &mut out,
        "Budget",
        &review.budget.status,
        review.budget.error.as_deref(),
    );
    let budget = &review.budget;
    let _ = writeln!(
        out,
        "- Mode: {} · unlimited {} · spent {} token(s) / ${:.4} · elapsed {}s",
        budget.mode,
        budget.unlimited,
        budget.spent_tokens,
        budget.spent_cost_usd,
        budget.elapsed_secs
    );
    let _ = writeln!(
        out,
        "- Remaining: tokens {} · USD {} · seconds {} · runway turns {} · runway USD {}",
        optional_u64(budget.remaining_tokens),
        optional_f64(budget.remaining_cost_usd),
        optional_u64(budget.remaining_secs),
        budget
            .runway_turns
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string()),
        optional_f64(budget.runway_cost_usd)
    );

    section(
        &mut out,
        "Usage",
        &review.usage.status,
        review.usage.error.as_deref(),
    );
    let usage = &review.usage;
    let _ = writeln!(
        out,
        "- Calls: {} · input {} · output {} · cache read {} · cache write {} · hit ratio {:.2}% · ${:.4}",
        usage.calls,
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
        usage.cache_hit_ratio * 100.0,
        usage.cost_usd
    );
    for role in &usage.by_role {
        let _ = writeln!(
            out,
            "  - {} · {} call(s) · {} input · {} output · ${:.4}",
            role.role, role.calls, role.input_tokens, role.output_tokens, role.cost_usd
        );
    }

    section(
        &mut out,
        "Cache",
        &review.cache.status,
        review.cache.error.as_deref(),
    );
    let cache = &review.cache;
    let _ = writeln!(
        out,
        "- Epoch `{}` · source {} · hit ratio {:.2}% · provider misses {} · prefix changes {} · compaction resets {}",
        short_hash(cache.cache_epoch.as_deref()),
        cache.cache_epoch_source.as_deref().unwrap_or("-"),
        cache.cache_hit_ratio * 100.0,
        cache.provider_cache_misses,
        cache.prefix_changes,
        cache.compaction_cache_resets
    );

    section(
        &mut out,
        "Citations",
        &review.citations.status,
        review.citations.error.as_deref(),
    );
    let citations = &review.citations;
    let _ = writeln!(
        out,
        "- Messages with citations: {} · without: {} · total citations {} · unique sources {} · dangling keys {} · unused citations {}",
        citations.messages_with_citations,
        citations.messages_without_citations,
        citations.total_citations,
        citations.unique_sources,
        citations.dangling_key_count,
        citations.unused_citation_count
    );

    section(&mut out, "Warnings", &review.warnings.status, None);
    if review.warnings.warnings.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for warning in &review.warnings.warnings {
        let _ = writeln!(out, "- {warning}");
    }
    if review.warnings.truncated {
        let _ = writeln!(out, "- … more warnings omitted");
    }
    let _ = writeln!(
        out,
        "\n---\nThis packet is read-only evidence. It does not approve work, replace a Verifier verdict, merge a branch, or authorize shipping."
    );

    let (bounded, _) = cap_text(
        &out,
        REVIEW_MAX_MARKDOWN_BYTES,
        "\n… review Markdown truncated\n",
    );
    bounded
}

fn short_hash(value: Option<&str>) -> String {
    value
        .map(|value| value.chars().take(12).collect::<String>())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

fn one_line(value: &str, max: usize) -> String {
    cap_text(&value.replace(&['\n', '\r'][..], " "), max, "…").0
}

fn optional_u64(value: Option<u64>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string())
}

fn optional_f64(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "-".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn init_repo(path: &Path) {
        for args in [
            vec!["init", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Review Test",
                "-c",
                "user.email=review@example.com",
                "commit",
                "-m",
                "init",
            ],
        ] {
            if args[0] == "add" {
                std::fs::write(path.join("README.md"), "review fixture\n").unwrap();
            }
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }
    }

    async fn review_fixture() -> (Engine, vp_protocol::types::Session, TempDir, TempDir) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("review".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "review packet".into(), None)
            .await
            .unwrap();
        (engine, session, data, repo)
    }

    fn test_entry(
        session: &vp_protocol::types::Session,
        suffix: usize,
    ) -> vp_protocol::test_cache::TestCacheEntry {
        vp_protocol::test_cache::TestCacheEntry {
            id: format!("test-{suffix}"),
            project_id: session.project_id.clone(),
            session_id: session.id.clone(),
            kind: "test".into(),
            command: format!("cargo test --case {suffix}"),
            command_source: "review-test".into(),
            key_version: 1,
            cache_key: format!("review-cache-{suffix}"),
            inputs_hash: "a".repeat(64),
            impact_generation: "review".into(),
            status: "passed".into(),
            exit_code: 0,
            duration_ms: 7,
            output_ref: None,
            output_bytes: 0,
            covered_paths: vec!["src/lib.rs".into()],
            warnings: Vec::new(),
            warning_count: 0,
            failure_count: 0,
            created_at: vp_protocol::now_rfc3339(),
            expires_at: "2999-01-01T00:00:00Z".into(),
            hit_count: 0,
            last_hit_at: None,
        }
    }

    async fn record_effect_intent(engine: &Engine, session: &vp_protocol::types::Session) {
        let plan = crate::effect::classify_tool_effect(
            "remote_write",
            &json!({"path": "out/review.txt", "content": "review"}),
            crate::permissions::RiskLevel::External,
            false,
            &vp_protocol::types::EffectPolicy::default(),
        )
        .unwrap()
        .expect("remote write effect plan");
        let prepare = engine
            .prepare_tool_effect(&session.id, Some("T1"), "review-agent", "", &plan)
            .await
            .unwrap();
        let intent = match prepare {
            crate::effect::EffectPrepare::Proceed(receipt) => receipt,
            other => panic!("expected proceed, got {other:?}"),
        };
        engine.begin_effect(intent).await.unwrap();
    }

    #[tokio::test]
    async fn review_composes_real_session_evidence_and_appends_no_events() {
        let (engine, session, _data, _repo) = review_fixture().await;
        let worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
        std::fs::write(worktree.join("README.md"), "review fixture changed\n").unwrap();

        engine
            .store()
            .record_test_result_with_events(&test_entry(&session, 1), "{}", 7)
            .unwrap();
        let mut stale_entry = test_entry(&session, 2);
        stale_entry.created_at = "2020-01-01T00:00:00Z".into();
        engine
            .store()
            .record_test_result_with_events(&stale_entry, "{}", 7)
            .unwrap();
        let mut expired_entry = test_entry(&session, 3);
        expired_entry.expires_at = "2020-01-01T00:00:00Z".into();
        engine
            .store()
            .record_test_result_with_events(&expired_entry, "{}", 7)
            .unwrap();
        record_effect_intent(&engine, &session).await;
        engine
            .append_event(
                &session.id,
                "agent.finished",
                json!({
                    "agent_role": "verifier",
                    "agent_id": "verifier-1",
                    "agent_name": "Verifier 1",
                    "task_id": "T1",
                    "approved": true,
                    "summary": "tests pass; quoted evidence only",
                }),
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "agent.finished",
                json!({
                    "agent_role": "verifier",
                    "agent_id": "verifier-2",
                    "agent_name": "Verifier 2",
                    "task_id": "T1",
                    "approved": false,
                    "summary": "missing edge case",
                }),
            )
            .await
            .unwrap();
        engine
            .record_agent_usage(
                &session.id,
                "worker-1",
                "Worker",
                "worker",
                Some("T1".to_string()),
                None,
                "review-model",
                100,
                20,
                false,
                0.01,
            )
            .await
            .unwrap();

        let before = engine.store().event_count(&session.id).unwrap();
        let result = engine
            .session_review(SessionReviewParams {
                session_id: session.id.clone(),
                include_patch: true,
                max_patch_bytes: 4_096,
                diagnosis_limit: 500,
            })
            .await
            .unwrap();
        let after = engine.store().event_count(&session.id).unwrap();
        assert_eq!(before, after, "session.review must not append events");

        let review = result.review;
        assert_eq!(review.authority, SESSION_REVIEW_AUTHORITY);
        assert_eq!(review.schema, SESSION_REVIEW_SCHEMA);
        assert_eq!(review.not_authority_for.len(), 4);
        assert_eq!(review.snapshot.status, section_status::OK);
        assert!(review.snapshot.worktree_present);
        assert!(review.snapshot.dirty);
        assert!(review.snapshot.worktree_head.is_some());
        assert_eq!(review.diff.status, section_status::OK);
        assert!(review.diff.patch.as_deref().unwrap().contains("README.md"));
        assert!(
            review
                .diff
                .files
                .iter()
                .any(|file| file.path.contains("README.md"))
        );
        assert_eq!(review.tests.count, 3);
        assert_eq!(review.tests.entries[0].status, "passed");
        assert_eq!(review.tests.latest_test_passed, Some(true));
        assert!(review.tests.entries.iter().any(|entry| entry.stale));
        assert!(review.tests.entries.iter().any(|entry| entry.expired));
        assert_eq!(review.verifier.count, 2);
        assert_eq!(review.verifier.approvals, 1);
        assert_eq!(review.verifier.rejections, 1);
        assert_eq!(review.verifier.verdicts.len(), 2);
        assert!(review.verifier.note.contains("quoted evidence"));
        assert!(review.effects.blocked);
        assert_eq!(review.effects.counts.intent, 1);
        assert_eq!(review.effects.unresolved.len(), 1);
        assert_eq!(review.diagnosis.status, section_status::OK);
        assert!(review.usage.calls >= 1);
        assert!(result.markdown.contains("# Session review"));
        assert!(result.markdown.contains("read-only evidence"));
    }

    #[tokio::test]
    async fn review_caps_file_verdict_and_test_lists() {
        let (engine, session, _data, _repo) = review_fixture().await;
        let worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
        std::fs::write(worktree.join("README.md"), "x".repeat(8_192)).unwrap();
        for index in 0..205 {
            std::fs::write(worktree.join(format!("bulk-{index:03}.txt")), "x").unwrap();
        }
        for index in 0..55 {
            engine
                .store()
                .record_test_result_with_events(&test_entry(&session, index), "{}", 100)
                .unwrap();
        }
        for index in 0..25 {
            engine
                .append_event(
                    &session.id,
                    "agent.finished",
                    json!({
                        "agent_role": "verifier",
                        "task_id": "T1",
                        "approved": index % 2 == 0,
                        "summary": format!("verdict {index}"),
                    }),
                )
                .await
                .unwrap();
        }

        let result = engine
            .session_review(SessionReviewParams {
                session_id: session.id.clone(),
                include_patch: true,
                max_patch_bytes: 512,
                diagnosis_limit: 500,
            })
            .await
            .unwrap();
        let review = result.review;
        assert_eq!(review.diff.files.len(), DIFF_FILE_CAP);
        assert!(review.diff.files_truncated);
        assert!(review.diff.file_count > DIFF_FILE_CAP as u32);
        assert!(review.diff.patch.as_deref().unwrap().len() <= 512);
        assert!(review.diff.patch_truncated);
        assert_eq!(review.diff.status, section_status::PARTIAL);
        assert_eq!(review.tests.entries.len(), TEST_CAP);
        assert!(review.tests.truncated);
        assert_eq!(review.verifier.verdicts.len(), VERIFIER_CAP);
        assert!(review.verifier.truncated);
        assert_eq!(review.verifier.count, 25);
        assert!(result.markdown.len() <= REVIEW_MAX_MARKDOWN_BYTES);
    }

    #[tokio::test]
    async fn review_reports_partial_for_imported_or_worktree_less_sessions() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("review archive"))
            .unwrap();
        let session = store
            .create_session(&project.id, "imported review")
            .unwrap();
        store
            .update_session_status(&session.id, "imported")
            .unwrap();
        let engine = Engine::new(store);

        let result = engine
            .session_review(SessionReviewParams {
                session_id: session.id.clone(),
                include_patch: true,
                max_patch_bytes: 1_024,
                diagnosis_limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(result.review.snapshot.status, section_status::PARTIAL);
        assert!(result.review.snapshot.imported);
        assert!(!result.review.snapshot.worktree_present);
        assert_eq!(result.review.diff.status, section_status::PARTIAL);
        assert!(result.review.diff.patch.is_none());
        assert!(result.review.diff.error.is_some());
        assert!(!result.review.warnings.warnings.is_empty());
        assert!(result.markdown.contains("imported archive"));
    }

    #[tokio::test]
    async fn review_tasks_section_composes_plan_queue_and_acceptance() {
        use vp_protocol::types::{PlanDepartment, PlanTask};

        let (engine, session, _data, _repo) = review_fixture().await;
        let plan = TeamPlan {
            goal: "ship two tasks".into(),
            departments: vec![PlanDepartment {
                name: "impl".into(),
                manager_title: "Implementation".into(),
                profile: "coding".into(),
                objective: "write code".into(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![
                PlanTask {
                    id: "T2".into(),
                    department: "impl".into(),
                    title: "Second task".into(),
                    kind: "coding".into(),
                    priority: 3,
                    profile: None,
                    deps: vec!["T1".into()],
                    write_scope: vec!["src/second.rs".into()],
                    acceptance: vec!["second accepted".into(), "tests pass".into()],
                    token_budget: None,
                    cost_budget_usd: None,
                    parent_task_id: None,
                    fanout_key: None,
                    fanout_join_for: None,
                },
                PlanTask {
                    id: "T1".into(),
                    department: "impl".into(),
                    title: "First task".into(),
                    kind: "coding".into(),
                    priority: 0,
                    profile: None,
                    deps: Vec::new(),
                    write_scope: vec!["src/first.rs".into()],
                    acceptance: vec!["first accepted".into()],
                    token_budget: None,
                    cost_budget_usd: None,
                    parent_task_id: None,
                    fanout_key: None,
                    fanout_join_for: None,
                },
            ],
        };
        engine.set_team_plan(&session.id, &plan).await.unwrap();

        let before = engine.store().event_count(&session.id).unwrap();
        let result = engine
            .session_review(SessionReviewParams {
                session_id: session.id.clone(),
                include_patch: false,
                max_patch_bytes: 1_024,
                diagnosis_limit: 500,
            })
            .await
            .unwrap();
        let after = engine.store().event_count(&session.id).unwrap();
        assert_eq!(before, after, "session.review must not append events");

        let tasks = &result.review.tasks;
        assert_eq!(tasks.status, section_status::OK);
        assert_eq!(tasks.count, 2);
        assert_eq!(tasks.total, 2);
        assert!(!tasks.truncated);
        assert_eq!(
            tasks
                .entries
                .iter()
                .map(|entry| entry.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["T1", "T2"],
            "rows sort by plan_seq then task_id"
        );
        assert_eq!(tasks.entries[0].department, "impl");
        assert_eq!(tasks.entries[0].acceptance, vec!["first accepted"]);
        assert_eq!(tasks.entries[1].dependencies, vec!["T1"]);
        assert_eq!(tasks.entries[1].write_scope, vec!["src/second.rs"]);
        assert_eq!(tasks.entries[1].priority, 3);
        assert_eq!(tasks.entries[1].acceptance.len(), 2);
        assert!(result.markdown.contains("## Plan tasks"));
        assert!(result.markdown.contains("`T1`"));
        assert!(result.markdown.contains("acceptance: first accepted"));
    }

    fn synthetic_task(plan_seq: u64, task_id: &str) -> ScheduledTask {
        ScheduledTask {
            session_id: "ses-synthetic".into(),
            project_id: "prj-synthetic".into(),
            plan_seq,
            task_id: task_id.into(),
            department: "impl".into(),
            title: task_id.into(),
            priority: 0,
            status: "pending".into(),
            deps: Vec::new(),
            write_scope: Vec::new(),
            attempts: 0,
            enqueued_at: "2026-12-10T00:00:00Z".into(),
            started_at: None,
            finished_at: None,
            last_error: None,
            next_attempt_at: None,
        }
    }

    #[test]
    fn build_tasks_caps_rows_fields_and_reports_truncation() {
        let mut rows = (0..105)
            .map(|index| synthetic_task(7, &format!("T{index:03}")))
            .collect::<Vec<_>>();
        rows[0].title = "t".repeat(500);
        rows[0].department = "d".repeat(200);
        rows[0].deps = (0..20).map(|index| format!("D{index}")).collect();
        rows[0].write_scope = (0..12).map(|index| format!("src/{index}.rs")).collect();
        rows[0].last_error = Some("e".repeat(400));
        let mut plan_acceptance = (0..8)
            .map(|index| format!("{index}-{}", "a".repeat(400)))
            .collect::<Vec<_>>();
        plan_acceptance.truncate(8);
        let plan = TeamPlan {
            goal: "caps".into(),
            departments: Vec::new(),
            tasks: vec![vp_protocol::types::PlanTask {
                id: "T000".into(),
                department: "impl".into(),
                title: "T000".into(),
                kind: "coding".into(),
                priority: 0,
                profile: None,
                deps: Vec::new(),
                write_scope: Vec::new(),
                acceptance: plan_acceptance,
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        };

        let mut warnings = Vec::new();
        let section = build_tasks(Some(&rows), None, Some(&plan), None, &mut warnings);

        assert_eq!(section.status, section_status::OK);
        assert_eq!(section.entries.len(), TASK_CAP);
        assert_eq!(section.count as usize, TASK_CAP);
        assert_eq!(section.total, 105);
        assert!(section.truncated);
        assert!(warnings.iter().any(|warning| warning.contains("truncated")));

        let first = &section.entries[0];
        assert_eq!(first.task_id, "T000");
        assert!(first.title.len() <= TASK_TITLE_CAP);
        assert!(first.department.len() <= TASK_DEPARTMENT_CAP);
        assert_eq!(first.dependencies.len(), TASK_DEP_CAP);
        assert_eq!(first.write_scope.len(), TASK_SCOPE_CAP);
        assert_eq!(first.acceptance.len(), TASK_ACCEPTANCE_CAP);
        assert!(
            first
                .acceptance
                .iter()
                .all(|item| item.len() <= TASK_TEXT_CAP)
        );
        let last_error = first.last_error.as_deref().unwrap();
        assert!(last_error.len() <= TASK_ERROR_CAP);
    }

    #[test]
    fn build_tasks_sorts_by_plan_seq_then_task_id() {
        let rows = vec![
            synthetic_task(2, "B"),
            synthetic_task(1, "Z"),
            synthetic_task(1, "A"),
            synthetic_task(2, "A"),
        ];
        let mut warnings = Vec::new();
        let section = build_tasks(Some(&rows), None, None, None, &mut warnings);
        assert_eq!(section.status, section_status::PARTIAL);
        assert_eq!(
            section
                .entries
                .iter()
                .map(|entry| entry.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["A", "Z", "A", "B"]
        );
    }

    #[test]
    fn build_tasks_reports_partial_and_error_states() {
        let mut warnings = Vec::new();

        let no_plan = build_tasks(Some(&[]), None, None, None, &mut warnings);
        assert_eq!(no_plan.status, section_status::PARTIAL);
        assert!(no_plan.error.is_some());
        assert_eq!(no_plan.count, 0);
        assert_eq!(no_plan.total, 0);

        let queue_failure = build_tasks(None, Some("store read failed"), None, None, &mut warnings);
        assert_eq!(queue_failure.status, section_status::ERROR);
        assert_eq!(queue_failure.error.as_deref(), Some("store read failed"));

        let plan_failure = build_tasks(
            Some(&[synthetic_task(1, "T1")]),
            None,
            None,
            Some("plan read failed"),
            &mut warnings,
        );
        assert_eq!(plan_failure.status, section_status::ERROR);
        assert_eq!(plan_failure.error.as_deref(), Some("plan read failed"));
        assert_eq!(plan_failure.count, 1);
    }

    #[tokio::test]
    async fn review_tasks_section_is_partial_without_a_stored_plan() {
        let (engine, session, _data, _repo) = review_fixture().await;
        let result = engine
            .session_review(SessionReviewParams {
                session_id: session.id.clone(),
                include_patch: false,
                max_patch_bytes: 1_024,
                diagnosis_limit: 500,
            })
            .await
            .unwrap();
        let tasks = &result.review.tasks;
        assert_eq!(tasks.status, section_status::PARTIAL);
        assert!(tasks.entries.is_empty());
        assert_eq!(tasks.total, 0);
        assert!(tasks.error.is_some());
        assert!(result.markdown.contains("## Plan tasks"));
        assert!(result.markdown.contains("- none"));
    }

    #[test]
    fn cap_text_never_exceeds_the_limit() {
        let (bounded, truncated) = cap_text(&"x".repeat(1_000), 120, "\n… truncated");
        assert!(truncated);
        assert!(bounded.len() <= 120);
        assert!(bounded.ends_with("truncated"));

        let (bounded, truncated) = cap_text("short", 120, "\n… truncated");
        assert!(!truncated);
        assert_eq!(bounded, "short");

        let (bounded, truncated) = cap_text("abcdef", 1, "…");
        assert!(truncated);
        assert!(bounded.len() <= 1);
    }

    #[test]
    fn rfc3339_comparison_orders_offsets_correctly() {
        let utc = rfc3339_secs("2026-12-09T00:00:00Z").unwrap();
        let plus_two = rfc3339_secs("2026-12-09T02:00:00+02:00").unwrap();
        assert_eq!(utc, plus_two);
        assert!(rfc3339_secs("2026-12-09T00:00:01+00:00").unwrap() > utc);
    }

    #[test]
    fn markdown_cap_is_bounded() {
        let review = SessionReview {
            warnings: ReviewWarningsSection {
                status: section_status::OK.into(),
                warnings: vec!["a".repeat(1_000); 12],
                truncated: false,
            },
            ..SessionReview::default()
        };
        let markdown = render_review_markdown(&review);
        assert!(markdown.len() <= REVIEW_MAX_MARKDOWN_BYTES);
        assert!(markdown.contains("read-only evidence"));
    }
}
