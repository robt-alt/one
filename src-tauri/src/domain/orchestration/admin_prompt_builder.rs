use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label, role_routing_hint, Agent};
use crate::domain::message::{Attachment, Message};
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::orchestration::routing_rules::{
    member_short_aliases, summarize_agent_for_admin, Hop1PriorContext, RerouteHint,
};
use crate::domain::room::{Room, RoomMember};
use crate::shared::text::{compact_gist, take_chars};

fn is_image_attachment(att: &Attachment) -> bool {
    if att.mime.trim().to_ascii_lowercase().starts_with("image/") {
        return true;
    }
    let ext = att
        .name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "heic" | "avif"
    )
}

/// Format a concise, factual attachment metadata tag for text-only Group Admin routers
/// (e.g. `[附带1张图片]`, `[附带文件: crash.log]`, `[Attached 1 image]`).
pub fn format_attachment_tag(attachments: &[Attachment], locale: PromptLocale) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let mut img_count = 0usize;
    let mut file_names: Vec<String> = Vec::new();
    for att in attachments {
        if is_image_attachment(att) {
            img_count += 1;
        } else {
            let raw_name = att.name.trim();
            let clean = if raw_name.is_empty() {
                match locale {
                    PromptLocale::ZhCn => "未命名文件".to_string(),
                    PromptLocale::EnUs => "file".to_string(),
                }
            } else {
                take_chars(raw_name, 28)
            };
            file_names.push(clean);
        }
    }
    let file_count = file_names.len();
    let file_preview = if file_count <= 2 {
        file_names.join(", ")
    } else {
        format!("{}, +{}", file_names[..2].join(", "), file_count - 2)
    };
    match locale {
        PromptLocale::ZhCn => match (img_count, file_count) {
            (i, 0) => format!("[附带{i}张图片]"),
            (0, 1) => format!("[附带文件: {file_preview}]"),
            (0, f) => format!("[附带{f}个文件: {file_preview}]"),
            (i, f) => format!("[附带{i}张图片、{f}个文件: {file_preview}]"),
        },
        PromptLocale::EnUs => {
            let img_part = if img_count == 1 {
                "1 image".to_string()
            } else {
                format!("{img_count} images")
            };
            match (img_count, file_count) {
                (_, 0) => format!("[Attached {img_part}]"),
                (0, 1) => format!("[Attached file: {file_preview}]"),
                (0, f) => format!("[Attached {f} files: {file_preview}]"),
                (_, 1) => format!("[Attached {img_part}, 1 file: {file_preview}]"),
                (_, f) => format!("[Attached {img_part}, {f} files: {file_preview}]"),
            }
        }
    }
}

/// Append factual attachment metadata onto a user message for Group Admin routing so text-only
/// routers know when the user shared screenshots or files (including bare image-only messages).
pub fn format_user_message_for_admin(
    content: &str,
    attachments: &[Attachment],
    locale: PromptLocale,
) -> String {
    let tag = format_attachment_tag(attachments, locale);
    if tag.is_empty() {
        return content.to_string();
    }
    let trimmed = content.trim();
    if trimmed.is_empty() {
        tag
    } else {
        format!("{trimmed} {tag}")
    }
}

/// Compact `round_root_text` for admin prompts while keeping any trailing factual
/// attachment tag (`[附带...]` / `[Attached ...]`) intact alongside head+tail prose.
pub fn compact_root_for_admin(text: &str, head_chars: usize, tail_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.ends_with(']') {
        let split_at = trimmed
            .rfind(" [附带")
            .or_else(|| trimmed.rfind(" [Attached "));
        if let Some(idx) = split_at {
            let prefix = trimmed[..idx].trim();
            let tag = trimmed[idx + 1..].trim();
            let compacted_prefix = compact_gist(prefix, head_chars, tail_chars);
            return format!("{compacted_prefix} {tag}");
        }
    }
    compact_gist(trimmed, head_chars, tail_chars)
}

pub fn format_context_line(msg: &Message) -> String {
    let body = msg.content.trim();
    if msg.sender_type == "user" {
        let with_att = format_user_message_for_admin(body, &msg.attachments, PromptLocale::ZhCn);
        return format!("用户: {}", compact_root_for_admin(&with_att, 140, 80));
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

/// Format the clean, separated Hop-1 prior context block (`[Prior Speaker]` and optional
/// `[Pending Handoff]`) so small routers never confuse who spoke last with who is conditionally
/// suggested downstream.
pub fn format_hop1_prior_block(prior_ctx: &Hop1PriorContext, locale: PromptLocale) -> String {
    let mut parts = Vec::new();
    if prior_ctx.has_prior_speaker() {
        let id = prior_ctx.prior_speaker_id.trim();
        let name = prior_ctx.prior_speaker_name.trim();
        let summary = prior_ctx.prior_summary.trim();
        if prior_ctx.prior_awaiting_user && !prior_ctx.has_pending_handoff() {
            let tail = prior_ctx.prior_awaiting_tail.trim();
            let detail = if !tail.is_empty() { tail } else { summary };
            match locale {
                PromptLocale::ZhCn => {
                    if detail.is_empty() {
                        parts.push(format!("【上轮待用户拍板】{id}({name}) 正在等你确认"));
                    } else {
                        parts.push(format!(
                            "【上轮待用户拍板】{id}({name}) 正在等你确认：{detail}"
                        ));
                    }
                }
                PromptLocale::EnUs => {
                    if detail.is_empty() {
                        parts.push(format!(
                            "[Awaiting User Decision] {id}({name}) is waiting for your confirmation"
                        ));
                    } else {
                        parts.push(format!(
                            "[Awaiting User Decision] {id}({name}) is waiting for your confirmation: {detail}"
                        ));
                    }
                }
            }
        } else {
            let closing_tail = prior_ctx.prior_closing_tail.trim();
            match locale {
                PromptLocale::ZhCn => {
                    if !closing_tail.is_empty() && !summary.is_empty() {
                        parts.push(format!(
                            "【上轮发言者】{id}({name})：{summary}｜末尾：{closing_tail}"
                        ));
                    } else if !closing_tail.is_empty() {
                        parts.push(format!("【上轮发言者】{id}({name})：{closing_tail}"));
                    } else if summary.is_empty() {
                        parts.push(format!("【上轮发言者】{id}({name})"));
                    } else {
                        parts.push(format!("【上轮发言者】{id}({name})：{summary}"));
                    }
                }
                PromptLocale::EnUs => {
                    if !closing_tail.is_empty() && !summary.is_empty() {
                        parts.push(format!(
                            "[Prior Speaker] {id}({name}): {summary} | Ending: {closing_tail}"
                        ));
                    } else if !closing_tail.is_empty() {
                        parts.push(format!("[Prior Speaker] {id}({name}): {closing_tail}"));
                    } else if summary.is_empty() {
                        parts.push(format!("[Prior Speaker] {id}({name})"));
                    } else {
                        parts.push(format!("[Prior Speaker] {id}({name}): {summary}"));
                    }
                }
            }
        }
    } else if prior_ctx.has_prior_turn_steps() {
        let header = match locale {
            PromptLocale::ZhCn => "【上轮协作进展】",
            PromptLocale::EnUs => "[Prior Collaboration Progress]",
        };
        let mut lines = vec![header.to_string()];
        for step in &prior_ctx.prior_turn_steps {
            let id = step.agent_id.trim();
            let name = step.agent_name.trim();
            let summary = step.summary.trim();
            match locale {
                PromptLocale::ZhCn => {
                    if summary.is_empty() {
                        lines.push(format!("- {id}({name})"));
                    } else {
                        lines.push(format!("- {id}({name})：{summary}"));
                    }
                }
                PromptLocale::EnUs => {
                    if summary.is_empty() {
                        lines.push(format!("- {id}({name})"));
                    } else {
                        lines.push(format!("- {id}({name}): {summary}"));
                    }
                }
            }
        }
        parts.push(lines.join("\n"));
    }
    if prior_ctx.has_pending_handoff() {
        let sep = match locale {
            PromptLocale::ZhCn => "、",
            PromptLocale::EnUs => ", ",
        };
        let targets: Vec<String> = prior_ctx
            .pending_handoff_ids
            .iter()
            .zip(prior_ctx.pending_handoff_names.iter())
            .map(|(id, name)| format!("{id}({name})"))
            .collect();
        let target_desc = targets.join(sep);
        let hint = prior_ctx.pending_handoff_hint.trim();
        match locale {
            PromptLocale::ZhCn => {
                if hint.is_empty() {
                    parts.push(format!("【待确认交接建议】{target_desc}"));
                } else {
                    parts.push(format!("【待确认交接建议】{target_desc}（{hint}）"));
                }
            }
            PromptLocale::EnUs => {
                if hint.is_empty() {
                    parts.push(format!("[Pending Handoff] {target_desc}"));
                } else {
                    parts.push(format!("[Pending Handoff] {target_desc} ({hint})"));
                }
            }
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}\n", parts.join("\n"))
    }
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
    prior_ctx: &Hop1PriorContext,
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
    if prior_ctx.has_prior_speaker() {
        if prior_ctx.prior_awaiting_user && !prior_ctx.has_pending_handoff() {
            let tail = prior_ctx.prior_awaiting_tail.trim();
            if tail.is_empty() {
                extra_blocks.push_str(&format!(
                    "【上轮待用户拍板（确认/回答其提议或追问默认承接对象）】{}\n",
                    prior_ctx.prior_speaker_name
                ));
            } else {
                extra_blocks.push_str(&format!(
                    "【上轮待用户拍板（确认/回答其提议或追问默认承接对象）】{}（{}）\n",
                    prior_ctx.prior_speaker_name, tail
                ));
            }
        } else {
            let closing_tail = prior_ctx.prior_closing_tail.trim();
            if closing_tail.is_empty() {
                extra_blocks.push_str(&format!(
                    "【上轮发言者（追问/质疑默认承接对象）】{}\n",
                    prior_ctx.prior_speaker_name
                ));
            } else {
                extra_blocks.push_str(&format!(
                    "【上轮发言者（追问/质疑默认承接对象）】{}（末尾：{}）\n",
                    prior_ctx.prior_speaker_name, closing_tail
                ));
            }
        }
    } else if prior_ctx.has_prior_turn_steps() {
        let steps_desc: Vec<String> = prior_ctx
            .prior_turn_steps
            .iter()
            .map(|s| {
                if s.summary.trim().is_empty() {
                    s.agent_name.clone()
                } else {
                    format!("{}（{}）", s.agent_name, s.summary.trim())
                }
            })
            .collect();
        extra_blocks.push_str(&format!(
            "【上轮协作进展（若用户在延续推进，请选择对应的直接负责成员）】{}\n",
            steps_desc.join(" → ")
        ));
    }
    if prior_ctx.has_pending_handoff() {
        extra_blocks.push_str(&format!(
            "【待确认交接建议（仅用户明确拍板确认时转交）】{}（{}）\n",
            prior_ctx.pending_handoff_names.join("、"),
            prior_ctx.pending_handoff_hint
        ));
    }
    if !round_root_text.is_empty() && (hop > 1 || is_resume) {
        extra_blocks.push_str(&format!(
            "【本轮原始需求/提问】{}\n",
            compact_root_for_admin(round_root_text, 160, 80)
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

/// Role scope hint specialized for Hop-1 routing: distinguishes explicit specialist handoffs
/// from direct follow-up pushback aimed at `[Prior Speaker]`.
fn hop1_role_routing_hint(role_key: &str, locale: PromptLocale) -> &'static str {
    match (locale, role_key) {
        (PromptLocale::ZhCn, "planning") => {
            "出思路、规划方案、架构设计、模块边界、技术选型或排期（含问怎么做/怎么设计）"
        }
        (PromptLocale::ZhCn, "execution") => "直接动手写代码、写脚本、修 bug、改文件或跑命令落地",
        (PromptLocale::ZhCn, "review") => "明确请审查者审计代码/方案、查漏洞风险或把关验收",
        (PromptLocale::ZhCn, "research") => "明确要求事实调研、查证数据或对比资料",
        (PromptLocale::ZhCn, "creative") => "交互原型、页面/视觉设计、文案或创意表达",
        (PromptLocale::ZhCn, "companion") => "纯情绪陪伴、讲笑话或闲聊打气",
        (PromptLocale::EnUs, "planning") => {
            "proposing approaches, architecture, module boundaries, tech choices, or milestones (asking how to design/structure, not coding yet)"
        }
        (PromptLocale::EnUs, "execution") => {
            "hands-on coding, writing scripts, fixing bugs, editing files, or running commands"
        }
        (PromptLocale::EnUs, "review") => {
            "explicitly asking a reviewer to audit code/plans, find risks, or sign off"
        }
        (PromptLocale::EnUs, "research") => {
            "explicitly asking for fact-checking, data lookup, or comparative research"
        }
        (PromptLocale::EnUs, "creative") => {
            "UX prototypes, page/visual design, copywriting, or creative work"
        }
        (PromptLocale::EnUs, "companion") => "pure emotional support, jokes, or casual banter",
        _ => role_routing_hint(role_key, locale),
    }
}

/// Render the ordered Hop-1 `intent` enum rule lines matching `build_hop1_intent_values`.
pub fn build_hop1_intent_rules(
    active_roles: &[&'static str],
    include_non_task: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
    locale: PromptLocale,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    match locale {
        PromptLocale::ZhCn => {
            if include_non_task {
                if has_prior_speaker {
                    if has_pending_handoff {
                        lines.push(
                            "   - \"follow_up\"：回应【上轮发言者】（追问、质疑/反问、补充或让其先修改，不转交下一人）"
                                .to_string(),
                        );
                    } else {
                        lines.push(
                            "   - \"follow_up\"：顺着【上轮发言者】继续对话（同意、确认、选选项、追问、质疑或对上轮内容提修改意见）"
                                .to_string(),
                        );
                    }
                } else if has_prior_turn_steps {
                    lines.push(
                        "   - \"follow_up\"：延续【上轮协作进展】中的在办事项继续推进、补充条件、追问或修改（agents 选对应负责成员）"
                            .to_string(),
                    );
                }
                if has_pending_handoff {
                    lines.push(
                        "   - \"confirm_handoff\"：拍板同意或选定选项，按【待确认交接建议】转交下一成员推进"
                            .to_string(),
                    );
                }
                if has_prior_speaker {
                    lines.push(
                        "   - \"broadcast\"：面向全群所有人打招呼、报到/自我介绍，或请大家一起发表看法"
                            .to_string(),
                    );
                    lines.push(
                        "   - \"others\"：征询除【上轮发言者】或被排除者之外的其余专业成员意见（含「其他人/别人怎么看」）"
                            .to_string(),
                    );
                }
            }
            for &rk in active_roles {
                lines.push(format!("   - \"{rk}\"：{}", hop1_role_routing_hint(rk, locale)));
            }
            if include_non_task {
                if !has_prior_speaker {
                    lines.push(
                        "   - \"broadcast\"：面向全群所有人打招呼、报到/自我介绍，或请大家一起发表看法"
                            .to_string(),
                    );
                }
                lines.push("   - \"no_reply\"：暂停或不用回复".to_string());
            }
        }
        PromptLocale::EnUs => {
            if include_non_task {
                if has_prior_speaker {
                    if has_pending_handoff {
                        lines.push(
                            "   - \"follow_up\": replying to [Prior Speaker] (follow-up question, pushback, clarification, or asking them to revise first)"
                                .to_string(),
                        );
                    } else {
                        lines.push(
                            "   - \"follow_up\": continuing with [Prior Speaker] (agreeing, confirming, picking an option, follow-up, pushback, or requesting tweaks to their reply)"
                                .to_string(),
                        );
                    }
                } else if has_prior_turn_steps {
                    lines.push(
                        "   - \"follow_up\": continuing, clarifying, or revising work from [Prior Collaboration Progress] (pick the responsible member in agents)"
                            .to_string(),
                    );
                }
                if has_pending_handoff {
                    lines.push(
                        "   - \"confirm_handoff\": approving or choosing an option to hand off to [Pending Handoff]"
                            .to_string(),
                    );
                }
                if has_prior_speaker {
                    lines.push(
                        "   - \"broadcast\": greeting the whole group, roll-call/introductions, or asking everyone for input"
                            .to_string(),
                    );
                    lines.push(
                        "   - \"others\": asking remaining specialists other than [Prior Speaker] (e.g. \"what do others think\" or excluding someone)"
                            .to_string(),
                    );
                }
            }
            for &rk in active_roles {
                lines.push(format!("   - \"{rk}\": {}", hop1_role_routing_hint(rk, locale)));
            }
            if include_non_task {
                if !has_prior_speaker {
                    lines.push(
                        "   - \"broadcast\": greeting the whole group, roll-call/introductions, or asking everyone for input"
                            .to_string(),
                    );
                }
                lines.push("   - \"no_reply\": pause or no reply needed".to_string());
            }
        }
    }
    lines.join("\n")
}

/// Compact `(system_prompt, user_prompt)` tuned for 0.5B–7B local small models (`builtin` / `ollama`).
/// Renders clean external templates from `src-tauri/prompts/<locale>/` using strict zero-free-text
/// routing (`intent` + `agents` on Hop 1; `action` + `agents` on Hop 2+).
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
    prior_ctx: &Hop1PriorContext,
    hop: i32,
    _trigger_context: &str,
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

    let include_non_task = reroute_hints.is_empty();
    let has_prior_speaker = hop == 1 && include_non_task && prior_ctx.has_prior_speaker();
    let has_prior_turn_steps =
        hop == 1 && include_non_task && !has_prior_speaker && prior_ctx.has_prior_turn_steps();
    let has_pending_handoff = hop == 1 && include_non_task && prior_ctx.has_pending_handoff();

    let system_prompt = if !allow_stop {
        let intent_rules = build_hop1_intent_rules(
            &active_roles,
            include_non_task,
            has_prior_speaker,
            has_prior_turn_steps,
            has_pending_handoff,
            locale,
        );
        render_template(
            PromptId::AdminLocalHop1Sys,
            locale,
            &[("intent_rules", &intent_rules)],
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
        let history_block = if include_non_task {
            format_hop1_prior_block(prior_ctx, locale)
        } else {
            String::new()
        };
        let root_gist = compact_root_for_admin(round_root_text, 160, 100);
        render_template(
            PromptId::AdminLocalHop1User,
            locale,
            &[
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
        let root_gist = compact_root_for_admin(round_root_text, 140, 80);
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
    prior_ctx: &Hop1PriorContext,
    hop: i32,
    _trigger_context: &str,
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

    let include_non_task = reroute_hints.is_empty();
    let has_prior_speaker = hop == 1 && include_non_task && prior_ctx.has_prior_speaker();
    let has_prior_turn_steps =
        hop == 1 && include_non_task && !has_prior_speaker && prior_ctx.has_prior_turn_steps();
    let has_pending_handoff = hop == 1 && include_non_task && prior_ctx.has_pending_handoff();

    let system_prompt = if !allow_stop {
        let intent_rules = build_hop1_intent_rules(
            &active_roles,
            include_non_task,
            has_prior_speaker,
            has_prior_turn_steps,
            has_pending_handoff,
            locale,
        );
        render_template(
            PromptId::AdminCoarseHop1Sys,
            locale,
            &[("intent_rules", &intent_rules)],
        )
    } else {
        render_template(
            PromptId::AdminCoarseHop2Sys,
            locale,
            &[("user_label", user_label)],
        )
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
        let history_block = if include_non_task {
            format_hop1_prior_block(prior_ctx, locale)
        } else {
            String::new()
        };
        let root_gist = compact_root_for_admin(round_root_text, 160, 100);
        render_template(
            PromptId::AdminCoarseHop1User,
            locale,
            &[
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
        let root_gist = compact_root_for_admin(round_root_text, 140, 80);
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
#[path = "admin_prompt_builder_tests.rs"]
mod tests;
