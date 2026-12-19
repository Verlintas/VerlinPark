use super::*;

// `ToolOutput` is intentionally rich (text, structured data, evidence, and
// failure metadata), so boxing every success would add allocation churn on the
// common path for an enum with only one non-empty variant.
#[allow(clippy::large_enum_variant)]
pub(super) enum ScriptToolOutcome {
    Output(ToolOutput),
    Cancelled,
}

pub(super) struct ScriptInnerOutcome {
    pub(super) output: ToolOutput,
    pub(super) risk: RiskLevel,
    pub(super) approval_wait_ms: Option<u64>,
    pub(super) duration_ms: u64,
    pub(super) cancelled: bool,
}

/// Boundary gate shared by the script event loop and inner call dispatch:
/// honors cooperative pause, task pause/cancel, run cancellation/preemption,
/// and the tool token before issuing another host call. Returns false when the
/// script must stop.
async fn script_boundary_ready(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    control: &RunControl,
    tool_token: &crate::preemption::Token,
) -> Result<bool> {
    if !wait_for_task_resume(engine, session_id, spec, control).await? {
        return Ok(false);
    }
    Ok(!(control.is_cancelled() || control.is_preempted() || tool_token.is_preempted()))
}

/// Run one Code Mode script and route every inner call back through the
/// dispatcher gates. The outer `run_script` call is already journaled and
/// approval-classified by the caller; this function owns only the inner calls.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_script_tool(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    control: &RunControl,
    budget: Option<&SessionBudget>,
    journal: &crate::run_journal::RunJournal,
    input: &Value,
    advertised: &[vp_providers::ToolSchema],
    surface: ToolSurface,
    call_id: &str,
    turn: u32,
    run_contract: Option<&crate::contract::TaskContract>,
    run_contract_policy: &vp_protocol::types::ContractPolicy,
    run_contract_usage: &mut crate::contract::MutationUsage,
    active_skill: Option<&Skill>,
    gui_policy: &vp_protocol::types::GuiPolicy,
    effect_policy: &vp_protocol::types::EffectPolicy,
    tool_context: &ToolContext,
    tool_token: &crate::preemption::Token,
) -> Result<ScriptToolOutcome> {
    if !matches!(
        spec.role,
        AgentRole::Leader | AgentRole::Worker | AgentRole::Labour
    ) {
        return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
            "run_script",
            crate::tooling::errors::ToolErrorCode::PERMISSION_DENIED,
            "this role cannot run Code Mode scripts",
        )));
    }
    let Some(source) = input.get("script").and_then(Value::as_str) else {
        return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
            "run_script",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            "run_script requires a string `script`",
        )));
    };
    let allow_write = input
        .get("allow_write")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if allow_write
        && !matches!(
            spec.role,
            AgentRole::Leader | AgentRole::Worker | AgentRole::Labour
        )
    {
        return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
            "run_script",
            crate::tooling::errors::ToolErrorCode::PERMISSION_DENIED,
            "this role cannot enable script write bindings",
        )));
    }
    // Code Mode binds only the capability-gated tools from the same frozen
    // surface as the provider request. A gated-off MCP/remote/media/GUI schema
    // can never become an inner binding through a permissive legacy list.
    let gated_advertised = advertised
        .iter()
        .filter(|tool| surface.capabilities.allows_tool(&tool.name))
        .cloned()
        .collect::<Vec<_>>();
    let bindings = crate::script::bindings(&gated_advertised, allow_write);
    if bindings.is_empty() {
        return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
            "run_script",
            crate::tooling::errors::ToolErrorCode::SCRIPT_DISABLED,
            "no script-safe tools are available in this frozen bundle",
        )));
    }
    let limits = crate::script::ScriptLimits::from_input(input);
    let script_input = input.get("input").cloned().unwrap_or(Value::Null);
    let mut runner = match crate::script::spawn(source, script_input, bindings, limits.clone()) {
        Ok(runner) => runner,
        Err(error) => {
            return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
                "run_script",
                crate::tooling::errors::ToolErrorCode::SCRIPT_INVALID,
                format!("{error:#}"),
            )));
        }
    };
    let mut records: Vec<Value> = Vec::new();
    let mut cancel_rx = control.cancelled.subscribe();
    loop {
        if control.is_cancelled() || control.is_preempted() || tool_token.is_preempted() {
            return Ok(ScriptToolOutcome::Cancelled);
        }
        let event = tokio::select! {
            _ = cancel_rx.changed() => return Ok(ScriptToolOutcome::Cancelled),
            _ = tool_token.cancelled() => return Ok(ScriptToolOutcome::Cancelled),
            event = runner.next_event() => event,
        };
        let Some(event) = event else {
            return Ok(ScriptToolOutcome::Output(ToolOutput::error_coded(
                "run_script",
                crate::tooling::errors::ToolErrorCode::SCRIPT_FAILED,
                "script runner ended without a result",
            )));
        };
        match event {
            crate::script::ScriptEvent::Finished(result) => {
                let result = match result {
                    Ok(result) => result,
                    Err(error) => {
                        let message = format!("{error:#}");
                        let code = crate::script::classify_error(&message);
                        return Ok(ScriptToolOutcome::Output(
                            ToolOutput::error_coded("run_script", code, message)
                                .with_failure_evidence(format!(
                                    "script_calls={}; bindings={}",
                                    records.len(),
                                    records
                                        .iter()
                                        .filter_map(|record| record
                                            .get("tool")
                                            .and_then(Value::as_str))
                                        .take(8)
                                        .collect::<Vec<_>>()
                                        .join(",")
                                )),
                        ));
                    }
                };
                let description = input
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|description| !description.is_empty());
                let mut text = result.summary();
                if let Some(description) = description {
                    text = format!("{description}\n{text}");
                }
                if !result.stdout.is_empty() {
                    text.push_str("\nstdout:\n");
                    text.push_str(&result.stdout);
                }
                if let Some(value) = &result.value {
                    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
                    text.push_str("\nreturned: ");
                    text.push_str(&crate::tools::truncate(encoded));
                }
                let structured = json!({
                    "stdout": result.stdout,
                    "value": result.value,
                    "calls": records,
                    "elapsed_ms": result.elapsed_ms,
                    "host_calls": result.host_calls,
                    "write_calls": result.write_calls,
                    "stdout_truncated": result.stdout_truncated,
                    "allow_write": allow_write,
                    "max_calls": limits.max_calls,
                    "max_write_calls": limits.max_write_calls,
                    "timeout_ms": limits.wall_ms,
                    "tool_bundle": crate::tool_bundle::select_bundle_with_mode(
                        spec.role.as_str(),
                        spec.profile.as_str(),
                        spec.task_kind.as_deref(),
                        surface.mode,
                    )
                    .kind
                    .as_str(),
                    "tool_bundle_mode": surface.mode.as_str(),
                    "tool_surface": surface.payload(),
                });
                return Ok(ScriptToolOutcome::Output(ToolOutput::ok_structured(
                    crate::tools::truncate(text),
                    structured,
                )));
            }
            crate::script::ScriptEvent::Call(request) => {
                // Pause/resume and plan-task pause/cancel are honored between
                // host calls, matching the sequential tool dispatcher. A long
                // script cannot keep issuing host calls while paused or after
                // its task was cancelled.
                if !script_boundary_ready(engine, &session.id, spec, control, tool_token).await? {
                    let _ = request.reply.send(crate::script::ScriptReply {
                        output: ToolOutput::error_coded(
                            &request.tool,
                            crate::tooling::errors::ToolErrorCode::SCRIPT_CANCELLED,
                            "script stopped because the run was cancelled, preempted, or its task paused",
                        ),
                        aborted: true,
                    });
                    return Ok(ScriptToolOutcome::Cancelled);
                }
                let outcome = execute_script_inner_call(
                    engine,
                    config,
                    session,
                    spec,
                    control,
                    budget,
                    journal,
                    call_id,
                    turn,
                    run_contract,
                    run_contract_policy,
                    run_contract_usage,
                    active_skill,
                    gui_policy,
                    effect_policy,
                    tool_context,
                    tool_token,
                    surface,
                    &request,
                )
                .await?;
                if outcome.cancelled {
                    let _ = request.reply.send(crate::script::ScriptReply {
                        output: ToolOutput::error_coded(
                            &request.tool,
                            crate::tooling::errors::ToolErrorCode::SCRIPT_CANCELLED,
                            "script stopped because the run was cancelled",
                        ),
                        aborted: true,
                    });
                    return Ok(ScriptToolOutcome::Cancelled);
                }
                records.push(json!({
                    "seq": request.seq,
                    "tool": request.tool,
                    "read_only": request.read_only,
                    "is_error": outcome.output.is_error,
                    "error_code": outcome
                        .output
                        .failure
                        .as_ref()
                        .map(|failure| failure.code.as_str()),
                    "duration_ms": outcome.duration_ms,
                    "approval_risk": outcome.risk.as_str(),
                    "approval_wait_ms": outcome.approval_wait_ms,
                }));
                let _ = request.reply.send(crate::script::ScriptReply {
                    output: outcome.output,
                    aborted: false,
                });
            }
        }
    }
}

/// Execute one inner script call through the same policy stack as a normal tool
/// call. The script bridge is not an authorization shortcut.
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_script_inner_call(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    control: &RunControl,
    budget: Option<&SessionBudget>,
    journal: &crate::run_journal::RunJournal,
    parent_call_id: &str,
    turn: u32,
    run_contract: Option<&crate::contract::TaskContract>,
    run_contract_policy: &vp_protocol::types::ContractPolicy,
    run_contract_usage: &mut crate::contract::MutationUsage,
    active_skill: Option<&Skill>,
    gui_policy: &vp_protocol::types::GuiPolicy,
    effect_policy: &vp_protocol::types::EffectPolicy,
    tool_context: &ToolContext,
    tool_token: &crate::preemption::Token,
    surface: ToolSurface,
    request: &crate::script::ScriptCallRequest,
) -> Result<ScriptInnerOutcome> {
    let tool_name = request.tool.as_str();
    let call_id = format!("{parent_call_id}:inner:{}", request.seq);
    let started = Instant::now();
    let input = request.arguments.clone();
    let read_only = request.read_only;
    let mut approval_wait_ms: Option<u64> = None;
    let mut risk = RiskLevel::ReadOnly;

    if !surface.capabilities.allows_tool(tool_name) {
        return Ok(ScriptInnerOutcome {
            output: ToolOutput::error_coded(
                tool_name,
                crate::tooling::errors::ToolErrorCode::TOOL_NOT_AVAILABLE,
                format!("tool '{tool_name}' is not available in the current capability surface"),
            )
            .with_failure_evidence(format!(
                "tool={tool_name}; gated_off={:?}",
                surface.capabilities.gated_off()
            )),
            risk,
            approval_wait_ms,
            duration_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            cancelled: false,
        });
    }

    let registry_tool = config
        .tools
        .get(tool_name)
        .filter(|_| spec.role.allows_tool(spec.profile, tool_name))
        .clone();
    if registry_tool.is_none() {
        return Ok(ScriptInnerOutcome {
            output: ToolOutput::error_coded(
                tool_name,
                crate::tooling::errors::ToolErrorCode::TOOL_NOT_AVAILABLE,
                format!(
                    "tool '{tool_name}' is not available to {}",
                    spec.role.as_str()
                ),
            ),
            risk,
            approval_wait_ms,
            duration_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            cancelled: false,
        });
    }
    let allowed = if read_only {
        crate::script::READ_ONLY_TOOLS.contains(&tool_name)
    } else {
        crate::script::WRITE_TOOLS.contains(&tool_name)
    };
    if !allowed {
        return Ok(ScriptInnerOutcome {
            output: ToolOutput::error_coded(
                tool_name,
                crate::tooling::errors::ToolErrorCode::PERMISSION_DENIED,
                format!("script binding '{tool_name}' is not permitted in this mode"),
            ),
            risk,
            approval_wait_ms,
            duration_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            cancelled: false,
        });
    }
    let mut duplicate: Option<ToolOutput> = journal
        .check_duplicate_write(engine, tool_name, &input)
        .await?;
    let authorization = authorize_tool_call(
        engine,
        config,
        session,
        spec,
        control,
        budget,
        journal,
        &call_id,
        tool_name,
        &input,
        turn,
        run_contract,
        run_contract_policy,
        run_contract_usage,
        active_skill,
        gui_policy,
        None,
        false,
        None,
        false,
        false,
        read_only,
        !read_only,
        Some(json!({
            "script": true,
            "parent_tool_call_id": parent_call_id,
            "script_call_id": call_id,
            "seq": request.seq,
        })),
        Some(("script_parent_tool_call_id", json!(parent_call_id))),
    )
    .await?;
    if authorization.cancelled {
        return Ok(ScriptInnerOutcome {
            output: ToolOutput::error_coded(
                tool_name,
                crate::tooling::errors::ToolErrorCode::SCRIPT_CANCELLED,
                "script stopped while waiting for approval",
            ),
            risk: authorization.risk,
            approval_wait_ms: authorization.approval_wait_ms,
            duration_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            cancelled: true,
        });
    }
    risk = authorization.risk;
    approval_wait_ms = authorization.approval_wait_ms;
    let denied_reason = authorization.denied_reason;
    let skill_denied = authorization.skill_denied;
    let contract_mutation = authorization.contract_mutation;
    let effect_gate = prepare_tool_effect_gate(
        engine,
        session,
        spec,
        journal,
        turn,
        &call_id,
        tool_name,
        &input,
        risk,
        denied_reason.is_some(),
        skill_denied.is_some(),
        false,
        effect_policy,
        tool_context,
        duplicate.is_some(),
    )
    .await?;
    let planned_effect = effect_gate.planned_effect;
    let effect_override = effect_gate.effect_override;
    let mut effect_begin = effect_gate.effect_begin;
    let effect_duplicate = effect_gate.effect_duplicate;
    let effect_duplicate_blocked = effect_gate.effect_duplicate_blocked;
    let journal_pair = effect_gate.journal_pair;
    if effect_override.is_none()
        && duplicate.is_none()
        && denied_reason.is_none()
        && skill_denied.is_none()
        && let (Some(contract), Some(delta)) = (run_contract, contract_mutation)
    {
        *run_contract_usage = engine.record_intent_mutation(contract, delta).await?;
    }
    let mut output = if let Some(mut output) = effect_override {
        if let Some(receipt) = &effect_begin {
            annotate_effect_output(&mut output, receipt);
        }
        output
    } else if let Some(mut output) = duplicate.take() {
        if let Some(receipt) = &effect_duplicate {
            if effect_duplicate_blocked || receipt.state == EffectState::Unknown {
                let mut blocked = effect_blocked_output(tool_name, receipt);
                annotate_effect_output(&mut blocked, receipt);
                blocked
            } else {
                annotate_effect_output(&mut output, receipt);
                output
            }
        } else {
            output
        }
    } else if let Some(reason) = denied_reason {
        ToolOutput::error_coded(
            tool_name,
            crate::tooling::errors::ToolErrorCode::PERMISSION_DENIED,
            reason,
        )
        .with_failure_evidence(format!("tool={tool_name}"))
    } else if let Some(skill) = skill_denied {
        ToolOutput::error_coded(
            tool_name,
            crate::tooling::errors::ToolErrorCode::SKILL_TOOL_DENIED,
            format!(
                "tool '{}' is not allowed by active skill '{}'",
                tool_name, skill.name
            ),
        )
        .with_failure_evidence(format!("skill={}", skill.slug))
    } else {
        emit(
            engine,
            &session.id,
            spec,
            "tool.started",
            json!({
                "tool_call_id": call_id,
                "name": tool_name,
                "input": input,
                "script": true,
                "script_parent_tool_call_id": parent_call_id,
                "script_seq": request.seq,
            }),
        )
        .await?;
        control
            .preempt
            .set_phase(crate::preemption::Phase::Tool, Some(tool_name));
        let registry_tool = registry_tool.expect("checked above");
        let context = tool_context.clone();
        let name = tool_name.to_string();
        let execution = tokio::select! {
            _ = tool_token.cancelled() => None,
            result = registry_tool.execute(&context, input.clone()) => Some(result),
        };
        match execution {
            None => {
                let snapshot = tool_token.snapshot().unwrap_or_else(|| {
                    crate::preemption::fallback_snapshot(
                        crate::preemption::Phase::Tool,
                        Some(tool_name),
                    )
                });
                crate::preemption::tool_output(tool_name, &snapshot)
            }
            Some(Ok(output)) => output,
            Some(Err(error)) => ToolOutput::from_tool_error(&name, &error),
        }
    };
    output.normalize_failure(tool_name);
    let duration_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    finish_tool_call(
        engine,
        session,
        spec,
        journal,
        &call_id,
        tool_name,
        &input,
        &mut output,
        duration_ms,
        Some(risk),
        config.approval_mode,
        approval_wait_ms,
        planned_effect.as_ref(),
        effect_begin.take(),
        journal_pair.as_ref(),
        Some((
            "script",
            json!({
                "parent_tool_call_id": parent_call_id,
                "seq": request.seq,
                "read_only": read_only,
            }),
        )),
    )
    .await?;
    Ok(ScriptInnerOutcome {
        output,
        risk,
        approval_wait_ms,
        duration_ms,
        cancelled: false,
    })
}

#[cfg(test)]
mod script_boundary_tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;
    use vp_store::Store;

    fn init_repo(path: &std::path::Path) {
        let status = Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(path)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(path.join("README.md"), "script boundary\n").unwrap();
        let status = Command::new("git")
            .args(["add", "."])
            .current_dir(path)
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ])
            .current_dir(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    async fn fixture() -> (TempDir, TempDir, Engine, Session, AgentSpec) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("script boundary".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id, "script boundary".into(), None)
            .await
            .unwrap();
        let worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
        let spec = AgentSpec {
            id: "leader-1".into(),
            role: AgentRole::Leader,
            name: "Leader".into(),
            depth: 0,
            parent_name: None,
            title: None,
            task_id: None,
            department: None,
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Generic,
            allow_delegation: true,
            task_kind: None,
            auto_approve: false,
            worktree: worktree.clone(),
            branch: session.branch.clone().unwrap_or_default(),
            session_worktree: worktree,
            session_branch: session.branch.clone().unwrap_or_default(),
            write_scope: Vec::new(),
            base_commit: session.base_commit.clone().unwrap_or_default(),
            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        (data, repo, engine, session, spec)
    }

    #[tokio::test]
    async fn boundary_stops_while_paused_and_resumes_after_resume() {
        let (_data, _repo, engine, session, spec) = fixture().await;
        let control = RunControl::new();
        let token = crate::preemption::Token::disabled();
        control.pause();
        let mut paused = Box::pin(script_boundary_ready(
            &engine,
            &session.id,
            &spec,
            &control,
            &token,
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut paused)
                .await
                .is_err(),
            "a paused script must wait at the inner-call boundary"
        );
        control.resume();
        let ready = tokio::time::timeout(Duration::from_secs(2), paused)
            .await
            .expect("resume must release the boundary")
            .unwrap();
        assert!(ready);
    }

    #[tokio::test]
    async fn boundary_returns_false_on_cancel_and_preemption() {
        let (_data, _repo, engine, session, spec) = fixture().await;
        let control = RunControl::new();
        let token = crate::preemption::Token::disabled();
        control.cancel();
        assert!(
            !script_boundary_ready(&engine, &session.id, &spec, &control, &token)
                .await
                .unwrap()
        );

        let control = RunControl::new();
        token.trigger(
            crate::preemption::Reason::Explicit,
            crate::preemption::Phase::Tool,
            true,
        );
        assert!(
            !script_boundary_ready(&engine, &session.id, &spec, &control, &token)
                .await
                .unwrap()
        );
    }
}
