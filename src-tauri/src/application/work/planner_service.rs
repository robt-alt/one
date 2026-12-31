use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::Map;

use crate::application::work::roster_builder::build_work_roster;
use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::Room;
use crate::domain::settings::AppSettings;
use crate::domain::work::launch_planner::is_non_pipeline_role;
use crate::domain::work::planner::{
    build_roster_aware_plan_prompts, parse_and_validate_plan, WorkPlanState, WorkRosterSnapshot,
};
use crate::domain::work::{UpdateWorkOrderMetaInput, WorkOrder};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::registry::adapter_capabilities;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, project_doc_repo::ProjectDocRepo, settings_repo::SettingsRepo,
    work_repo::WorkRepo, workspace_repo::WorkspaceRepo,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

const PLANNER_TIMEOUT_SECS: u64 = 120;

/// Only `chief_auto` and `squad` execution modes go through Roster-Aware planning;
/// explicit single-agent (`single_agent` / `borrow_offer`) and pure human (`human_member`) skip
/// with zero latency.
pub fn should_run_chief_planning(execution_mode: &str) -> bool {
    matches!(
        execution_mode.trim().to_ascii_lowercase().as_str(),
        "chief_auto" | "squad"
    )
}

/// Local small-model HTTP runtimes (`builtin` GGUF / `ollama`) are strictly dedicated to fast
/// group-chat roll-call & stop routing and must NEVER execute complex task planning.
pub fn is_strong_planner_provider(provider: &str) -> bool {
    let trimmed = provider.trim();
    if trimmed.is_empty() {
        return false;
    }
    adapter_capabilities(trimmed)
        .map(|caps| caps.transport != "local_http")
        .unwrap_or(false)
}

/// Resolve a strong-model planner agent from real configured Agents (zero hardcoded providers;
/// strictly excludes `local_http` chat-routing small models):
/// 1. `planning`-role specialist with a strong-model provider (squad member first, then global);
/// 2. `coordination`-role chief agent ONLY when configured on a strong-model provider;
/// 3. Any strong-model pipeline-eligible agent (squad member first, then global);
/// 4. Otherwise fail closed with `work.strong_planner_missing`.
pub fn resolve_strong_planner_agent(
    agent_repo: &AgentRepo,
    settings: &AppSettings,
    squad_agent_ids: &[String],
) -> AppResult<Agent> {
    let squad_set: HashSet<&str> = squad_agent_ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let all = agent_repo.list()?;

    // 1. Planning specialist (`方案专家` / `planning` role) on a strong model.
    if !squad_set.is_empty() {
        if let Some(ag) = all.iter().find(|a| {
            squad_set.contains(a.id.as_str())
                && normalize_role_key(&a.title) == "planning"
                && is_strong_planner_provider(&a.provider)
        }) {
            return Ok(ag.clone());
        }
    }
    if let Some(ag) = all.iter().find(|a| {
        normalize_role_key(&a.title) == "planning" && is_strong_planner_provider(&a.provider)
    }) {
        return Ok(ag.clone());
    }

    // 2. Strong-model coordination agent (never falls back to local small-model chat router).
    let default_id = settings.default_admin_agent_id.trim();
    if !default_id.is_empty() {
        if let Some(ag) = agent_repo.get(default_id)? {
            if is_strong_planner_provider(&ag.provider) {
                return Ok(ag);
            }
        }
    }
    if let Some(ag) = all.iter().find(|a| {
        normalize_role_key(&a.title) == "coordination" && is_strong_planner_provider(&a.provider)
    }) {
        return Ok(ag.clone());
    }

    // 3. Strong-model pipeline worker (squad member first, then global).
    if !squad_set.is_empty() {
        if let Some(ag) = all.iter().find(|a| {
            squad_set.contains(a.id.as_str())
                && !is_non_pipeline_role(normalize_role_key(&a.title))
                && is_strong_planner_provider(&a.provider)
        }) {
            return Ok(ag.clone());
        }
    }
    if let Some(ag) = all.iter().find(|a| {
        !is_non_pipeline_role(normalize_role_key(&a.title))
            && is_strong_planner_provider(&a.provider)
    }) {
        return Ok(ag.clone());
    }

    Err(AppError::with_detail(
        "work.strong_planner_missing",
        "No strong-model planning or execution agent is configured; local small-model chat routers are excluded from task breakdown",
    ))
}

/// Extract optional explicit squad candidate IDs persisted on the order's `task_meta["squadAgentIds"]`.
pub fn extract_squad_agent_ids(order: &WorkOrder) -> Vec<String> {
    order
        .task_meta
        .get("squadAgentIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn build_plan_room(order: &WorkOrder, workspace_path: &str) -> Room {
    Room {
        id: format!("work_plan_{}", order.id),
        name: order.title.clone(),
        kind: "group".to_string(),
        chat_mode: "group".to_string(),
        cwd: workspace_path.to_string(),
        space_id: order.space_id.clone(),
        workspace_id: order.root_workspace_id.clone(),
        auto_relay: false,
        max_hops: 1,
        pinned: false,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: false,
        admin_agent_id: String::new(),
        admin_provider: String::new(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: String::new(),
        parent_msg_id: None,
        huddle_role_key: String::new(),
        huddle_lead_agent_id: String::new(),
        huddle_status: String::new(),
        huddle_context_scope: Default::default(),
        paused: false,
        message_count: 0,
        created_at: order.created_at,
        updated_at: order.updated_at,
        members: Vec::new(),
        admin_agent: None,
        last_message: None,
    }
}

pub(crate) fn persist_plan_state(
    work_repo: &WorkRepo,
    order_id: &str,
    state: &WorkPlanState,
) -> AppResult<WorkOrder> {
    let mut patch_map = Map::new();
    patch_map.insert("planDraft".to_string(), serde_json::to_value(state)?);
    work_repo
        .update_order_meta(
            order_id,
            &UpdateWorkOrderMetaInput {
                task_meta_patch: Some(patch_map),
                ..Default::default()
            },
        )?
        .ok_or_else(|| AppError::not_found("work.not_found").with_param("order_id", order_id))
}

/// Preview the exact real SQLite candidate roster snapshot for a workspace and optional squad.
pub fn preview_roster(
    agent_repo: &AgentRepo,
    work_repo: &WorkRepo,
    ws_repo: &WorkspaceRepo,
    workspace_id: &str,
    squad_agent_ids: Option<&[String]>,
) -> AppResult<WorkRosterSnapshot> {
    build_work_roster(agent_repo, work_repo, ws_repo, workspace_id, squad_agent_ids)
}

/// Execute one complete strong-model Roster-Aware planning pass for `order`:
/// 1. Builds real candidate roster + historical delivered subdirs;
/// 2. Resolves a strong-model planner (preferring `planning` specialist, excluding local small models);
/// 3. Persists `planDraft.status = "planning"` and emits `on_order_updated`;
/// 4. Calls planner via `run_provider_turn`, validates via deterministic guardrails, and persists `"ready"` or `"failed"`.
#[allow(clippy::too_many_arguments)]
pub async fn run_chief_plan_for_order<F>(
    order: &WorkOrder,
    agent_repo: &AgentRepo,
    work_repo: &WorkRepo,
    ws_repo: &WorkspaceRepo,
    doc_repo: &ProjectDocRepo,
    settings_repo: &SettingsRepo,
    sidecar: &BuiltinSidecarManager,
    runtime_dir: PathBuf,
    on_order_updated: F,
) -> AppResult<WorkOrder>
where
    F: Fn(&WorkOrder),
{
    let settings = settings_repo.get("")?;
    let locale = PromptLocale::from_code(&settings.locale);
    let squad_ids = extract_squad_agent_ids(order);
    let squad_slice = if squad_ids.is_empty() {
        None
    } else {
        Some(squad_ids.as_slice())
    };
    let roster = build_work_roster(
        agent_repo,
        work_repo,
        ws_repo,
        &order.root_workspace_id,
        squad_slice,
    )?;

    let planner = match resolve_strong_planner_agent(agent_repo, &settings, &squad_ids) {
        Ok(agent) => agent,
        Err(err) => {
            let failed = WorkPlanState {
                status: "failed".to_string(),
                planner_agent_id: String::new(),
                planner_provider: String::new(),
                updated_at: now_epoch(),
                error: err.to_string(),
                roster_count: roster.members.len(),
                warnings: Vec::new(),
                draft: None,
            };
            let updated = persist_plan_state(work_repo, &order.id, &failed)?;
            on_order_updated(&updated);
            return Err(err);
        }
    };

    let planning_state = WorkPlanState {
        status: "planning".to_string(),
        planner_agent_id: planner.id.clone(),
        planner_provider: planner.provider.clone(),
        updated_at: now_epoch(),
        error: String::new(),
        roster_count: roster.members.len(),
        warnings: Vec::new(),
        draft: None,
    };
    let in_progress = persist_plan_state(work_repo, &order.id, &planning_state)?;
    on_order_updated(&in_progress);

    let mut context_docs = Vec::new();
    let mut seen_doc_ids: HashSet<i64> = HashSet::new();
    for &doc_id in &order.source_doc_ids {
        if let Ok(Some(doc)) = doc_repo.get(doc_id) {
            if !doc.is_folder()
                && doc.is_published()
                && !doc.is_excluded_from_agent()
                && seen_doc_ids.insert(doc.id)
            {
                context_docs.push(doc);
            }
        }
    }
    if !order.root_workspace_id.trim().is_empty() {
        if let Ok(core_docs) = doc_repo.list_core_by_root(&order.root_workspace_id, 4) {
            for doc in core_docs {
                if seen_doc_ids.insert(doc.id) {
                    context_docs.push(doc);
                }
            }
        }
    }

    let raw_body = if !order.raw_input.trim().is_empty() {
        order.raw_input.as_str()
    } else {
        order.brief.as_str()
    };
    let (sys_prompt, usr_prompt) =
        build_roster_aware_plan_prompts(&order.title, raw_body, &roster, &context_docs, locale);

    let mut planner_agent = planner.clone();
    planner_agent.role_prompt = sys_prompt;
    let plan_room = build_plan_room(order, &roster.workspace_path);

    let local_ctx = LocalProviderContext {
        sidecar: sidecar.clone(),
        runtime_dir: Some(runtime_dir),
        ollama_base_url: settings.ollama_base_url.clone(),
        builtin_default_model: settings.builtin_model_id.clone(),
        acp_agents: settings.acp_agents.clone(),
        provider_configs: settings.provider_configs.clone(),
        json_schema: None,
        platform_mcp: None,
        interaction_handler: None,
        interaction_ctx: None,
        runtime_pool: None,
        persistent_slot_key: None,
    };

    let plan_ctrl = TurnControl::standalone(
        format!("work_plan_{}", order.id),
        order.space_id.clone(),
    );
    let turn = run_provider_turn_controlled(
        &planner.provider,
        &planner_agent,
        &plan_room,
        &usr_prompt,
        "",
        "",
        &[],
        PLANNER_TIMEOUT_SECS,
        Some(&local_ctx),
        None,
        &plan_ctrl,
    )
    .await;

    let final_state = if !turn.error.is_empty() && turn.text.trim().is_empty() {
        WorkPlanState {
            status: "failed".to_string(),
            planner_agent_id: planner.id.clone(),
            planner_provider: planner.provider.clone(),
            updated_at: now_epoch(),
            error: turn.error,
            roster_count: roster.members.len(),
            warnings: Vec::new(),
            draft: None,
        }
    } else {
        match parse_and_validate_plan(&turn.text, &roster) {
            Ok(validated) => WorkPlanState {
                status: "ready".to_string(),
                planner_agent_id: planner.id.clone(),
                planner_provider: planner.provider.clone(),
                updated_at: now_epoch(),
                error: String::new(),
                roster_count: roster.members.len(),
                warnings: validated.warnings,
                draft: Some(validated.draft),
            },
            Err(err) => {
                let snippet: String = turn.text.chars().take(240).collect();
                WorkPlanState {
                    status: "failed".to_string(),
                    planner_agent_id: planner.id.clone(),
                    planner_provider: planner.provider.clone(),
                    updated_at: now_epoch(),
                    error: if snippet.trim().is_empty() {
                        err.to_string()
                    } else {
                        format!("{err} | raw: {snippet}")
                    },
                    roster_count: roster.members.len(),
                    warnings: Vec::new(),
                    draft: None,
                }
            }
        }
    };

    let updated = persist_plan_state(work_repo, &order.id, &final_state)?;
    on_order_updated(&updated);
    Ok(updated)
}
