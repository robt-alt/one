use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::domain::agent::normalize_role_key;
use crate::domain::orchestration::prompt_templates::PromptLocale;

/// Single source of truth for built-in Agent Identity Templates, shared by both
/// manual template creation (`AgentTemplateModal`) and silent dynamic specialist instantiation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIdentityTemplate {
    pub id: String,
    pub category: String,
    pub role_key: String,
    pub avatar_emoji: String,
    pub avatar_color: String,
    pub name: String,
    pub tag: String,
    pub specialty: String,
    pub prompt: String,
}

static TEMPLATES_ZH: LazyLock<Vec<AgentIdentityTemplate>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../prompts/zh-CN/agent_templates.json"))
        .expect("embedded zh-CN/agent_templates.json must be valid")
});

static TEMPLATES_EN: LazyLock<Vec<AgentIdentityTemplate>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../prompts/en-US/agent_templates.json"))
        .expect("embedded en-US/agent_templates.json must be valid")
});

pub fn list_agent_templates(locale: PromptLocale) -> &'static [AgentIdentityTemplate] {
    match locale {
        PromptLocale::ZhCn => &TEMPLATES_ZH,
        PromptLocale::EnUs => &TEMPLATES_EN,
    }
}

pub fn find_agent_template(
    template_id: &str,
    locale: PromptLocale,
) -> Option<&'static AgentIdentityTemplate> {
    let tid = template_id.trim();
    if tid.is_empty() {
        return None;
    }
    list_agent_templates(locale)
        .iter()
        .find(|tpl| tpl.id.eq_ignore_ascii_case(tid))
}

/// Resolve the base identity template for a dynamic specialist spawn:
/// 1. Exact `template_id` match when specified by the planner;
/// 2. Deterministic mapping by canonical `role_key`.
pub fn resolve_template_for_spawn(
    template_id: &str,
    role_key: &str,
    locale: PromptLocale,
) -> &'static AgentIdentityTemplate {
    if let Some(exact) = find_agent_template(template_id, locale) {
        return exact;
    }
    let default_id = match normalize_role_key(role_key) {
        "planning" => "tpl_architect",
        "review" => "tpl_qa_reviewer",
        "research" => "tpl_data_analyst",
        "creative" => "tpl_creative_editor",
        _ => "tpl_backend_dev",
    };
    find_agent_template(default_id, locale)
        .unwrap_or_else(|| &list_agent_templates(locale)[0])
}

/// Compose a durable two-layer `role_prompt` for an ephemeral specialist agent:
/// - Layer 1: Craftsmanship & delivery discipline from the unified preset identity template;
/// - Layer 2: Domain specialty & extra assignment guidance provided by the planner agent.
/// Task-specific directory paths are kept concise so promoting the agent to permanent later
/// yields a clean, reusable specialist profile.
pub fn compose_ephemeral_role_prompt(
    template: &AgentIdentityTemplate,
    specialty: &str,
    extra_prompt: &str,
    target_subdir: &str,
    locale: PromptLocale,
) -> String {
    let base = template.prompt.trim();
    let spec = specialty.trim();
    let extra = extra_prompt.trim();
    let subdir = target_subdir.trim();

    let mut additions = Vec::new();
    match locale {
        PromptLocale::ZhCn => {
            if !spec.is_empty() {
                additions.push(format!("- 专职领域：{spec}"));
            }
            if !extra.is_empty() {
                additions.push(format!("- 补充职责要求：{extra}"));
            }
            if !subdir.is_empty() {
                additions.push(format!("- 初始负责目录：{subdir}"));
            }
            if additions.is_empty() {
                base.to_string()
            } else {
                format!("{base}\n\n【专属职责与边界】\n{}", additions.join("\n"))
            }
        }
        PromptLocale::EnUs => {
            if !spec.is_empty() {
                additions.push(format!("- Domain Specialty: {spec}"));
            }
            if !extra.is_empty() {
                additions.push(format!("- Assignment Guidance: {extra}"));
            }
            if !subdir.is_empty() {
                additions.push(format!("- Initial Scope Directory: {subdir}"));
            }
            if additions.is_empty() {
                base.to_string()
            } else {
                format!("{base}\n\n[Specialized Scope & Guidance]\n{}", additions.join("\n"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_agent_templates_have_exact_parity() {
        let zh = list_agent_templates(PromptLocale::ZhCn);
        let en = list_agent_templates(PromptLocale::EnUs);
        assert_eq!(zh.len(), 7);
        assert_eq!(zh.len(), en.len());
        for (z, e) in zh.iter().zip(en.iter()) {
            assert_eq!(z.id, e.id);
            assert_eq!(z.category, e.category);
            assert_eq!(z.role_key, e.role_key);
            assert_eq!(z.avatar_color, e.avatar_color);
            assert!(!z.name.trim().is_empty());
            assert!(!e.name.trim().is_empty());
            assert!(!z.prompt.trim().is_empty());
            assert!(!e.prompt.trim().is_empty());
        }
    }

    #[test]
    fn resolves_template_and_composes_two_layer_role_prompt() {
        let fe = resolve_template_for_spawn("tpl_frontend_dev", "execution", PromptLocale::ZhCn);
        assert_eq!(fe.id, "tpl_frontend_dev");
        let by_role = resolve_template_for_spawn("", "review", PromptLocale::ZhCn);
        assert_eq!(by_role.id, "tpl_qa_reviewer");

        let prompt = compose_ephemeral_role_prompt(
            fe,
            "订单审批看板与工作流表单组件",
            "严格对齐现有设计变量与无障碍交互",
            "frontend",
            PromptLocale::ZhCn,
        );
        assert!(prompt.contains(&fe.prompt));
        assert!(prompt.contains("订单审批看板与工作流表单组件"));
        assert!(prompt.contains("严格对齐现有设计变量与无障碍交互"));
        assert!(prompt.contains("frontend"));
    }
}
