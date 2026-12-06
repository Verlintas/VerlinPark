use super::*;

use vp_protocol::recipe::{RecipePromotionResult, RecipePromotionTool};

const RECIPE_MIN_TOOLS: usize = 2;
const RECIPE_MAX_TOOLS: usize = 8;
const RECIPE_DESCRIPTION_CHARS: usize = 200;

impl AgentService {
    /// Read-only promotion preview for a mined recipe candidate. It validates
    /// names against the configured built-in registry, flags control tools,
    /// and returns the gates a future tool pack would need. Nothing is
    /// registered or executed.
    pub async fn recipe_promotion_preview(
        &self,
        tools: &[String],
    ) -> Result<RecipePromotionResult> {
        let mut names = Vec::new();
        for tool in tools {
            let name = tool.trim();
            if name.is_empty() {
                anyhow::bail!("tool names must not be empty");
            }
            if !names.iter().any(|existing| existing == name) {
                names.push(name.to_string());
            }
        }
        if names.len() < RECIPE_MIN_TOOLS || names.len() > RECIPE_MAX_TOOLS {
            anyhow::bail!(
                "a recipe preview needs {RECIPE_MIN_TOOLS}..={RECIPE_MAX_TOOLS} unique tools"
            );
        }
        let config = self
            .config
            .read()
            .ok()
            .and_then(|config| config.as_ref().cloned());
        let mut result = RecipePromotionResult {
            schema: "verlinpark.recipe_promotion/v1".to_string(),
            status: "candidate".to_string(),
            auto_register: false,
            requires_operator_approval: true,
            checklist: vec![
                "write a sandboxed implementation (Seatbelt; no network by default)".to_string(),
                "declare the JSON schema, effect class, write paths, and egress".to_string(),
                "add deterministic tests and examples".to_string(),
                "run shadow mode against the current workflow".to_string(),
                "obtain explicit operator approval for a versioned tool pack".to_string(),
                "pin the version/provenance and auto-quarantine on drift".to_string(),
            ],
            warnings: vec![
                "preview only: nothing is registered, executed, or written".to_string(),
                "dynamic MCP tools are not built-in registry tools and are not promotable here"
                    .to_string(),
                "no sandbox run, test, or shadow comparison was performed".to_string(),
            ],
            ..RecipePromotionResult::default()
        };
        if config.is_none() {
            result
                .blocked_reasons
                .push("agent provider/tool registry is not configured".to_string());
        }
        for name in names {
            let known_tool = config.as_ref().and_then(|config| config.tools.get(&name));
            let known = known_tool.is_some();
            let control = crate::engine::insight::is_control_tool(&name);
            if !known {
                result.missing_tools.push(name.clone());
            }
            if control {
                result.control_tools.push(name.clone());
            }
            result.tools.push(RecipePromotionTool {
                name,
                known,
                control,
                description: known_tool.map(|tool| {
                    tool.description()
                        .chars()
                        .take(RECIPE_DESCRIPTION_CHARS)
                        .collect()
                }),
            });
        }
        if !result.missing_tools.is_empty() {
            result.blocked_reasons.push(format!(
                "unknown built-in tool(s): {}",
                result.missing_tools.join(", ")
            ));
        }
        if !result.control_tools.is_empty() {
            result.blocked_reasons.push(format!(
                "control/decision tool(s) are not recipe material: {}",
                result.control_tools.join(", ")
            ));
        }
        if !result.blocked_reasons.is_empty() {
            result.status = "blocked".to_string();
        }
        Ok(result)
    }
}
