use super::*;

use vp_protocol::runtime::{
    ReproBudgets, ReproCounts, ReproPromptPrefix, ReproRoleModel, SESSION_REPRO_SCHEMA,
    SessionReproManifest,
};

impl AgentService {
    /// Read-only reproduction manifest for one session. It composes existing
    /// projections (session row, runtime compatibility, latest prompt prefix,
    /// usage/artifact counts, configured role models) and never calls a
    /// provider, writes an event, or mutates a worktree.
    pub async fn session_repro(&self, session_id: &str) -> Result<SessionReproManifest> {
        let config = self
            .config
            .read()
            .ok()
            .and_then(|config| config.as_ref().cloned());
        let store = self.engine.store().clone();
        let id = session_id.to_string();
        let session = tokio::task::spawn_blocking(move || store.get_session(&id))
            .await??
            .ok_or_else(|| anyhow!("session not found: {session_id}"))?;

        let compatibility = self.engine.session_compatibility(session_id, None).await?;
        let cache = self.engine.session_cache_status(session_id).await?;

        let mut warnings = Vec::new();
        let prompt_prefix = ReproPromptPrefix {
            prompt_prefix_hash: cache.prompt_prefix.clone(),
            stable_prefix_hash: cache.cache_generation.clone(),
            cache_epoch: cache.cache_epoch.clone(),
            core_hash: cache.core_hash.clone(),
            project_hash: cache.project_hash.clone(),
            tools_hash: cache.tools_hash.clone(),
            volatile_hash: cache.volatile_hash.clone(),
            tool_bundle: cache.tool_bundle.clone(),
            tool_bundle_hash: cache.tool_bundle_hash.clone(),
            tool_count: cache.tool_bundle_tool_count,
            mcp_tool_count: cache.tool_bundle_mcp_count,
            preamble_tokens_estimate: cache.preamble_tokens_estimate,
            observed_at: cache.last_call_at.clone(),
        };
        if prompt_prefix.prompt_prefix_hash.is_none() {
            warnings.push("no context.prompt_prefix observed; prompt identity is empty".into());
        }

        let provider = config.as_ref().map(|config| config.provider_name.clone());
        let role_models = match config.as_ref() {
            Some(config) => [
                AgentRole::Leader,
                AgentRole::Manager,
                AgentRole::Worker,
                AgentRole::Verifier,
                AgentRole::Labour,
                AgentRole::Scout,
            ]
            .into_iter()
            .map(|role| {
                let role_config = config.role_models.for_role(role.as_str());
                ReproRoleModel {
                    role: role.as_str().to_string(),
                    model: Some(model_for(config, role)),
                    prices_configured: role_config.input_usd_per_million.is_some()
                        && role_config.output_usd_per_million.is_some(),
                }
            })
            .collect(),
            None => {
                warnings.push("agent provider is not configured; role models omitted".into());
                Vec::new()
            }
        };

        let worktree_head = match session.worktree.as_deref() {
            Some(path) if session.status != "imported" => {
                let path = std::path::PathBuf::from(path);
                match tokio::task::spawn_blocking(move || crate::worktree::head_commit(&path)).await
                {
                    Ok(Ok(head)) if !head.trim().is_empty() => Some(head),
                    _ => {
                        warnings.push("worktree head is unavailable".into());
                        None
                    }
                }
            }
            _ => {
                if session.status == "imported" {
                    warnings.push("imported archive; worktree head is not captured".into());
                } else {
                    warnings.push("session has no worktree".into());
                }
                None
            }
        };

        let store = self.engine.store().clone();
        let count_session = session.id.clone();
        let (events, usage_entries, artifacts) =
            tokio::task::spawn_blocking(move || -> Result<(u64, u64, u64)> {
                let events = store.event_count(&count_session)?;
                let usage_entries = store.list_usage_entries(&count_session)?.len() as u64;
                let artifacts = store.list_artifacts(&count_session)?.len() as u64;
                Ok((events, usage_entries, artifacts))
            })
            .await??;

        if role_models.is_empty() {
            warnings.push("model and pricing provenance are incomplete".into());
        } else if role_models.iter().any(|role| !role.prices_configured) {
            warnings.push("some roles have no explicit input/output prices".into());
        }
        if compatibility.status.is_incompatible() && compatibility.stored.is_some() {
            warnings.push("runtime snapshot is incompatible; plan.migrate is required".into());
        }
        warnings.push("inputs only; this manifest is not a deterministic replay".into());
        warnings.truncate(12);

        Ok(SessionReproManifest {
            schema: SESSION_REPRO_SCHEMA.to_string(),
            generated_at: vp_protocol::now_rfc3339(),
            inputs_only: true,
            session_id: session.id.clone(),
            project_id: session.project_id.clone(),
            session_created_at: session.created_at.clone(),
            session_status: session.status.clone(),
            objective_sha256: crate::sha256_hex(session.goal.as_bytes()),
            base_commit: session.base_commit.clone(),
            branch: session.branch.clone(),
            worktree_head,
            prompt_layout: session.prompt_layout,
            provider,
            compatibility,
            prompt_prefix,
            role_models,
            budgets: ReproBudgets {
                token_budget: session.token_budget,
                cost_budget_usd: session.cost_budget_usd,
                time_budget_secs: session.time_budget_secs,
                unlimited: session.unlimited,
            },
            counts: ReproCounts {
                events,
                usage_entries,
                artifacts,
            },
            warnings,
        })
    }
}
