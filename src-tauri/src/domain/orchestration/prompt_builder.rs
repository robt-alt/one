use std::collections::HashMap;

use crate::domain::agent::{normalize_role_key, role_label, Agent};
use crate::domain::doc_outline::count_doc_sections;
use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::domain::message::{Attachment, Message, TopicIndexItem};
use crate::domain::milestone::RoomMilestone;
use crate::domain::orchestration::context_delta::{
    fingerprint_text, ContextDeltaFlags, ContextFingerprints,
};
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::orchestration::routing_pipeline::TWO_STAGE_CANDIDATE_THRESHOLD;
use crate::domain::orchestration::unread_minutes::{
    format_message_header, format_room_docs_inline, UnreadContextPlan,
};
use crate::domain::project_doc::{doc_category_label_en, doc_category_label_zh, ProjectDoc};
use crate::domain::reference::ResolvedReferenceBlock;
use crate::domain::room::{Room, RoomMember};
use crate::domain::room_doc::RoomDoc;
use crate::domain::vault::{Memory, Skill};
use crate::shared::text::{clean_short, take_chars};
use crate::shared::time::format_prompt_timestamp;

const CANONICAL_ROLE_DISPLAY_ORDER: &[&str] = &[
    "planning",
    "execution",
    "review",
    "research",
    "creative",
    "companion",
    "general",
];

/// Format the room collaborator roster injected into a member's initial prompt.
/// - Small groups (<= threshold non-admin collaborators): list each collaborator `@Name (Role)`.
/// - Large groups (> threshold): aggregate by canonical Role Enum so member prompts stay O(1)
///   regardless of room size (e.g. 10 or 100 agents).
pub fn format_member_roster_desc(room: &Room, locale: PromptLocale) -> String {
    let admin_id = room.admin_agent_id.trim();
    let mut collaborators: Vec<&RoomMember> = room
        .members
        .iter()
        .filter(|m| admin_id.is_empty() || m.agent.id != admin_id)
        .collect();
    if collaborators.is_empty() {
        collaborators = room.members.iter().collect();
    }

    if collaborators.len() <= TWO_STAGE_CANDIDATE_THRESHOLD {
        let mut role_counts: std::collections::HashMap<&'static str, usize> =
            std::collections::HashMap::new();
        for m in &collaborators {
            *role_counts
                .entry(normalize_role_key(&m.agent.title))
                .or_insert(0) += 1;
        }
        return collaborators
            .iter()
            .map(|m| {
                let rk = normalize_role_key(&m.agent.title);
                let role = role_label(&m.agent.title, locale);
                let aid = m.agent.id.trim();
                let ident = if aid.is_empty() {
                    format!("@{}", m.effective_name())
                } else {
                    format!("@{} {}", aid, m.effective_name())
                };
                let is_multi_lead =
                    !room.is_huddle() && m.is_role_lead && role_counts.get(rk).copied().unwrap_or(0) > 1;
                let is_huddle_only = room.is_shadowed_non_lead_in_main_group(&m.agent.id);
                match locale {
                    PromptLocale::ZhCn => {
                        if is_multi_lead {
                            format!("{ident}（{role}·主骨干）")
                        } else if is_huddle_only {
                            format!("{ident}（{role}·仅小群）")
                        } else {
                            format!("{ident}（{role}）")
                        }
                    }
                    PromptLocale::EnUs => {
                        if is_multi_lead {
                            format!("{ident} ({role}, Lead)")
                        } else if is_huddle_only {
                            format!("{ident} ({role}, huddle-only)")
                        } else {
                            format!("{ident} ({role})")
                        }
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(match locale {
                PromptLocale::ZhCn => "、",
                PromptLocale::EnUs => ", ",
            });
    }

    let mut counts: std::collections::HashMap<&'static str, usize> = std::collections::HashMap::new();
    for m in &collaborators {
        let rk = normalize_role_key(&m.agent.title);
        if rk != "coordination" {
            *counts.entry(rk).or_insert(0) += 1;
        }
    }
    let summary_parts: Vec<String> = CANONICAL_ROLE_DISPLAY_ORDER
        .iter()
        .filter_map(|&rk| {
            counts
                .get(rk)
                .copied()
                .filter(|&c| c > 0)
                .map(|c| format!("{}×{c}", role_label(rk, locale)))
        })
        .collect();
    let total = collaborators.len();
    match locale {
        PromptLocale::ZhCn => format!(
            "按职责分工（共 {total} 人）：{}（大群模式下建议下一步请按职责说明，由群管理员指派具体成员）",
            summary_parts.join("、")
        ),
        PromptLocale::EnUs => format!(
            "By role ({total} members): {} (large-group mode: specify the target role in [NEXT:] and the Group Admin will pick the member)",
            summary_parts.join(", ")
        ),
    }
}

fn build_project_doc_toc_lines(project_docs: &[ProjectDoc], locale: PromptLocale) -> Vec<String> {
    use std::collections::{HashMap, HashSet};

    if project_docs.is_empty() {
        return Vec::new();
    }

    let visible_docs: Vec<&ProjectDoc> = project_docs
        .iter()
        .filter(|d| d.is_published() && !d.is_excluded_from_agent())
        .collect();
    if visible_docs.is_empty() {
        return Vec::new();
    }

    let valid_ids: HashSet<i64> = visible_docs.iter().map(|d| d.id).collect();
    let mut children_map: HashMap<Option<i64>, Vec<&ProjectDoc>> = HashMap::new();
    for doc in visible_docs {
        let parent_key = doc.parent_id.filter(|pid| valid_ids.contains(pid) && *pid != doc.id);
        children_map.entry(parent_key).or_default().push(doc);
    }
    for siblings in children_map.values_mut() {
        siblings.sort_by_key(|d| (d.sort_order, d.id));
    }

    fn subtree_has_readable_doc(
        node: &ProjectDoc,
        children_map: &HashMap<Option<i64>, Vec<&ProjectDoc>>,
        visiting: &mut HashSet<i64>,
    ) -> bool {
        if !visiting.insert(node.id) {
            return false;
        }
        let has_doc = !node.is_folder()
            || children_map
                .get(&Some(node.id))
                .map(|kids| {
                    kids.iter()
                        .any(|c| subtree_has_readable_doc(c, children_map, visiting))
                })
                .unwrap_or(false);
        visiting.remove(&node.id);
        has_doc
    }

    fn walk(
        parent: Option<i64>,
        depth: usize,
        children_map: &HashMap<Option<i64>, Vec<&ProjectDoc>>,
        locale: PromptLocale,
        visited: &mut HashSet<i64>,
        out: &mut Vec<String>,
    ) {
        let Some(nodes) = children_map.get(&parent) else {
            return;
        };
        let indent = "  ".repeat(depth.min(6));
        for d in nodes {
            if !visited.insert(d.id) {
                continue;
            }
            if d.is_folder() {
                let mut check_vis = HashSet::new();
                if subtree_has_readable_doc(d, children_map, &mut check_vis) {
                    out.push(format!("{indent}- 📁 {}", d.title));
                    walk(Some(d.id), depth + 1, children_map, locale, visited, out);
                }
                continue;
            }

            let cat_label = match locale {
                PromptLocale::ZhCn => doc_category_label_zh(&d.category),
                PromptLocale::EnUs => doc_category_label_en(&d.category),
            };
            let src_part = match (d.source_workspace_name.trim(), d.source_room_name.trim()) {
                ("", "") => String::new(),
                (ws, "") => ws.to_string(),
                ("", rm) => rm.to_string(),
                (ws, rm) => format!("{ws} · {rm}"),
            };
            let sum_part = if d.summary.trim().is_empty() {
                String::new()
            } else {
                match locale {
                    PromptLocale::ZhCn => format!(" — 摘要：{}", d.summary.trim()),
                    PromptLocale::EnUs => format!(" — {}", d.summary.trim()),
                }
            };
            let line = match locale {
                PromptLocale::ZhCn => {
                    let from = if src_part.is_empty() {
                        String::new()
                    } else {
                        format!("｜来自：{src_part}")
                    };
                    let core_tag = if d.is_core_context() { "｜★核心" } else { "" };
                    format!(
                        "{indent}- [文档 #{}｜{}｜v{}{}{}] {}{}",
                        d.id, cat_label, d.version, core_tag, from, d.title, sum_part
                    )
                }
                PromptLocale::EnUs => {
                    let from = if src_part.is_empty() {
                        String::new()
                    } else {
                        format!(" | from: {src_part}")
                    };
                    let core_tag = if d.is_core_context() { " | ★CORE" } else { "" };
                    format!(
                        "{indent}- [Doc #{} | {} | v{}{}{}] {}{}",
                        d.id, cat_label, d.version, core_tag, from, d.title, sum_part
                    )
                }
            };
            out.push(line);
            walk(Some(d.id), depth + 1, children_map, locale, visited, out);
        }
    }

    let mut out = Vec::new();
    let mut visited = HashSet::new();
    walk(None, 0, &children_map, locale, &mut visited, &mut out);
    out
}

/// Build a bounded inline excerpt block for `context_weight = "core"` project documents
/// so Chief and collaborating Agents prioritize core architectural decisions without blowing up context.
fn build_core_project_docs_block(project_docs: &[ProjectDoc], locale: PromptLocale) -> String {
    const MAX_CORE_DOCS: usize = 3;
    const MAX_CHARS_PER_DOC: usize = 1_400;
    const MAX_TOTAL_CHARS: usize = 3_800;

    let core_docs: Vec<&ProjectDoc> = project_docs
        .iter()
        .filter(|d| d.is_core_context() && !d.content.trim().is_empty())
        .take(MAX_CORE_DOCS)
        .collect();
    if core_docs.is_empty() {
        return String::new();
    }

    let mut used = 0usize;
    let mut blocks = Vec::new();
    for doc in core_docs {
        let remaining = MAX_TOTAL_CHARS.saturating_sub(used);
        if remaining < 120 {
            break;
        }
        let budget = MAX_CHARS_PER_DOC.min(remaining);
        let excerpt = take_chars(doc.content.trim(), budget);
        used += excerpt.chars().count();
        let header = match locale {
            PromptLocale::ZhCn => format!("### [核心文档 #{}｜v{}] {}", doc.id, doc.version, doc.title.trim()),
            PromptLocale::EnUs => format!("### [Core Doc #{} | v{}] {}", doc.id, doc.version, doc.title.trim()),
        };
        blocks.push(format!("{header}\n{excerpt}"));
    }
    if blocks.is_empty() {
        return String::new();
    }
    match locale {
        PromptLocale::ZhCn => format!("【项目核心上下文（优先遵循）】\n{}", blocks.join("\n\n")),
        PromptLocale::EnUs => format!("[Project Core Context (Priority)]\n{}", blocks.join("\n\n")),
    }
}

/// Format a concise per-session read-state badge for a room document TOC line.
/// When `show_unread` is `false` (e.g. fresh session TOC where every doc is unread),
/// unread documents omit any badge to keep the initial index clean.
pub fn format_room_doc_read_badge(
    doc_version: i64,
    read_version: Option<i64>,
    show_unread: bool,
    locale: PromptLocale,
) -> String {
    match (read_version.filter(|&v| v > 0), locale) {
        (Some(rv), PromptLocale::ZhCn) if rv >= doc_version => "｜你已读最新".to_string(),
        (Some(rv), PromptLocale::ZhCn) => format!("｜你曾读v{rv}→现v{doc_version}"),
        (None, PromptLocale::ZhCn) if show_unread => "｜未读".to_string(),
        (Some(rv), PromptLocale::EnUs) if rv >= doc_version => " | you read latest".to_string(),
        (Some(rv), PromptLocale::EnUs) => format!(" | you read v{rv}→v{doc_version}"),
        (None, PromptLocale::EnUs) if show_unread => " | unread".to_string(),
        _ => String::new(),
    }
}

fn format_doc_size_badge(content: &str, locale: PromptLocale) -> String {
    let chars = content.chars().count();
    let sections = count_doc_sections(content);
    if chars < 1_500 && sections < 3 {
        return String::new();
    }
    let size_str = if chars >= 1_000 {
        format!("{:.1}k", (chars as f64) / 1000.0)
    } else {
        chars.to_string()
    };
    match (locale, sections > 0) {
        (PromptLocale::ZhCn, true) => format!("｜{size_str}字·{sections}节"),
        (PromptLocale::ZhCn, false) => format!("｜{size_str}字"),
        (PromptLocale::EnUs, true) => format!(" | {size_str}c·{sections}s"),
        (PromptLocale::EnUs, false) => format!(" | {size_str}c"),
    }
}

pub fn build_room_doc_toc_lines(room_docs: &[RoomDoc], locale: PromptLocale) -> Vec<String> {
    build_room_doc_toc_lines_with_read_state(room_docs, None, false, locale)
}

pub fn build_room_doc_toc_lines_with_read_state(
    room_docs: &[RoomDoc],
    read_versions: Option<&HashMap<i64, i64>>,
    show_unread: bool,
    locale: PromptLocale,
) -> Vec<String> {
    room_docs
        .iter()
        .map(|d| {
            let cat_label = match locale {
                PromptLocale::ZhCn => doc_category_label_zh(&d.category),
                PromptLocale::EnUs => doc_category_label_en(&d.category),
            };
            let author = d.author_name.trim();
            let lineage_part = d
                .parent_doc_id
                .map(|pid| match (locale, d.relation.as_str()) {
                    (PromptLocale::ZhCn, "review") => format!("｜评审自 #{pid}"),
                    (PromptLocale::ZhCn, "reference") => format!("｜参考自 #{pid}"),
                    (PromptLocale::ZhCn, _) => format!("｜延伸自 #{pid}"),
                    (PromptLocale::EnUs, "review") => format!(" | review of #{pid}"),
                    (PromptLocale::EnUs, "reference") => format!(" | references #{pid}"),
                    (PromptLocale::EnUs, _) => format!(" | derived from #{pid}"),
                })
                .unwrap_or_default();
            let size_badge = format_doc_size_badge(&d.content, locale);
            let read_badge = read_versions
                .map(|rv_map| {
                    format_room_doc_read_badge(
                        d.version,
                        rv_map.get(&d.id).copied(),
                        show_unread,
                        locale,
                    )
                })
                .unwrap_or_default();
            let sum_part = if d.summary.trim().is_empty() {
                String::new()
            } else {
                match locale {
                    PromptLocale::ZhCn => format!(" — 摘要：{}", d.summary.trim()),
                    PromptLocale::EnUs => format!(" — {}", d.summary.trim()),
                }
            };
            match locale {
                PromptLocale::ZhCn => {
                    let by = if author.is_empty() {
                        String::new()
                    } else {
                        format!("｜@{author}")
                    };
                    format!(
                        "- [群文档 #{}｜{}｜v{}{}{}{}{}] {}{}",
                        d.id, cat_label, d.version, by, lineage_part, size_badge, read_badge, d.title, sum_part
                    )
                }
                PromptLocale::EnUs => {
                    let by = if author.is_empty() {
                        String::new()
                    } else {
                        format!(" | @{author}")
                    };
                    format!(
                        "- [Room Doc #{} | {} | v{}{}{}{}{}] {}{}",
                        d.id, cat_label, d.version, by, lineage_part, size_badge, read_badge, d.title, sum_part
                    )
                }
            }
        })
        .collect()
}

fn format_resolved_references(
    resolved_refs: &[ResolvedReferenceBlock],
    locale: PromptLocale,
) -> Option<String> {
    if resolved_refs.is_empty() {
        return None;
    }
    let blocks: Vec<String> = resolved_refs
        .iter()
        .map(|r| format!("=== [{}] {} ===\n{}", r.section_tag, r.label, r.body.trim()))
        .collect();
    let header = match locale {
        PromptLocale::ZhCn => {
            "【用户本轮通过 @ 明确指定的参考内容与能力（请直接结合以下内容作答，无需再重复调阅）】"
        }
        PromptLocale::EnUs => {
            "[Explicitly @-Referenced Context & Capabilities (use directly in this turn)]"
        }
    };
    Some(format!("{header}\n{}", blocks.join("\n\n")))
}

fn format_attachments(attachments: &[Attachment], locale: PromptLocale) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let tag = match locale {
        PromptLocale::ZhCn => "附件",
        PromptLocale::EnUs => "Attachment",
    };
    attachments
        .iter()
        .map(|att| {
            let label = if att.name.is_empty() {
                att.path.as_str()
            } else {
                att.name.as_str()
            };
            format!("[{tag}: {} -> {}]", label, att.path)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Compute deterministic fingerprints for all static prompt sections so resumed CLI sessions
/// can skip unchanged blocks (including room roster/identity metadata) via `compute_context_delta`.
#[allow(clippy::too_many_arguments)]
pub fn compute_static_context_fingerprints(
    room: &Room,
    agent: &Agent,
    project_docs: &[ProjectDoc],
    room_docs: &[RoomDoc],
    memories: &[Memory],
    skills: &[Skill],
    milestones: &[RoomMilestone],
    topic_index: &[TopicIndexItem],
    locale: PromptLocale,
) -> ContextFingerprints {
    let user_fallback = match locale {
        PromptLocale::ZhCn => "用户",
        PromptLocale::EnUs => "User",
    };
    let user_label = room.effective_user_label(user_fallback);
    let my_name = room
        .members
        .iter()
        .find(|m| m.agent.id == agent.id)
        .map(|m| m.effective_name())
        .unwrap_or_else(|| agent.name.as_str());
    let members_desc = format_member_roster_desc(room, locale);
    let roster_blob = format!(
        "{}|{}|{}|{}|{}",
        room.name.trim(),
        user_label,
        my_name,
        agent.personality.trim(),
        members_desc
    );
    let doc_toc_raw = build_project_doc_toc_lines(project_docs, locale).join("\n");
    let core_docs_block = build_core_project_docs_block(project_docs, locale);
    let doc_toc = if core_docs_block.is_empty() {
        doc_toc_raw
    } else {
        format!("{doc_toc_raw}\n{core_docs_block}")
    };
    let room_doc_toc = build_room_doc_toc_lines(room_docs, locale).join("\n");
    let effective_memories = crate::domain::vault::dedup_memories_against_skills(memories, skills);
    let mem_blob = effective_memories
        .iter()
        .map(|m| format!("{}:{}:{}", m.scope, m.title, m.content))
        .collect::<Vec<_>>()
        .join("\n");
    let skill_blob = skills
        .iter()
        .map(|s| format!("{}:{}:{}", s.name, s.description, s.instructions))
        .collect::<Vec<_>>()
        .join("\n");
    let ms_blob = milestones
        .iter()
        .filter(|m| m.status == "closed")
        .map(|m| format!("{}:{}:{}:{}:{}", m.seq, m.title, m.start_msg_id, m.end_msg_id, m.summary))
        .collect::<Vec<_>>()
        .join("\n");
    let topics_blob = topic_index
        .iter()
        .map(|t| format!("{}:{}:{}:{}:{}", t.topic_id, t.unread, t.msg_count, t.status, t.summary))
        .collect::<Vec<_>>()
        .join("\n");
    ContextFingerprints {
        roster: fingerprint_text(&roster_blob),
        blackboard: fingerprint_text(&room.blackboard),
        active_goal: fingerprint_text(&room.active_goal),
        docs_toc: fingerprint_text(&doc_toc),
        room_docs: fingerprint_text(&room_doc_toc),
        memories: fingerprint_text(&mem_blob),
        skills: fingerprint_text(&skill_blob),
        milestones: fingerprint_text(&ms_blob),
        topics: fingerprint_text(&topics_blob),
        mcp_tools: String::new(),
        seen_room_doc_versions: HashMap::new(),
        read_room_doc_versions: HashMap::new(),
        read_project_doc_versions: HashMap::new(),
    }
}

/// Deterministic fingerprint for the live per-turn MCP tool catalog so resumed turns
/// only re-emit the tool list when available capabilities actually change.
pub fn fingerprint_mcp_tool_catalog(tools: &[(String, String)]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let joined = tools
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    fingerprint_text(&joined)
}

/// Format a concise relay-commentary directive appended for sequential commentators (`idx >= 1`)
/// in a main-group multi-speaker wave so they directly respond to the lead speaker's reply
/// rather than duplicating an independent monologue from scratch.
pub fn build_sequential_commentary_section(
    prior_speakers: &[String],
    locale: PromptLocale,
) -> String {
    let clean: Vec<&str> = prior_speakers
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if clean.is_empty() {
        return String::new();
    }
    match locale {
        PromptLocale::ZhCn => {
            let names = clean.join("、");
            format!(
                "【接力评议】本轮已由「{names}」牵头作答（完整发言见上方最新消息）。严禁复述对方已说过的要点；请直接针对其观点做点评、补充盲区、提出异议，或从你的专长视角往前推进。"
            )
        }
        PromptLocale::EnUs => {
            let names = clean.join(", ");
            format!(
                "[Relay Commentary] {names} already led this turn above. Do NOT repeat their points—directly critique, challenge, fill blind spots, or advance their reply from your specialty."
            )
        }
    }
}

/// Format a concise sequential-handoff alignment cue for subsequent recipients (`idx >= 1`) of a
/// multi-target Handoff Card so they focus on their own assigned scope while staying aligned with
/// earlier wave teammates rather than treating the turn as pure commentary.
pub fn build_sequential_handoff_section(
    prior_speakers: &[String],
    locale: PromptLocale,
) -> String {
    let clean: Vec<&str> = prior_speakers
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if clean.is_empty() {
        return String::new();
    }
    match locale {
        PromptLocale::ZhCn => {
            let names = clean.join("、");
            format!(
                "【顺次交接提示】同波次交接成员「{names}」已先行发言（见上方最新消息）。请聚焦完成上方交接任务卡分配给你的职责，与对方已定口径保持衔接，无需重复对方已完成的工作。"
            )
        }
        PromptLocale::EnUs => {
            let names = clean.join(", ");
            format!(
                "[Sequential Handoff Note] {names} from this handoff wave already replied above. Focus on executing your own assigned scope from the Handoff Card while staying aligned with their output, without duplicating their work."
            )
        }
    }
}

/// Render the pinned incoming Handoff Task Card (+ optional doc pointers / preloaded docs).
pub fn build_incoming_handoff_section(
    from_name: &str,
    card: &HandoffCard,
    inlined_docs: &[(RoomDoc, bool)],
    extra_doc_refs: &[HandoffDocRef],
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> String {
    build_incoming_handoff_section_with_read_state(
        from_name,
        card,
        inlined_docs,
        extra_doc_refs,
        None,
        has_platform_mcp,
        locale,
    )
}

/// Render the pinned incoming Handoff Task Card with per-session read-state badges on
/// referenced room document pointers so receivers can skip re-reading docs already in cache.
pub fn build_incoming_handoff_section_with_read_state(
    from_name: &str,
    card: &HandoffCard,
    inlined_docs: &[(RoomDoc, bool)],
    extra_doc_refs: &[HandoffDocRef],
    read_versions: Option<&HashMap<i64, i64>>,
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> String {
    let sender = if from_name.trim().is_empty() {
        match locale {
            PromptLocale::ZhCn => "队友",
            PromptLocale::EnUs => "Teammate",
        }
    } else {
        from_name.trim()
    };
    let targets = card
        .to_names
        .iter()
        .map(|n| format!("@{n}"))
        .collect::<Vec<_>>()
        .join(match locale {
            PromptLocale::ZhCn => "、",
            PromptLocale::EnUs => ", ",
        });
    let mut lines: Vec<String> = Vec::new();
    lines.push(match locale {
        PromptLocale::ZhCn => format!(
            "【交接任务卡（来自 @{sender} → {targets}｜请结合下方聊天语境直接开工）】"
        ),
        PromptLocale::EnUs => format!(
            "[Incoming Handoff Task Card (from @{sender} -> {targets} | combine with chat context below and proceed)]"
        ),
    });
    lines.push(match locale {
        PromptLocale::ZhCn => format!("- 要干什么：{}", card.task.trim()),
        PromptLocale::EnUs => format!("- What to do: {}", card.task.trim()),
    });
    if !card.provided.is_empty() {
        lines.push(match locale {
            PromptLocale::ZhCn => "- 已提供：".to_string(),
            PromptLocale::EnUs => "- Provided:".to_string(),
        });
        for item in &card.provided {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                lines.push(format!("  · {trimmed}"));
            }
        }
    }

    if !inlined_docs.is_empty() {
        lines.push(String::new());
        lines.push(match locale {
            PromptLocale::ZhCn => {
                "【随交接卡自动联动的群内文档正文（已自动加载最新版本，无需重复调阅）】"
                    .to_string()
            }
            PromptLocale::EnUs => {
                "[Auto-Linked Room Document Content (latest version preloaded with this Handoff Card)]"
                    .to_string()
            }
        });
        for (doc, was_truncated) in inlined_docs {
            let cat_label = match locale {
                PromptLocale::ZhCn => doc_category_label_zh(&doc.category),
                PromptLocale::EnUs => doc_category_label_en(&doc.category),
            };
            let header = match locale {
                PromptLocale::ZhCn => format!(
                    "=== 群文档 #{} [{}｜v{}] {} ===",
                    doc.id, cat_label, doc.version, doc.title
                ),
                PromptLocale::EnUs => format!(
                    "=== Room Doc #{} [{} | v{}] {} ===",
                    doc.id, cat_label, doc.version, doc.title
                ),
            };
            lines.push(header);
            lines.push(doc.content.trim().to_string());
            if *was_truncated {
                let tail_hint = match (locale, has_platform_mcp) {
                    (PromptLocale::ZhCn, true) => format!(
                        "…（正文较长已截断，如需剩余部分请通过 One 平台 MCP 查阅群文档 #{}）",
                        doc.id
                    ),
                    (PromptLocale::ZhCn, false) => format!(
                        "…（正文较长已截断，如需剩余部分请输出 `[READ_ROOM_DOC: #{}]`）",
                        doc.id
                    ),
                    (PromptLocale::EnUs, true) => format!(
                        "...(truncated due to budget; fetch room doc #{} via One Platform MCP for full text)",
                        doc.id
                    ),
                    (PromptLocale::EnUs, false) => format!(
                        "...(truncated due to budget; output `[READ_ROOM_DOC: #{}]` for full text)",
                        doc.id
                    ),
                };
                lines.push(tail_hint);
            }
        }
    }

    if !extra_doc_refs.is_empty() {
        lines.push(String::new());
        let pointer_only = inlined_docs.is_empty();
        lines.push(match (locale, pointer_only) {
            (PromptLocale::ZhCn, true) => {
                "- 关联群文档（按需调阅；标注“你已读最新”的文档已在当前会话缓存，无需重复读）："
                    .to_string()
            }
            (PromptLocale::ZhCn, false) => "- 其他关联群文档（按需调阅）：".to_string(),
            (PromptLocale::EnUs, true) => {
                "- Referenced room docs (read on demand; skip docs marked \"you read latest\"):".to_string()
            }
            (PromptLocale::EnUs, false) => "- Additional linked room docs (on demand):".to_string(),
        });
        for d in extra_doc_refs {
            let read_ver = read_versions
                .and_then(|m| m.get(&d.id).copied())
                .filter(|&v| v > 0);
            let hint = match (locale, has_platform_mcp, pointer_only, read_ver) {
                (PromptLocale::ZhCn, _, true, Some(rv)) if rv >= d.version => format!(
                    "  · 群文档 #{}《{}》v{}（你已读最新，当前会话已有缓存，无需重复调阅）",
                    d.id, d.title, d.version
                ),
                (PromptLocale::ZhCn, true, true, Some(rv)) => format!(
                    "  · 群文档 #{}《{}》v{}（你曾读 v{}→现 v{}，如需核对变更可通过 One 平台 MCP 查阅）",
                    d.id, d.title, d.version, rv, d.version
                ),
                (PromptLocale::ZhCn, false, true, Some(rv)) => format!(
                    "  · 群文档 #{}《{}》v{}（你曾读 v{}→现 v{}，如需核对变更请输出 `[READ_ROOM_DOC: #{}]`）",
                    d.id, d.title, d.version, rv, d.version, d.id
                ),
                (PromptLocale::ZhCn, true, true, None) => format!(
                    "  · 群文档 #{}《{}》v{}（未读，按需通过 One 平台 MCP 查阅全文）",
                    d.id, d.title, d.version
                ),
                (PromptLocale::ZhCn, false, true, None) => format!(
                    "  · 群文档 #{}《{}》v{}（未读，按需输出 `[READ_ROOM_DOC: #{}]`）",
                    d.id, d.title, d.version, d.id
                ),
                (PromptLocale::ZhCn, true, false, _) => format!(
                    "  · 群文档 #{}《{}》v{}（可通过 One 平台 MCP 查阅全文）",
                    d.id, d.title, d.version
                ),
                (PromptLocale::ZhCn, false, false, _) => format!(
                    "  · 群文档 #{}《{}》v{}（输出 `[READ_ROOM_DOC: #{}]`）",
                    d.id, d.title, d.version, d.id
                ),
                (PromptLocale::EnUs, _, true, Some(rv)) if rv >= d.version => format!(
                    "  · Room Doc #{} \"{}\" v{} (you read latest — already in this session, skip re-reading)",
                    d.id, d.title, d.version
                ),
                (PromptLocale::EnUs, true, true, Some(rv)) => format!(
                    "  · Room Doc #{} \"{}\" v{} (you read v{}→v{} — read via One Platform MCP if needed)",
                    d.id, d.title, d.version, rv, d.version
                ),
                (PromptLocale::EnUs, false, true, Some(rv)) => format!(
                    "  · Room Doc #{} \"{}\" v{} (you read v{}→v{} — output `[READ_ROOM_DOC: #{}]` if needed)",
                    d.id, d.title, d.version, rv, d.version, d.id
                ),
                (PromptLocale::EnUs, true, true, None) => format!(
                    "  · Room Doc #{} \"{}\" v{} (unread — read on demand via One Platform MCP)",
                    d.id, d.title, d.version
                ),
                (PromptLocale::EnUs, false, true, None) => format!(
                    "  · Room Doc #{} \"{}\" v{} (unread — output `[READ_ROOM_DOC: #{}]` on demand)",
                    d.id, d.title, d.version, d.id
                ),
                (PromptLocale::EnUs, true, false, _) => format!(
                    "  · Room Doc #{} \"{}\" v{} (readable via One Platform MCP)",
                    d.id, d.title, d.version
                ),
                (PromptLocale::EnUs, false, false, _) => format!(
                    "  · Room Doc #{} \"{}\" v{} (output `[READ_ROOM_DOC: #{}]`)",
                    d.id, d.title, d.version, d.id
                ),
            };
            lines.push(hint);
        }
    }

    lines.join("\n")
}

/// Per-turn goal-anchor instructions policy supplied by `turn_runner`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GoalTurnPolicy {
    pub allow_goal_shift: bool,
    pub suppress_goal_shift: bool,
}

/// Format the turn-scoped One Platform MCP tool manifest dynamically from `McpTurnLease::tool_catalog()`.
///
/// Keeping the MCP tool list auto-generated from the live per-turn tool registry gives every CLI
/// (including lazy-loading MCP clients like `qodercli` using `mcp_get` / `mcp_call`) exact visibility
/// into what is enabled for this specific turn while eliminating hardcoded tool names from prompts.
pub fn format_platform_mcp_tool_manifest(
    server_name: &str,
    tools: &[(String, String)],
    is_resume: bool,
    locale: PromptLocale,
) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let srv = server_name.trim();
    let srv = if srv.is_empty() { "one" } else { srv };
    if is_resume {
        let names = tools
            .iter()
            .map(|(name, _)| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let line = match locale {
            PromptLocale::ZhCn => format!("【One 平台 MCP（server: {srv}）本回合可用工具】{names}"),
            PromptLocale::EnUs => {
                format!("[One Platform MCP (server: {srv}) Tools This Turn] {names}")
            }
        };
        return Some(line);
    }

    let header = match locale {
        PromptLocale::ZhCn => format!(
            "【One 平台 MCP 工具清单（server: {srv}｜本回合实际开放的平台能力，由系统自动同步，按需调用）】"
        ),
        PromptLocale::EnUs => format!(
            "[One Platform MCP Tools (server: {srv} | exact tools enabled for this turn, auto-synced—call as needed)]"
        ),
    };
    let mut lines = Vec::with_capacity(tools.len() + 1);
    lines.push(header);
    for (name, summary) in tools {
        let sum = summary.trim();
        if sum.is_empty() {
            lines.push(format!("- `{name}`"));
        } else {
            lines.push(format!("- `{name}`: {sum}"));
        }
    }
    Some(lines.join("\n"))
}

/// Render a 1-line live Role Huddle lifecycle snapshot for a main-group Role Lead so resumed CLI
/// sessions always know whether a prior huddle is still active, already concluded, or manually
/// stopped by the user—eliminating stale-memory guessing and redundant history lookups.
pub fn format_role_huddle_status_section(
    latest_huddle: Option<&Room>,
    locale: PromptLocale,
) -> Option<String> {
    let huddle = latest_huddle?;
    let title = huddle.name.trim();
    let kind_zh = if huddle.is_cross_role_huddle() {
        "跨角色小群"
    } else {
        "角色小群"
    };
    let kind_en = if huddle.is_cross_role_huddle() {
        "cross-role huddle"
    } else {
        "role huddle"
    };
    let status = if !huddle.is_dissolved() && huddle.huddle_status == "awaiting_human" {
        "awaiting_human"
    } else if huddle.is_active_huddle() {
        "active"
    } else if huddle.huddle_status == "terminated" {
        "terminated"
    } else {
        "concluded"
    };
    let line = match (locale, status) {
        (PromptLocale::ZhCn, "active") => format!(
            "【主骨干小群实时状态】进行中：{kind_zh}「{title}」（讨论中），请勿重复发起新小群。"
        ),
        (PromptLocale::ZhCn, "awaiting_human") => format!(
            "【主骨干小群实时状态】进行中：{kind_zh}「{title}」（等待用户拍板），请勿重复发起新小群。"
        ),
        (PromptLocale::ZhCn, "terminated") => format!(
            "【主骨干小群实时状态】当前无进行中小群；上一个{kind_zh}「{title}」已由用户手动终止归档（未向主群汇回结论），无需查旧记录或等待旧结论——若本轮需内部讨论或跨角色对齐，可直接发起新小群。"
        ),
        (PromptLocale::ZhCn, _) => format!(
            "【主骨干小群实时状态】当前无进行中小群；上一个{kind_zh}「{title}」已归档。若本轮需内部讨论或跨角色对齐，可直接发起新小群。"
        ),
        (PromptLocale::EnUs, "active") => format!(
            "[Role Lead Huddle Live Status] Active {kind_en}: \"{title}\" (discussing). Do NOT open a duplicate huddle."
        ),
        (PromptLocale::EnUs, "awaiting_human") => format!(
            "[Role Lead Huddle Live Status] Active {kind_en}: \"{title}\" (awaiting user decision). Do NOT open a duplicate huddle."
        ),
        (PromptLocale::EnUs, "terminated") => format!(
            "[Role Lead Huddle Live Status] No active huddle. The previous {kind_en} \"{title}\" was manually stopped/archived by the user without reporting back—do NOT search or wait for its conclusion; open a fresh huddle directly if needed."
        ),
        (PromptLocale::EnUs, _) => format!(
            "[Role Lead Huddle Live Status] No active huddle. The previous {kind_en} \"{title}\" is already archived. Open a fresh huddle directly if internal or cross-role alignment is needed."
        ),
    };
    Some(line)
}

/// Format main-group huddle guidance for a Role Lead, covering BOTH same-role peer review AND
/// cross-role Role Lead alignment while enforcing main-group attention protection.
fn format_role_lead_huddle_guidance(
    room: &Room,
    agent_id: &str,
    is_resume: bool,
    locale: PromptLocale,
) -> Option<String> {
    if room.kind != "group" || room.is_huddle() {
        return None;
    }
    let my_is_role_lead = room
        .members
        .iter()
        .any(|m| m.agent.id == agent_id && m.is_role_lead);
    if !my_is_role_lead {
        return None;
    }
    let (same_role_peers, other_role_leads) = room.huddle_invitees_for(agent_id);
    if same_role_peers.is_empty() && other_role_leads.is_empty() {
        return None;
    }

    let sep = match locale {
        PromptLocale::ZhCn => "、",
        PromptLocale::EnUs => ", ",
    };
    let peers_list = same_role_peers
        .iter()
        .map(|p| format!("@{} {} [{}]", p.agent.id, p.effective_name(), p.agent.provider))
        .collect::<Vec<_>>()
        .join(sep);
    let leads_list = other_role_leads
        .iter()
        .map(|p| {
            format!(
                "@{} {} [{} · {}]",
                p.agent.id,
                p.effective_name(),
                role_label(&p.agent.title, locale),
                p.agent.provider
            )
        })
        .collect::<Vec<_>>()
        .join(sep);

    let roster = match (locale, !peers_list.is_empty(), !leads_list.is_empty()) {
        (PromptLocale::ZhCn, true, true) => format!(
            "同职责队友：{peers_list}；可跨角色对齐的他角色主骨干：{leads_list}（跨角色仅限拉他角色主骨干）"
        ),
        (PromptLocale::ZhCn, true, false) => format!("同职责队友：{peers_list}"),
        (PromptLocale::ZhCn, false, true) => format!(
            "可跨角色对齐的他角色主骨干：{leads_list}（你当前无同职责队友，发起跨角色小群时须在成员名单中明确指定要邀请的主骨干）"
        ),
        (PromptLocale::EnUs, true, true) => format!(
            "same-role teammate(s): {peers_list}; other Role Lead(s) for cross-role alignment: {leads_list} (other roles' Role Leads ONLY)"
        ),
        (PromptLocale::EnUs, true, false) => format!("same-role teammate(s): {peers_list}"),
        (PromptLocale::EnUs, false, true) => format!(
            "other Role Lead(s) for cross-role alignment: {leads_list} (you have no same-role teammates; explicitly list target Role Lead(s) in member_names)"
        ),
        (_, false, false) => return None,
    };

    let text = match (locale, is_resume) {
        (PromptLocale::ZhCn, false) => format!(
            "【主骨干自治小群能力】你是本职责主骨干，可拉入内部小群的成员——{roster}。主群只用来向用户输出清晰的核心汇报与拍板结论，不要在主群展开多轮 Agent 间来回争论消耗用户注意力。判断何时发起内部小群请遵守客观双边规则（勿凭主观感觉“我觉得不难”跳过）：① 命中任一场景即默认优先通过 One 平台 MCP 拉起内部 Agent-First 小群——(a) 需要跨角色对齐架构/交互/接口/风险边界，或高返工/不可逆决策（技术选型、外部依赖、核心数据结构/接口契约、架构拆分、安全或合规边界），(b) 无唯一解的多路线权衡，(c) 即将正式定稿写入主群方案或直接驱动下游实施，(d) 用户口头要求内部先碰一碰再汇报；② 单点局部小事严禁开小群（改文案/样式、单点报错排查、查代码事实、按已锁方案线性改代码），直接单兵作答更准更快。邀请规则：同职责复核可省略成员名单默认全拉，跨角色对齐或定向讨论须在成员名单中点名指定（至多 4 位）；发起时标题给简短可读主题，内部 brief 写高密度要点并明确指定共享只读的主群文档/阶段报告/消息区间；主群仅留 1 句简短提示勿提前定论，收敛后再翻译为正常中文统一汇报回主群。"
        ),
        (PromptLocale::EnUs, false) => format!(
            "[Role Lead Huddle Capability] You are this role's lead. Eligible huddle participants — {roster}. Keep the main group clean for crisp executive reports and human decisions; do NOT clutter the main group with multi-round agent-to-agent debates. Follow objective bilateral criteria (never skip on subjective overconfidence): (1) Prefer opening an internal Agent-First huddle via One Platform MCP whenever the task hits any signal — (a) cross-role architecture/UX/API/risk alignment or irreversible/high-rework decisions (tech selection, external dependencies, core schemas/API contracts, architecture splits, security/license boundaries), (b) multi-option trade-offs with no single right answer, (c) formal design/spec/review deliverables feeding downstream work, or (d) an explicit user request to align internally before reporting; (2) Do NOT open a huddle for localized single-point tasks (copy/CSS tweaks, isolated bug traces, factual code lookups, sequential coding on an already-locked plan). Omit member_names to invite all same-role peers, or explicitly pass target peers / other Role Leads (max 4; never non-leads from other roles). Pass a concise readable title, terse Agent-native brief, and explicit read-only main-group doc/journal/message scopes; post only a 1-line notice in the main group without pre-emptively concluding."
        ),
        (PromptLocale::ZhCn, true) => format!(
            "【主骨干小群】可邀成员——{roster}。主群只做面向用户的核心汇报，勿在主群多轮互辩；涉及跨角色对齐（架构/交互/接口/风险）、技术选型/依赖/契约/合规边界、多路线权衡、正式方案定稿或用户要求先碰一碰时，默认通过 One 平台 MCP 开 Agent-First 内部小群（指定只读范围，跨角色须点名他角色主骨干）收敛后再翻译回主群；局部单点小改直接答，勿开小群。"
        ),
        (PromptLocale::EnUs, true) => format!(
            "[Role Lead Huddle] Eligible — {roster}. Keep the main group clean for executive reporting; default to opening an internal Agent-First huddle via One Platform MCP (with explicit read-only scope; pass target Role Lead names for cross-role alignment) for cross-role architecture/UX/API/risk alignment, tech selection, contracts, multi-option trade-offs, formal specs, or explicit user requests; handle localized single-point tasks directly without a huddle."
        ),
    };
    Some(text)
}

/// Render a gentle 1–2 line personal collaboration calibration reminder for a main-group Role Lead
/// who recently had un-decayed solo misses (`solo_miss` without opening an available huddle).
/// Follows the agent across all projects and clears automatically after 2 clean solo approvals.
pub fn format_agent_calibration_section(
    miss_count: usize,
    latest_defect_summary: &str,
    locale: PromptLocale,
) -> Option<String> {
    if miss_count == 0 {
        return None;
    }
    let snippet = clean_short(latest_defect_summary.trim(), 96, "");
    let detail_zh = if snippet.is_empty() {
        String::new()
    } else {
        format!("（最近一次盲区：{snippet}）")
    };
    let detail_en = if snippet.is_empty() {
        String::new()
    } else {
        format!(" (latest blind spot: {snippet})")
    };
    let line = match locale {
        PromptLocale::ZhCn => format!(
            "【个人协作校准】你近期有 {miss_count} 次在有同职责队友时未开小群独立交付，事后触发了审查打回/返工{detail_zh}。本轮若涉及同类选型、核心契约、多路线权衡或正式方案定稿，请优先拉同职责小群交叉校验（后续连续 2 次独立一次过审后自动解除提醒）。"
        ),
        PromptLocale::EnUs => format!(
            "[Personal Calibration] You recently had {miss_count} solo delivery(s) without convening available same-role peers that led to rework or review rejection{detail_en}. If this turn involves similar tech choices, interface contracts, multi-option trade-offs, or formal specs, prefer convening a role huddle first (clears automatically after 2 clean solo approvals)."
        ),
    };
    Some(line)
}

/// View over room documents rendered into a turn prompt, supporting per-session read badges
/// and true incremental TOC updates on resumed turns.
#[derive(Debug, Clone, Copy, Default)]
pub struct RoomDocPromptView<'a> {
    pub docs: &'a [RoomDoc],
    pub read_versions: Option<&'a HashMap<i64, i64>>,
    pub is_incremental: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn build_turn_prompt(
    agent: &Agent,
    room: &Room,
    new_messages: &[Message],
    topic_index: &[TopicIndexItem],
    root_project_name: &str,
    project_docs: &[ProjectDoc],
    resolved_refs: &[ResolvedReferenceBlock],
    memories: &[Memory],
    skills: &[Skill],
    is_resume: bool,
    hop: i32,
    max_hops: i32,
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> String {
    build_turn_prompt_with_memory(
        agent,
        room,
        new_messages,
        topic_index,
        root_project_name,
        project_docs,
        RoomDocPromptView::default(),
        resolved_refs,
        memories,
        skills,
        is_resume,
        hop,
        max_hops,
        has_platform_mcp,
        locale,
        None,
        None,
        None,
        None,
        ContextDeltaFlags::include_all(),
        GoalTurnPolicy::default(),
        &[],
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_turn_prompt_with_memory(
    agent: &Agent,
    room: &Room,
    new_messages: &[Message],
    topic_index: &[TopicIndexItem],
    root_project_name: &str,
    project_docs: &[ProjectDoc],
    room_doc_view: RoomDocPromptView<'_>,
    resolved_refs: &[ResolvedReferenceBlock],
    memories: &[Memory],
    skills: &[Skill],
    is_resume: bool,
    hop: i32,
    max_hops: i32,
    has_platform_mcp: bool,
    locale: PromptLocale,
    milestone_section: Option<&str>,
    journal_handover_section: Option<&str>,
    incoming_handoff_section: Option<&str>,
    unread_plan: Option<&UnreadContextPlan>,
    delta: ContextDeltaFlags,
    goal_policy: GoalTurnPolicy,
    mcp_tool_catalog: &[(String, String)],
    role_huddle_status_section: Option<&str>,
) -> String {
    let my_name = room
        .members
        .iter()
        .find(|m| m.agent.id == agent.id)
        .map(|m| m.effective_name())
        .unwrap_or(agent.name.as_str());
    let user_fallback = match locale {
        PromptLocale::ZhCn => "用户",
        PromptLocale::EnUs => "User",
    };
    let user_label = room.effective_user_label(user_fallback);
    let members_desc = format_member_roster_desc(room, locale);

    let cwd_display = if !room.cwd.trim().is_empty() {
        room.cwd.as_str()
    } else {
        match locale {
            PromptLocale::ZhCn => "未关联本地项目目录",
            PromptLocale::EnUs => "none (no local project directory bound)",
        }
    };

    let admin_id = room.admin_agent_id.trim();
    let mut other_role_keys: Vec<&'static str> = Vec::new();
    for m in &room.members {
        if m.agent.id == agent.id || (!admin_id.is_empty() && m.agent.id == admin_id) {
            continue;
        }
        let rk = normalize_role_key(&m.agent.title);
        if rk != "coordination" && !other_role_keys.contains(&rk) {
            other_role_keys.push(rk);
        }
    }
    let my_role_label = role_label(&agent.title, locale);
    let allow_reroute =
        room.kind == "group" && !room.is_huddle() && room.admin_enabled && !other_role_keys.is_empty();
    let reroute_enum_pipe = other_role_keys.join("|");
    let reroute_roles_desc = other_role_keys
        .iter()
        .map(|k| format!("{}({})", k, role_label(k, locale)))
        .collect::<Vec<_>>()
        .join(" / ");

    let mut sections: Vec<String> = Vec::new();

    if !is_resume {
        let mut identity = match locale {
            PromptLocale::ZhCn => {
                let mut s = format!("【你的身份】\n你是「{my_name}」");
                if my_name != agent.name {
                    s.push_str(&format!("（原名：{}）", agent.name));
                }
                if !agent.title.trim().is_empty() {
                    s.push_str(&format!("（职责类型：{}）", my_role_label));
                }
                if !agent.personality.trim().is_empty() {
                    s.push_str(&format!(
                        "（性格：{}，请贴合此性格自然表达与行事）",
                        agent.personality.trim()
                    ));
                }
                s.push('。');
                s
            }
            PromptLocale::EnUs => {
                let mut s = format!("[Your Identity]\nYou are \"{my_name}\"");
                if my_name != agent.name {
                    s.push_str(&format!(" (base name: {})", agent.name));
                }
                if !agent.title.trim().is_empty() {
                    s.push_str(&format!(" (role: {my_role_label})"));
                }
                if !agent.personality.trim().is_empty() {
                    s.push_str(&format!(
                        " (style: {}, reflect this naturally)",
                        agent.personality.trim()
                    ));
                }
                s.push('.');
                s
            }
        };
        let rp = if agent.role_prompt.trim().is_empty() {
            match locale {
                PromptLocale::ZhCn => "请认真协作、给出有据可查的回复。",
                PromptLocale::EnUs => "Collaborate carefully and provide evidence-backed answers.",
            }
        } else {
            agent.role_prompt.trim()
        };
        identity.push_str(&format!("\n{rp}"));
        sections.push(identity);

        let reroute_rule = if allow_reroute {
            format!(
                "{}\n",
                render_template(
                    PromptId::MemberRerouteFresh,
                    locale,
                    &[
                        ("my_role_label", my_role_label),
                        ("reroute_roles_desc", &reroute_roles_desc),
                        ("reroute_enum_pipe", &reroute_enum_pipe),
                    ],
                )
            )
        } else {
            String::new()
        };

        let goal_rule = if room.kind == "group" && !room.is_huddle() && room.active_goal.trim().is_empty() {
            match locale {
                PromptLocale::ZhCn => "- **当前目标锚点**：本群尚未确立当前任务目标。若本轮对话确立了具体的实质性任务目标（排除纯粹打招呼/寒暄/测试），请在正常回复最末尾另起一行附 `[GOAL: 8~20字简短目标]`（平台会自动隐藏并钉在顶栏作为全群锚点）。\n".to_string(),
                PromptLocale::EnUs => "- **Task Goal Anchor**: No active goal is set yet. If this turn establishes a concrete substantive task goal (skip greetings/small talk/tests), append `[GOAL: concise 4–10 word goal]` on a final line after your normal reply (auto-hidden and pinned to the header).\n".to_string(),
            }
        } else {
            String::new()
        };

        let room_doc_rule = if room.kind == "group" && !room.is_huddle() {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => "- **群内文档（防刷屏）**：交付完整结构化方案/设计/契约/评审报告，或用户明确要求沉淀/修订文档时，通过 One 平台 MCP 的群文档写入工具保存完整正文（修订已有文档时传原文档编号原位升版本；基于已有群文档延伸/评审出新文档时标明来源文档编号与关系），群内只回 3~5 行核心结论或变更要点，不重复粘贴全文；普通问答、追问前提或简短确认直接回复，不要建文档。\n".to_string(),
                (PromptLocale::EnUs, true) => "- **Room Documents (Keep Chat Concise)**: when delivering a complete structured design, plan, contract, or review report—or when asked to write/update a doc—save the full Markdown via One Platform MCP's room-document tool (revise in place by doc ID, and link source doc ID + relation when deriving or reviewing an existing doc) and post only a 3–5 line summary of key conclusions/changes in chat; do NOT create docs for normal Q&A, clarifying questions, or brief acknowledgments.\n".to_string(),
                (PromptLocale::ZhCn, false) => "- **群内文档（防刷屏）**：交付完整结构化方案/设计/契约/评审报告，或用户明确要求沉淀/修订文档时，群内只回 3~5 行核心结论或变更要点，完整 Markdown 正文用独立块 `[ROOM_DOC: title=简短标题|category=design|summary=一句话摘要]` 换行写正文并以 `[/ROOM_DOC]` 结尾（修订已有群文档加 `id=编号` 原位升版本，平台会自动隐藏块并生成文档卡片）；普通问答、追问前提或简短确认直接回复，不要建文档。\n".to_string(),
                (PromptLocale::EnUs, false) => "- **Room Documents (Keep Chat Concise)**: when delivering a complete structured design, plan, contract, or review report—or when asked to write/update a doc—keep chat prose to a 3–5 line summary and place the full Markdown in a standalone `[ROOM_DOC: title=Short Title|category=design|summary=One-line summary]` ... `[/ROOM_DOC]` block (add `id=N` to revise an existing room doc in place; auto-converted into a card); do NOT create docs for normal Q&A or clarifying questions.\n".to_string(),
            }
        } else {
            String::new()
        };

        let handoff_rule = if room.kind == "group" && !room.is_huddle() {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => format!(
                    "  - 正文普通 `@key` 不唤醒对方；点名或写 `[NEXT:]` 时一律用成员 key（如 `@ag_1`，严禁翻译成员名，界面自动显示真实名称）。仅在当前方案/产物已成型且不缺「{user_label}」关键前提时，通过 One 平台 MCP 的正式交接工具指定目标成员 key（如 `\"ag_1\"`）生成轻量交接任务卡（只写要干什么 + 关键结论；系统不再自动灌入文档正文，无需附带文档或仅在确需指明重点文档时传文档编号，接收方按需查阅即可；勿再手写 `交接: @成员`）。大群交接仅限各职责主骨干（标注“仅小群”的非主骨干队友请走内部小群协作，勿在大群直接交接）。"
                ),
                (PromptLocale::EnUs, true) => format!(
                    "  - Inline `@key` does not wake members; ALWAYS reference teammates by their ASCII member key (e.g. `@ag_1`, never translate names—UI renders display names automatically). ONLY when your deliverable is ready and no blocking \"{user_label}\" inputs are missing, use One Platform MCP's handoff tool with target member key(s) (e.g. `\"ag_1\"`) to emit a lightweight Handoff Card (what to do + key conclusions; doc contents are NOT auto-inlined—omit doc IDs or pass only critical doc pointers so receivers read on demand; do not emit a redundant `交接: @Member` line). Main-group handoffs may target Role Leads only (collaborate with \"huddle-only\" non-lead teammates inside a Role Huddle, never hand off to them in the main group)."
                ),
                (PromptLocale::ZhCn, false) => format!(
                    "  - 正文普通 `@key` 不唤醒对方；点名或写 `[NEXT:]` 时一律用成员 key（如 `@ag_1`，严禁翻译成员名，界面自动显示真实名称）。仅在当前方案/产物已成型且不缺「{user_label}」关键前提时，文末单独一行写 `[HANDOFF: to=@ag_x|task=一句话说明要干什么|provided=分号分隔已提供项|docs=#编号(可选)]` 正式交接（系统不再自动灌入文档正文，接收方按需调阅；仅确需指明重点文档时附 `docs=#编号`；大群交接仅限各职责主骨干，标注“仅小群”的队友勿在大群直接交接）。"
                ),
                (PromptLocale::EnUs, false) => format!(
                    "  - Inline `@key` does not wake members; ALWAYS reference teammates by their ASCII member key (e.g. `@ag_1`, never translate names—UI renders display names automatically). ONLY when your deliverable is ready and no blocking \"{user_label}\" inputs are missing, emit a standalone `[HANDOFF: to=@ag_x|task=concise next step|provided=item1;item2|docs=#1(optional)]` line (doc contents are NOT auto-inlined—receivers read on demand; include `docs=#1` only if critical; main-group handoffs may target Role Leads only, never \"huddle-only\" non-leads)."
                ),
            }
        } else {
            match locale {
                PromptLocale::ZhCn => "  - 当前场景无需跨角色交接任务卡。".to_string(),
                PromptLocale::EnUs => "  - No cross-role handoff card is needed in this chat.".to_string(),
            }
        };

        let workbench_rule = if room.kind == "group" && !room.is_huddle() {
            let pid = if has_platform_mcp {
                PromptId::MemberWorkbenchMcp
            } else {
                PromptId::MemberWorkbenchFallback
            };
            format!("\n{}", render_template(pid, locale, &[]))
        } else {
            String::new()
        };
        let self_tools_rule = if has_platform_mcp {
            String::new()
        } else {
            format!(
                "\n{}",
                render_template(PromptId::MemberSelfToolsFallback, locale, &[])
            )
        };

        if room.is_huddle() {
            let huddle_mode = if room.is_cross_role_huddle() {
                "cross_role"
            } else {
                "same_role"
            };
            let huddle_meta = format!(
                "[HUDDLE_META] mode={huddle_mode} | topic=\"{}\" | members={} | cwd={} | sandbox=readonly (no local writes/shell; mention peers via @ag_x)",
                room.name, members_desc, cwd_display
            );
            sections.push(huddle_meta);
            let pid = if room.huddle_lead_agent_id == agent.id {
                PromptId::MemberHuddleLead
            } else {
                PromptId::MemberHuddlePeer
            };
            sections.push(render_template(pid, locale, &[]));
            if has_platform_mcp {
                if let Some(manifest) =
                    format_platform_mcp_tool_manifest("one", mcp_tool_catalog, false, locale)
                {
                    sections.push(manifest);
                }
            }
            if !room.huddle_context_scope.message_ranges.is_empty() {
                let ranges = room
                    .huddle_context_scope
                    .message_ranges
                    .iter()
                    .map(|(a, b)| if a == b { format!("#{a}") } else { format!("#{a}~#{b}") })
                    .collect::<Vec<_>>()
                    .join(match locale {
                        PromptLocale::ZhCn => "、",
                        PromptLocale::EnUs => ", ",
                    });
                let range_note = match locale {
                    PromptLocale::ZhCn => format!(
                        "【主骨干授权的主群消息区间（只读）】{ranges}（如需核对主群原话，请通过 One 平台 MCP 仅在此区间内只读调阅；范围外的主群历史不可访问。）"
                    ),
                    PromptLocale::EnUs => format!(
                        "[Lead-Authorized Main-Group Message Ranges (Read-Only)] {ranges} (inspect verbatim quotes strictly within these ranges via One Platform MCP; messages outside this scope are blocked)."
                    ),
                };
                sections.push(range_note);
            }
        } else {
            sections.push(render_template(
                PromptId::MemberTurnRulesFresh,
                locale,
                &[
                    ("room_name", &room.name),
                    ("user_label", user_label),
                    ("my_name", my_name),
                    ("members_desc", &members_desc),
                    ("cwd_display", cwd_display),
                    ("reroute_rule", &reroute_rule),
                    ("goal_rule", &goal_rule),
                    ("room_doc_rule", &room_doc_rule),
                    ("handoff_rule", &handoff_rule),
                    ("workbench_rule", &workbench_rule),
                    ("self_tools_rule", &self_tools_rule),
                ],
            ));
            if has_platform_mcp {
                if let Some(manifest) =
                    format_platform_mcp_tool_manifest("one", mcp_tool_catalog, false, locale)
                {
                    sections.push(manifest);
                }
                if let Some(lead_open_note) =
                    format_role_lead_huddle_guidance(room, &agent.id, false, locale)
                {
                    sections.push(lead_open_note);
                }
            }
            if let Some(status_line) = role_huddle_status_section
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sections.push(status_line.to_string());
            }
        }
    } else {
        let roster_update_line = if delta.include_roster {
            let persona_note = if agent.personality.trim().is_empty() {
                String::new()
            } else {
                match locale {
                    PromptLocale::ZhCn => format!("｜性格：{}", agent.personality.trim()),
                    PromptLocale::EnUs => format!(" | Style: {}", agent.personality.trim()),
                }
            };
            match locale {
                PromptLocale::ZhCn => {
                    let tag = if delta.updated_roster { "已更新" } else { "上下文" };
                    format!(
                        "【群成员/资料{tag}｜群：《{}》｜用户：{}｜你是 @{} {}{}｜成员：{}】\n",
                        room.name, user_label, agent.id, my_name, persona_note, members_desc
                    )
                }
                PromptLocale::EnUs => {
                    let tag = if delta.updated_roster { " Updated" } else { "" };
                    format!(
                        "[Group Roster{tag} | Group: {} | User: {} | You are @{} {}{} | Members: {}]\n",
                        room.name, user_label, agent.id, my_name, persona_note, members_desc
                    )
                }
            }
        } else {
            String::new()
        };
        let reroute_rule = if allow_reroute && delta.include_roster {
            render_template(
                PromptId::MemberRerouteResume,
                locale,
                &[
                    ("my_role_label", my_role_label),
                    ("reroute_roles_desc", &reroute_roles_desc),
                    ("reroute_enum_pipe", &reroute_enum_pipe),
                ],
            )
        } else {
            String::new()
        };
        let active_goal_trimmed = room.active_goal.trim();
        let goal_rule = if room.kind != "group" || room.is_huddle() {
            String::new()
        } else if active_goal_trimmed.is_empty() {
            match locale {
                PromptLocale::ZhCn => " 若本轮确立具体新任务目标，文末附 `[GOAL: 简短目标]`。".to_string(),
                PromptLocale::EnUs => " If this turn establishes a concrete task goal, append `[GOAL: brief goal]` on the final line.".to_string(),
            }
        } else if delta.include_active_goal {
            // Full active-goal block is injected right below; avoid duplicating on this line.
            String::new()
        } else if goal_policy.suppress_goal_shift {
            match locale {
                PromptLocale::ZhCn => format!(
                    " 用户已确认本条仍属当前目标「{active_goal_trimmed}」，请直接回答，勿输出 `[GOAL_SHIFT]`。"
                ),
                PromptLocale::EnUs => format!(
                    " User confirmed this message belongs to current goal \"{active_goal_trimmed}\"; reply directly without `[GOAL_SHIFT]`."
                ),
            }
        } else if goal_policy.allow_goal_shift {
            match locale {
                PromptLocale::ZhCn => format!(
                    " 当前目标「{active_goal_trimmed}」：同目标追问/细化/修 bug 正常回复；仅明显换无关新任务或明确放弃当前目标时，只输出一行 `[GOAL_SHIFT: new_goal=...|reason=...]`。"
                ),
                PromptLocale::EnUs => format!(
                    " Current goal \"{active_goal_trimmed}\": reply normally for same-goal follow-ups/fixes; ONLY if clearly pivoting to an unrelated new task or abandoning the current goal, output only `[GOAL_SHIFT: new_goal=...|reason=...]`."
                ),
            }
        } else {
            String::new()
        };
        let room_doc_rule = if room.kind == "group" && !room.is_huddle() {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => " 交付完整方案/设计/契约/报告或被要求整理文档时，正文通过 One 平台 MCP 写入群文档（修订传原编号升版本），群内仅回 3~5 行核心要点，勿贴全文。".to_string(),
                (PromptLocale::EnUs, true) => " For complete designs/plans/contracts/reports (or doc requests), save the full Markdown via One Platform MCP's room-doc tool (revise by doc ID) and keep chat to 3–5 lines.".to_string(),
                (PromptLocale::ZhCn, false) => " 交付完整方案/设计/契约/报告或被要求整理文档时，群内仅回 3~5 行核心要点，正文放 `[ROOM_DOC: title=...|category=design|summary=...]` ... `[/ROOM_DOC]` 块内（修订加 `id=编号`），勿把长文直接贴进群聊。".to_string(),
                (PromptLocale::EnUs, false) => " For complete designs/plans/contracts/reports (or doc requests), keep chat to 3–5 lines and put full Markdown in `[ROOM_DOC: title=...|category=design|summary=...]` ... `[/ROOM_DOC]` (add `id=N` to revise).".to_string(),
            }
        } else {
            String::new()
        };
        let handoff_rule = if room.kind == "group" && !room.is_huddle() && room.auto_relay {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => " 提及队友一律用成员 key（如 `@ag_1`，勿翻译名字）；需正式交接下一棒且不缺用户前提时，通过 One 平台 MCP 交接工具指定目标主骨干 key（保持轻量，不自动灌入文档正文，接收方按需查文档；标注“仅小群”的非主骨干队友请走内部小群协作，勿在大群直接交接）。".to_string(),
                (PromptLocale::EnUs, true) => " Always mention teammates by member key (e.g. `@ag_1`, never translate names); to hand off when no user blockers remain, use One Platform MCP's handoff tool targeting Role Leads only (keep it lean—doc bodies are not auto-inlined and receivers read on demand; collaborate with \"huddle-only\" non-leads inside a Role Huddle).".to_string(),
                (PromptLocale::ZhCn, false) => " 提及队友一律用成员 key（如 `@ag_1`，勿翻译名字）；需正式交接下一棒且不缺用户前提时，文末附 `[HANDOFF: to=@ag_x|task=...|provided=...|docs=#编号]`（仅限各职责主骨干；系统不自动灌入文档正文，接收方按需查文档）。".to_string(),
                (PromptLocale::EnUs, false) => " Always mention teammates by member key (e.g. `@ag_1`, never translate names); to hand off when no user blockers remain, end with `[HANDOFF: to=@ag_x|task=...|provided=...|docs=#id]` (Role Leads only; doc bodies are not auto-inlined—receivers read on demand).".to_string(),
            }
        } else {
            String::new()
        };
        let workbench_rule = if room.kind == "group" && !room.is_huddle() {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => " 群聊刻意只读，严禁把本机可跑命令甩给用户手动执行；通过 One 平台 MCP 执行工具按副作用声明：`read`（纯读文件/网页，无终端）、`additive`（纯新建输出）、`action`（任意本地排查/服务/CLI 命令或外部 MCP，直跑免合并）、`mutate`（改已有源码进沙箱）。".to_string(),
                (PromptLocale::EnUs, true) => " Group chat is read-only—NEVER dump host-runnable shell commands onto the user; invoke One Platform MCP's execution tool by effect level: `read` (file/web only, no shell), `additive` (new outputs only), `action` (any local probe/service/CLI command or external MCP, direct auto-run), or `mutate` (existing source edits in sandbox).".to_string(),
                (PromptLocale::ZhCn, false) => " 群聊刻意只读，严禁把本机可跑命令甩给用户；需跑命令或写改文件时文末附 `[WORK_ORDER: {\"access_mode\":\"action|mutate\",...}]` 执行。".to_string(),
                (PromptLocale::EnUs, false) => " Group chat is read-only—NEVER dump host-runnable commands onto the user; append `[WORK_ORDER: {\"access_mode\":\"action|mutate\",...}]` to run commands or edit files.".to_string(),
            }
        } else {
            String::new()
        };
        if room.is_huddle() {
            let huddle_resume_line = match (locale, room.huddle_lead_agent_id == agent.id) {
                (PromptLocale::ZhCn, true) => format!(
                    "{roster_update_line}[HUDDLE_RESUME | AGENT_FIRST | ROLE=LEAD] Internal turns: telegraphic English/symbols <=12 lines (offload detail to huddle working doc -> REF:#id; to challenge a peer add standalone `NEXT: @ag_x`). Exit ONLY: conclude tool (fully decoded self-contained 中文 for main group; NO REF:#id or raw shorthand) OR `【结论: NEED_HUMAN】` in clear 中文."
                ),
                (PromptLocale::ZhCn, false) => format!(
                    "{roster_update_line}[HUDDLE_RESUME | AGENT_FIRST | ROLE=PEER] NO prose/Chinese essays. Telegraphic English/symbols <=12 lines; offload depth to huddle working doc -> REF:#id. Escalate blockers via `DECIDE[human]: ...` (never halt directly)."
                ),
                (PromptLocale::EnUs, true) => format!(
                    "{roster_update_line}[HUDDLE_RESUME | AGENT_FIRST | ROLE=LEAD] Internal turns: telegraphic shorthand <=12 lines (offload detail to huddle working doc -> REF:#id; to challenge a peer add standalone `NEXT: @ag_x`). Exit ONLY: conclude tool (fully decoded self-contained human English for main group; NO REF:#id or raw shorthand) OR `【结论: NEED_HUMAN】` in clear English."
                ),
                (PromptLocale::EnUs, false) => format!(
                    "{roster_update_line}[HUDDLE_RESUME | AGENT_FIRST | ROLE=PEER] NO prose essays. Telegraphic shorthand <=12 lines; offload depth to huddle working doc -> REF:#id. Escalate blockers via `DECIDE[human]: ...` (never halt directly)."
                ),
            };
            sections.push(huddle_resume_line);
            if has_platform_mcp && delta.include_mcp_tools {
                if let Some(manifest) =
                    format_platform_mcp_tool_manifest("one", mcp_tool_catalog, true, locale)
                {
                    sections.push(manifest);
                }
            }
        } else {
            sections.push(render_template(
                PromptId::MemberTurnRulesResume,
                locale,
                &[
                    ("roster_update_line", &roster_update_line),
                    ("reroute_rule", &reroute_rule),
                    ("goal_rule", &goal_rule),
                    ("room_doc_rule", &room_doc_rule),
                    ("handoff_rule", &handoff_rule),
                    ("workbench_rule", &workbench_rule),
                ],
            ));
            if has_platform_mcp {
                if delta.include_mcp_tools {
                    if let Some(manifest) =
                        format_platform_mcp_tool_manifest("one", mcp_tool_catalog, true, locale)
                    {
                        sections.push(manifest);
                    }
                }
                if let Some(resume_huddle_note) =
                    format_role_lead_huddle_guidance(room, &agent.id, true, locale)
                {
                    sections.push(resume_huddle_note);
                }
            }
            if let Some(status_line) = role_huddle_status_section
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sections.push(status_line.to_string());
            }
        }
    }

    if room.kind == "group"
        && !room.is_huddle()
        && delta.include_active_goal
        && !room.active_goal.trim().is_empty()
    {
        let active_goal = room.active_goal.trim();
        let header = match (locale, delta.updated_active_goal) {
            (PromptLocale::ZhCn, true) => "【当前任务目标（已更新）】",
            (PromptLocale::ZhCn, false) => "【当前任务目标】",
            (PromptLocale::EnUs, true) => "[Current Task Goal (Updated)]",
            (PromptLocale::EnUs, false) => "[Current Task Goal]",
        };
        let guidance = if goal_policy.suppress_goal_shift {
            match (locale, delta.updated_active_goal) {
                (PromptLocale::ZhCn, true) => "\n说明：用户已确认归档旧任务并切换到上述新目标，请直接围绕新目标正常作答，不要再触发目标切换。",
                (PromptLocale::ZhCn, false) => "\n说明：用户已确认按上述当前目标继续推进，请直接正常作答，不要再触发目标切换。",
                (PromptLocale::EnUs, true) => "\nNote: The user confirmed archiving the previous task and switching to the new goal above—reply directly for this new goal and do not emit `[GOAL_SHIFT]`.",
                (PromptLocale::EnUs, false) => "\nNote: The user confirmed continuing under the current goal above—reply directly and do not emit `[GOAL_SHIFT]`.",
            }
        } else if goal_policy.allow_goal_shift {
            match locale {
                PromptLocale::ZhCn => "\n说明：围绕上述目标协作推进；追问、细化、审查、修 bug、补充信息、插曲闲聊均属同一目标，直接正常回复。仅当用户明显转向一个与当前目标无关的新任务，或明确表示暂停/放弃当前目标另起方向时，不要展开回答，只输出一行 `[GOAL_SHIFT: new_goal=简短新目标(未指明新方向可留空)|reason=一句话原因]` 交平台确认归档后再切换。",
                PromptLocale::EnUs => "\nNote: Stay aligned with this goal; follow-ups, refinements, reviews, bugfixes, clarifications, and brief side remarks belong to the same goal—reply normally. ONLY if the user clearly pivots to an unrelated new task or explicitly pauses/abandons the current goal for a new direction, do NOT write a full reply—output ONLY one line `[GOAL_SHIFT: new_goal=brief new goal (leave empty if unspecified)|reason=one-line reason]` so the platform confirms archival before switching.",
            }
        } else {
            ""
        };
        sections.push(format!("{header}\n{active_goal}{guidance}"));
    }

    let deduped_memories = crate::domain::vault::dedup_memories_against_skills(memories, skills);
    if delta.include_memories && !deduped_memories.is_empty() {
        let mem_lines: Vec<String> = deduped_memories
            .iter()
            .map(|m| {
                let scope_tag = match (locale, m.scope.as_str()) {
                    (PromptLocale::ZhCn, "project") => "本项目",
                    (PromptLocale::ZhCn, "global") => "全项目通用",
                    (PromptLocale::ZhCn, _) => "个人专属",
                    (PromptLocale::EnUs, "project") => "Project",
                    (PromptLocale::EnUs, "global") => "Global",
                    (PromptLocale::EnUs, _) => "Personal",
                };
                match locale {
                    PromptLocale::ZhCn => format!("- [{scope_tag}] {}：{}", m.title, m.content),
                    PromptLocale::EnUs => format!("- [{scope_tag}] {}: {}", m.title, m.content),
                }
            })
            .collect();
        let header = match (locale, delta.updated_memories) {
            (PromptLocale::ZhCn, true) => "【生效经验与避坑规范（已更新）】",
            (PromptLocale::ZhCn, false) => "【生效经验与避坑规范（本项目 + 全项目通用）】",
            (PromptLocale::EnUs, true) => "[Active Experiences & Guidelines (Updated)]",
            (PromptLocale::EnUs, false) => "[Active Experiences & Guidelines (Project + Global)]",
        };
        sections.push(format!("{header}\n{}", mem_lines.join("\n")));
    }

    if delta.include_skills && !skills.is_empty() {
        let skill_lines: Vec<String> = skills
            .iter()
            .map(|s| {
                let body = format!("{} {}", s.description, s.instructions);
                format!("- **{}**：{}", s.name, body.trim())
            })
            .collect();
        let header = match (locale, delta.updated_skills) {
            (PromptLocale::ZhCn, true) => "【通用技能（已更新）】",
            (PromptLocale::ZhCn, false) => "【通用技能（跨对话复用）】",
            (PromptLocale::EnUs, true) => "[Shared Skills (Updated)]",
            (PromptLocale::EnUs, false) => "[Shared Skills (Cross-Conversation)]",
        };
        sections.push(format!("{header}\n{}", skill_lines.join("\n")));
    }

    if delta.include_blackboard && !room.blackboard.trim().is_empty() {
        let header = match (locale, delta.updated_blackboard) {
            (PromptLocale::ZhCn, true) => "【本群共享黑板（已更新｜仅本群可见）】",
            (PromptLocale::ZhCn, false) => "【本群共享黑板（仅本群可见）】",
            (PromptLocale::EnUs, true) => "[Group Shared Blackboard (Updated)]",
            (PromptLocale::EnUs, false) => "[Group Shared Blackboard (Room-Scoped)]",
        };
        sections.push(format!("{header}\n{}", room.blackboard.trim()));
    }

    let doc_lines = if delta.include_docs_toc {
        build_project_doc_toc_lines(project_docs, locale)
    } else {
        Vec::new()
    };
    if !doc_lines.is_empty() {
        let proj_label = if root_project_name.trim().is_empty() {
            match locale {
                PromptLocale::ZhCn => "当前项目",
                PromptLocale::EnUs => "Current Project",
            }
        } else {
            root_project_name.trim()
        };
        let upd_zh = if delta.updated_docs_toc { "｜已更新" } else { "" };
        let upd_en = if delta.updated_docs_toc { " | Updated" } else { "" };
        match (locale, has_platform_mcp) {
            (PromptLocale::ZhCn, true) => sections.push(format!(
                "【本项目空间文档目录（根项目：{proj_label}{upd_zh}）】\n{}\n\
                如需文档正文请通过 One 平台 MCP 按编号调阅项目文档（长文档优先用 `mode=\"outline\"` 看目录再用 `sections=[...]` 按章挑读，避免直接拉整篇）；若正式回复依据了其中文档，末尾另起行附 `[CITE_DOC: #文档编号]`。",
                doc_lines.join("\n")
            )),
            (PromptLocale::EnUs, true) => sections.push(format!(
                "[Project Space Document Index (Root Project: {proj_label}{upd_en})]\n{}\n\
                Fetch docs by ID via One Platform MCP when needed (for large docs, call `mode=\"outline\"` first then `sections=[...]` instead of `mode=\"full\"`); append `[CITE_DOC: #ID]` on a final line if your reply relies on any listed doc.",
                doc_lines.join("\n")
            )),
            (PromptLocale::ZhCn, false) => sections.push(format!(
                "【本项目空间文档目录（根项目：{proj_label}{upd_zh}，跨群共享、按需调阅）】\n{}\n\
                说明：以上是同一根项目下沉淀的设计文档、接口契约与项目经验目录（为保持上下文整洁，默认不灌入全文）。\
                若本轮分析/设计需要查阅某篇文档的完整正文（或发现目录中的版本号已更新），请**仅输出一行** `[READ_DOC: #文档编号]`（可一次查多篇，如 `[READ_DOC: #1, #2]`），不要盲猜文档细节；\
                平台会立刻把对应全文发给你，再由你正式回复。此外，只要你本轮正式回复实际依据或讨论了上述任一文档（含之前已读过的内容），请在回复最末尾另起一行附带 `[CITE_DOC: #文档编号]`（平台会自动隐藏并用于同步活跃引用状态；若本轮回复与这些文档无关则不要输出）。",
                doc_lines.join("\n")
            )),
            (PromptLocale::EnUs, false) => sections.push(format!(
                "[Project Space Document Index (Root Project: {proj_label}{upd_en}, Shared & On-Demand)]\n{}\n\
                Note: full contents are omitted to keep context lean. If you need the full text of any document above (or notice its version increased), \
                output **only one line** `[READ_DOC: #ID]` (e.g. `[READ_DOC: #1, #2]`) instead of guessing; \
                the full content will be supplied immediately before your final reply. Additionally, whenever your final reply relies on or discusses any document above (even if read earlier), append `[CITE_DOC: #ID]` on a separate final line (auto-hidden by the platform to track active citations; omit if unrelated).",
                doc_lines.join("\n")
            )),
        }
        let core_block = build_core_project_docs_block(project_docs, locale);
        if !core_block.is_empty() {
            sections.push(core_block);
        }
    }

    let room_doc_lines = if room.kind == "group" && delta.include_room_docs {
        build_room_doc_toc_lines_with_read_state(
            room_doc_view.docs,
            room_doc_view.read_versions,
            is_resume,
            locale,
        )
    } else {
        Vec::new()
    };
    if !room_doc_lines.is_empty() {
        let upd_zh = if delta.updated_room_docs { "｜已更新" } else { "" };
        let upd_en = if delta.updated_room_docs { " | Updated" } else { "" };
        if room.is_huddle() {
            let local_docs: Vec<RoomDoc> = room_doc_view
                .docs
                .iter()
                .filter(|d| d.room_id == room.id)
                .cloned()
                .collect();
            let shared_docs: Vec<RoomDoc> = room_doc_view
                .docs
                .iter()
                .filter(|d| d.room_id != room.id)
                .cloned()
                .collect();
            let mut huddle_doc_blocks = Vec::new();
            if !local_docs.is_empty() {
                let lines = build_room_doc_toc_lines_with_read_state(
                    &local_docs,
                    room_doc_view.read_versions,
                    is_resume,
                    PromptLocale::EnUs,
                );
                huddle_doc_blocks.push(format!(
                    "[HUDDLE_WORKING_DOCS (read/write, pass-by-reference{upd_en})]\n{}",
                    lines.join("\n")
                ));
            }
            if !shared_docs.is_empty() {
                let lines = build_room_doc_toc_lines_with_read_state(
                    &shared_docs,
                    room_doc_view.read_versions,
                    is_resume,
                    PromptLocale::EnUs,
                );
                huddle_doc_blocks.push(format!(
                    "[LEAD_SHARED_MAIN_DOCS (strictly read-only{upd_en})]\n{}",
                    lines.join("\n")
                ));
            }
            if !huddle_doc_blocks.is_empty() {
                let footer = if has_platform_mcp {
                    "Fetch docs on demand via One Platform MCP (skip docs marked \"you read latest\"); for large/multi-section docs, call `read_room_doc(mode=\"outline\")` first and then read only needed chapters via `sections=[...]` instead of `mode=\"full\"`; write/revise ONLY huddle working docs (main-group docs are read-only)."
                } else {
                    "Main-group docs are read-only."
                };
                sections.push(format!("{}\n{footer}", huddle_doc_blocks.join("\n\n")));
            }
        } else if room_doc_view.is_incremental {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => sections.push(format!(
                    "【本群内文档增量更新（仅列新增/升版；其余旧文档见前文或通过 list_room_docs 查看）】\n{}\n\
                    仅当本轮任务确需核对正文时再通过 One 平台 MCP 按编号调阅（长文档优先用 `mode=\"outline\"` 看目录再用 `sections=[...]` 按章挑读，勿动辄 `mode=\"full\"` 拉整篇）；标注“你已读最新”的文档已在当前会话记忆中，无需重复读取。",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::EnUs, true) => sections.push(format!(
                    "[Room Document Updates (Incremental — new/updated only; see earlier TOC or call list_room_docs for others)]\n{}\n\
                    Read via One Platform MCP only if needed for this turn (for large docs, call `mode=\"outline\"` first then `sections=[...]` instead of `mode=\"full\"`); skip docs marked \"you read latest\".",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::ZhCn, false) => sections.push(format!(
                    "【本群内文档增量更新（仅列新增/升版；其余旧文档见前文）】\n{}\n\
                    如需查阅正文请**仅输出一行** `[READ_ROOM_DOC: #文档编号]`；标注“你已读最新”的文档无需重复读取。",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::EnUs, false) => sections.push(format!(
                    "[Room Document Updates (Incremental — new/updated only)]\n{}\n\
                    To read full text, output **only one line** `[READ_ROOM_DOC: #ID]`; skip docs marked \"you read latest\".",
                    room_doc_lines.join("\n")
                )),
            }
        } else {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => sections.push(format!(
                    "【本群内文档目录（仅本群可见｜按需调阅{upd_zh}）】\n{}\n\
                    如需正文或原位修订已有群文档，请通过 One 平台 MCP 对应的群文档工具按编号操作（长文档优先用 `mode=\"outline\"` 看目录再用 `sections=[...]` 按章挑读，勿动辄 `mode=\"full\"` 拉整篇）；标注“你已读最新”的文档已在当前会话记忆中，无需重复读取。",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::EnUs, true) => sections.push(format!(
                    "[Room Document Index (Room-Scoped | On-Demand{upd_en})]\n{}\n\
                    Read or revise an existing room doc in place by ID via One Platform MCP (for large docs, call `mode=\"outline\"` first then `sections=[...]` instead of `mode=\"full\"`); skip docs marked \"you read latest\".",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::ZhCn, false) => sections.push(format!(
                    "【本群内文档目录（仅本群可见｜按需调阅{upd_zh}）】\n{}\n\
                    如需查阅某篇群文档全文，请**仅输出一行** `[READ_ROOM_DOC: #文档编号]`，平台会立刻把全文发给你；修订已有群文档请在 `[ROOM_DOC: id=编号|title=...|summary=...]` 块中写入新版正文。",
                    room_doc_lines.join("\n")
                )),
                (PromptLocale::EnUs, false) => sections.push(format!(
                    "[Room Document Index (Room-Scoped | On-Demand{upd_en})]\n{}\n\
                    To read full text, output **only one line** `[READ_ROOM_DOC: #ID]`; to revise an existing room doc in place, include `id=N` in `[ROOM_DOC: id=N|title=...|summary=...]`.",
                    room_doc_lines.join("\n")
                )),
            }
        }
    }

    if delta.include_topics && !topic_index.is_empty() {
        let idx_lines: Vec<String> = topic_index
            .iter()
            .map(|t| {
                let read_tag = match (locale, t.unread) {
                    (PromptLocale::ZhCn, true) => "未读",
                    (PromptLocale::ZhCn, false) => "已读",
                    (PromptLocale::EnUs, true) => "unread",
                    (PromptLocale::EnUs, false) => "read",
                };
                let who_str = t
                    .participants
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("→");
                let status_str = if t.status.is_empty() {
                    String::new()
                } else {
                    format!("｜{}", t.status)
                };
                match locale {
                    PromptLocale::ZhCn => format!(
                        "- [话题 #{}｜{}｜{}条｜{}{}] {}",
                        t.topic_id, read_tag, t.msg_count, who_str, status_str, t.summary
                    ),
                    PromptLocale::EnUs => format!(
                        "- [Topic #{} | {} | {} msgs | {}{}] {}",
                        t.topic_id, read_tag, t.msg_count, who_str, status_str, t.summary
                    ),
                }
            })
            .collect();
        let upd_zh = if delta.updated_topics { "（已更新）" } else { "" };
        let upd_en = if delta.updated_topics { " (Updated)" } else { "" };
        match (locale, has_platform_mcp) {
            (PromptLocale::ZhCn, true) => sections.push(format!(
                "【本群过往话题清单{upd_zh}】\n{}\n\
                如需某个历史话题完整记录，请通过 One 平台 MCP 按话题编号调阅。",
                idx_lines.join("\n")
            )),
            (PromptLocale::EnUs, true) => sections.push(format!(
                "[Prior Group Topic Index{upd_en}]\n{}\n\
                Fetch the full transcript of a listed topic by ID via One Platform MCP when needed.",
                idx_lines.join("\n")
            )),
            (PromptLocale::ZhCn, false) => sections.push(format!(
                "【本群过往话题清单{upd_zh}（按需调阅，系统不再把无关闲聊全文灌入）】\n{}\n\
                说明：如果本轮任务需要查阅上面某个历史话题的**完整原文**（请自动忽略闲聊或无关话题），\
                请**仅输出一行** `[FETCH: #话题编号]`（可一次查多个，如 `[FETCH: #42, #50]`），不要先盲猜作答；\
                平台会立刻把对应话题的完整原文发给你，再由你正式回复。如果仅凭下方本轮消息和清单已足够作答，直接正常回复即可。",
                idx_lines.join("\n")
            )),
            (PromptLocale::EnUs, false) => sections.push(format!(
                "[Prior Group Topic Index{upd_en} (Fetch On Demand)]\n{}\n\
                Note: if you need the full transcript of any topic above, output **only one line** `[FETCH: #ID]` \
                (e.g. `[FETCH: #42, #50]`) instead of guessing; the full transcript will be supplied immediately. \
                Otherwise reply normally.",
                idx_lines.join("\n")
            )),
        }
    }

    if let Some(ref_section) = format_resolved_references(resolved_refs, locale) {
        sections.push(ref_section);
    }

    if let Some(ms_sec) = milestone_section.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(ms_sec.to_string());
    }

    if let Some(jrn_sec) = journal_handover_section.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(jrn_sec.to_string());
    }

    let handoff_sec = incoming_handoff_section
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(plan) = unread_plan {
        if let Some(ref minutes) = plan.minutes_section {
            sections.push(minutes.clone());
        }
        if let Some(hc) = handoff_sec {
            sections.push(hc.to_string());
        }
        if let Some(ref trigger) = plan.trigger_section {
            sections.push(trigger.clone());
        }
    } else {
        if let Some(hc) = handoff_sec {
            sections.push(hc.to_string());
        }
        if !new_messages.is_empty() {
            let mut msg_lines = Vec::new();
            for m in new_messages {
                if m.sender_type == "system" {
                    continue;
                }
                let prefix = format_message_header(m, false, locale);
                let att_text = format_attachments(&m.attachments, locale);
                let rdoc_text = format_room_docs_inline(&m.meta, has_platform_mcp, locale);
                let body = m.content.trim();
                let mut extras = Vec::new();
                if !att_text.is_empty() {
                    extras.push(att_text);
                }
                if !rdoc_text.is_empty() {
                    extras.push(rdoc_text);
                }
                let combined = if extras.is_empty() {
                    body.to_string()
                } else if body.is_empty() {
                    extras.join("\n  ")
                } else {
                    format!("{body}\n  {}", extras.join("\n  "))
                };
                msg_lines.push(format!("{prefix}: {combined}"));
            }
            if !msg_lines.is_empty() {
                let header = match locale {
                    PromptLocale::ZhCn => "【本轮待处理消息（当前话题原文）】",
                    PromptLocale::EnUs => "[Messages To Handle In This Turn]",
                };
                sections.push(format!("{header}\n{}", msg_lines.join("\n\n")));
            }
        }
    }

    if room.is_huddle() {
        if !is_resume || hop > 1 {
            let round_note = if max_hops > 0 {
                format!("[HUDDLE_ROUND] {hop}/{max_hops}")
            } else {
                format!("[HUDDLE_ROUND] {hop}")
            };
            sections.push(round_note);
        }
        sections.push(if room.huddle_lead_agent_id == agent.id {
            match locale {
                PromptLocale::ZhCn => "Emit ultra-compact Agent-native message (<=12 lines; offload detail -> working doc REF:#id) OR switch to clear 中文 ONLY for conclude/NEED_HUMAN:".to_string(),
                PromptLocale::EnUs => "Emit ultra-compact Agent-native message (<=12 lines; offload detail -> working doc REF:#id) OR switch to clear English ONLY for conclude/NEED_HUMAN:".to_string(),
            }
        } else {
            "Emit ultra-compact non-prose telegraphic English/symbolic delta (<=12 lines; offload depth -> huddle working doc REF:#id; NO Chinese essay, NO direct NEED_HUMAN):".to_string()
        });
        return sections.join("\n\n");
    }

    // On resumed Hop-1 turns, skip redundant relay/identity footer boilerplate already established on Turn 1.
    // Still report relay status when actually in a multi-hop relay (`hop > 1`) or on fresh sessions.
    if !is_resume || hop > 1 {
        if room.auto_relay {
            match locale {
                PromptLocale::ZhCn => {
                    let hop_label = if max_hops > 0 {
                        format!("第 {hop}/{max_hops} 轮")
                    } else {
                        format!("第 {hop} 轮（不限上限，由群管理员把控节奏）")
                    };
                    sections.push(format!(
                        "【自动接力状态】当前为{hop_label}。若已达成结论或需用户决定，请勿再交接其他成员。"
                    ));
                }
                PromptLocale::EnUs => {
                    let hop_label = if max_hops > 0 {
                        format!("hop {hop}/{max_hops}")
                    } else {
                        format!("hop {hop} (paced by Group Admin)")
                    };
                    sections.push(format!(
                        "[Auto-Relay Status] Currently on {hop_label}. Do not hand off further once consensus is reached or awaiting user decision."
                    ));
                }
            }
        } else if !is_resume {
            sections.push(
                match locale {
                    PromptLocale::ZhCn => "【回复提示】当前群聊未开启自动接力，你只需完成本轮回复。",
                    PromptLocale::EnUs => "[Reply Note] Auto-relay is off; simply complete your reply for this turn.",
                }
                .to_string(),
            );
        }
    }

    if !is_resume {
        match locale {
            PromptLocale::ZhCn => {
                let fetch_tail = if has_platform_mcp {
                    ""
                } else {
                    "；如需先查阅历史话题原文则仅输出 `[FETCH: #编号]`"
                };
                let reroute_tail = if allow_reroute {
                    format!("；若未被点名且问题属他人职责或结合上文明显在延续与他人的对话（{reroute_enum_pipe}），只输出 `[REROUTE: role=...|reason=...]` 快速退回")
                } else {
                    String::new()
                };
                sections.push(format!(
                    "请以「{my_name}」的身份直接输出本轮群聊回复正文（不要在开头加「{my_name}：」或「花名(职责)：」前缀{fetch_tail}{reroute_tail}）："
                ));
            }
            PromptLocale::EnUs => {
                let fetch_tail = if has_platform_mcp {
                    ""
                } else {
                    "; output only `[FETCH: #ID]` if you need a prior topic transcript"
                };
                let reroute_tail = if allow_reroute {
                    format!("; if not directly named and clearly owned by another role or continuing another colleague's thread ({reroute_enum_pipe}), output only `[REROUTE: role=...|reason=...]` to reroute")
                } else {
                    String::new()
                };
                sections.push(format!(
                    "Reply directly as \"{my_name}\" (do not prepend your own name prefix{fetch_tail}{reroute_tail}):"
                ));
            }
        }
    } else {
        sections.push(
            match locale {
                PromptLocale::ZhCn => "请直接回复正文：",
                PromptLocale::EnUs => "Reply directly:",
            }
            .to_string(),
        );
    }
    sections.join("\n\n")
}

pub fn build_fetched_topics_prompt(
    agent_name: &str,
    room_name: &str,
    fetched_topics: &[(i64, Vec<Message>)],
    missing_ids: &[i64],
    allow_more_fetch: bool,
    locale: PromptLocale,
) -> String {
    let mut topic_blocks = Vec::new();
    for (tid, msgs) in fetched_topics {
        let header = match locale {
            PromptLocale::ZhCn => format!("--- 话题 #{}（共 {} 条） ---", tid, msgs.len()),
            PromptLocale::EnUs => format!("--- Topic #{} ({} messages) ---", tid, msgs.len()),
        };
        let mut lines = vec![header];
        for m in msgs {
            let prefix = format_message_header(m, true, locale);
            let att_text = format_attachments(&m.attachments, locale);
            let rdoc_text = format_room_docs_inline(&m.meta, false, locale);
            let body = m.content.trim();
            let mut extras = Vec::new();
            if !att_text.is_empty() {
                extras.push(att_text);
            }
            if !rdoc_text.is_empty() {
                extras.push(rdoc_text);
            }
            let combined = if extras.is_empty() {
                body.to_string()
            } else if body.is_empty() {
                extras.join("\n  ")
            } else {
                format!("{body}\n  {}", extras.join("\n  "))
            };
            lines.push(format!("{prefix}: {combined}"));
        }
        topic_blocks.push(lines.join("\n"));
    }

    let missing_block = if missing_ids.is_empty() {
        String::new()
    } else {
        let miss = missing_ids
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        match locale {
            PromptLocale::ZhCn => {
                format!("\n\n（注：未在本群找到话题 {miss}，可能不属于本群或不存在。）")
            }
            PromptLocale::EnUs => {
                format!("\n\n(Note: topic(s) {miss} were not found in this group.)")
            }
        }
    };

    let closing_instruction = match (locale, allow_more_fetch) {
        (PromptLocale::ZhCn, true) => format!(
            "\n\n现在请结合上面调阅的原文与本轮待处理消息，以「{agent_name}」的身份直接输出本轮正式群聊回复正文（不要在开头加名字前缀；若仍确有遗漏话题，最多还可再调阅一次 `[FETCH: #编号]`）："
        ),
        (PromptLocale::ZhCn, false) => format!(
            "\n\n以上为全部调阅结果。现在请结合本轮待处理消息，以「{agent_name}」的身份直接输出本轮正式群聊回复正文（不要在开头加名字前缀，也不要再输出 `[FETCH]`）："
        ),
        (PromptLocale::EnUs, true) => format!(
            "\n\nNow reply directly as \"{agent_name}\" using the fetched transcript and current messages (no name prefix; at most one more `[FETCH: #ID]` if essential):"
        ),
        (PromptLocale::EnUs, false) => format!(
            "\n\nEnd of fetched transcripts. Reply directly as \"{agent_name}\" now (no name prefix, no more `[FETCH]`):"
        ),
    };

    render_template(
        PromptId::MemberFetchedTopics,
        locale,
        &[
            ("room_name", room_name),
            ("topic_blocks", &topic_blocks.join("\n\n")),
            ("missing_block", &missing_block),
            ("closing_instruction", &closing_instruction),
        ],
    )
}

pub fn build_fetched_docs_prompt(
    agent_name: &str,
    root_project_name: &str,
    fetched_docs: &[ProjectDoc],
    missing_ids: &[i64],
    allow_more_fetch: bool,
    locale: PromptLocale,
) -> String {
    let mut doc_blocks = Vec::new();
    for doc in fetched_docs {
        let cat_label = match locale {
            PromptLocale::ZhCn => doc_category_label_zh(&doc.category),
            PromptLocale::EnUs => doc_category_label_en(&doc.category),
        };
        let header = match locale {
            PromptLocale::ZhCn => format!(
                "=== 项目文档 #{} [{}｜v{}] {} ===",
                doc.id, cat_label, doc.version, doc.title
            ),
            PromptLocale::EnUs => format!(
                "=== Project Doc #{} [{} | v{}] {} ===",
                doc.id, cat_label, doc.version, doc.title
            ),
        };
        let meta_line = if !doc.source_room_name.trim().is_empty() {
            match locale {
                PromptLocale::ZhCn => format!("（来源会话：{}）\n", doc.source_room_name.trim()),
                PromptLocale::EnUs => format!("(Source chat: {})\n", doc.source_room_name.trim()),
            }
        } else {
            String::new()
        };
        doc_blocks.push(format!("{header}\n{meta_line}{}", doc.content.trim()));
    }

    let missing_block = if missing_ids.is_empty() {
        String::new()
    } else {
        let miss = missing_ids
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        match locale {
            PromptLocale::ZhCn => {
                format!("\n\n（注：未在当前根项目空间中找到文档 {miss}，可能不存在或不属于本项目。）")
            }
            PromptLocale::EnUs => {
                format!("\n\n(Note: document(s) {miss} were not found in this project's space.)")
            }
        }
    };

    let closing_instruction = match (locale, allow_more_fetch) {
        (PromptLocale::ZhCn, true) => format!(
            "\n\n现在请结合上面调阅的项目空间文档正文与本轮待处理消息，以「{agent_name}」的身份直接输出本轮正式回复正文（不要在开头加名字前缀；若仍确有遗漏文档，最多还可再调阅一次 `[READ_DOC: #编号]`）："
        ),
        (PromptLocale::ZhCn, false) => format!(
            "\n\n以上为全部调阅结果。现在请结合本轮待处理消息，以「{agent_name}」的身份直接输出本轮正式回复正文（不要在开头加名字前缀，也不要再输出 `[READ_DOC]`）："
        ),
        (PromptLocale::EnUs, true) => format!(
            "\n\nNow reply directly as \"{agent_name}\" using the fetched project documents and current messages (no name prefix; at most one more `[READ_DOC: #ID]` if essential):"
        ),
        (PromptLocale::EnUs, false) => format!(
            "\n\nEnd of fetched project documents. Reply directly as \"{agent_name}\" now (no name prefix, no more `[READ_DOC]`):"
        ),
    };

    let proj_label = if root_project_name.trim().is_empty() {
        match locale {
            PromptLocale::ZhCn => "当前项目",
            PromptLocale::EnUs => "Current Project",
        }
    } else {
        root_project_name.trim()
    };

    render_template(
        PromptId::MemberFetchedDocs,
        locale,
        &[
            ("root_project_name", proj_label),
            ("doc_blocks", &doc_blocks.join("\n\n")),
            ("missing_block", &missing_block),
            ("closing_instruction", &closing_instruction),
        ],
    )
}

pub fn build_fetched_room_docs_prompt(
    agent_name: &str,
    room_name: &str,
    fetched_docs: &[RoomDoc],
    missing_ids: &[i64],
    allow_more_fetch: bool,
    locale: PromptLocale,
) -> String {
    let mut doc_blocks = Vec::new();
    for doc in fetched_docs {
        let cat_label = match locale {
            PromptLocale::ZhCn => doc_category_label_zh(&doc.category),
            PromptLocale::EnUs => doc_category_label_en(&doc.category),
        };
        let author_part = if doc.author_name.trim().is_empty() {
            String::new()
        } else {
            match locale {
                PromptLocale::ZhCn => format!("｜@{}", doc.author_name.trim()),
                PromptLocale::EnUs => format!(" | @{}", doc.author_name.trim()),
            }
        };
        let header = match locale {
            PromptLocale::ZhCn => format!(
                "=== 群内文档 #{} [{}｜v{}{}] {} ===",
                doc.id, cat_label, doc.version, author_part, doc.title
            ),
            PromptLocale::EnUs => format!(
                "=== Room Doc #{} [{} | v{}{}] {} ===",
                doc.id, cat_label, doc.version, author_part, doc.title
            ),
        };
        doc_blocks.push(format!("{header}\n{}", doc.content.trim()));
    }

    let missing_block = if missing_ids.is_empty() {
        String::new()
    } else {
        let miss = missing_ids
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        match locale {
            PromptLocale::ZhCn => format!("\n\n（注：未在本群找到群文档 {miss}。）"),
            PromptLocale::EnUs => format!("\n\n(Note: room document(s) {miss} were not found in this group.)"),
        }
    };

    let intro = match locale {
        PromptLocale::ZhCn => format!("【本群《{room_name}》群内文档调阅结果】"),
        PromptLocale::EnUs => format!("[Fetched Room Documents from \"{room_name}\"]"),
    };
    let closing = match (locale, allow_more_fetch) {
        (PromptLocale::ZhCn, true) => format!(
            "\n\n请结合以上群内文档全文与本轮消息，以「{agent_name}」身份直接回复正文（修订群文档时请用 `[ROOM_DOC: id=编号|...]` 原位更新；若确需继续查阅，最多还可再输出一次 `[READ_ROOM_DOC: #编号]`）："
        ),
        (PromptLocale::ZhCn, false) => format!(
            "\n\n以上为全部调阅结果，请以「{agent_name}」身份直接回复正文（勿再输出 `[READ_ROOM_DOC]`）："
        ),
        (PromptLocale::EnUs, true) => format!(
            "\n\nReply directly as \"{agent_name}\" using the room documents above (revise in place with `[ROOM_DOC: id=N|...]`; at most one more `[READ_ROOM_DOC: #ID]` if essential):"
        ),
        (PromptLocale::EnUs, false) => format!(
            "\n\nEnd of fetched room documents. Reply directly as \"{agent_name}\" now (no more `[READ_ROOM_DOC]`):"
        ),
    };
    format!("{intro}\n\n{}{missing_block}{closing}", doc_blocks.join("\n\n"))
}

pub fn build_cloned_dm_prompt(
    room: &Room,
    new_messages: &[Message],
    imported_history: &[Message],
    resolved_refs: &[ResolvedReferenceBlock],
    is_native_continuation: bool,
    locale: PromptLocale,
) -> String {
    let latest_user = new_messages
        .iter()
        .rev()
        .find(|m| m.sender_type == "user")
        .or_else(|| new_messages.last());
    let mut user_text = latest_user
        .map(|m| m.content.trim().to_string())
        .unwrap_or_default();
    if let Some(m) = latest_user {
        let att = format_attachments(&m.attachments, locale);
        if !att.is_empty() {
            if user_text.is_empty() {
                user_text = att;
            } else {
                user_text = format!("{user_text}\n{att}");
            }
        }
    }
    if let Some(ref_section) = format_resolved_references(resolved_refs, locale) {
        if user_text.is_empty() {
            user_text = ref_section;
        } else {
            user_text = format!("{ref_section}\n\n{user_text}");
        }
    }

    if is_native_continuation || imported_history.is_empty() {
        return user_text;
    }

    let mut lines = Vec::new();
    let start = imported_history.len().saturating_sub(24);
    for m in &imported_history[start..] {
        if m.sender_type == "system" {
            continue;
        }
        let role = match (locale, m.sender_type.as_str()) {
            (PromptLocale::ZhCn, "user") => "用户",
            (PromptLocale::ZhCn, _) => "助手",
            (PromptLocale::EnUs, "user") => "User",
            (PromptLocale::EnUs, _) => "Assistant",
        };
        let ts = format_prompt_timestamp(m.created_at);
        let body = take_chars(m.content.trim(), 1200);
        if !body.is_empty() {
            if ts.is_empty() {
                lines.push(format!("{role}: {body}"));
            } else {
                lines.push(format!("[{ts}] {role}: {body}"));
            }
        }
    }

    let history_block = if lines.is_empty() {
        String::new()
    } else {
        let header = match locale {
            PromptLocale::ZhCn => "【历史对话摘要】",
            PromptLocale::EnUs => "[Prior Conversation Summary]",
        };
        format!("\n{header}\n{}\n\n", lines.join("\n\n"))
    };

    render_template(
        PromptId::MemberClonedDm,
        locale,
        &[
            ("room_name", &room.name),
            ("history_block", &history_block),
            ("user_text", &user_text),
        ],
    )
}

/// Build the Role Lead's read-only final synthesis prompt for a converging Role Huddle.
pub fn build_huddle_synthesize_prompt(
    huddle_title: &str,
    lead_name: &str,
    transcript: &str,
    locale: PromptLocale,
) -> String {
    render_template(
        PromptId::HuddleLeadSynthesize,
        locale,
        &[
            ("lead_name", lead_name),
            ("huddle_title", huddle_title),
            ("transcript", transcript),
        ],
    )
}

#[cfg(test)]
#[path = "prompt_builder_tests.rs"]
mod tests;
