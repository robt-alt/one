use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::domain::agent::{normalize_role_key, role_label_zh, Agent, UpdateAgentInput};
use crate::domain::orchestration::directives::{
    extract_cite_doc_ids, extract_done_flag, extract_fetch_topic_ids, extract_goal_directive,
    extract_goal_shift_directive, extract_handoff_status, extract_learnings, extract_mentions,
    extract_next_hint, extract_read_doc_ids, extract_read_room_doc_ids, extract_ready_work,
    extract_reply_summary, extract_reroute, extract_self_updates, extract_work_order,
    extract_work_rework, strip_handoff_lines, strip_leading_speaker_prefix, strip_self_directives,
    strip_self_directives_allow_empty, GoalShiftDirective, ReadyWorkDirective, RerouteDirective,
    WorkOrderDirective, WorkReworkDirective,
};
use crate::domain::room::Room;
use crate::domain::work::launch_planner::extract_auto_title;
use crate::infra::mcp::McpTurnEffects;
use crate::infra::sqlite::{agent_repo::AgentRepo, room_repo::RoomRepo};
use crate::shared::text::take_chars;

pub(crate) struct ProcessedReply {
    pub agent: Agent,
    pub display_name: String,
    pub clean_reply: String,
    pub meta: Map<String, Value>,
    pub mentioned_ids: Vec<String>,
    pub member_names: HashMap<String, String>,
    pub next_hint: String,
    pub handoff_status: String,
    pub reply_done: bool,
    pub reroute_dir: Option<RerouteDirective>,
    pub goal_dir: Option<String>,
    pub goal_shift_dir: Option<GoalShiftDirective>,
    pub ready_work_dir: Option<ReadyWorkDirective>,
    pub work_order_dir: Option<WorkOrderDirective>,
    pub work_rework_dir: Option<WorkReworkDirective>,
    pub profile_changed: bool,
    pub room_nick_changed: bool,
}

/// Process a raw provider reply: apply self-service `[NICK]`/`[PROFILE]` edits, handle `[REROUTE]`,
/// strip internal directives & speaker prefixes, surface `[LEARN]` as user-confirmed suggestions,
/// and build message `meta`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn process_agent_reply(
    room_id: &str,
    agent_id: &str,
    agent: Agent,
    room: Room,
    display_name: String,
    raw_reply: &str,
    thinking_text: &str,
    fetched_topics_used: &[i64],
    fetched_docs_used: &[(i64, String, i64)],
    cited_docs_used: &[(i64, String)],
    duration_ms: i64,
    hop: i32,
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    triggered_by_name: &str,
    mcp_effects: &McpTurnEffects,
    agent_repo: &AgentRepo,
    room_repo: &RoomRepo,
) -> ProcessedReply {
    process_agent_reply_with_goal_policy(
        room_id,
        agent_id,
        agent,
        room,
        display_name,
        raw_reply,
        thinking_text,
        fetched_topics_used,
        fetched_docs_used,
        cited_docs_used,
        duration_ms,
        hop,
        trace_id,
        parent_msg_id,
        triggered_by_name,
        mcp_effects,
        agent_repo,
        room_repo,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn process_agent_reply_with_goal_policy(
    room_id: &str,
    agent_id: &str,
    mut agent: Agent,
    room: Room,
    mut display_name: String,
    raw_reply: &str,
    thinking_text: &str,
    fetched_topics_used: &[i64],
    fetched_docs_used: &[(i64, String, i64)],
    cited_docs_used: &[(i64, String)],
    duration_ms: i64,
    hop: i32,
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    triggered_by_name: &str,
    mcp_effects: &McpTurnEffects,
    agent_repo: &AgentRepo,
    room_repo: &RoomRepo,
    allow_goal_shift: bool,
) -> ProcessedReply {
    let reply_text = if raw_reply.trim().is_empty() {
        "（已完成执行，无文本输出）".to_string()
    } else {
        raw_reply.to_string()
    };

    // Apply self-service [NICK] / [PROFILE] text-fallback updates strictly scoped to (room_id, agent_id)
    let self_updates = extract_self_updates(&reply_text);
    let mut applied_self_updates: Vec<String> = mcp_effects.self_updates.clone();
    let mut profile_changed = false;
    let mut room_nick_changed = false;

    if !self_updates.profile.is_empty() {
        let mut patch = UpdateAgentInput::default();
        let mut text_profile_changes: Vec<String> = Vec::new();
        if let Some(desired) = self_updates.profile.get("name") {
            let taken = agent_repo
                .list()
                .unwrap_or_default()
                .into_iter()
                .any(|a| a.id != agent_id && a.name == *desired);
            if !taken {
                patch.name = Some(desired.clone());
                text_profile_changes.push(format!("名称 → {desired}"));
            }
        }
        if let Some(v) = self_updates.profile.get("title") {
            let norm = normalize_role_key(v);
            patch.title = Some(norm.to_string());
            text_profile_changes.push(format!("职责 → {}", role_label_zh(norm)));
        }
        if let Some(v) = self_updates.profile.get("personality") {
            patch.personality = Some(v.clone());
            text_profile_changes.push(format!("性格 → {v}"));
        }
        if let Some(v) = self_updates.profile.get("avatar_emoji") {
            patch.avatar_emoji = Some(v.clone());
            text_profile_changes.push(format!("头像 → {v}"));
        }
        if let Some(v) = self_updates.profile.get("avatar_color") {
            patch.avatar_color = Some(v.clone());
            text_profile_changes.push(format!("颜色 → {v}"));
        }
        if let Some(v) = self_updates.profile.get("role_prompt") {
            patch.role_prompt = Some(v.clone());
            text_profile_changes.push("提示词已更新".to_string());
        }
        if !text_profile_changes.is_empty() {
            if let Ok(Some(updated_ag)) = agent_repo.update(agent_id, &patch) {
                agent = updated_ag;
                profile_changed = true;
                for label in text_profile_changes {
                    if !applied_self_updates.contains(&label) {
                        applied_self_updates.push(label);
                    }
                }
            }
        }
    }

    if let Some(ref req_nick) = self_updates.room_nickname {
        if room_repo
            .set_member_nickname(room_id, agent_id, req_nick)
            .is_ok()
        {
            room_nick_changed = true;
            let label = if req_nick.is_empty() {
                "已恢复显示原名".to_string()
            } else {
                format!("本群昵称 → {req_nick}")
            };
            if !applied_self_updates.contains(&label) {
                applied_self_updates.push(label);
            }
        }
    }

    let fresh_room = room_repo.get(room_id).ok().flatten().unwrap_or(room);
    if profile_changed || room_nick_changed {
        display_name = fresh_room
            .members
            .iter()
            .find(|m| m.agent.id == agent_id)
            .map(|m| m.effective_name().to_string())
            .unwrap_or_else(|| agent.name.clone());
    }

    let raw_goal_shift = extract_goal_shift_directive(&reply_text);
    let raw_goal = extract_goal_directive(&reply_text);

    let goal_shift_dir = if allow_goal_shift
        && fresh_room.kind == "group"
        && !fresh_room.active_goal.trim().is_empty()
    {
        raw_goal_shift.clone().filter(|gs| {
            let new_norm = gs.new_goal.trim().to_ascii_lowercase();
            let old_norm = fresh_room.active_goal.trim().to_ascii_lowercase();
            new_norm.is_empty() || new_norm != old_norm
        })
    } else {
        None
    };

    let reroute_dir = if goal_shift_dir.is_none()
        && fresh_room.kind == "group"
        && fresh_room.admin_enabled
    {
        extract_reroute(&reply_text)
    } else {
        None
    };

    let goal_dir = if goal_shift_dir.is_none()
        && reroute_dir.is_none()
        && fresh_room.kind == "group"
        && fresh_room.active_goal.trim().is_empty()
    {
        raw_goal.clone()
    } else {
        None
    };

    let mut next_hint = String::new();
    let mut reply_summary;
    let mut reply_done = false;
    let mut ready_work_dir: Option<ReadyWorkDirective> = None;
    let mut work_order_dir: Option<WorkOrderDirective> = None;
    let mut work_rework_dir: Option<WorkReworkDirective> = None;
    let mut mentioned_ids: Vec<String> = Vec::new();
    let mut handoff_targets: Vec<Value> = Vec::new();
    let mut handoff_status = String::new();
    let mut suggested_learnings: Vec<Value> = mcp_effects
        .suggested_learnings
        .iter()
        .map(|item| {
            json!({
                "title": item.title,
                "content": item.content,
            })
        })
        .collect();
    let member_names: HashMap<String, String> = fresh_room
        .members
        .iter()
        .map(|m| (m.agent.id.clone(), m.effective_name().to_string()))
        .collect();

    let clean_reply = if goal_shift_dir.is_some() {
        reply_summary = String::new();
        String::new()
    } else if let Some(ref rr) = reroute_dir {
        let role_label = if rr.suggested_role.is_empty() {
            String::new()
        } else {
            role_label_zh(&rr.suggested_role).to_string()
        };
        reply_summary = if role_label.is_empty() {
            "职责不符，已转交群管理员改派".to_string()
        } else {
            format!("职责不符，已转交群管理员寻找「{role_label}」成员")
        };
        let base = if role_label.is_empty() {
            "该问题与当前职责不符，已转交群管理员改派合适成员回答".to_string()
        } else {
            format!("该问题与当前职责不符，已转交群管理员寻找「{role_label}」身份成员回答")
        };
        if rr.reason.is_empty() {
            base
        } else {
            format!("{base}（{}）", rr.reason)
        }
    } else {
        next_hint = extract_next_hint(&reply_text);
        reply_summary = extract_reply_summary(&reply_text);
        reply_done = extract_done_flag(&reply_text) && next_hint.is_empty();
        ready_work_dir = extract_ready_work(&reply_text);
        work_order_dir = extract_work_order(&reply_text);
        work_rework_dir = extract_work_rework(&reply_text);
        handoff_status = extract_handoff_status(&reply_text);
        let learned_items = extract_learnings(&reply_text);
        let has_directives = self_updates.room_nickname.is_some()
            || !self_updates.profile.is_empty()
            || !next_hint.is_empty()
            || !reply_summary.is_empty()
            || reply_done
            || ready_work_dir.is_some()
            || work_order_dir.is_some()
            || work_rework_dir.is_some()
            || !handoff_status.is_empty()
            || !learned_items.is_empty()
            || raw_goal.is_some()
            || raw_goal_shift.is_some()
            || !extract_fetch_topic_ids(&reply_text, 5).is_empty()
            || !extract_read_doc_ids(&reply_text, 5).is_empty()
            || !extract_read_room_doc_ids(&reply_text, 5).is_empty()
            || !extract_cite_doc_ids(&reply_text, 6).is_empty()
            || !mcp_effects.written_room_docs.is_empty();
        let mut stripped = if work_order_dir.is_some() || work_rework_dir.is_some() {
            let body = strip_self_directives_allow_empty(&reply_text);
            if body.is_empty() {
                if let Some(ref rw) = work_rework_dir {
                    let fb = rw.feedback.trim();
                    let line = if fb.is_empty() {
                        "已收到审查意见，正在原沙箱继续返工修复。".to_string()
                    } else {
                        format!("已收到审查意见，正在原沙箱继续返工修复：{}", take_chars(fb, 80))
                    };
                    if reply_summary.is_empty() {
                        reply_summary = "已在原沙箱启动返工修复".to_string();
                    }
                    line
                } else if let Some(ref wo) = work_order_dir {
                    let label = if wo.title.trim().is_empty() {
                        fresh_room.name.trim()
                    } else {
                        wo.title.trim()
                    };
                    let line = if wo.subtasks.len() > 1 {
                        format!(
                            "已发起协作任务「{label}」（拆分 {} 个并行子任务），完成后由我汇总汇报。",
                            wo.subtasks.len()
                        )
                    } else {
                        format!("已发起协作任务「{label}」，完成后由我汇总汇报。")
                    };
                    if reply_summary.is_empty() {
                        reply_summary = take_chars(&format!("已发起协作任务「{label}」"), 48);
                    }
                    line
                } else {
                    body
                }
            } else {
                body
            }
        } else if !mcp_effects.written_room_docs.is_empty() {
            let body = strip_self_directives_allow_empty(&reply_text);
            if body.is_empty() {
                if mcp_effects.written_room_docs.len() == 1 {
                    let d = &mcp_effects.written_room_docs[0];
                    let verb = if d.action == "updated" {
                        "已更新"
                    } else {
                        "已生成"
                    };
                    format!(
                        "{verb}群内文档《{}》（v{}），点击下方卡片查看完整内容。",
                        d.title, d.version
                    )
                } else {
                    let titles: Vec<String> = mcp_effects
                        .written_room_docs
                        .iter()
                        .take(3)
                        .map(|d| format!("《{}》", d.title))
                        .collect();
                    format!(
                        "已整理 {} 篇群内文档（{}），点击下方卡片查看完整内容。",
                        mcp_effects.written_room_docs.len(),
                        titles.join("、")
                    )
                }
            } else {
                body
            }
        } else if has_directives {
            strip_self_directives(&reply_text)
        } else {
            reply_text.clone()
        };
        stripped = strip_leading_speaker_prefix(
            &stripped,
            &[display_name.as_str(), agent.name.as_str()],
            role_label_zh(&agent.title),
        );

        let has_work_launch = mcp_effects.launched_work_order_id.is_some()
            || mcp_effects.write_permission_request.is_some()
            || work_order_dir.is_some()
            || work_rework_dir.is_some();

        if !has_work_launch && fresh_room.kind == "group" && handoff_status == "NEED_HUMAN" {
            // Hard Priority #1: Explicit `NEED_HUMAN` / `[ASK_USER]` strictly overrides any
            // conflicting internal `交接: @Member` wake in the same message (language-agnostic).
            reply_done = false;
            mentioned_ids.clear();
            handoff_targets.clear();
            let without_handoff = strip_handoff_lines(&stripped);
            if !without_handoff.is_empty() {
                stripped = without_handoff;
            }
        } else {
            mentioned_ids = extract_mentions(&stripped, &fresh_room.members, agent_id, true);
            handoff_targets = mentioned_ids
                .iter()
                .filter_map(|mid| {
                    member_names
                        .get(mid)
                        .map(|name| json!({"id": mid, "name": name}))
                })
                .collect();
        }
        for item in learned_items {
            let dup = suggested_learnings.iter().any(|existing| {
                existing.get("title").and_then(|v| v.as_str()) == Some(item.title.as_str())
                    && existing.get("content").and_then(|v| v.as_str())
                        == Some(item.content.as_str())
            });
            if !dup {
                suggested_learnings.push(json!({
                    "title": item.title,
                    "content": item.content,
                }));
            }
        }
        if reply_summary.is_empty() && !mcp_effects.written_room_docs.is_empty() {
            let first = &mcp_effects.written_room_docs[0];
            let verb = if first.action == "updated" {
                "更新"
            } else {
                "新建"
            };
            reply_summary = if mcp_effects.written_room_docs.len() == 1 {
                take_chars(
                    &format!("已{verb}群文档《{}》v{}", first.title, first.version),
                    48,
                )
            } else {
                take_chars(
                    &format!(
                        "已沉淀 {} 篇群文档（《{}》等）",
                        mcp_effects.written_room_docs.len(),
                        first.title
                    ),
                    48,
                )
            };
        }
        stripped
    };

    let mut meta = Map::new();
    meta.insert("provider".to_string(), json!(agent.provider));
    meta.insert("model".to_string(), json!(agent.model));
    meta.insert("avatar_emoji".to_string(), json!(agent.avatar_emoji));
    meta.insert("avatar_color".to_string(), json!(agent.avatar_color));
    meta.insert("title".to_string(), json!(agent.title));
    meta.insert("duration_ms".to_string(), json!(duration_ms));
    meta.insert("hop".to_string(), json!(hop));
    if let Some(tid) = trace_id {
        meta.insert("trace_id".to_string(), json!(tid));
    }
    if let Some(pid) = parent_msg_id {
        meta.insert("parent_msg_id".to_string(), json!(pid));
    }
    if !triggered_by_name.is_empty() {
        meta.insert("triggered_by_name".to_string(), json!(triggered_by_name));
    }
    if !handoff_status.is_empty() {
        meta.insert("handoff_status".to_string(), json!(handoff_status));
    }
    if !handoff_targets.is_empty() {
        meta.insert("handoff_targets".to_string(), Value::Array(handoff_targets));
    }
    if !next_hint.is_empty() {
        meta.insert("next_hint".to_string(), json!(next_hint));
    }
    if !reply_summary.is_empty() {
        meta.insert("summary".to_string(), json!(reply_summary));
    }
    if reply_done {
        meta.insert("reply_done".to_string(), json!(true));
    }
    if !fetched_topics_used.is_empty() {
        meta.insert("fetched_topics".to_string(), json!(fetched_topics_used));
    }
    if !fetched_docs_used.is_empty() {
        let doc_entries: Vec<Value> = fetched_docs_used
            .iter()
            .map(|(id, title, version)| json!({ "id": id, "title": title, "version": version }))
            .collect();
        meta.insert("fetched_docs".to_string(), Value::Array(doc_entries));
    }
    if !mcp_effects.fetched_room_docs.is_empty() {
        let rdoc_entries: Vec<Value> = mcp_effects
            .fetched_room_docs
            .iter()
            .map(|(id, title, version)| json!({ "id": id, "title": title, "version": version }))
            .collect();
        meta.insert(
            "fetched_room_docs".to_string(),
            Value::Array(rdoc_entries),
        );
    }
    if !mcp_effects.written_room_docs.is_empty() {
        let written_entries: Vec<Value> = mcp_effects
            .written_room_docs
            .iter()
            .map(|d| {
                json!({
                    "id": d.id,
                    "title": d.title,
                    "category": d.category,
                    "summary": d.summary,
                    "version": d.version,
                    "action": d.action,
                })
            })
            .collect();
        meta.insert("room_docs".to_string(), Value::Array(written_entries));
    }
    if !cited_docs_used.is_empty() {
        let cite_entries: Vec<Value> = cited_docs_used
            .iter()
            .map(|(id, title)| json!({ "id": id, "title": title }))
            .collect();
        meta.insert("cited_docs".to_string(), Value::Array(cite_entries));
    }
    if !suggested_learnings.is_empty() {
        meta.insert(
            "suggested_learnings".to_string(),
            Value::Array(suggested_learnings),
        );
    }
    if !applied_self_updates.is_empty() {
        meta.insert("self_updates".to_string(), json!(applied_self_updates));
    }
    if reroute_dir.is_none() && !thinking_text.trim().is_empty() {
        meta.insert(
            "thinking".to_string(),
            json!(take_chars(thinking_text.trim(), 12000)),
        );
    }
    if reroute_dir.is_none() && fresh_room.kind == "group" {
        if let Some(ref rw) = ready_work_dir {
            let title = if rw.title.trim().is_empty() {
                extract_auto_title(&clean_reply, &fresh_room.name)
            } else {
                rw.title.clone()
            };
            meta.insert(
                "work_ready".to_string(),
                json!({ "title": title, "roles": rw.roles }),
            );
        }
    }
    if let Some(ref rr) = reroute_dir {
        meta.insert("is_reroute".to_string(), json!(true));
        if !rr.suggested_role.is_empty() {
            meta.insert("reroute_target_role".to_string(), json!(rr.suggested_role));
        }
        if !rr.reason.is_empty() {
            meta.insert("reroute_reason".to_string(), json!(rr.reason));
        }
    }

    ProcessedReply {
        agent,
        display_name,
        clean_reply,
        meta,
        mentioned_ids,
        member_names,
        next_hint,
        handoff_status,
        reply_done,
        reroute_dir,
        goal_dir,
        goal_shift_dir,
        ready_work_dir,
        work_order_dir,
        work_rework_dir,
        profile_changed,
        room_nick_changed,
    }
}
