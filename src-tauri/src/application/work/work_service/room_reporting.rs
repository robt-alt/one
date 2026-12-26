use serde_json::{json, Map};

use crate::domain::orchestration::directives::{
    extract_handoff_status, extract_reply_summary, render_member_key_mentions,
    strip_self_directives,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room_doc::{CreateRoomDocInput, RoomDoc, UpdateRoomDocInput};
use crate::domain::work::launch_planner::extract_auto_title;
use crate::domain::work::verdict_parser::ParsedReviewVerdict;
use crate::domain::work::{WorkOrder, WorkStageKind};
use crate::infra::sqlite::room_doc_repo::RoomDocRepo;
use crate::shared::events::DomainEvent;
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::truncate_chars;

use super::WorkService;

const ARCHIVE_REPORT_CHAR_THRESHOLD: usize = 1000;
const ARCHIVE_KNOWLEDGE_HEADING_THRESHOLD: usize = 500;
const ARCHIVE_REVIEW_CHAR_THRESHOLD: usize = 900;
const ARCHIVED_CHAT_DIGEST_MAX_CHARS: usize = 460;

fn should_archive_report_to_room_doc(body: &str, is_knowledge_only: bool) -> bool {
    let trimmed = body.trim();
    let len = trimmed.chars().count();
    if len >= ARCHIVE_REPORT_CHAR_THRESHOLD {
        return true;
    }
    if is_knowledge_only && len >= ARCHIVE_KNOWLEDGE_HEADING_THRESHOLD {
        return trimmed.lines().any(|l| l.trim_start().starts_with('#'));
    }
    false
}

fn derive_work_report_doc_title(
    clean_body: &str,
    fallback_title: &str,
    suffix_if_fallback: Option<&str>,
) -> String {
    for line in clean_body.lines().take(12) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("# ") {
            let heading = rest.trim().trim_matches('*').trim();
            let count = heading.chars().count();
            if (4..=80).contains(&count) {
                return truncate_chars(heading, 120);
            }
        }
    }
    let base = fallback_title.trim();
    let title = match suffix_if_fallback {
        Some(sfx) if !base.is_empty() && !base.contains(sfx.trim()) => format!("{base}{sfx}"),
        _ => base.to_string(),
    };
    truncate_chars(if title.is_empty() { "协作报告" } else { &title }, 120)
}

fn infer_work_report_category(order: &WorkOrder, is_review: bool) -> &'static str {
    if is_review {
        return "note";
    }
    let primary_role = order
        .stages
        .first()
        .map(|s| s.role_key.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match primary_role.as_str() {
        "review" | "qa" | "research" => "note",
        "planning" | "design" | "architecture" => "design",
        _ => "design",
    }
}

fn condense_markdown_excerpt(raw: &str, max_chars: usize, skip_title: Option<&str>) -> String {
    let trimmed = raw.trim();
    let normalized_skip = skip_title.map(|s| s.trim().to_ascii_lowercase());
    let mut out = String::new();
    let mut used = 0usize;
    let mut open_fence = false;
    let mut truncated = false;

    for line in trimmed.lines() {
        let t = line.trim();
        if out.is_empty() {
            if t.is_empty() || t == "---" || t == "***" {
                continue;
            }
            if let Some(ref skip) = normalized_skip {
                let plain = t.trim_start_matches('#').trim().trim_matches('*').trim();
                if !plain.is_empty() && plain.to_ascii_lowercase() == *skip {
                    continue;
                }
            }
        }
        let line_len = line.chars().count();
        let sep = usize::from(!out.is_empty());
        if used + sep + line_len > max_chars {
            if out.is_empty() {
                let clipped: String = line.chars().take(max_chars.saturating_sub(1)).collect();
                out.push_str(clipped.trim_end());
            }
            truncated = true;
            break;
        }
        if sep == 1 {
            out.push('\n');
            used += 1;
        }
        if t.starts_with("```") {
            open_fence = !open_fence;
        }
        out.push_str(line);
        used += line_len;
    }
    if open_fence {
        out.push_str("\n```");
    }
    let cleaned = out.trim_end();
    if truncated && !cleaned.is_empty() {
        format!("{cleaned}…")
    } else {
        cleaned.to_string()
    }
}

fn build_archived_report_chat_body(
    clean_body: &str,
    doc_title: &str,
    doc_version: i64,
    locale: PromptLocale,
) -> String {
    let excerpt = condense_markdown_excerpt(
        clean_body,
        ARCHIVED_CHAT_DIGEST_MAX_CHARS,
        Some(doc_title),
    );
    let pointer = match locale {
        PromptLocale::ZhCn => format!(
            "完整报告已沉淀为群内文档《{doc_title}》（v{doc_version}），点击下方文档卡片可查看全文或存入项目空间。"
        ),
        PromptLocale::EnUs => format!(
            "Full report archived as group document \"{doc_title}\" (v{doc_version}). Open the card below to read in full or promote to Project Space."
        ),
    };
    if excerpt.is_empty() {
        pointer
    } else {
        format!("{excerpt}\n\n{pointer}")
    }
}

impl WorkService {
    fn archive_report_to_room_doc(
        &self,
        room_id: &str,
        title: &str,
        category: &str,
        summary: &str,
        content: &str,
        author_agent_id: &str,
        author_name: &str,
    ) -> Option<(RoomDoc, &'static str)> {
        let clean_content = content.trim();
        let clean_title = title.trim();
        if room_id.trim().is_empty() || clean_content.is_empty() || clean_title.is_empty() {
            return None;
        }
        let repo = RoomDocRepo::new(self.db.clone());
        let existing = repo
            .list_by_room(room_id, 100)
            .ok()
            .and_then(|docs| {
                docs.into_iter()
                    .find(|d| d.title.trim().eq_ignore_ascii_case(clean_title))
            });
        if let Some(prev) = existing {
            let patch = UpdateRoomDocInput {
                title: Some(clean_title.to_string()),
                category: Some(category.to_string()),
                summary: (!summary.trim().is_empty()).then(|| summary.trim().to_string()),
                content: Some(clean_content.to_string()),
                author_agent_id: Some(author_agent_id.to_string()),
                author_name: Some(author_name.to_string()),
                bump_version: None,
                ..Default::default()
            };
            repo.update(room_id, prev.id, &patch)
                .ok()
                .flatten()
                .map(|doc| (doc, "updated"))
        } else {
            repo.create(
                room_id,
                &CreateRoomDocInput {
                    title: clean_title.to_string(),
                    category: category.to_string(),
                    summary: summary.trim().to_string(),
                    content: clean_content.to_string(),
                    author_agent_id: author_agent_id.to_string(),
                    author_name: author_name.to_string(),
                    source_msg_id: None,
                    ..Default::default()
                },
            )
            .ok()
            .map(|doc| (doc, "created"))
        }
    }

    fn bind_and_emit_archived_room_doc(&self, room_id: &str, doc_id: i64, msg_id: i64) {
        let repo = RoomDocRepo::new(self.db.clone());
        let _ = repo.bind_source_msg_id(room_id, &[doc_id], msg_id);
        if let Ok(fresh_rdocs) = repo.list_by_room(room_id, 100) {
            self.events.emit(DomainEvent::RoomDocsChanged {
                room_id: room_id.to_string(),
                docs: fresh_rdocs,
            });
        }
    }
    pub(super) fn post_room_milestone(
        &self,
        order: &WorkOrder,
        milestone: &str,
        detail: &str,
    ) -> Option<i64> {
        if !self.is_source_room_writable(&order.source_room_id) {
            return None;
        }
        let sys_code = format!("work_{milestone}");
        let mut meta = Map::new();
        meta.insert("is_work_milestone".to_string(), json!(true));
        meta.insert("work_order_id".to_string(), json!(order.id));
        meta.insert("work_milestone".to_string(), json!(milestone));
        meta.insert("sys_code".to_string(), json!(sys_code));
        meta.insert(
            "sys_params".to_string(),
            json!({
                "title": order.title,
                "detail": detail,
            }),
        );
        let fallback_text = if detail.trim().is_empty() {
            format!("[{}] {}", milestone, order.title)
        } else {
            format!("[{}] {} — {}", milestone, order.title, detail)
        };
        if let Ok(msg) = self.msg_repo.add(
            &order.source_room_id,
            "system",
            "work",
            "WorkOrder",
            &fallback_text,
            &[],
            &[],
            &meta,
            None,
        ) {
            let msg_id = msg.id;
            self.events.emit(DomainEvent::MessageCreated { message: msg });
            if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
                self.events.emit(DomainEvent::RoomUpdated { room });
            }
            return Some(msg_id);
        }
        None
    }

    pub(super) fn post_scoped_parent_conclusion(
        &self,
        order: &WorkOrder,
        raw_body: &str,
        next_hint: &str,
        awaiting_review: bool,
    ) -> Option<(i64, String)> {
        if raw_body.trim().is_empty() || !self.is_source_room_writable(&order.source_room_id) {
            return None;
        }
        let parent_agent = if !order.parent_agent_id.trim().is_empty() {
            self.agent_repo.get(order.parent_agent_id.trim()).ok().flatten()
        } else {
            order
                .stages
                .iter()
                .rev()
                .find(|s| s.stage_kind == WorkStageKind::Produce)
                .and_then(|s| s.units.first())
                .and_then(|u| self.agent_repo.get(&u.agent_id).ok().flatten())
        };
        let source_room = self.room_repo.get(&order.source_room_id).ok().flatten();
        let is_group_room = source_room
            .as_ref()
            .map(|r| r.kind == "group" && !r.is_dissolved())
            .unwrap_or(false);
        let room_display_name = source_room.as_ref().and_then(|r| {
            parent_agent.as_ref().and_then(|ag| {
                r.members
                    .iter()
                    .find(|m| m.agent.id == ag.id)
                    .map(|m| m.effective_name().to_string())
            })
        });

        let (sender_id, sender_name, emoji, color, provider, model, role_title) = match parent_agent {
            Some(ag) => (
                ag.id,
                room_display_name.unwrap_or(ag.name),
                if ag.avatar_emoji.is_empty() {
                    "📋".to_string()
                } else {
                    ag.avatar_emoji
                },
                if ag.avatar_color.is_empty() {
                    "#1456f0".to_string()
                } else {
                    ag.avatar_color
                },
                ag.provider,
                ag.model,
                ag.title,
            ),
            None => (
                "work".to_string(),
                "One".to_string(),
                "📋".to_string(),
                "#1456f0".to_string(),
                String::new(),
                String::new(),
                String::new(),
            ),
        };

        // Preserve exact group-chat message contract: clean Markdown body + concise `meta.summary`
        // (extracted from `[SUMMARY: ...]` or auto-derived) so topic index & small-model Group Admin
        // always read the compact 1-line summary instead of raw long prose.
        let extracted_summary = extract_reply_summary(raw_body);
        let stripped_body = strip_self_directives(raw_body);
        let clean_body = match source_room.as_ref() {
            Some(r) => render_member_key_mentions(&stripped_body, &r.members),
            None => stripped_body,
        };
        let handoff_status = extract_handoff_status(&clean_body);
        let raw_summary = if !extracted_summary.is_empty() {
            extracted_summary
        } else {
            extract_auto_title(&clean_body, &order.title)
        };
        let final_summary = match source_room.as_ref() {
            Some(r) => render_member_key_mentions(&raw_summary, &r.members),
            None => raw_summary,
        };

        let mut meta = Map::new();
        meta.insert("is_work_conclusion".to_string(), json!(true));
        meta.insert("work_order_id".to_string(), json!(order.id));
        meta.insert("work_order_title".to_string(), json!(order.title));
        meta.insert("avatar_emoji".to_string(), json!(emoji));
        meta.insert("avatar_color".to_string(), json!(color));
        if !provider.is_empty() {
            meta.insert("provider".to_string(), json!(provider));
        }
        if !model.is_empty() {
            meta.insert("model".to_string(), json!(model));
        }
        if !role_title.is_empty() {
            meta.insert("title".to_string(), json!(role_title));
        }
        if !handoff_status.is_empty() {
            meta.insert("handoff_status".to_string(), json!(handoff_status));
        }
        if !final_summary.is_empty() {
            meta.insert("summary".to_string(), json!(final_summary));
        }
        if !next_hint.trim().is_empty() {
            let rendered_hint = match source_room.as_ref() {
                Some(r) => render_member_key_mentions(next_hint.trim(), &r.members),
                None => next_hint.trim().to_string(),
            };
            meta.insert("next_hint".to_string(), json!(rendered_hint));
        }
        if !order.next_role.trim().is_empty() {
            meta.insert("work_next_role".to_string(), json!(order.next_role.trim()));
        }
        if awaiting_review {
            meta.insert("work_awaiting_review".to_string(), json!(true));
        }

        // Deterministic room-doc guardrail: long or structured knowledge WorkOrder reports in a
        // group chat are archived to `room_docs` automatically, keeping the chat bubble concise
        // with a clickable document card (and auto-linking into stage reports & downstream handoffs).
        let fallback_ws = default_workspace_dir();
        let locale = self
            .settings_repo
            .get(&fallback_ws)
            .map(|s| PromptLocale::from_code(&s.locale))
            .unwrap_or(PromptLocale::ZhCn);
        let mut archived_doc: Option<RoomDoc> = None;
        let chat_body = if is_group_room
            && should_archive_report_to_room_doc(
                &clean_body,
                order.is_knowledge_only() || order.is_direct_action_only(),
            )
        {
            let doc_title = derive_work_report_doc_title(&clean_body, &order.title, None);
            let doc_category = infer_work_report_category(order, false);
            if let Some((doc, action)) = self.archive_report_to_room_doc(
                &order.source_room_id,
                &doc_title,
                doc_category,
                &final_summary,
                clean_body.trim(),
                &sender_id,
                &sender_name,
            ) {
                meta.insert(
                    "room_docs".to_string(),
                    json!([{
                        "id": doc.id,
                        "title": doc.title,
                        "category": doc.category,
                        "summary": doc.summary,
                        "version": doc.version,
                        "action": action,
                    }]),
                );
                let digest =
                    build_archived_report_chat_body(&clean_body, &doc.title, doc.version, locale);
                archived_doc = Some(doc);
                digest
            } else {
                clean_body.trim().to_string()
            }
        } else {
            clean_body.trim().to_string()
        };

        if let Ok(msg) = self.msg_repo.add(
            &order.source_room_id,
            "agent",
            &sender_id,
            &sender_name,
            chat_body.trim(),
            &[],
            &[],
            &meta,
            None,
        ) {
            let msg_id = msg.id;
            if let Some(doc) = archived_doc {
                self.bind_and_emit_archived_room_doc(&order.source_room_id, doc.id, msg_id);
            }
            self.events.emit(DomainEvent::MessageCreated { message: msg });
            if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
                self.events.emit(DomainEvent::RoomUpdated { room });
            }
            return Some((msg_id, sender_name));
        }
        None
    }

    /// Post a Review/QA stage's real sandbox findings back into the originating group chat under
    /// the reviewer's identity so the team (and user) see concrete test outcomes & defect details.
    pub(super) fn post_review_stage_conclusion(
        &self,
        order: &WorkOrder,
        per_reviewer: &[(String, String, ParsedReviewVerdict)],
        agg_verdict: Option<&str>,
        next_hint: &str,
        locale: PromptLocale,
    ) -> Option<(i64, String)> {
        if per_reviewer.is_empty() || !self.is_source_room_writable(&order.source_room_id) {
            return None;
        }
        let primary = per_reviewer
            .iter()
            .find(|(_, _, p)| p.verdict.as_deref() == Some("blocked_upstream"))
            .or_else(|| {
                per_reviewer
                    .iter()
                    .find(|(_, _, p)| p.verdict.as_deref() == Some("changes_requested"))
            })
            .unwrap_or(&per_reviewer[0]);
        let primary_agent = self.agent_repo.get(&primary.0).ok().flatten();
        let source_room = self.room_repo.get(&order.source_room_id).ok().flatten();
        let is_group_room = source_room
            .as_ref()
            .map(|r| r.kind == "group" && !r.is_dissolved())
            .unwrap_or(false);
        let room_display_name = source_room.as_ref().and_then(|r| {
            r.members
                .iter()
                .find(|m| m.agent.id == primary.0)
                .map(|m| m.effective_name().to_string())
        });

        let (sender_id, sender_name, emoji, color, provider, model, role_title) = match primary_agent
        {
            Some(ag) => (
                ag.id,
                room_display_name.unwrap_or(ag.name),
                if ag.avatar_emoji.is_empty() {
                    "🔍".to_string()
                } else {
                    ag.avatar_emoji
                },
                if ag.avatar_color.is_empty() {
                    "#7c3aed".to_string()
                } else {
                    ag.avatar_color
                },
                ag.provider,
                ag.model,
                ag.title,
            ),
            None => (
                "work".to_string(),
                primary.1.clone(),
                "🔍".to_string(),
                "#7c3aed".to_string(),
                String::new(),
                String::new(),
                String::new(),
            ),
        };

        let full_review_md = if per_reviewer.len() == 1 {
            per_reviewer[0].2.summary.trim().to_string()
        } else {
            per_reviewer
                .iter()
                .map(|(_, nm, p)| {
                    let tag = match (p.verdict.as_deref(), locale) {
                        (Some("approved"), PromptLocale::ZhCn) => "通过",
                        (Some("approved"), PromptLocale::EnUs) => "APPROVED",
                        (Some("blocked_upstream"), PromptLocale::ZhCn) => "上游阻塞",
                        (Some("blocked_upstream"), PromptLocale::EnUs) => "UPSTREAM BLOCKED",
                        (Some("changes_requested"), PromptLocale::ZhCn) => "发现问题",
                        (Some("changes_requested"), PromptLocale::EnUs) => "CHANGES REQUESTED",
                        (_, PromptLocale::ZhCn) => "待裁定",
                        (_, PromptLocale::EnUs) => "UNCERTAIN",
                    };
                    format!("### {}（{}）\n{}", nm, tag, p.summary.trim())
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };

        let mut archived_doc: Option<(RoomDoc, &'static str)> = None;
        if is_group_room && full_review_md.chars().count() >= ARCHIVE_REVIEW_CHAR_THRESHOLD {
            let suffix = match locale {
                PromptLocale::ZhCn => " · 审查与测试报告",
                PromptLocale::EnUs => " · Review & QA Report",
            };
            let doc_title =
                derive_work_report_doc_title(&full_review_md, &order.title, Some(suffix));
            let doc_summary = extract_auto_title(&full_review_md, &doc_title);
            if let Some((doc, action)) = self.archive_report_to_room_doc(
                &order.source_room_id,
                &doc_title,
                infer_work_report_category(order, true),
                &doc_summary,
                &full_review_md,
                &sender_id,
                &sender_name,
            ) {
                archived_doc = Some((doc, action));
            }
        }
        let has_archived_doc = archived_doc.is_some();

        let condense_for_chat = |raw: &str, max_chars: usize| -> String {
            let trimmed = raw.trim();
            if trimmed.chars().count() <= max_chars {
                return trimmed.to_string();
            }
            let excerpt = condense_markdown_excerpt(trimmed, max_chars, None);
            let hint = match (has_archived_doc, locale) {
                (true, PromptLocale::ZhCn) => "（完整审查与实测报告已沉淀为下方群内文档）",
                (true, PromptLocale::EnUs) => "(Full review & test report archived in the group document below.)",
                (false, PromptLocale::ZhCn) => "（完整审查与实测报告请在工作台查看）",
                (false, PromptLocale::EnUs) => "(Full review & test report is available in Workbench.)",
            };
            format!("{}\n\n{}", excerpt, hint)
        };

        let body = if per_reviewer.len() == 1 {
            let s = per_reviewer[0].2.summary.trim();
            if s.is_empty() {
                match (agg_verdict, locale) {
                    (Some("approved"), PromptLocale::ZhCn) => "沙箱审查与测试通过，可交付。".to_string(),
                    (Some("approved"), PromptLocale::EnUs) => "Sandbox review and tests passed; ready to deliver.".to_string(),
                    (Some("blocked_upstream"), PromptLocale::ZhCn) => "沙箱审查确认当前任务受上游环境或前置交付阻塞（非本单元缺陷），工单已保留现场暂停。".to_string(),
                    (Some("blocked_upstream"), PromptLocale::EnUs) => "Sandbox review confirmed an upstream/environment blocker (not a unit defect); WorkOrder paused preserving state.".to_string(),
                    (Some("changes_requested"), PromptLocale::ZhCn) => "沙箱审查/测试发现需修复的问题，请查看工作台详情并对齐修复方案。".to_string(),
                    (Some("changes_requested"), PromptLocale::EnUs) => "Sandbox review/QA found defects requiring fixes; please align and rework.".to_string(),
                    (_, PromptLocale::ZhCn) => "沙箱审查已完成，等待人工裁定。".to_string(),
                    (_, PromptLocale::EnUs) => "Sandbox review completed; awaiting human decision.".to_string(),
                }
            } else {
                condense_for_chat(s, 720)
            }
        } else {
            per_reviewer
                .iter()
                .map(|(_, nm, p)| {
                    let tag = match (p.verdict.as_deref(), locale) {
                        (Some("approved"), PromptLocale::ZhCn) => "通过",
                        (Some("approved"), PromptLocale::EnUs) => "APPROVED",
                        (Some("blocked_upstream"), PromptLocale::ZhCn) => "上游阻塞",
                        (Some("blocked_upstream"), PromptLocale::EnUs) => "UPSTREAM BLOCKED",
                        (Some("changes_requested"), PromptLocale::ZhCn) => "发现问题",
                        (Some("changes_requested"), PromptLocale::EnUs) => "CHANGES REQUESTED",
                        (_, PromptLocale::ZhCn) => "待裁定",
                        (_, PromptLocale::EnUs) => "UNCERTAIN",
                    };
                    format!("### {}（{}）\n{}", nm, tag, condense_for_chat(p.summary.trim(), 420))
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };

        let handoff_status = match agg_verdict {
            Some("approved") => "APPROVED",
            Some("changes_requested") | Some("blocked_upstream") => "BLOCK",
            _ => "NEED_HUMAN",
        };
        let final_summary = extract_auto_title(&body, &order.title);

        let mut meta = Map::new();
        meta.insert("is_work_conclusion".to_string(), json!(true));
        meta.insert("is_work_review".to_string(), json!(true));
        meta.insert("work_order_id".to_string(), json!(order.id));
        meta.insert("work_order_title".to_string(), json!(order.title));
        meta.insert("avatar_emoji".to_string(), json!(emoji));
        meta.insert("avatar_color".to_string(), json!(color));
        if !provider.is_empty() {
            meta.insert("provider".to_string(), json!(provider));
        }
        if !model.is_empty() {
            meta.insert("model".to_string(), json!(model));
        }
        if !role_title.is_empty() {
            meta.insert("title".to_string(), json!(role_title));
        }
        meta.insert("handoff_status".to_string(), json!(handoff_status));
        if !final_summary.is_empty() {
            meta.insert("summary".to_string(), json!(final_summary));
        }
        if !next_hint.trim().is_empty() {
            let rendered_hint = match source_room.as_ref() {
                Some(r) => render_member_key_mentions(next_hint.trim(), &r.members),
                None => next_hint.trim().to_string(),
            };
            meta.insert("next_hint".to_string(), json!(rendered_hint));
        }
        if let Some((ref doc, action)) = archived_doc {
            meta.insert(
                "room_docs".to_string(),
                json!([{
                    "id": doc.id,
                    "title": doc.title,
                    "category": doc.category,
                    "summary": doc.summary,
                    "version": doc.version,
                    "action": action,
                }]),
            );
        }

        if let Ok(msg) = self.msg_repo.add(
            &order.source_room_id,
            "agent",
            &sender_id,
            &sender_name,
            body.trim(),
            &[],
            &[],
            &meta,
            None,
        ) {
            let msg_id = msg.id;
            if let Some((doc, _)) = archived_doc {
                self.bind_and_emit_archived_room_doc(&order.source_room_id, doc.id, msg_id);
            }
            self.events.emit(DomainEvent::MessageCreated { message: msg });
            if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
                self.events.emit(DomainEvent::RoomUpdated { room });
            }
            return Some((msg_id, sender_name));
        }
        None
    }

    pub(super) fn build_order_conclusion_markdown(&self, order: &WorkOrder) -> String {
        let fallback_ws = default_workspace_dir();
        let locale = self
            .settings_repo
            .get(&fallback_ws)
            .map(|s| PromptLocale::from_code(&s.locale))
            .unwrap_or(PromptLocale::ZhCn);
        let heading = match locale {
            PromptLocale::ZhCn => format!("### 协作结论：{}", order.title.trim()),
            PromptLocale::EnUs => format!("### Collaboration Summary: {}", order.title.trim()),
        };
        let mut sections = vec![heading];
        for st in &order.stages {
            if st.stage_kind == WorkStageKind::Produce {
                let mut stage_lines = Vec::new();
                for u in &st.units {
                    if !u.summary.trim().is_empty() {
                        if st.units.len() > 1 {
                            stage_lines.push(format!("#### {}\n{}", u.title.trim(), u.summary.trim()));
                        } else {
                            stage_lines.push(u.summary.trim().to_string());
                        }
                    }
                }
                if !stage_lines.is_empty() {
                    sections.push(format!("**{}**\n\n{}", st.title.trim(), stage_lines.join("\n\n")));
                }
            } else if !st.reviews.is_empty() {
                let batch = st.units.len().max(1);
                let latest: Vec<String> = st
                    .reviews
                    .iter()
                    .take(batch)
                    .map(|r| {
                        let tag = match (locale, r.verdict.as_str()) {
                            (PromptLocale::ZhCn, "approved") => "通过",
                            (PromptLocale::ZhCn, "blocked_upstream") => "上游阻塞",
                            (PromptLocale::ZhCn, "changes_requested") => "需修改",
                            (PromptLocale::ZhCn, _) => "待确认",
                            (PromptLocale::EnUs, "approved") => "Approved",
                            (PromptLocale::EnUs, "blocked_upstream") => "Upstream Blocked",
                            (PromptLocale::EnUs, "changes_requested") => "Changes Requested",
                            (PromptLocale::EnUs, _) => "Needs Decision",
                        };
                        format!("#### {} · {}\n\n{}", r.reviewer_name, tag, r.summary.trim())
                    })
                    .collect();
                if !latest.is_empty() {
                    sections.push(format!("**{}**\n\n{}", st.title.trim(), latest.join("\n\n")));
                }
            }
        }
        sections.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::work::{ApprovalPolicy, IsolationMode, WorkOrderStatus};
    use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
    use crate::infra::sqlite::{
        room_repo::NewRoomRecord,
        work_repo::{NewWorkOrderRecord, NewWorkStageRecord, NewWorkUnitRecord},
        Database,
    };
    use crate::shared::events::EventBus;
    use crate::shared::paths::AppPaths;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    struct CaptureBus {
        room_doc_events: Mutex<usize>,
    }
    impl EventBus for CaptureBus {
        fn emit(&self, event: DomainEvent) {
            if matches!(event, DomainEvent::RoomDocsChanged { .. }) {
                *self.room_doc_events.lock().unwrap() += 1;
            }
        }
    }

    #[test]
    fn long_work_conclusion_auto_archives_to_room_doc_and_keeps_chat_digest_concise() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(CaptureBus {
            room_doc_events: Mutex::new(0),
        });
        let events: Arc<dyn EventBus> = bus.clone();
        let sidecar = BuiltinSidecarManager::new(paths.clone());
        let svc = WorkService::new(paths, db.clone(), events, sidecar);

        let ag = svc
            .agent_repo
            .create(&CreateAgentInput {
                name: "审核专家".to_string(),
                title: "review".to_string(),
                personality: String::new(),
                avatar_emoji: "🔍".to_string(),
                avatar_color: "#7c3aed".to_string(),
                provider: "test_noop".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                sandbox_mode: "readonly".to_string(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                enabled_skills: Vec::new(),
                node_id: String::new(),
            })
            .unwrap();

        let room = svc
            .room_repo
            .create(&NewRoomRecord {
                name: "评审群".to_string(),
                kind: "group".to_string(),
                auto_relay: true,
                max_hops: 6,
                member_ids: vec![ag.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let order = svc
            .work_repo
            .create_order(&NewWorkOrderRecord {
                title: "基于最新代码盘点降延时机制".to_string(),
                brief: "盘点降延时机制".to_string(),
                root_workspace_id: String::new(),
                source_room_id: room.id.clone(),
                source_msg_id: None,
                source_doc_ids: Vec::new(),
                isolation_mode: IsolationMode::Sandbox,
                approval_policy: ApprovalPolicy::GateStartAndDeliver,
                effect_level: crate::domain::work::EffectLevel::ReadOnly,
                status: WorkOrderStatus::Delivered,
                max_rework_rounds: 2,
                parent_agent_id: ag.id.clone(),
                next_role: String::new(),
                target_order_id: String::new(),
                stages: vec![NewWorkStageRecord {
                    title: "审查与把关".to_string(),
                    role_key: "review".to_string(),
                    stage_kind: WorkStageKind::Produce,
                    units: vec![NewWorkUnitRecord {
                        title: "子单元".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "knowledge_doc".to_string(),
                        agent_id: ag.id.clone(),
                    }],
                }],
            })
            .unwrap();

        // 1. Short update stays directly in chat without creating a room doc.
        let short_res = svc
            .post_scoped_parent_conclusion(&order, "已完成快速检查，一切正常。", "", false)
            .unwrap();
        let short_msg = svc.msg_repo.get(short_res.0).unwrap().unwrap();
        assert!(short_msg.meta.get("room_docs").is_none());
        assert_eq!(
            RoomDocRepo::new(db.clone()).list_by_room(&room.id, 10).unwrap().len(),
            0
        );

        // 2. Long structured report archives to room_docs and posts a concise digest + card.
        let mut long_report = String::from(
            "# Freefall 降延时机制全量盘点\n\n总体结论：系统通过本地短路、流式并行与预热缓存三层叠加大幅降低端到端延迟。\n\n",
        );
        for i in 1..=12 {
            long_report.push_str(&format!(
                "## 第 {i} 部分详细分析\n这里是第 {i} 个模块的完整代码路径、时延分布与关键源码证据说明，包含多项实测数据与边界条件排查记录。\n\n"
            ));
        }
        long_report.push_str("[SUMMARY: 完成 Freefall 降延时机制全量盘点]");

        let (msg_id, _) = svc
            .post_scoped_parent_conclusion(&order, &long_report, "", false)
            .unwrap();
        let posted = svc.msg_repo.get(msg_id).unwrap().unwrap();
        assert!(posted.content.chars().count() < 650);
        assert!(posted.content.contains("群内文档《Freefall 降延时机制全量盘点》"));
        let doc_refs = posted.meta.get("room_docs").and_then(|v| v.as_array()).unwrap();
        assert_eq!(doc_refs.len(), 1);
        assert_eq!(doc_refs[0]["version"], 1);
        assert_eq!(doc_refs[0]["action"], "created");

        let docs = RoomDocRepo::new(db.clone()).list_by_room(&room.id, 10).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].title, "Freefall 降延时机制全量盘点");
        assert_eq!(docs[0].source_msg_id, Some(msg_id));
        assert!(docs[0].content.contains("第 12 部分详细分析"));
        assert_eq!(*bus.room_doc_events.lock().unwrap(), 1);

        // 3. Re-posting an updated version with the same title bumps v1 -> v2 cleanly.
        let updated_report = format!("{long_report}\n\n## 补充结论\n新增热路径验证结果。");
        let (msg_id2, _) = svc
            .post_scoped_parent_conclusion(&order, &updated_report, "", false)
            .unwrap();
        let posted2 = svc.msg_repo.get(msg_id2).unwrap().unwrap();
        let doc_refs2 = posted2.meta.get("room_docs").and_then(|v| v.as_array()).unwrap();
        assert_eq!(doc_refs2[0]["version"], 2);
        assert_eq!(doc_refs2[0]["action"], "updated");
        let docs2 = RoomDocRepo::new(db).list_by_room(&room.id, 10).unwrap();
        assert_eq!(docs2.len(), 1);
        assert_eq!(docs2[0].version, 2);
    }
}
