use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label, role_routing_hint, Agent};
use crate::domain::message::Message;
use crate::domain::orchestration::directives::is_waiting_for_user_hint_for;
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::orchestration::routing_rules::{member_short_aliases, RerouteHint};
use crate::domain::room::{Room, RoomMember};
use crate::shared::text::{clean_short, compact_gist, truncate_chars};

/// Extract a strictly summary-only digest for an Agent message so small router models
/// never receive verbose raw prose: prefers `meta.summary` (`[SUMMARY: ...]`), and when
/// absent falls back to a concise single-line headline (<= `max_chars`).
fn summarize_agent_for_admin(msg: &Message, max_chars: usize) -> String {
    let self_sum = msg
        .meta
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !self_sum.is_empty() {
        return truncate_chars(self_sum, max_chars);
    }
    let first_line = msg
        .content
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(['#', '-', '*', '>', ' '])
                .trim()
        })
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_else(|| msg.content.trim());
    clean_short(first_line, max_chars, "[代码]")
}

/// Format a concise summary-only prior-context line for Hop 1.
/// Only attaches `meta.next_hint` when `pending_hint` is explicitly supplied for an active
/// waiting-for-user handoff immediately preceding the user's new reply.
fn format_clean_hop1_prior_line(msg: &Message, pending_hint: Option<&str>) -> String {
    let body = msg.content.trim();
    if msg.sender_type == "user" {
        return format!("用户: {}", clean_short(body, 60, "[代码]"));
    }
    let who = if msg.sender_name.trim().is_empty() {
        "成员"
    } else {
        msg.sender_name.trim()
    };
    let gist = summarize_agent_for_admin(msg, 48);
    if let Some(hint) = pending_hint.map(str::trim).filter(|h| !h.is_empty()) {
        format!("{who}: {gist}（待确认后建议:{hint}）")
    } else {
        format!("{who}: {gist}")
    }
}

/// Collect up to `max_lines` clean prior-context lines for Hop 1:
/// - Stops scanning backwards at any `relay_paused` boundary so terminated threads never pollute new topics;
/// - Skips `system`, `is_reroute`, `is_error`, and `is_admin_intervention` noise messages;
/// - Slices the trailing `max_lines` window before the current user message and drops any prior
///   `user` messages inside that window so older user turns (e.g. `"你们整理成文档"`) never leak
///   stale pronouns or verbs into the current turn's routing;
/// - Preserves the active waiting-for-user `next_hint` ONLY on the immediately preceding agent turn
///   when that turn paused awaiting user input (`is_admin_intervention`, `NEED_HUMAN`, or waiting-for-user hint);
/// - Omits trailing duplicate of the current `round_root_text`.
pub fn collect_hop1_prior_lines_for_room(
    recent_messages: &[Message],
    round_root_text: &str,
    user_label: &str,
    admin_agent_id: &str,
    hop: i32,
    max_lines: usize,
) -> Vec<String> {
    let mut after_pause_start = 0usize;
    for (idx, m) in recent_messages.iter().enumerate() {
        if m.sender_type == "system"
            && m.meta
                .get("sys_code")
                .and_then(|v| v.as_str())
                .map(|c| c == "relay_paused")
                .unwrap_or(false)
        {
            after_pause_start = idx + 1;
        }
    }
    let admin_id = admin_agent_id.trim();
    let tail_slice = &recent_messages[after_pause_start..];
    let mut clean_slice: Vec<(&Message, bool)> = Vec::new();
    let mut saw_admin_pause_after_last = false;
    for m in tail_slice {
        if m.sender_type == "system" {
            continue;
        }
        let is_admin_pause = m.sender_type == "agent"
            && (m
                .meta
                .get("is_admin_intervention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || (!admin_id.is_empty() && m.sender_id == admin_id));
        if is_admin_pause {
            saw_admin_pause_after_last = true;
            continue;
        }
        let is_reroute = m
            .meta
            .get("is_reroute")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_error = m
            .meta
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_reroute || is_error {
            continue;
        }
        if let Some(last) = clean_slice.last_mut() {
            if saw_admin_pause_after_last {
                last.1 = true;
            }
        }
        saw_admin_pause_after_last = false;
        clean_slice.push((m, false));
    }
    if let Some(last) = clean_slice.last_mut() {
        if saw_admin_pause_after_last {
            last.1 = true;
        }
    }

    let end = if hop == 1
        && clean_slice
            .last()
            .map(|(m, _)| m.sender_type == "user" && m.content.trim() == round_root_text.trim())
            .unwrap_or(false)
    {
        clean_slice.len().saturating_sub(1)
    } else {
        clean_slice.len()
    };
    let start = end.saturating_sub(max_lines);
    let visible = &clean_slice[start..end];
    let last_visible_idx = visible.len().saturating_sub(1);
    visible
        .iter()
        .enumerate()
        .filter(|(_, (m, _))| m.sender_type != "user")
        .map(|(i, (m, followed_by_admin_pause))| {
            let pending_hint = if i == last_visible_idx {
                let nh = m
                    .meta
                    .get("next_hint")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let hs = m
                    .meta
                    .get("handoff_status")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !nh.is_empty()
                    && (*followed_by_admin_pause
                        || hs == "NEED_HUMAN"
                        || is_waiting_for_user_hint_for(nh, user_label))
                {
                    Some(nh)
                } else {
                    None
                }
            } else {
                None
            };
            format_clean_hop1_prior_line(m, pending_hint)
        })
        .collect()
}

pub fn collect_clean_hop1_prior_lines(
    recent_messages: &[Message],
    round_root_text: &str,
    hop: i32,
    max_lines: usize,
) -> Vec<String> {
    collect_hop1_prior_lines_for_room(recent_messages, round_root_text, "用户", "", hop, max_lines)
}

pub fn format_context_line(msg: &Message) -> String {
    let body = msg.content.trim();
    if msg.sender_type == "user" {
        return format!("用户: {}", compact_gist(body, 140, 80));
    }
    let who = if msg.sender_name.trim().is_empty() {
        "成员"
    } else {
        msg.sender_name.trim()
    };
    let mut tags = Vec::new();
    if msg
        .meta
        .get("is_reroute")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        tags.push("职责不符已转交".to_string());
    }
    if let Some(st) = msg.meta.get("handoff_status").and_then(|v| v.as_str()) {
        if !st.is_empty() {
            tags.push(format!("结论:{st}"));
        }
    }
    if let Some(nh) = msg.meta.get("next_hint").and_then(|v| v.as_str()) {
        if !nh.is_empty() {
            tags.push(format!("建议下一步:{nh}"));
        }
    }
    let tag_str = if tags.is_empty() {
        String::new()
    } else {
        format!("（{}）", tags.join("｜"))
    };
    let gist = summarize_agent_for_admin(msg, 60);
    format!("{who}{tag_str}: {gist}")
}

fn format_reroute_lines(
    candidate_members: &[RoomMember],
    reroute_hints: &[RerouteHint],
    locale: PromptLocale,
    bullet_prefix: &str,
    separator: &str,
) -> String {
    let remaining_roles: HashSet<&'static str> = candidate_members
        .iter()
        .map(|m| normalize_role_key(&m.agent.title))
        .collect();
    reroute_hints
        .iter()
        .map(|r| {
            let role_part = if r.suggested_role.is_empty() {
                match locale {
                    PromptLocale::ZhCn => "其他合适身份".to_string(),
                    PromptLocale::EnUs => "another suitable role".to_string(),
                }
            } else {
                let norm = normalize_role_key(&r.suggested_role);
                let label = role_label(norm, locale);
                if remaining_roles.contains(norm) {
                    match locale {
                        PromptLocale::ZhCn => format!("「{label}」"),
                        PromptLocale::EnUs => format!("\"{label}\""),
                    }
                } else {
                    match locale {
                        PromptLocale::ZhCn => {
                            format!("「{label}」（剩余成员无该专职，请直接选最贴近问题的专业成员）")
                        }
                        PromptLocale::EnUs => {
                            format!("\"{label}\" (no remaining specialist holds this role; pick the closest domain member)")
                        }
                    }
                }
            };
            match locale {
                PromptLocale::ZhCn => {
                    if r.reason.is_empty() {
                        format!("{bullet_prefix}{} 反馈职责不符，建议改派{}", r.from_name, role_part)
                    } else {
                        format!(
                            "{bullet_prefix}{} 反馈职责不符（{}），建议改派{}",
                            r.from_name, r.reason, role_part
                        )
                    }
                }
                PromptLocale::EnUs => {
                    if r.reason.is_empty() {
                        format!("{bullet_prefix}{} rerouted; suggested {role_part}", r.from_name)
                    } else {
                        format!(
                            "{bullet_prefix}{} rerouted ({}); suggested {role_part}",
                            r.from_name, r.reason
                        )
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(separator)
}

#[allow(clippy::too_many_arguments)]
pub fn build_admin_prompt(
    room: &Room,
    admin_agent: Option<&Agent>,
    candidate_members: &[RoomMember],
    context_messages: &[Message],
    last_speakers: &[String],
    required_names: &[String],
    wave_hints: &[(String, String)],
    reroute_hints: &[RerouteHint],
    round_speaker_counts: &HashMap<String, usize>,
    loop_warning: &str,
    round_root_text: &str,
    prev_convo_partner: &str,
    hop: i32,
    max_hops: i32,
    trigger_context: &str,
    is_resume: bool,
    locale: PromptLocale,
) -> String {
    let user_fallback = match locale {
        PromptLocale::ZhCn => "用户",
        PromptLocale::EnUs => "User",
    };
    let user_label = room.effective_user_label(user_fallback);

    let members_lines: Vec<String> = candidate_members
        .iter()
        .map(|m| {
            let disp = m.effective_name();
            let rl = role_label(&m.agent.title, locale);
            let pers = if m.agent.personality.is_empty() {
                match locale {
                    PromptLocale::ZhCn => "常规",
                    PromptLocale::EnUs => "neutral",
                }
            } else {
                &m.agent.personality
            };
            let specialty = compact_gist(&m.agent.role_prompt, 70, 50);
            match locale {
                PromptLocale::ZhCn => {
                    if specialty.is_empty() {
                        format!("- {disp}｜职责类型：{rl}｜性格：{pers}｜底座：{}", m.agent.provider)
                    } else {
                        format!(
                            "- {disp}｜职责类型：{rl}｜性格：{pers}｜专长：{specialty}｜底座：{}",
                            m.agent.provider
                        )
                    }
                }
                PromptLocale::EnUs => {
                    if specialty.is_empty() {
                        format!("- {disp} | Role: {rl} | Style: {pers} | Engine: {}", m.agent.provider)
                    } else {
                        format!(
                            "- {disp} | Role: {rl} | Style: {pers} | Specialty: {specialty} | Engine: {}",
                            m.agent.provider
                        )
                    }
                }
            }
        })
        .collect();

    let compact_roster = candidate_members
        .iter()
        .map(|m| {
            let disp = m.effective_name();
            let rl = role_label(&m.agent.title, locale);
            if m.agent.personality.is_empty() {
                format!("{disp}({rl})")
            } else {
                format!("{disp}({rl}·{})", m.agent.personality)
            }
        })
        .collect::<Vec<_>>()
        .join(match locale {
            PromptLocale::ZhCn => "、",
            PromptLocale::EnUs => ", ",
        });

    let msg_lines: Vec<String> = context_messages
        .iter()
        .filter(|m| m.sender_type != "system")
        .map(format_context_line)
        .collect();

    let mut extra_blocks = String::new();
    if !loop_warning.trim().is_empty() {
        let lbl = match locale {
            PromptLocale::ZhCn => "【环路/停滞预警】",
            PromptLocale::EnUs => "[Loop/Stagnation Alert] ",
        };
        extra_blocks.push_str(&format!("{lbl}{}\n", loop_warning.trim()));
    }
    if !round_speaker_counts.is_empty() {
        let mut pairs: Vec<(&String, &usize)> = round_speaker_counts.iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let desc = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}×{v}"))
            .collect::<Vec<_>>()
            .join("、");
        extra_blocks.push_str(&format!("【本轮累计已发言统计】{desc}\n"));
    }
    if !is_resume {
        let board_gist = compact_gist(room.blackboard.trim(), 160, 80);
        if !board_gist.is_empty() {
            extra_blocks.push_str(&format!("【本群黑板要点】{board_gist}\n"));
        }
    }
    if !prev_convo_partner.is_empty() {
        extra_blocks.push_str(&format!("【上文承接主语（省略主语的答复/追问默认承接对象）】{prev_convo_partner}\n"));
    }
    if !round_root_text.is_empty() && (hop > 1 || is_resume) {
        extra_blocks.push_str(&format!(
            "【本轮原始需求/提问】{}\n",
            compact_gist(round_root_text, 160, 80)
        ));
    }
    if !required_names.is_empty() {
        extra_blocks.push_str(&format!(
            "【强制必答成员（用户明确 @ 了，尚未完成发言）】{}（全部回答前不得结束）\n",
            required_names.join("、")
        ));
    }
    if !reroute_hints.is_empty() {
        let lines = format_reroute_lines(candidate_members, reroute_hints, locale, "- ", "\n");
        extra_blocks.push_str(&format!(
            "【职责不符快速退回（必须从剩余候选成员中立即改派，不可结束本轮）】\n{lines}\n"
        ));
    }
    if !wave_hints.is_empty() {
        let lines = wave_hints
            .iter()
            .map(|(who, hint)| format!("- {who}：{hint}"))
            .collect::<Vec<_>>()
            .join("\n");
        extra_blocks.push_str(&format!(
            "【刚刚发言成员给出的可选推进范围（仅供参考，由你结合语境与规则筛选）】\n{lines}\n"
        ));
    }

    let last_desc = if last_speakers.is_empty() {
        match locale {
            PromptLocale::ZhCn => "无（刚收到用户新消息）".to_string(),
            PromptLocale::EnUs => "None (new user message)".to_string(),
        }
    } else {
        last_speakers.join("、")
    };
    let hop_desc = if max_hops > 0 {
        format!("{hop}/{max_hops}")
    } else {
        match locale {
            PromptLocale::ZhCn => format!("第 {hop} 轮（不限上限，由你把控收敛与防扯皮）"),
            PromptLocale::EnUs => format!("Hop {hop} (unlimited; guard against loops)"),
        }
    };

    if is_resume {
        let msg_body = if msg_lines.is_empty() {
            match locale {
                PromptLocale::ZhCn => "（无新增消息）".to_string(),
                PromptLocale::EnUs => "(no new messages)".to_string(),
            }
        } else {
            msg_lines.join("\n")
        };
        return render_template(
            PromptId::AdminCliResume,
            locale,
            &[
                ("hop_desc", &hop_desc),
                ("trigger_context", trigger_context),
                ("compact_roster", &compact_roster),
                ("last_desc", &last_desc),
                ("extra_blocks", &extra_blocks),
                ("msg_body", &msg_body),
                ("user_label", user_label),
            ],
        );
    }

    let admin_persona = match (locale, admin_agent) {
        (PromptLocale::ZhCn, Some(a)) => format!("你是本群的管理员好友「{}」。{}\n", a.name, a.role_prompt),
        (PromptLocale::ZhCn, None) => "你是本群的「群管理员 / 发言调度员」。\n".to_string(),
        (PromptLocale::EnUs, Some(a)) => {
            format!("You are the group's administrator \"{}\". {}\n", a.name, a.role_prompt)
        }
        (PromptLocale::EnUs, None) => {
            "You are the group's administrator and turn dispatcher.\n".to_string()
        }
    };
    let msg_body = if msg_lines.is_empty() {
        match locale {
            PromptLocale::ZhCn => "（暂无消息）".to_string(),
            PromptLocale::EnUs => "(no messages yet)".to_string(),
        }
    } else {
        msg_lines.join("\n")
    };

    render_template(
        PromptId::AdminCliFresh,
        locale,
        &[
            ("admin_persona", &admin_persona),
            ("user_label", user_label),
            ("room_name", &room.name),
            ("hop_desc", &hop_desc),
            ("trigger_context", trigger_context),
            ("last_desc", &last_desc),
            ("extra_blocks", &extra_blocks),
            ("roster", &members_lines.join("\n")),
            ("msg_body", &msg_body),
        ],
    )
}

fn hop1_work_type_header(has_prev_partner: bool, locale: PromptLocale) -> &'static str {
    match (locale, has_prev_partner) {
        (PromptLocale::ZhCn, true) => {
            "2. work_type（先判断是否直接回应【上文】刚发言者，再判断是否新派给某类专业角色）："
        }
        (PromptLocale::ZhCn, false) => "2. work_type（用户要的最终产出本质是什么？）：",
        (PromptLocale::EnUs, true) => {
            "2. `work_type` (first decide if replying directly to the prior speaker in [Prior Context], otherwise assign a specialist role):"
        }
        (PromptLocale::EnUs, false) => {
            "2. `work_type` (what final deliverable essence is requested?):"
        }
    }
}

/// Role scope hint specialized for Hop-1 routing: when continuing after a 1-on-1 prior speaker,
/// frames specialist roles as explicit handoffs/new assignments so direct pushback/questioning
/// aimed at the prior speaker stays cleanly in `"follow_up"` instead of collapsing into `"review"`.
fn hop1_role_routing_hint(
    role_key: &str,
    has_prev_partner: bool,
    locale: PromptLocale,
) -> &'static str {
    if !has_prev_partner {
        return role_routing_hint(role_key, locale);
    }
    match (locale, role_key) {
        (PromptLocale::ZhCn, "planning") => {
            "新派架构设计、需求拆解、模块边界或技术选型任务，不动手写改代码"
        }
        (PromptLocale::ZhCn, "review") => {
            "请专职评审角色审查方案或代码、排查漏洞风险或给出验收结论（不是直接反问刚发言者）"
        }
        (PromptLocale::ZhCn, "execution") => {
            "新派写代码、写脚本、修bug、改文件或跑命令落地任务"
        }
        (PromptLocale::ZhCn, "research") => {
            "新派事实调研、查证数据或对比资料任务，不动手改代码"
        }
        (PromptLocale::ZhCn, "creative") => "新派文案、命名、视觉或内容表达创作任务",
        (PromptLocale::EnUs, "planning") => {
            "assigning a new planning, architecture, module boundary, or tech choice task — no hands-on coding"
        }
        (PromptLocale::EnUs, "review") => {
            "asking a dedicated reviewer to audit a plan/code, spot risks/bugs, or sign off (NOT pushing back directly on the prior speaker's reply)"
        }
        (PromptLocale::EnUs, "execution") => {
            "assigning a new hands-on coding, scripting, bug-fixing, file-editing, or command-running task"
        }
        (PromptLocale::EnUs, "research") => {
            "assigning a new fact-checking, data lookup, or comparative research task — no code changes"
        }
        (PromptLocale::EnUs, "creative") => {
            "assigning a new copywriting, naming, visual design, or creative content task"
        }
        _ => role_routing_hint(role_key, locale),
    }
}

fn build_hop1_work_type_rules(
    active_roles: &[&'static str],
    include_non_task: bool,
    has_prev_partner: bool,
    locale: PromptLocale,
) -> String {
    let mut rules = String::new();
    if include_non_task {
        match (locale, has_prev_partner) {
            (PromptLocale::ZhCn, true) => {
                rules.push_str(
                    "   - \"follow_up\"：直接回应【上文】刚发言者（追问细节、质疑或反问其刚才的输出异常/缺失、要求其解释/补充/重做、让其继续，或顺口打招呼）\n",
                );
            }
            (PromptLocale::ZhCn, false) => {
                rules.push_str(
                    "   - \"chat\"：仅打招呼、报到或普通闲聊，没有提出专业交付任务\n",
                );
            }
            (PromptLocale::EnUs, true) => {
                rules.push_str(
                    "   - \"follow_up\": replying directly to the prior speaker in [Prior Context] (greetings, follow-up questions, questioning/pushing back on their broken or incomplete output, asking them to explain, supplement, redo, or continue)\n",
                );
            }
            (PromptLocale::EnUs, false) => {
                rules.push_str(
                    "   - \"chat\": greeting, check-in, or casual banter with no specialist deliverable\n",
                );
            }
        }
    }
    for &rk in active_roles {
        let hint = hop1_role_routing_hint(rk, has_prev_partner, locale);
        match locale {
            PromptLocale::ZhCn => rules.push_str(&format!("   - \"{rk}\"：{hint}\n")),
            PromptLocale::EnUs => rules.push_str(&format!("   - \"{rk}\": {hint}\n")),
        }
    }
    if include_non_task {
        match locale {
            PromptLocale::ZhCn => {
                rules.push_str("   - \"stop\"：用户明确要求暂停、先这样、不用回复\n");
            }
            PromptLocale::EnUs => {
                rules.push_str("   - \"stop\": user explicitly asks to pause, stop, or not reply\n");
            }
        }
    }
    rules.trim_end_matches('\n').to_string()
}

/// Compact `(system_prompt, user_prompt)` tuned for 0.5B–7B local small models (`builtin` / `ollama`).
/// Renders clean external templates from `src-tauri/prompts/<locale>/` using pure 2-axis
/// extraction-first routing (`subject` -> `work_type` -> `agents` on Hop 1; `action` -> `agents` on Hop 2+).
#[allow(clippy::too_many_arguments)]
pub fn build_compact_local_admin_prompts(
    room: &Room,
    candidate_members: &[RoomMember],
    recent_messages: &[Message],
    last_speakers: &[String],
    required_names: &[String],
    wave_hints: &[(String, String)],
    reroute_hints: &[RerouteHint],
    _round_speaker_counts: &HashMap<String, usize>,
    loop_warning: &str,
    round_root_text: &str,
    prev_convo_partner: &str,
    hop: i32,
    trigger_context: &str,
    allow_stop: bool,
    locale: PromptLocale,
) -> (String, String) {
    let user_fallback = match locale {
        PromptLocale::ZhCn => "用户",
        PromptLocale::EnUs => "User",
    };
    let user_label = room.effective_user_label(user_fallback);

    let mut active_roles: Vec<&'static str> = Vec::new();
    for m in candidate_members {
        let rk = normalize_role_key(&m.agent.title);
        if rk != "coordination" && !active_roles.contains(&rk) {
            active_roles.push(rk);
        }
    }

    let has_prev_partner = hop == 1 && !prev_convo_partner.trim().is_empty() && reroute_hints.is_empty();
    let system_prompt = if !allow_stop {
        let work_type_header = hop1_work_type_header(has_prev_partner, locale);
        let work_type_rules = build_hop1_work_type_rules(
            &active_roles,
            reroute_hints.is_empty(),
            has_prev_partner,
            locale,
        );
        render_template(
            PromptId::AdminLocalHop1Sys,
            locale,
            &[
                ("work_type_header", work_type_header),
                ("work_type_rules", &work_type_rules),
            ],
        )
    } else {
        render_template(
            PromptId::AdminLocalHop2Sys,
            locale,
            &[("user_label", user_label)],
        )
    };

    let mut name_to_key: HashMap<String, String> = HashMap::new();
    let mut roster_lines = Vec::new();
    for m in candidate_members {
        let key = m.agent.id.as_str();
        let disp = m.effective_name();
        name_to_key
            .entry(disp.to_string())
            .or_insert_with(|| key.to_string());
        name_to_key
            .entry(m.agent.name.trim().to_string())
            .or_insert_with(|| key.to_string());

        let rk = normalize_role_key(&m.agent.title);
        let short_list: Vec<String> = member_short_aliases(m)
            .into_iter()
            .filter(|a| a != disp)
            .collect();
        let mut details = Vec::new();
        if !short_list.is_empty() {
            let alias_lbl = match locale {
                PromptLocale::ZhCn => "简称",
                PromptLocale::EnUs => "alias",
            };
            details.push(format!("{alias_lbl}:{}", short_list.join("/")));
        }
        let role_lbl = match locale {
            PromptLocale::ZhCn => "职责",
            PromptLocale::EnUs => "role",
        };
        details.push(format!("{role_lbl}={rk}({})", role_label(rk, locale)));
        if !m.agent.personality.trim().is_empty() {
            let pers_lbl = match locale {
                PromptLocale::ZhCn => "性格",
                PromptLocale::EnUs => "style",
            };
            details.push(format!("{pers_lbl}={}", m.agent.personality.trim()));
        }
        let specialty = compact_gist(&m.agent.role_prompt, 56, 40);
        if !specialty.is_empty() {
            let spec_lbl = match locale {
                PromptLocale::ZhCn => "专长",
                PromptLocale::EnUs => "specialty",
            };
            details.push(format!("{spec_lbl}={specialty}"));
        }
        roster_lines.push(format!("- {key}｜{disp}｜{}", details.join("｜")));
    }

    let label_with_key = |name: &str| -> String {
        if let Some(k) = name_to_key.get(name) {
            format!("{k}({name})")
        } else {
            name.to_string()
        }
    };

    // Collect pause-isolated, summary-only prior context lines for Hop 1 (last 1–2 clean turns).
    let msg_lines: Vec<String> = if !allow_stop {
        collect_hop1_prior_lines_for_room(
            recent_messages,
            round_root_text,
            user_label,
            &room.admin_agent_id,
            hop,
            2,
        )
    } else {
        Vec::new()
    };

    let mut extra_blocks = String::new();
    if !required_names.is_empty() {
        let reqs: Vec<String> = required_names.iter().map(|n| label_with_key(n)).collect();
        extra_blocks.push_str(&format!("【必答成员】{}\n", reqs.join("、")));
    }
    if !loop_warning.trim().is_empty() {
        let lbl = match locale {
            PromptLocale::ZhCn => "【环路/停滞预警】",
            PromptLocale::EnUs => "[Loop/Stagnation Alert] ",
        };
        extra_blocks.push_str(&format!("{lbl}{}\n", loop_warning.trim()));
    }
    if !reroute_hints.is_empty() {
        let lines = format_reroute_lines(candidate_members, reroute_hints, locale, "", "；");
        extra_blocks.push_str(&format!("【快速退回改派】{lines}\n"));
    }

    let roster_text = roster_lines.join("\n");
    let user_prompt = if !allow_stop {
        if !last_speakers.is_empty() {
            extra_blocks.push_str(&format!("【刚发言】{}\n", last_speakers.join("、")));
        }
        if !wave_hints.is_empty() {
            let hints = wave_hints
                .iter()
                .map(|(who, h)| format!("{who}建议:{h}"))
                .collect::<Vec<_>>()
                .join("；");
            extra_blocks.push_str(&format!("【推进建议】{hints}\n"));
        }
        let history_block = if msg_lines.is_empty() {
            String::new()
        } else {
            let hdr = match locale {
                PromptLocale::ZhCn => "【上文】",
                PromptLocale::EnUs => "[Prior Context]",
            };
            format!("{hdr}\n{}\n\n", msg_lines.join("\n"))
        };
        let hop_str = hop.to_string();
        let root_gist = compact_gist(round_root_text, 160, 100);
        render_template(
            PromptId::AdminLocalHop1User,
            locale,
            &[
                ("room_name", &room.name),
                ("hop", &hop_str),
                ("trigger_context", trigger_context),
                ("history_block", &history_block),
                ("roster", &roster_text),
                ("extra_blocks", &extra_blocks),
                ("root_text", &root_gist),
            ],
        )
    } else {
        let just_spoke_lines: Vec<String> = recent_messages
            .iter()
            .rev()
            .filter(|m| m.sender_type == "agent")
            .take(last_speakers.len().max(1))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(format_context_line)
            .collect();
        let hints_text = if wave_hints.is_empty() {
            match locale {
                PromptLocale::ZhCn => "无".to_string(),
                PromptLocale::EnUs => "None".to_string(),
            }
        } else {
            wave_hints
                .iter()
                .map(|(_, h)| h.as_str())
                .collect::<Vec<_>>()
                .join("；")
        };
        let just_spoke = if just_spoke_lines.is_empty() {
            match locale {
                PromptLocale::ZhCn => "（无）".to_string(),
                PromptLocale::EnUs => "(none)".to_string(),
            }
        } else {
            just_spoke_lines.join("\n")
        };
        let root_gist = compact_gist(round_root_text, 140, 80);
        render_template(
            PromptId::AdminLocalHop2User,
            locale,
            &[
                ("roster", &roster_text),
                ("root_text", &root_gist),
                ("extra_blocks", &extra_blocks),
                ("just_spoke", &just_spoke),
                ("hints", &hints_text),
            ],
        )
    };

    (system_prompt, user_prompt)
}

/// Stage-1 coarse role-narrowing `(system_prompt, user_prompt)` for large groups (> 8 candidates).
/// Aggregates candidates into <= 7 canonical role lines so small & CLI models never face 20–50 rows.
#[allow(clippy::too_many_arguments)]
pub fn build_coarse_role_admin_prompts(
    room: &Room,
    candidate_members: &[RoomMember],
    recent_messages: &[Message],
    last_speakers: &[String],
    required_names: &[String],
    wave_hints: &[(String, String)],
    reroute_hints: &[RerouteHint],
    _round_speaker_counts: &HashMap<String, usize>,
    loop_warning: &str,
    round_root_text: &str,
    prev_convo_partner: &str,
    hop: i32,
    trigger_context: &str,
    allow_stop: bool,
    locale: PromptLocale,
) -> (String, String) {
    let user_fallback = match locale {
        PromptLocale::ZhCn => "用户",
        PromptLocale::EnUs => "User",
    };
    let user_label = room.effective_user_label(user_fallback);

    let mut active_roles: Vec<&'static str> = Vec::new();
    let mut role_members: HashMap<&'static str, Vec<String>> = HashMap::new();
    for m in candidate_members {
        let rk = normalize_role_key(&m.agent.title);
        if rk == "coordination" {
            continue;
        }
        if !active_roles.contains(&rk) {
            active_roles.push(rk);
        }
        role_members
            .entry(rk)
            .or_default()
            .push(m.effective_name().to_string());
    }

    let role_summary_lines: Vec<String> = active_roles
        .iter()
        .map(|&rk| {
            let names = role_members.get(rk).cloned().unwrap_or_default();
            let count = names.len();
            let preview = if count <= 4 {
                names.join(match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                })
            } else {
                let first4 = names[..4].join(match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                });
                match locale {
                    PromptLocale::ZhCn => format!("{first4} 等 {count} 人"),
                    PromptLocale::EnUs => format!("{first4} (+{} more)", count - 4),
                }
            };
            match locale {
                PromptLocale::ZhCn => {
                    format!("- {rk}（{}）｜{count}人｜成员：{preview}", role_label(rk, locale))
                }
                PromptLocale::EnUs => {
                    format!("- {rk} ({}) | {count} member(s) | {preview}", role_label(rk, locale))
                }
            }
        })
        .collect();
    let role_summary = role_summary_lines.join("\n");

    let has_prev_partner = hop == 1 && !prev_convo_partner.trim().is_empty() && reroute_hints.is_empty();
    let system_prompt = if !allow_stop {
        let work_type_header = hop1_work_type_header(has_prev_partner, locale);
        let work_type_rules = build_hop1_work_type_rules(
            &active_roles,
            reroute_hints.is_empty(),
            has_prev_partner,
            locale,
        );
        render_template(
            PromptId::AdminCoarseHop1Sys,
            locale,
            &[
                ("work_type_header", work_type_header),
                ("work_type_rules", &work_type_rules),
            ],
        )
    } else {
        render_template(
            PromptId::AdminCoarseHop2Sys,
            locale,
            &[("user_label", user_label)],
        )
    };

    let msg_lines: Vec<String> = if !allow_stop {
        collect_hop1_prior_lines_for_room(
            recent_messages,
            round_root_text,
            user_label,
            &room.admin_agent_id,
            hop,
            2,
        )
    } else {
        Vec::new()
    };

    let mut extra_blocks = String::new();
    if !required_names.is_empty() {
        extra_blocks.push_str(&format!("【必答成员】{}\n", required_names.join("、")));
    }
    if !loop_warning.trim().is_empty() {
        let lbl = match locale {
            PromptLocale::ZhCn => "【环路/停滞预警】",
            PromptLocale::EnUs => "[Loop/Stagnation Alert] ",
        };
        extra_blocks.push_str(&format!("{lbl}{}\n", loop_warning.trim()));
    }
    if !reroute_hints.is_empty() {
        let lines = format_reroute_lines(candidate_members, reroute_hints, locale, "", "；");
        extra_blocks.push_str(&format!("【快速退回改派】{lines}\n"));
    }

    let user_prompt = if !allow_stop {
        if !last_speakers.is_empty() {
            extra_blocks.push_str(&format!("【刚发言】{}\n", last_speakers.join("、")));
        }
        if !wave_hints.is_empty() {
            let hints = wave_hints
                .iter()
                .map(|(who, h)| format!("{who}建议:{h}"))
                .collect::<Vec<_>>()
                .join("；");
            extra_blocks.push_str(&format!("【推进建议】{hints}\n"));
        }
        let history_block = if msg_lines.is_empty() {
            String::new()
        } else {
            let hdr = match locale {
                PromptLocale::ZhCn => "【上文】",
                PromptLocale::EnUs => "[Prior Context]",
            };
            format!("{hdr}\n{}\n\n", msg_lines.join("\n"))
        };
        let hop_str = hop.to_string();
        let root_gist = compact_gist(round_root_text, 160, 100);
        render_template(
            PromptId::AdminCoarseHop1User,
            locale,
            &[
                ("room_name", &room.name),
                ("hop", &hop_str),
                ("trigger_context", trigger_context),
                ("history_block", &history_block),
                ("role_summary", &role_summary),
                ("extra_blocks", &extra_blocks),
                ("root_text", &root_gist),
            ],
        )
    } else {
        let just_spoke_lines: Vec<String> = recent_messages
            .iter()
            .rev()
            .filter(|m| m.sender_type == "agent")
            .take(last_speakers.len().max(1))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(format_context_line)
            .collect();
        let hints_text = if wave_hints.is_empty() {
            match locale {
                PromptLocale::ZhCn => "无".to_string(),
                PromptLocale::EnUs => "None".to_string(),
            }
        } else {
            wave_hints
                .iter()
                .map(|(_, h)| h.as_str())
                .collect::<Vec<_>>()
                .join("；")
        };
        let just_spoke = if just_spoke_lines.is_empty() {
            match locale {
                PromptLocale::ZhCn => "（无）".to_string(),
                PromptLocale::EnUs => "(none)".to_string(),
            }
        } else {
            just_spoke_lines.join("\n")
        };
        let root_gist = compact_gist(round_root_text, 140, 80);
        render_template(
            PromptId::AdminCoarseHop2User,
            locale,
            &[
                ("role_summary", &role_summary),
                ("root_text", &root_gist),
                ("extra_blocks", &extra_blocks),
                ("just_spoke", &just_spoke),
                ("hints", &hints_text),
            ],
        )
    };

    (system_prompt, user_prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hop1_work_type_prompt_contrasts_direct_followup_only_with_prior_partner() {
        let roles = ["planning", "review", "execution", "creative"];

        // Active 1-on-1 prior speaker (zh-CN): contrasts direct follow_up pushback vs new specialist handoff
        let hdr_zh_prev = hop1_work_type_header(true, PromptLocale::ZhCn);
        let rules_zh_prev = build_hop1_work_type_rules(&roles, true, true, PromptLocale::ZhCn);
        assert!(hdr_zh_prev.contains("先判断是否直接回应【上文】刚发言者"));
        assert!(rules_zh_prev.contains("\"follow_up\"：直接回应【上文】刚发言者"));
        assert!(rules_zh_prev.contains("不是直接反问刚发言者"));
        assert!(!rules_zh_prev.contains("\"chat\""));

        // Fresh room with no prior speaker (zh-CN): stays on deliverable essence + chat
        let hdr_zh_fresh = hop1_work_type_header(false, PromptLocale::ZhCn);
        let rules_zh_fresh = build_hop1_work_type_rules(&roles, true, false, PromptLocale::ZhCn);
        assert!(hdr_zh_fresh.contains("最终产出本质"));
        assert!(rules_zh_fresh.contains("\"chat\"：仅打招呼"));
        assert!(!rules_zh_fresh.contains("\"follow_up\""));
        assert!(!rules_zh_fresh.contains("不是直接反问刚发言者"));

        // English parity (en-US)
        let hdr_en_prev = hop1_work_type_header(true, PromptLocale::EnUs);
        let rules_en_prev = build_hop1_work_type_rules(&roles, true, true, PromptLocale::EnUs);
        assert!(hdr_en_prev.contains("replying directly to the prior speaker"));
        assert!(rules_en_prev.contains("\"follow_up\": replying directly to the prior speaker"));
        assert!(rules_en_prev.contains("NOT pushing back directly on the prior speaker's reply"));

        let hdr_en_fresh = hop1_work_type_header(false, PromptLocale::EnUs);
        let rules_en_fresh = build_hop1_work_type_rules(&roles, true, false, PromptLocale::EnUs);
        assert!(hdr_en_fresh.contains("final deliverable essence"));
        assert!(rules_en_fresh.contains("\"chat\":"));
        assert!(!rules_en_fresh.contains("\"follow_up\""));
    }
}
