use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::application::work::planner_service::{
    extract_squad_agent_ids, resolve_strong_planner_agent,
};
use crate::domain::agent::{role_label, Agent};
use crate::domain::orchestration::directives::sanitize_work_brief;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::project_doc::ProjectDoc;
use crate::domain::room::Room;
use crate::domain::settings::AppSettings;
use crate::domain::work::{
    AskWorkOrderAgentInput, AskWorkOrderAgentResult, UpdateWorkOrderMetaInput, WorkOrder,
};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, project_doc_repo::ProjectDocRepo, settings_repo::SettingsRepo,
    work_repo::WorkRepo, workspace_repo::WorkspaceRepo,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

const DISCUSSION_TIMEOUT_SECS: u64 = 120;

/// Resolve the real backend Agent for an L1 sidebar `@mention`:
/// - Explicit `target_agent_id` loads either a permanent roster agent or a task-scoped ephemeral agent;
/// - Empty `target_agent_id` (`@我的主管`) resolves a configured strong-model Chief/Planner (strictly
///   excluding local small-model chat routers).
pub fn resolve_discussion_target_agent(
    agent_repo: &AgentRepo,
    settings: &AppSettings,
    order: &WorkOrder,
    target_agent_id: &str,
) -> AppResult<(Agent, bool)> {
    let explicit_id = target_agent_id.trim();
    if !explicit_id.is_empty() {
        let agent = agent_repo
            .get(explicit_id)?
            .ok_or_else(|| AppError::not_found("agent.not_found").with_param("agent_id", explicit_id))?;
        return Ok((agent, false));
    }
    let squad_ids = extract_squad_agent_ids(order);
    let chief = resolve_strong_planner_agent(agent_repo, settings, &squad_ids)?;
    Ok((chief, true))
}

/// Build concise, read-only `(system_prompt, user_prompt)` grounded strictly in the current
/// WorkOrder's goal, stage/unit statuses, artifact manifest, child rollups, linked docs, and
/// active QuestionCard discussion history.
pub fn build_order_discussion_prompts(
    order: &WorkOrder,
    agent: &Agent,
    linked_docs: &[ProjectDoc],
    question_id: &str,
    user_prompt: &str,
    evidence_ref: &str,
    locale: PromptLocale,
) -> (String, String) {
    let base_role = agent.role_prompt.trim();
    let discipline = match locale {
        PromptLocale::ZhCn => concat!(
            "你正在任务详情页右侧的对齐讨论栏中以【只读协作模式】回应用户提问。\n",
            "要求：\n",
            "1. 严格基于下方提供的任务目标、当前执行进展、改动文件清单、子任务回流结论与问题卡讨论作答，不臆造未发生的文件修改。\n",
            "2. 严禁修改本地文件或声称已改完代码；若需要改代码或返工，直接给出清晰可执行的建议或边界判断。\n",
            "3. 回答简洁、直接、结构清晰，直奔重点。"
        ),
        PromptLocale::EnUs => concat!(
            "You are answering a user question inside the task collaboration sidebar in READ-ONLY mode.\n",
            "Rules:\n",
            "1. Ground your answer strictly in the task brief, live stage/unit statuses, artifact manifest, child rollups, and question card discussion below; never fabricate unverified edits.\n",
            "2. Do NOT edit local files or claim to have applied code changes; if implementation or rework is needed, state clear actionable guidance.\n",
            "3. Keep your response concise, direct, and well-structured."
        ),
    };
    let system_prompt = if base_role.is_empty() {
        discipline.to_string()
    } else {
        format!("{base_role}\n\n{discipline}")
    };

    let mut stage_lines = Vec::new();
    for st in &order.stages {
        stage_lines.push(format!(
            "- [{}] {} ({})",
            st.status.as_str(),
            st.title.trim(),
            st.role_key.trim()
        ));
        for u in &st.units {
            let art_list: Vec<&str> = u
                .latest_artifacts
                .iter()
                .take(8)
                .map(|a| a.relative_path.as_str())
                .collect();
            let summary_snip = take_chars(u.summary.trim(), 220);
            let mut line = format!("  * {} [{}]", u.title.trim(), u.status.as_str());
            if !summary_snip.is_empty() {
                line.push_str(&format!(" — {summary_snip}"));
            }
            if !art_list.is_empty() {
                line.push_str(&format!(" | files: {}", art_list.join(", ")));
            }
            stage_lines.push(line);
        }
    }

    let rollup_lines: Vec<String> = order
        .task_meta
        .get("childRollups")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .take(8)
                .filter_map(|item| {
                    let title = item.get("childTitle").and_then(|v| v.as_str())?;
                    let summary = item.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                    Some(format!("- {title}: {}", take_chars(summary.trim(), 220)))
                })
                .collect()
        })
        .unwrap_or_default();

    let doc_lines: Vec<String> = linked_docs
        .iter()
        .take(4)
        .map(|d| format!("- [#{}: {}]\n  {}", d.id, d.title.trim(), take_chars(d.content.trim(), 600)))
        .collect();

    let active_q = order
        .task_meta
        .get("questionCards")
        .and_then(|v| v.as_array())
        .and_then(|cards| {
            if !question_id.trim().is_empty() {
                cards.iter().find(|c| {
                    c.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| id == question_id.trim())
                        .unwrap_or(false)
                })
            } else {
                cards
                    .iter()
                    .find(|c| !c.get("decided").and_then(|v| v.as_bool()).unwrap_or(false))
                    .or_else(|| cards.first())
            }
        });

    let mut q_section = String::new();
    if let Some(q) = active_q {
        let q_title = q.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let q_prob = q
            .get("originalProblem")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !q_title.trim().is_empty() {
            q_section.push_str(&format!("QuestionCard: {}\n", q_title.trim()));
        }
        if !q_prob.trim().is_empty() {
            q_section.push_str(&format!("Original Problem: {}\n", take_chars(q_prob.trim(), 500)));
        }
        if let Some(clauses) = q.get("alignmentItems").and_then(|v| v.as_array()) {
            let clause_lines: Vec<String> = clauses
                .iter()
                .take(10)
                .filter_map(|c| {
                    let t = c.get("title").and_then(|v| v.as_str())?;
                    let st = c.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    Some(format!("- [{st}] {t}"))
                })
                .collect();
            if !clause_lines.is_empty() {
                q_section.push_str(&format!("Alignment Clauses:\n{}\n", clause_lines.join("\n")));
            }
        }
        if let Some(notes) = q.get("discussions").and_then(|v| v.as_array()) {
            let tail_start = notes.len().saturating_sub(8);
            let note_lines: Vec<String> = notes[tail_start..]
                .iter()
                .filter_map(|n| {
                    let author = n.get("authorName").and_then(|v| v.as_str())?;
                    let text = n.get("content").and_then(|v| v.as_str())?;
                    Some(format!("- {author}: {}", take_chars(text.trim(), 300)))
                })
                .collect();
            if !note_lines.is_empty() {
                q_section.push_str(&format!("Recent Discussion:\n{}\n", note_lines.join("\n")));
            }
        }
    }

    let raw_brief = if !order.raw_input.trim().is_empty() {
        sanitize_work_brief(&order.raw_input)
    } else {
        sanitize_work_brief(&order.brief)
    };
    let clean_ev = evidence_ref.trim();

    let mut sections = Vec::new();
    match locale {
        PromptLocale::ZhCn => {
            sections.push(format!(
                "【任务概览】\n标题：{}\n状态：{}\n目标与要求：\n{}",
                order.title.trim(),
                order.status.as_str(),
                take_chars(&raw_brief, 1200)
            ));
            if !stage_lines.is_empty() {
                sections.push(format!("【当前执行阶段与产物】\n{}", stage_lines.join("\n")));
            }
            if !rollup_lines.is_empty() {
                sections.push(format!("【已完成子任务回流结论】\n{}", rollup_lines.join("\n")));
            }
            if !doc_lines.is_empty() {
                sections.push(format!("【关联项目文档】\n{}", doc_lines.join("\n")));
            }
            if !q_section.trim().is_empty() {
                sections.push(format!("【当前对齐问题卡】\n{}", q_section.trim()));
            }
            if !clean_ev.is_empty() {
                sections.push(format!("【用户引用的依据】\n{clean_ev}"));
            }
            sections.push(format!("【用户当前提问】\n{}", user_prompt.trim()));
        }
        PromptLocale::EnUs => {
            sections.push(format!(
                "[Task Overview]\nTitle: {}\nStatus: {}\nGoal & Requirements:\n{}",
                order.title.trim(),
                order.status.as_str(),
                take_chars(&raw_brief, 1200)
            ));
            if !stage_lines.is_empty() {
                sections.push(format!("[Execution Stages & Artifacts]\n{}", stage_lines.join("\n")));
            }
            if !rollup_lines.is_empty() {
                sections.push(format!("[Completed Child Rollups]\n{}", rollup_lines.join("\n")));
            }
            if !doc_lines.is_empty() {
                sections.push(format!("[Linked Project Documents]\n{}", doc_lines.join("\n")));
            }
            if !q_section.trim().is_empty() {
                sections.push(format!("[Active Question Card]\n{}", q_section.trim()));
            }
            if !clean_ev.is_empty() {
                sections.push(format!("[Cited Evidence]\n{clean_ev}"));
            }
            sections.push(format!("[Current User Question]\n{}", user_prompt.trim()));
        }
    }

    (system_prompt, sections.join("\n\n"))
}

/// Re-read fresh `WorkOrder` from SQLite and append the Agent's reply note to the matching
/// QuestionCard without clobbering concurrent user edits.
#[allow(clippy::too_many_arguments)]
pub fn append_agent_reply_to_question_cards(
    work_repo: &WorkRepo,
    order_id: &str,
    question_id: &str,
    agent: &Agent,
    is_chief_call: bool,
    reply_text: &str,
    evidence_ref: &str,
    locale: PromptLocale,
) -> AppResult<WorkOrder> {
    let fresh = work_repo
        .get_order(order_id)?
        .ok_or_else(|| AppError::not_found("work.not_found").with_param("order_id", order_id))?;

    let mut cards: Vec<Value> = fresh
        .task_meta
        .get("questionCards")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut note = Map::new();
    note.insert("id".to_string(), json!(uid("dn")));
    note.insert("authorName".to_string(), json!(agent.name.trim()));
    note.insert(
        "authorRole".to_string(),
        json!(role_label(&agent.title, locale)),
    );
    note.insert(
        "authorAvatarText".to_string(),
        json!(if !agent.avatar_emoji.trim().is_empty() {
            agent.avatar_emoji.trim().to_string()
        } else {
            agent.name.chars().take(1).collect::<String>()
        }),
    );
    note.insert("authorAgentId".to_string(), json!(agent.id));
    note.insert(
        "mode".to_string(),
        json!(if is_chief_call { "chief" } else { "dispatch_agent" }),
    );
    note.insert("content".to_string(), json!(reply_text.trim()));
    if !evidence_ref.trim().is_empty() {
        note.insert("evidenceRef".to_string(), json!(evidence_ref.trim()));
    }
    note.insert("createdAt".to_string(), json!(now_epoch()));
    let note_val = Value::Object(note);

    let target_idx = if !question_id.trim().is_empty() {
        cards.iter().position(|c| {
            c.get("id")
                .and_then(|v| v.as_str())
                .map(|id| id == question_id.trim())
                .unwrap_or(false)
        })
    } else {
        cards
            .iter()
            .position(|c| !c.get("decided").and_then(|v| v.as_bool()).unwrap_or(false))
            .or_else(|| if cards.is_empty() { None } else { Some(0) })
    };

    if let Some(idx) = target_idx {
        if let Some(card_obj) = cards[idx].as_object_mut() {
            let entry = card_obj
                .entry("discussions".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = entry.as_array_mut() {
                arr.push(note_val);
            }
        }
    } else {
        let code = format!("Q{}", cards.len() + 1);
        let fallback_card = json!({
            "id": if question_id.trim().is_empty() { uid("qc") } else { question_id.trim().to_string() },
            "code": code,
            "title": fresh.title.trim(),
            "originalProblem": if !fresh.raw_input.trim().is_empty() { fresh.raw_input.trim() } else { fresh.brief.trim() },
            "initiatorName": agent.name.trim(),
            "understood": true,
            "agreed": false,
            "decided": false,
            "alignmentItems": [],
            "discussions": [note_val],
            "createdAt": now_epoch(),
        });
        cards.insert(0, fallback_card);
    }

    let mut patch = Map::new();
    patch.insert("questionCards".to_string(), Value::Array(cards));
    work_repo
        .update_order_meta(
            order_id,
            &UpdateWorkOrderMetaInput {
                task_meta_patch: Some(patch),
                ..Default::default()
            },
        )?
        .ok_or_else(|| AppError::not_found("work.not_found").with_param("order_id", order_id))
}

fn build_discussion_room(order: &WorkOrder, workspace_path: &str) -> Room {
    Room {
        id: format!("work_discuss_{}", order.id),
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

/// Run one real read-only backend Agent turn for an L1 sidebar `@mention`, persist the reply
/// onto the QuestionCard's `discussions` in SQLite, and emit `on_order_updated`.
#[allow(clippy::too_many_arguments)]
pub async fn run_order_agent_discussion<F>(
    input: &AskWorkOrderAgentInput,
    agent_repo: &AgentRepo,
    work_repo: &WorkRepo,
    ws_repo: &WorkspaceRepo,
    doc_repo: &ProjectDocRepo,
    settings_repo: &SettingsRepo,
    sidecar: &BuiltinSidecarManager,
    runtime_dir: PathBuf,
    on_order_updated: F,
) -> AppResult<AskWorkOrderAgentResult>
where
    F: Fn(&WorkOrder),
{
    let prompt = input.prompt.trim();
    if prompt.is_empty() {
        return Err(AppError::invalid("work.prompt_required"));
    }

    let order = work_repo
        .get_order(input.order_id.trim())?
        .ok_or_else(|| {
            AppError::not_found("work.not_found").with_param("order_id", input.order_id.as_str())
        })?;
    let settings = settings_repo.get("")?;
    let locale = PromptLocale::from_code(&settings.locale);

    let (target_agent, is_chief_call) = resolve_discussion_target_agent(
        agent_repo,
        &settings,
        &order,
        &input.target_agent_id,
    )?;

    let linked_docs: Vec<ProjectDoc> = order
        .source_doc_ids
        .iter()
        .filter_map(|id| doc_repo.get(*id).ok().flatten())
        .collect();
    let workspace_path = if !order.root_workspace_id.trim().is_empty() {
        ws_repo.resolve_effective_cwd(&order.root_workspace_id)?
    } else {
        String::new()
    };

    let (sys_prompt, usr_prompt) = build_order_discussion_prompts(
        &order,
        &target_agent,
        &linked_docs,
        &input.question_id,
        prompt,
        &input.evidence_ref,
        locale,
    );

    let mut runner_agent = target_agent.clone();
    runner_agent.role_prompt = sys_prompt;
    runner_agent.sandbox_mode = "readonly".to_string();
    let discuss_room = build_discussion_room(&order, &workspace_path);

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

    let discuss_ctrl = TurnControl::standalone(
        format!("work_discuss_{}_{}", order.id, input.question_id),
        order.space_id.clone(),
    );
    let turn = run_provider_turn_controlled(
        &target_agent.provider,
        &runner_agent,
        &discuss_room,
        &usr_prompt,
        "",
        "",
        &[],
        DISCUSSION_TIMEOUT_SECS,
        Some(&local_ctx),
        None,
        &discuss_ctrl,
    )
    .await;

    let reply_text = turn.text.trim();
    if reply_text.is_empty() {
        let err_detail = if !turn.error.trim().is_empty() {
            turn.error
        } else {
            "Agent returned an empty response".to_string()
        };
        return Err(AppError::with_detail("work.ask_agent_failed", err_detail));
    }

    let updated = append_agent_reply_to_question_cards(
        work_repo,
        &order.id,
        &input.question_id,
        &target_agent,
        is_chief_call,
        reply_text,
        &input.evidence_ref,
        locale,
    )?;
    on_order_updated(&updated);

    Ok(AskWorkOrderAgentResult {
        order: updated,
        reply_agent_id: target_agent.id,
        reply_agent_name: target_agent.name,
        reply_content: reply_text.to_string(),
    })
}
