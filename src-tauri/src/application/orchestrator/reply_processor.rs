use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::application::mcp_tools::handoff_tools::resolve_room_handoff_targets;
use crate::domain::agent::{normalize_role_key, role_label_zh, Agent, UpdateAgentInput};
use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::domain::orchestration::directives::{
    extract_cite_doc_ids, extract_done_flag, extract_fetch_topic_ids, extract_goal_directive,
    extract_goal_shift_directive, extract_handoff_card_directive, extract_handoff_status,
    extract_learnings, extract_legacy_handoff_note, extract_mentions, extract_next_hint,
    extract_read_doc_ids, extract_read_room_doc_ids, extract_ready_work, extract_reply_summary,
    extract_reroute, extract_self_updates, extract_work_order, extract_work_rework,
    render_member_key_mentions, strip_handoff_lines, strip_leading_speaker_prefix,
    strip_self_directives, strip_self_directives_allow_empty, GoalShiftDirective,
    ReadyWorkDirective, RerouteDirective, WorkOrderDirective, WorkReworkDirective,
};
use crate::domain::room::Room;
use crate::domain::room_doc::RoomDoc;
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
    pub handoff_card: Option<HandoffCard>,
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
        &[],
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
    room_docs: &[RoomDoc],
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
    let mut handoff_card: Option<HandoffCard> = None;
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
        let handoff_card_dir = extract_handoff_card_directive(&reply_text);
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
            || handoff_card_dir.is_some()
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
        } else if handoff_card_dir.is_some() || mcp_effects.handoff_card.is_some() {
            strip_self_directives_allow_empty(&reply_text)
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
        let has_huddle_transition =
            mcp_effects.opened_huddle.is_some() || mcp_effects.concluded_huddle.is_some();

        if has_huddle_transition && fresh_room.kind == "group" {
            handoff_card = None;
            mentioned_ids.clear();
            handoff_targets.clear();
        } else if !has_work_launch && fresh_room.kind == "group" && handoff_status == "NEED_HUMAN" {
            // Hard Priority #1: Explicit `NEED_HUMAN` / `[ASK_USER]` strictly overrides any
            // conflicting internal handoff card or `交接: @Member` wake in the same message.
            reply_done = false;
            handoff_card = None;
            mentioned_ids.clear();
            handoff_targets.clear();
            let without_handoff = strip_handoff_lines(&stripped);
            if !without_handoff.is_empty() {
                stripped = without_handoff;
            }
        } else if !has_work_launch && fresh_room.kind == "group" {
            // Priority 1: MCP `handoff_to_member` card
            // Priority 2: Fallback `[HANDOFF: ...]` directive
            // Priority 3: Zero-regression auto-synthesis from legacy standalone `交接: @成员`
            let mut candidate: Option<HandoffCard> = mcp_effects
                .handoff_card
                .clone()
                .filter(|c| c.is_valid());

            if candidate.is_none() {
                if let Some(ref dir) = handoff_card_dir {
                    let (to_ids, to_names) = resolve_room_handoff_targets(
                        &dir.to_raw,
                        &fresh_room.members,
                        agent_id,
                        &fresh_room.admin_agent_id,
                    );
                    let task = take_chars(dir.task.trim(), 160);
                    if !to_ids.is_empty() && !task.is_empty() {
                        let mut linked_docs: Vec<HandoffDocRef> = Vec::new();
                        for &did in &dir.room_doc_ids {
                            if let Some(doc_ref) =
                                resolve_room_doc_ref(did, mcp_effects, room_docs)
                            {
                                if !linked_docs.iter().any(|d| d.id == doc_ref.id) {
                                    linked_docs.push(doc_ref);
                                }
                            }
                        }
                        candidate = Some(HandoffCard {
                            to_agent_ids: to_ids,
                            to_names,
                            task,
                            provided: dir
                                .provided
                                .iter()
                                .take(4)
                                .map(|s| take_chars(s.trim(), 100))
                                .filter(|s| !s.is_empty())
                                .collect(),
                            room_docs: linked_docs,
                        });
                    }
                }
            }

            if candidate.is_none() {
                let legacy_ids = extract_mentions(&stripped, &fresh_room.members, agent_id, true);
                if !legacy_ids.is_empty() {
                    let legacy_names: Vec<String> = legacy_ids
                        .iter()
                        .filter_map(|mid| member_names.get(mid).cloned())
                        .collect();
                    let legacy_note = extract_legacy_handoff_note(&reply_text);
                    let task = if !legacy_note.is_empty() {
                        take_chars(&legacy_note, 160)
                    } else {
                        let cleaned_next = clean_next_hint_for_task(&next_hint);
                        if !cleaned_next.is_empty() {
                            take_chars(&cleaned_next, 160)
                        } else {
                            "承接本轮讨论与产出继续推进".to_string()
                        }
                    };
                    let mut provided: Vec<String> = Vec::new();
                    if !reply_summary.trim().is_empty() {
                        provided.push(take_chars(reply_summary.trim(), 100));
                    }
                    for wd in &mcp_effects.written_room_docs {
                        if provided.len() >= 4 {
                            break;
                        }
                        let item = format!("群文档《{}》v{}", wd.title, wd.version);
                        if !provided.contains(&item) {
                            provided.push(item);
                        }
                    }
                    candidate = Some(HandoffCard {
                        to_agent_ids: legacy_ids,
                        to_names: legacy_names,
                        task,
                        provided,
                        room_docs: Vec::new(),
                    });
                }
            }

            if let Some(mut card) = candidate.filter(|c| c.is_valid()) {
                card.task = render_member_key_mentions(&card.task, &fresh_room.members);
                card.provided = card
                    .provided
                    .into_iter()
                    .map(|item| render_member_key_mentions(&item, &fresh_room.members))
                    .collect();
                auto_link_handoff_room_docs(&mut card, mcp_effects);
                mentioned_ids = card.to_agent_ids.clone();
                handoff_targets = card
                    .to_agent_ids
                    .iter()
                    .enumerate()
                    .map(|(i, mid)| {
                        let name = card
                            .to_names
                            .get(i)
                            .cloned()
                            .or_else(|| member_names.get(mid).cloned())
                            .unwrap_or_default();
                        json!({"id": mid, "name": name})
                    })
                    .collect();
                // Keep chat bubble clean: remove redundant standalone `交接: @...` lines when the
                // structured Handoff Card is rendered right below the bubble.
                let without_handoff = strip_handoff_lines(&stripped);
                if !without_handoff.is_empty() {
                    stripped = without_handoff;
                } else {
                    let at_names = card
                        .to_names
                        .iter()
                        .map(|n| format!("@{n}"))
                        .collect::<Vec<_>>()
                        .join("、");
                    stripped = format!("已交接给 {at_names}，详见下方交接任务卡。");
                }
                if reply_summary.is_empty() {
                    let at_names = card
                        .to_names
                        .iter()
                        .map(|n| format!("@{n}"))
                        .collect::<Vec<_>>()
                        .join("、");
                    reply_summary =
                        take_chars(&format!("已交接给 {at_names}：{}", card.task), 48);
                }
                handoff_card = Some(card);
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
        render_member_key_mentions(&stripped, &fresh_room.members)
    };
    let next_hint = render_member_key_mentions(&next_hint, &fresh_room.members);
    let reply_summary = render_member_key_mentions(&reply_summary, &fresh_room.members);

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
    if let Some(ref card) = handoff_card {
        meta.insert("handoff_card".to_string(), json!(card));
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
        handoff_card,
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

fn resolve_room_doc_ref(
    doc_id: i64,
    mcp_effects: &McpTurnEffects,
    room_docs: &[RoomDoc],
) -> Option<HandoffDocRef> {
    if let Some(wd) = mcp_effects.written_room_docs.iter().find(|d| d.id == doc_id) {
        return Some(HandoffDocRef {
            id: wd.id,
            title: wd.title.clone(),
            version: wd.version,
        });
    }
    if let Some((id, title, ver)) = mcp_effects
        .fetched_room_docs
        .iter()
        .find(|(id, _, _)| *id == doc_id)
    {
        return Some(HandoffDocRef {
            id: *id,
            title: title.clone(),
            version: *ver,
        });
    }
    room_docs.iter().find(|d| d.id == doc_id).map(|d| HandoffDocRef {
        id: d.id,
        title: d.title.clone(),
        version: d.version,
    })
}

/// Deterministically auto-link room documents onto every Handoff Card:
/// 1. Any room doc created/updated in this turn is ALWAYS attached (and version-refreshed).
/// 2. If the card still has no room docs, attach up to 2 room docs read in this turn (e.g., review passes).
fn auto_link_handoff_room_docs(card: &mut HandoffCard, mcp_effects: &McpTurnEffects) {
    const MAX_CARD_DOCS: usize = 4;

    for wd in &mcp_effects.written_room_docs {
        if let Some(existing) = card.room_docs.iter_mut().find(|d| d.id == wd.id) {
            existing.title = wd.title.clone();
            existing.version = wd.version;
        } else if card.room_docs.len() < MAX_CARD_DOCS {
            card.room_docs.push(HandoffDocRef {
                id: wd.id,
                title: wd.title.clone(),
                version: wd.version,
            });
        }
    }

    if card.room_docs.is_empty() {
        for (id, title, version) in mcp_effects.fetched_room_docs.iter().take(2) {
            if !card.room_docs.iter().any(|d| d.id == *id) {
                card.room_docs.push(HandoffDocRef {
                    id: *id,
                    title: title.clone(),
                    version: *version,
                });
            }
        }
    }
}

fn clean_next_hint_for_task(next_hint: &str) -> String {
    let trimmed = next_hint.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let after_prefix = trimmed
        .strip_prefix("请")
        .or_else(|| trimmed.strip_prefix("由"))
        .or_else(|| trimmed.strip_prefix("ask "))
        .or_else(|| trimmed.strip_prefix("Ask "))
        .unwrap_or(trimmed)
        .trim();
    let rest = if after_prefix.starts_with('@') {
        after_prefix
            .split_whitespace()
            .skip_while(|tok| tok.starts_with('@'))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        after_prefix.to_string()
    };
    let cleaned = rest
        .trim_start_matches([':', '：', '-', '—', ',', '，', ' '])
        .trim();
    if cleaned.is_empty() {
        trimmed.to_string()
    } else {
        cleaned.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::mcp::McpWrittenRoomDoc;
    use crate::infra::sqlite::room_repo::NewRoomRecord;
    use crate::infra::sqlite::Database;

    fn setup_room_fixture() -> (std::path::PathBuf, Database, Agent, Agent, Room) {
        let dir =
            std::env::temp_dir().join(format!("one-reply-handoff-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let mk = |name: &str, title: &str| {
            agent_repo
                .create(&CreateAgentInput {
                    name: name.to_string(),
                    provider: "codex".to_string(),
                    title: title.to_string(),
                    personality: String::new(),
                    avatar_emoji: "🤖".to_string(),
                    avatar_color: "#2563eb".to_string(),
                    model: String::new(),
                    reasoning_effort: String::new(),
                    role_prompt: String::new(),
                    default_cwd: String::new(),
                    sandbox_mode: "readonly".to_string(),
                    enabled_skills: vec![],
                    node_id: String::new(),
                })
                .unwrap()
        };
        let arch = mk("方案专家", "planning");
        let rev = mk("审核专家", "review");
        let room = room_repo
            .create(&NewRoomRecord {
                name: "协议研发群".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![arch.id.clone(), rev.id.clone()],
                ..Default::default()
            })
            .unwrap();
        (dir, db, arch, rev, room)
    }

    #[test]
    fn handoff_card_auto_links_written_and_fetched_docs_and_respects_need_human() {
        let (dir, db, arch, rev, room) = setup_room_fixture();
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());

        // Case 1: MCP HandoffCard auto-links written room doc and strips redundant `交接: @审核专家`
        let mut mcp_effects = McpTurnEffects::default();
        mcp_effects.push_written_room_doc(McpWrittenRoomDoc {
            id: 7,
            title: "接口国密安全方案".to_string(),
            category: "design".to_string(),
            summary: "SM4-GCM+SM3方案".to_string(),
            version: 2,
            action: "updated".to_string(),
        });
        mcp_effects.handoff_card = Some(HandoffCard {
            to_agent_ids: vec![rev.id.clone()],
            to_names: vec!["审核专家".to_string()],
            task: "评审 nonce 防重放与密钥轮换边界".to_string(),
            provided: vec!["已更新国密加密架构与数据模型".to_string()],
            room_docs: vec![],
        });

        let p1 = process_agent_reply_with_goal_policy(
            &room.id,
            &arch.id,
            arch.clone(),
            room.clone(),
            "方案专家".to_string(),
            "已按审查建议补齐数据模型。\n交接: @审核专家\n[SUMMARY: 补齐数据模型交审核复审]",
            "",
            &[],
            &[],
            &[],
            1200,
            1,
            Some(10),
            Some(10),
            "我",
            &mcp_effects,
            &[],
            &agent_repo,
            &room_repo,
            false,
        );
        assert_eq!(p1.mentioned_ids, vec![rev.id.clone()]);
        assert!(!p1.clean_reply.contains("交接:"));
        let card1 = p1.handoff_card.expect("handoff card present");
        assert_eq!(card1.room_docs.len(), 1);
        assert_eq!(card1.room_docs[0].id, 7);
        assert_eq!(card1.room_docs[0].version, 2);
        assert!(p1.meta.get("handoff_card").is_some());

        // Case 2: Non-MCP `[HANDOFF: ...]` only (no prose) synthesizes clean bubble and binds room doc
        let rdocs = vec![RoomDoc {
            id: 9,
            room_id: room.id.clone(),
            title: "接收数据分层模型".to_string(),
            category: "contract".to_string(),
            summary: "四层信封定义".to_string(),
            content: "# Model".to_string(),
            author_agent_id: arch.id.clone(),
            author_name: "方案专家".to_string(),
            source_msg_id: Some(11),
            parent_doc_id: None,
            relation: String::new(),
            version: 3,
            promoted_project_doc_id: None,
            promoted_version: 0,
            created_at: 0.0,
            updated_at: 0.0,
        }];
        let p2 = process_agent_reply_with_goal_policy(
            &room.id,
            &arch.id,
            arch.clone(),
            room.clone(),
            "方案专家".to_string(),
            "[HANDOFF: to=@审核专家|task=核查 XML 信封字段校验规则|provided=四层契约已定稿|docs=#9]",
            "",
            &[],
            &[],
            &[],
            800,
            1,
            Some(12),
            Some(12),
            "我",
            &McpTurnEffects::default(),
            &rdocs,
            &agent_repo,
            &room_repo,
            false,
        );
        assert!(!p2.clean_reply.contains("[HANDOFF"));
        assert!(p2.clean_reply.contains("@审核专家"));
        let card2 = p2.handoff_card.expect("fallback directive parsed");
        assert_eq!(card2.room_docs.len(), 1);
        assert_eq!(card2.room_docs[0].id, 9);
        assert_eq!(card2.room_docs[0].version, 3);

        // Case 3: Legacy standalone `交接: @审核专家` auto-synthesizes card & auto-links fetched doc
        let mut fetched_effects = McpTurnEffects::default();
        fetched_effects.push_fetched_room_doc(9, "接收数据分层模型".to_string(), 3);
        let p3 = process_agent_reply_with_goal_policy(
            &room.id,
            &arch.id,
            arch.clone(),
            room.clone(),
            "方案专家".to_string(),
            "我已核对完字段映射。\n交接: @审核专家 复核异常重试逻辑\n[SUMMARY: 字段映射核对完成]",
            "",
            &[],
            &[],
            &[],
            900,
            1,
            Some(13),
            Some(13),
            "我",
            &fetched_effects,
            &rdocs,
            &agent_repo,
            &room_repo,
            false,
        );
        let card3 = p3.handoff_card.expect("legacy handoff synthesized");
        assert_eq!(card3.task, "复核异常重试逻辑");
        assert_eq!(card3.room_docs.len(), 1);
        assert_eq!(card3.room_docs[0].id, 9);

        // Case 4: Hard Priority #1 — NEED_HUMAN clears any conflicting handoff card & mentions
        let p4 = process_agent_reply_with_goal_policy(
            &room.id,
            &arch.id,
            arch.clone(),
            room.clone(),
            "方案专家".to_string(),
            "仍需确认对方是否支持国密算法。\n【结论: NEED_HUMAN】",
            "",
            &[],
            &[],
            &[],
            600,
            1,
            Some(14),
            Some(14),
            "我",
            &mcp_effects,
            &rdocs,
            &agent_repo,
            &room_repo,
            false,
        );
        assert!(p4.handoff_card.is_none());
        assert!(p4.mentioned_ids.is_empty());
        assert!(p4.meta.get("handoff_card").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
