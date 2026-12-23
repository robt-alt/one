use serde_json::{json, Map};

use crate::domain::orchestration::directives::{
    extract_handoff_status, extract_reply_summary, strip_self_directives,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::launch_planner::extract_auto_title;
use crate::domain::work::verdict_parser::ParsedReviewVerdict;
use crate::domain::work::{WorkOrder, WorkStageKind};
use crate::shared::events::DomainEvent;
use crate::shared::paths::default_workspace_dir;

use super::WorkService;

impl WorkService {
    pub(super) fn post_room_milestone(&self, order: &WorkOrder, milestone: &str, detail: &str) {
        if !self.is_source_room_writable(&order.source_room_id) {
            return;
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
            self.events.emit(DomainEvent::MessageCreated { message: msg });
            if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
                self.events.emit(DomainEvent::RoomUpdated { room });
            }
        }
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
        let room_display_name = self
            .room_repo
            .get(&order.source_room_id)
            .ok()
            .flatten()
            .and_then(|r| {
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
        let clean_body = strip_self_directives(raw_body);
        let handoff_status = extract_handoff_status(&clean_body);
        let final_summary = if !extracted_summary.is_empty() {
            extracted_summary
        } else {
            extract_auto_title(&clean_body, &order.title)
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
            meta.insert("next_hint".to_string(), json!(next_hint.trim()));
        }
        if !order.next_role.trim().is_empty() {
            meta.insert("work_next_role".to_string(), json!(order.next_role.trim()));
        }
        if awaiting_review {
            meta.insert("work_awaiting_review".to_string(), json!(true));
        }
        if let Ok(msg) = self.msg_repo.add(
            &order.source_room_id,
            "agent",
            &sender_id,
            &sender_name,
            clean_body.trim(),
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
            return Some((msg_id, sender_name));
        }
        None
    }

    pub(super) fn post_room_conclusion(&self, order: &WorkOrder, markdown_body: &str) {
        let _ = self.post_scoped_parent_conclusion(order, markdown_body, "", false);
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
            .find(|(_, _, p)| p.verdict.as_deref() == Some("changes_requested"))
            .unwrap_or(&per_reviewer[0]);
        let primary_agent = self.agent_repo.get(&primary.0).ok().flatten();
        let room_display_name = self
            .room_repo
            .get(&order.source_room_id)
            .ok()
            .flatten()
            .and_then(|r| {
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

        let condense_for_chat = |raw: &str, max_chars: usize| -> String {
            let trimmed = raw.trim();
            if trimmed.chars().count() <= max_chars {
                return trimmed.to_string();
            }
            let mut out = String::new();
            let mut used = 0usize;
            let mut open_fence = false;
            for line in trimmed.lines() {
                let line_len = line.chars().count();
                let sep = usize::from(!out.is_empty());
                if used + sep + line_len > max_chars {
                    if out.is_empty() {
                        let clipped: String = line.chars().take(max_chars.saturating_sub(1)).collect();
                        out.push_str(clipped.trim_end());
                    }
                    break;
                }
                if sep == 1 {
                    out.push('\n');
                    used += 1;
                }
                if line.trim_start().starts_with("```") {
                    open_fence = !open_fence;
                }
                out.push_str(line);
                used += line_len;
            }
            if open_fence {
                out.push_str("\n```");
            }
            let hint = match locale {
                PromptLocale::ZhCn => "（完整审查与实测报告请在工作台查看）",
                PromptLocale::EnUs => "(Full review & test report is available in Workbench.)",
            };
            format!("{}…\n\n{}", out.trim_end(), hint)
        };

        let body = if per_reviewer.len() == 1 {
            let s = per_reviewer[0].2.summary.trim();
            if s.is_empty() {
                match (agg_verdict, locale) {
                    (Some("approved"), PromptLocale::ZhCn) => "沙箱审查与测试通过，可交付。".to_string(),
                    (Some("approved"), PromptLocale::EnUs) => "Sandbox review and tests passed; ready to deliver.".to_string(),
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
            Some("changes_requested") => "BLOCK",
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
            meta.insert("next_hint".to_string(), json!(next_hint.trim()));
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
                            (PromptLocale::ZhCn, "changes_requested") => "需修改",
                            (PromptLocale::ZhCn, _) => "待确认",
                            (PromptLocale::EnUs, "approved") => "Approved",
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
