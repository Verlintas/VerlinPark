//! Read-only tool-recipe promotion preview.
//!
//! A recipe candidate is not a capability. This preview validates names against
//! the configured built-in tool registry and returns the gates that would be
//! required before any tool pack could be approved. Nothing is registered or
//! executed.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct RecipePromotionParams {
    /// 2..=8 unique tool names from one mined candidate.
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipePromotionTool {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub known: bool,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipePromotionResult {
    #[serde(default)]
    pub schema: String,
    /// `candidate` when every name is a known non-control built-in;
    /// `blocked` otherwise.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub tools: Vec<RecipePromotionTool>,
    #[serde(default)]
    pub missing_tools: Vec<String>,
    #[serde(default)]
    pub control_tools: Vec<String>,
    #[serde(default)]
    pub checklist: Vec<String>,
    #[serde(default)]
    pub blocked_reasons: Vec<String>,
    /// Always false. This preview never registers a tool.
    #[serde(default)]
    pub auto_register: bool,
    /// Always true. Promotion is an operator decision.
    #[serde(default)]
    pub requires_operator_approval: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}
