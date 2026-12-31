use serde::{Deserialize, Serialize};

use crate::domain::orchestration::prompt_templates::PromptLocale;

/// Parse an exact role enum key or its official localized label into a canonical enum key.
pub fn parse_role_enum(raw: &str) -> Option<&'static str> {
    let trimmed = raw
        .trim()
        .trim_matches(['"', '\'', '「', '」', '《', '》', '`', '<', '>']);
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "planning" | "planning & strategy" | "规划与方案" => Some("planning"),
        "execution" | "execution & build" | "执行与实现" => Some("execution"),
        "review" | "review & qa" | "审查与把关" => Some("review"),
        "research" | "research & analysis" | "调研与分析" => Some("research"),
        "creative" | "content & design" | "内容与创意" => Some("creative"),
        "coordination" | "coordination & admin" | "调度与协调" => Some("coordination"),
        "companion" | "companion & vibe" | "陪伴与气氛" => Some("companion"),
        "general" | "general assistant" | "通用助手" => Some("general"),
        _ => None,
    }
}

/// Validate and normalize a canonical role enum key; defaults to `"general"`.
pub fn normalize_role_key(raw: &str) -> &'static str {
    parse_role_enum(raw).unwrap_or("general")
}

/// Localized display label for a canonical role enum key.
pub fn role_label(raw: &str, locale: PromptLocale) -> &'static str {
    match (locale, normalize_role_key(raw)) {
        (PromptLocale::ZhCn, "planning") => "规划与方案",
        (PromptLocale::ZhCn, "execution") => "执行与实现",
        (PromptLocale::ZhCn, "review") => "审查与把关",
        (PromptLocale::ZhCn, "research") => "调研与分析",
        (PromptLocale::ZhCn, "creative") => "内容与创意",
        (PromptLocale::ZhCn, "coordination") => "调度与协调",
        (PromptLocale::ZhCn, "companion") => "陪伴与气氛",
        (PromptLocale::ZhCn, _) => "通用助手",
        (PromptLocale::EnUs, "planning") => "Planning & Strategy",
        (PromptLocale::EnUs, "execution") => "Execution & Build",
        (PromptLocale::EnUs, "review") => "Review & QA",
        (PromptLocale::EnUs, "research") => "Research & Analysis",
        (PromptLocale::EnUs, "creative") => "Content & Design",
        (PromptLocale::EnUs, "coordination") => "Coordination & Admin",
        (PromptLocale::EnUs, "companion") => "Companion & Vibe",
        (PromptLocale::EnUs, _) => "General Assistant",
    }
}

/// Human-readable Chinese label for a role enum key.
pub fn role_label_zh(raw: &str) -> &'static str {
    role_label(raw, PromptLocale::ZhCn)
}

/// Concise routing scope hint for each canonical role enum key (used by Group Admin prompts).
pub fn role_routing_hint(raw: &str, locale: PromptLocale) -> &'static str {
    match (locale, normalize_role_key(raw)) {
        (PromptLocale::ZhCn, "planning") => {
            "只定思路、架构、方案、模块边界或技术选型，不动手写改代码"
        }
        (PromptLocale::ZhCn, "execution") => {
            "动手写代码、写脚本、修bug、改文件或跑命令落地"
        }
        (PromptLocale::ZhCn, "review") => {
            "评审已有方案或代码、找漏洞风险、验收结论，不动手修改"
        }
        (PromptLocale::ZhCn, "research") => "调研事实、查证数据、对比资料，不动手改代码",
        (PromptLocale::ZhCn, "creative") => "创作文案、命名、视觉或内容表达",
        (PromptLocale::ZhCn, "companion") => "纯闲聊、讲笑话、情绪互动或加油打气，无专业任务",
        (PromptLocale::ZhCn, _) => "常规问答或未归类通用协助",
        (PromptLocale::EnUs, "planning") => {
            "plans, architecture, module boundaries, or tech choices only — no hands-on coding"
        }
        (PromptLocale::EnUs, "execution") => {
            "hands-on coding, writing scripts, fixing bugs, editing files, or running commands"
        }
        (PromptLocale::EnUs, "review") => {
            "reviewing existing plans/code, spotting bugs/risks, or QA sign-off — no edits"
        }
        (PromptLocale::EnUs, "research") => {
            "fact-checking, data lookup, or comparative research — no code changes"
        }
        (PromptLocale::EnUs, "creative") => "copywriting, naming, visual design, or creative content",
        (PromptLocale::EnUs, "companion") => {
            "casual chat, jokes, cheering, or social banter — no specialist task"
        }
        (PromptLocale::EnUs, _) => "general Q&A or uncategorized assistance",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub title: String,
    pub personality: String,
    pub avatar_emoji: String,
    pub avatar_color: String,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub role_prompt: String,
    pub default_cwd: String,
    pub sandbox_mode: String,
    pub enabled_skills: Vec<String>,
    /// Execution host node ID (`""` or `"local"` = local machine; otherwise a joined edge node ID).
    #[serde(default)]
    pub node_id: String,
    /// Non-empty when this agent was dynamically spawned for a single WorkOrder (`ephemeral` scope);
    /// hidden from the global permanent roster until explicitly promoted.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ephemeral_order_id: String,
    /// Optional per-agent concurrent task limit override (`NULL` = inherit global `default_agent_task_limit`).
    /// Strictly positive when set (`CHECK(max_parallel_tasks > 0)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_tasks: Option<i32>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateAgentInput {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub personality: String,
    #[serde(default = "default_emoji")]
    pub avatar_emoji: String,
    #[serde(default = "default_color")]
    pub avatar_color: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(default)]
    pub role_prompt: String,
    #[serde(default)]
    pub default_cwd: String,
    #[serde(default = "default_sandbox")]
    pub sandbox_mode: String,
    #[serde(default)]
    pub enabled_skills: Vec<String>,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub max_parallel_tasks: Option<i32>,
}

fn deserialize_nullable_opt_i32<'de, D>(deserializer: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<i32>::deserialize(deserializer)?))
}

fn default_emoji() -> String {
    "🤖".to_string()
}

fn default_color() -> String {
    "#1456f0".to_string()
}

fn default_sandbox() -> String {
    "safe".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAgentInput {
    pub name: Option<String>,
    pub provider: Option<String>,
    pub title: Option<String>,
    pub personality: Option<String>,
    pub avatar_emoji: Option<String>,
    pub avatar_color: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub role_prompt: Option<String>,
    pub default_cwd: Option<String>,
    pub sandbox_mode: Option<String>,
    pub enabled_skills: Option<Vec<String>>,
    pub node_id: Option<String>,
    /// Tri-state patch for `agents.max_parallel_tasks`:
    /// - omitted (`None`): keep existing value
    /// - `null` (`Some(None)`): clear override back to `NULL` (inherit global default)
    /// - integer (`Some(Some(n))`): set explicit override (must be `> 0`)
    #[serde(default, deserialize_with = "deserialize_nullable_opt_i32")]
    pub max_parallel_tasks: Option<Option<i32>>,
}
