use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use chrono::{Datelike, Duration, NaiveDate};

use crate::application::memory::provider_activity::ProviderActivityHub;
use crate::domain::agent::{normalize_role_key, role_label};
use crate::domain::journal::{
    build_rule_based_stage_report, build_weekly_rollup_draft, local_day_key, local_iso_week_key,
    parse_stage_report_output, passes_min_activity_guard, should_extend_previous_stage_report,
    AgentJournal, StageReportDraft,
};
use crate::domain::message::Message;
use crate::domain::milestone::{active_phase_start_msg_id, current_phase_seq};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::unread_minutes::format_message_header;
use crate::domain::room::{Room, RoomMember};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::process_runner::run_provider_turn;
use crate::infra::providers::registry::adapter_capabilities;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    journal_repo::{JournalRepo, NewJournalRecord},
    message_repo::MessageRepo,
    milestone_repo::MilestoneRepo,
    room_repo::RoomRepo,
    settings_repo::SettingsRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::{clean_short, take_chars};
use crate::shared::time::now_epoch;

const STAGE_REPORT_TIMEOUT_SECS: u64 = 55;

#[derive(Debug, Clone)]
pub enum StageGenerationOutcome {
    SkippedMinActivity,
    CancelledForForeground,
    ExtendedExisting(AgentJournal),
    Created {
        journal: AgentJournal,
        used_cli: bool,
    },
}

impl StageGenerationOutcome {
    pub fn used_cli(&self) -> bool {
        matches!(self, Self::Created { used_cli: true, .. })
    }
}

#[derive(Clone)]
pub struct JournalService {
    db: Database,
    journal_repo: JournalRepo,
    room_repo: RoomRepo,
    msg_repo: MessageRepo,
    milestone_repo: MilestoneRepo,
    settings_repo: SettingsRepo,
    sidecar: BuiltinSidecarManager,
    activity: ProviderActivityHub,
    events: Arc<dyn EventBus>,
}

impl JournalService {
    pub fn new(
        db: Database,
        sidecar: BuiltinSidecarManager,
        activity: ProviderActivityHub,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            journal_repo: JournalRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            msg_repo: MessageRepo::new(db.clone()),
            milestone_repo: MilestoneRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            sidecar,
            activity,
            events,
        }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn activity(&self) -> &ProviderActivityHub {
        &self.activity
    }

    pub fn list_journals(
        &self,
        room_id: &str,
        agent_id: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<AgentJournal>> {
        self.journal_repo.list_by_room(room_id, agent_id, kind, limit)
    }

    pub fn delete_journal(&self, journal_id: &str) -> AppResult<bool> {
        let Some(room_id) = self.journal_repo.delete(journal_id)? else {
            return Ok(false);
        };
        self.events.emit(DomainEvent::RoomMemoryChanged { room_id });
        Ok(true)
    }

    /// Plan 1A manual "带记忆清爽换新": starts a fresh CLI session while keeping the member's
    /// watermark & personal Stage Reports so the next turn hands over cleanly without bloat.
    pub fn rollover_member_session(&self, room_id: &str, agent_id: &str) -> AppResult<Room> {
        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if !room.members.iter().any(|m| m.agent.id == agent_id) {
            return Err(AppError::not_found("room.member_not_found"));
        }
        let latest_id = self.msg_repo.latest_msg_id(room_id).unwrap_or(0);
        self.room_repo
            .rollover_member_session_keep_memory(room_id, agent_id, latest_id)?;
        let updated = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        self.events.emit(DomainEvent::RoomUpdated {
            room: updated.clone(),
        });
        Ok(updated)
    }

    /// Generate (or extend via zero-LLM pre-check) a personal Stage Report for `(room_id, agent_id)`.
    /// Uses 3-tier fault-tolerant generation:
    ///   Tier 1: Self native forked side-session (or self session) — zero raw-transcript re-feed
    ///   Tier 2: Same-role teammate (preferring a different provider) — fed `[start..end]` transcript
    ///   Tier 3: Group Admin fallback — fed `[start..end]` transcript
    ///   Safety net: Deterministic rule-based summary if all model tiers are unavailable.
    pub async fn generate_stage_report(
        &self,
        room_id: &str,
        agent_id: &str,
        force_manual: bool,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> AppResult<StageGenerationOutcome> {
        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.dissolved_at.is_some() {
            return Err(AppError::invalid("room.dissolved"));
        }
        let member = room
            .members
            .iter()
            .find(|m| m.agent.id == agent_id)
            .cloned()
            .ok_or_else(|| AppError::not_found("room.member_not_found"))?;

        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| {
                crate::domain::settings::AppSettings::with_defaults(&default_workspace_dir())
            });
        let locale = PromptLocale::from_code(&settings.locale);

        let milestones = self.milestone_repo.list_by_room(room_id).unwrap_or_default();
        let current_seq = current_phase_seq(&milestones) as i32;
        let active_start = active_phase_start_msg_id(&milestones);
        let latest_ms_id = milestones
            .iter()
            .filter(|m| m.status == "closed")
            .next_back()
            .map(|m| m.id.clone())
            .unwrap_or_default();

        let last_reported = self.get_last_reported_msg_id(room_id, agent_id);
        let latest_room_id = self.msg_repo.latest_msg_id(room_id)?;

        let mut window_msgs = if latest_room_id > last_reported {
            self.msg_repo
                .list_range_for_milestone(room_id, (last_reported + 1).max(1), latest_room_id, 100)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // For manual "立即整理" when there are no messages strictly after `last_reported`,
        // allow summarizing the member's recent active-phase work so the button feels responsive.
        if force_manual
            && !window_msgs
                .iter()
                .any(|m| m.sender_type == "agent" && m.sender_id == agent_id)
        {
            window_msgs = self
                .msg_repo
                .list_recent_visible_after(room_id, active_start, 50)
                .unwrap_or_default();
        }

        let authored_ids: Vec<i64> = window_msgs
            .iter()
            .filter(|m| m.sender_type == "agent" && m.sender_id == agent_id)
            .map(|m| m.id)
            .collect();
        if authored_ids.is_empty() {
            if latest_room_id > last_reported {
                let _ = self
                    .room_repo
                    .set_last_reported_msg_id(room_id, agent_id, latest_room_id);
            }
            if force_manual {
                return Err(AppError::invalid("journal.nothing_to_summarize"));
            }
            return Ok(StageGenerationOutcome::SkippedMinActivity);
        }

        let start_msg_id = window_msgs
            .first()
            .map(|m| m.id)
            .unwrap_or(authored_ids[0]);
        let end_msg_id = *authored_ids.last().unwrap_or(&latest_room_id);

        // Guard #4: Min-Activity Guard (automatic background runs only)
        if !force_manual && !passes_min_activity_guard(agent_id, &window_msgs) {
            let _ = self
                .room_repo
                .set_last_reported_msg_id(room_id, agent_id, end_msg_id);
            return Ok(StageGenerationOutcome::SkippedMinActivity);
        }

        let now = now_epoch();
        let day_key = local_day_key(now);
        let week_key = local_iso_week_key(now);

        // Guard #5: Zero-LLM Similarity Pre-Check & Range Extension (automatic background runs only)
        if !force_manual {
            if let Ok(Some(prev)) = self
                .journal_repo
                .get_latest_stage_for_member(room_id, agent_id)
            {
                if should_extend_previous_stage_report(
                    agent_id,
                    &window_msgs,
                    &prev,
                    current_seq,
                    &day_key,
                ) {
                    if let Ok(Some(extended)) =
                        self.journal_repo.extend_range(&prev.id, end_msg_id)
                    {
                        let _ = self
                            .room_repo
                            .set_last_reported_msg_id(room_id, agent_id, end_msg_id);
                        self.events.emit(DomainEvent::RoomMemoryChanged {
                            room_id: room_id.to_string(),
                        });
                        tracing::info!(
                            "[journal:precheck] extended {} range #{}~#{} (0 CLI calls)",
                            extended.id,
                            extended.start_msg_id,
                            extended.end_msg_id
                        );
                        return Ok(StageGenerationOutcome::ExtendedExisting(extended));
                    }
                }
            }
        }

        if is_cancelled(&cancel_flag) {
            let _ = self.room_repo.touch_member_activity(room_id, agent_id, now_epoch());
            return Ok(StageGenerationOutcome::CancelledForForeground);
        }

        let role_key = normalize_role_key(&member.agent.title).to_string();
        let role_disp = role_label(&role_key, locale);
        let local_ctx = self.build_readonly_local_ctx(&settings);

        let (draft, author_mode, author_agent_name, used_cli) = self
            .run_three_tier_generation(
                &room,
                &member,
                &role_key,
                role_disp,
                &window_msgs,
                start_msg_id,
                end_msg_id,
                &local_ctx,
                locale,
                &cancel_flag,
            )
            .await;

        if is_cancelled(&cancel_flag) {
            let _ = self.room_repo.touch_member_activity(room_id, agent_id, now_epoch());
            return Ok(StageGenerationOutcome::CancelledForForeground);
        }

        let created = self.journal_repo.create(&NewJournalRecord {
            room_id: room_id.to_string(),
            agent_id: agent_id.to_string(),
            agent_name: member.effective_name().to_string(),
            role_key,
            kind: "stage".to_string(),
            period_key: day_key,
            start_msg_id,
            end_msg_id,
            milestone_id: latest_ms_id,
            milestone_seq: current_seq,
            summary: draft.summary,
            responsibilities: draft.responsibilities,
            deliverables: draft.deliverables,
            open_items: draft.open_items,
            source_stage_ids: Vec::new(),
            author_mode,
            author_agent_name,
        })?;

        let _ = self
            .room_repo
            .set_last_reported_msg_id(room_id, agent_id, end_msg_id);

        // Auto-refresh weekly rollup if this member now has >= 2 stage reports in the ISO week.
        let _ = self.refresh_weekly_rollup_for_member(room_id, &member, &week_key, locale, false);

        self.events.emit(DomainEvent::RoomMemoryChanged {
            room_id: room_id.to_string(),
        });

        Ok(StageGenerationOutcome::Created {
            journal: created,
            used_cli,
        })
    }

    /// Manually (or upon milestone close) aggregate ISO-week Stage Reports into Weekly Rollups.
    pub fn generate_weekly_rollup(
        &self,
        room_id: &str,
        agent_id: Option<&str>,
    ) -> AppResult<Vec<AgentJournal>> {
        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| {
                crate::domain::settings::AppSettings::with_defaults(&default_workspace_dir())
            });
        let locale = PromptLocale::from_code(&settings.locale);
        let week_key = local_iso_week_key(now_epoch());

        let targets: Vec<RoomMember> = room
            .members
            .iter()
            .filter(|m| {
                m.agent.id != room.admin_agent_id
                    && agent_id.map(|aid| aid == m.agent.id).unwrap_or(true)
            })
            .cloned()
            .collect();

        let mut results = Vec::new();
        for member in &targets {
            if let Ok(Some(weekly)) =
                self.refresh_weekly_rollup_for_member(room_id, member, &week_key, locale, true)
            {
                results.push(weekly);
            }
        }
        if !results.is_empty() {
            self.events.emit(DomainEvent::RoomMemoryChanged {
                room_id: room_id.to_string(),
            });
        }
        Ok(results)
    }

    fn refresh_weekly_rollup_for_member(
        &self,
        room_id: &str,
        member: &RoomMember,
        week_key: &str,
        locale: PromptLocale,
        allow_single: bool,
    ) -> AppResult<Option<AgentJournal>> {
        let day_keys = iso_week_day_keys(week_key);
        let stages = self.journal_repo.list_stages_for_member_in_days(
            room_id,
            &member.agent.id,
            &day_keys,
        )?;
        let min_stages = if allow_single { 1 } else { 2 };
        if stages.len() < min_stages {
            return Ok(None);
        }
        let Some((min_start, max_end, source_ids, draft)) =
            build_weekly_rollup_draft(&stages, week_key, locale)
        else {
            return Ok(None);
        };
        let last = stages.last();
        let rec = NewJournalRecord {
            room_id: room_id.to_string(),
            agent_id: member.agent.id.clone(),
            agent_name: member.effective_name().to_string(),
            role_key: normalize_role_key(&member.agent.title).to_string(),
            kind: "weekly".to_string(),
            period_key: week_key.to_string(),
            start_msg_id: min_start,
            end_msg_id: max_end,
            milestone_id: last.map(|s| s.milestone_id.clone()).unwrap_or_default(),
            milestone_seq: last.map(|s| s.milestone_seq).unwrap_or(0),
            summary: draft.summary,
            responsibilities: draft.responsibilities,
            deliverables: draft.deliverables,
            open_items: draft.open_items,
            source_stage_ids: source_ids,
            author_mode: "rule_fallback".to_string(),
            author_agent_name: "One".to_string(),
        };
        let saved = self.journal_repo.upsert_weekly(&rec)?;
        Ok(Some(saved))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_three_tier_generation(
        &self,
        room: &Room,
        member: &RoomMember,
        role_key: &str,
        role_disp: &str,
        window_msgs: &[Message],
        start_msg_id: i64,
        end_msg_id: i64,
        local_ctx: &LocalProviderContext,
        locale: PromptLocale,
        cancel_flag: &Option<Arc<AtomicBool>>,
    ) -> (StageReportDraft, String, String, bool) {
        let mut used_cli = false;
        let transcript = build_compact_transcript(window_msgs, locale);
        let fallback_resp = role_disp.to_string();

        // Tier 1: Self native session (preferring disposable native fork so main session stays clean!)
        let sess_id = member.session.provider_session_id.trim();
        let supports_fork = adapter_capabilities(&member.agent.provider)
            .map(|c| c.supports_native_fork)
            .unwrap_or(false);

        if !member.agent.provider.trim().is_empty() && !is_cancelled(cancel_flag) {
            let mut readonly_self = member.agent.clone();
            readonly_self.sandbox_mode = "readonly".to_string();

            let (prompt, call_sid, fork_sid, mode_label) = if !sess_id.is_empty() && supports_fork {
                (
                    build_self_session_stage_prompt(
                        &room.name,
                        member.effective_name(),
                        start_msg_id,
                        end_msg_id,
                        locale,
                    ),
                    "",
                    sess_id,
                    "self_fork",
                )
            } else if !sess_id.is_empty() {
                (
                    build_self_session_stage_prompt(
                        &room.name,
                        member.effective_name(),
                        start_msg_id,
                        end_msg_id,
                        locale,
                    ),
                    sess_id,
                    "",
                    "self_session",
                )
            } else {
                (
                    build_transcript_stage_prompt(
                        &room.name,
                        member.effective_name(),
                        role_disp,
                        start_msg_id,
                        end_msg_id,
                        &transcript,
                        locale,
                    ),
                    "",
                    "",
                    "self_session",
                )
            };

            used_cli = true;
            let res = run_provider_turn(
                &readonly_self.provider,
                &readonly_self,
                room,
                &prompt,
                call_sid,
                fork_sid,
                &[],
                STAGE_REPORT_TIMEOUT_SECS,
                Some(local_ctx),
                None,
            )
            .await;

            if is_cancelled(cancel_flag) {
                return (
                    StageReportDraft::default(),
                    mode_label.to_string(),
                    member.effective_name().to_string(),
                    used_cli,
                );
            }

            if res.error.trim().is_empty() {
                if let Some(parsed) = parse_stage_report_output(&res.text, &fallback_resp) {
                    return (
                        parsed,
                        mode_label.to_string(),
                        member.effective_name().to_string(),
                        true,
                    );
                }
            } else {
                tracing::warn!(
                    "[journal:tier1] self summary failed for {} ({}): {}",
                    member.agent.id,
                    member.agent.provider,
                    res.error
                );
            }
        }

        // Tier 2: Same-role peer fallback (preferring a teammate on a different provider!)
        if let Some(peer) = select_same_role_peer(room, &member.agent.id, role_key, &member.agent.provider, &self.activity) {
            if !is_cancelled(cancel_flag) {
                let mut readonly_peer = peer.agent.clone();
                readonly_peer.sandbox_mode = "readonly".to_string();
                let prompt = build_transcript_stage_prompt(
                    &room.name,
                    member.effective_name(),
                    role_disp,
                    start_msg_id,
                    end_msg_id,
                    &transcript,
                    locale,
                );
                used_cli = true;
                let res = run_provider_turn(
                    &readonly_peer.provider,
                    &readonly_peer,
                    room,
                    &prompt,
                    "",
                    "",
                    &[],
                    STAGE_REPORT_TIMEOUT_SECS,
                    Some(local_ctx),
                    None,
                )
                .await;
                if res.error.trim().is_empty() {
                    if let Some(parsed) = parse_stage_report_output(&res.text, &fallback_resp) {
                        return (
                            parsed,
                            "peer_fallback".to_string(),
                            peer.effective_name().to_string(),
                            true,
                        );
                    }
                }
            }
        }

        // Tier 3: Group Admin fallback
        if room.admin_enabled && !is_cancelled(cancel_flag) {
            if let Some(admin) = room.admin_agent.clone() {
                if !admin.provider.trim().is_empty() {
                    let mut readonly_admin = admin.clone();
                    readonly_admin.sandbox_mode = "readonly".to_string();
                    let prompt = build_transcript_stage_prompt(
                        &room.name,
                        member.effective_name(),
                        role_disp,
                        start_msg_id,
                        end_msg_id,
                        &transcript,
                        locale,
                    );
                    used_cli = true;
                    let res = run_provider_turn(
                        &readonly_admin.provider,
                        &readonly_admin,
                        room,
                        &prompt,
                        "",
                        "",
                        &[],
                        STAGE_REPORT_TIMEOUT_SECS,
                        Some(local_ctx),
                        None,
                    )
                    .await;
                    if res.error.trim().is_empty() {
                        if let Some(parsed) = parse_stage_report_output(&res.text, &fallback_resp) {
                            return (
                                parsed,
                                "admin_fallback".to_string(),
                                admin.name.clone(),
                                true,
                            );
                        }
                    }
                }
            }
        }

        // Deterministic rule-based safety net (never loses message anchors or deliverables)
        let rule_draft =
            build_rule_based_stage_report(&member.agent.id, role_disp, window_msgs, locale);
        (
            rule_draft,
            "rule_fallback".to_string(),
            "One".to_string(),
            used_cli,
        )
    }

    fn get_last_reported_msg_id(&self, room_id: &str, agent_id: &str) -> i64 {
        let conn = self.db.lock();
        conn.query_row(
            "SELECT COALESCE(last_reported_msg_id, 0) FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
            rusqlite::params![room_id, agent_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    fn build_readonly_local_ctx(
        &self,
        settings: &crate::domain::settings::AppSettings,
    ) -> LocalProviderContext {
        LocalProviderContext {
            sidecar: self.sidecar.clone(),
            runtime_dir: Some(self.sidecar.runtime_dir().to_path_buf()),
            ollama_base_url: settings.ollama_base_url.clone(),
            builtin_default_model: settings.builtin_model_id.clone(),
            acp_agents: settings.acp_agents.clone(),
            provider_configs: settings.provider_configs.clone(),
            json_schema: None,
            platform_mcp: None,
            interaction_handler: None,
            interaction_ctx: None,
        }
    }
}

fn is_cancelled(flag: &Option<Arc<AtomicBool>>) -> bool {
    flag.as_ref()
        .map(|f| f.load(Ordering::SeqCst))
        .unwrap_or(false)
}

/// Select the best Tier-2 same-role peer in `room` to draft a fallback Stage Report:
/// prefers peers whose CLI provider differs from `failed_provider` and is not foreground-busy.
pub fn select_same_role_peer<'a>(
    room: &'a Room,
    target_agent_id: &str,
    target_role_key: &str,
    failed_provider: &str,
    activity: &ProviderActivityHub,
) -> Option<&'a RoomMember> {
    let mut candidates: Vec<&RoomMember> = room
        .members
        .iter()
        .filter(|m| {
            m.agent.id != target_agent_id
                && m.agent.id != room.admin_agent_id
                && !m.agent.provider.trim().is_empty()
                && normalize_role_key(&m.agent.title) == target_role_key
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by_key(|m| {
        let same_provider = m.agent.provider.eq_ignore_ascii_case(failed_provider);
        let busy = activity.is_provider_busy(&m.agent.provider);
        (busy, same_provider)
    });
    candidates.into_iter().next()
}

fn build_compact_transcript(msgs: &[Message], locale: PromptLocale) -> String {
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };
    msgs.iter()
        .filter(|m| m.sender_type != "system")
        .take(36)
        .map(|m| {
            let head = format_message_header(m, true, locale);
            let body = m
                .meta
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| take_chars(s, 120))
                .unwrap_or_else(|| clean_short(m.content.trim(), 160, code_marker));
            format!("- {head}: {body}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_self_session_stage_prompt(
    room_name: &str,
    member_name: &str,
    start_msg_id: i64,
    end_msg_id: i64,
    locale: PromptLocale,
) -> String {
    match locale {
        PromptLocale::ZhCn => format!(
            "【后台个人阶段报告整理（不会发到群里）】\n\
             请基于你当前会话记忆，为你在群聊《{room_name}》中消息区间 #{start_msg_id}~#{end_msg_id} 的阶段工作，\
             输出一个精炼的 JSON 对象（仅输出 JSON，不要 Markdown 代码块、不要多余解释）：\n\
             {{\"summary\":\"2~3句概括你（@{member_name}）本阶段做了什么、敲定了什么\",\"responsibilities\":\"一句话说明你承担的职责边界\",\"deliverables\":[\"产出文档/工单/代码模块\"],\"open_items\":\"待跟进或遗留风险（无则空串）\"}}"
        ),
        PromptLocale::EnUs => format!(
            "[Background Personal Stage Report (not posted to chat)]\n\
             Based on your current session memory for group \"{room_name}\" (message range #{start_msg_id}..#{end_msg_id}), \
             output ONLY a concise JSON object (no markdown fences, no preamble):\n\
             {{\"summary\":\"2-3 sentences on what you (@{member_name}) did and decided\",\"responsibilities\":\"1-line scope you owned\",\"deliverables\":[\"docs/work orders/modules\"],\"open_items\":\"pending items or risks (empty string if none)\"}}"
        ),
    }
}

fn build_transcript_stage_prompt(
    room_name: &str,
    member_name: &str,
    role_disp: &str,
    start_msg_id: i64,
    end_msg_id: i64,
    transcript: &str,
    locale: PromptLocale,
) -> String {
    match locale {
        PromptLocale::ZhCn => format!(
            "请为群聊《{room_name}》成员 @{member_name}（职责：{role_disp}）整理消息区间 #{start_msg_id}~#{end_msg_id} 的个人阶段报告。\n\
             仅输出一个 JSON 对象（不要 Markdown 代码块、不要寒暄）：\n\
             {{\"summary\":\"2~3句概括该成员本阶段完成的工作与关键结论\",\"responsibilities\":\"一句话概括承担的职责\",\"deliverables\":[\"关键产物/文档/工单\"],\"open_items\":\"遗留待办或风险（无则空串）\"}}\n\n\
             本阶段对话记录：\n{transcript}"
        ),
        PromptLocale::EnUs => format!(
            "Draft a personal Stage Report for member @{member_name} (role: {role_disp}) in group \"{room_name}\" covering messages #{start_msg_id}..#{end_msg_id}.\n\
             Output ONLY a JSON object (no markdown fences, no preamble):\n\
             {{\"summary\":\"2-3 sentences on what this member accomplished and decided\",\"responsibilities\":\"1-line owned scope\",\"deliverables\":[\"deliverables/docs/orders\"],\"open_items\":\"pending follow-ups (empty if none)\"}}\n\n\
             Transcript:\n{transcript}"
        ),
    }
}

/// Compute all 7 `YYYY-MM-DD` day keys belonging to an ISO week (`YYYY-Www`).
fn iso_week_day_keys(week_key: &str) -> Vec<String> {
    let parts: Vec<&str> = week_key.split("-W").collect();
    if parts.len() != 2 {
        return Vec::new();
    }
    let (Ok(year), Ok(week)) = (parts[0].parse::<i32>(), parts[1].parse::<u32>()) else {
        return Vec::new();
    };
    let Some(monday) = NaiveDate::from_isoywd_opt(year, week, chrono::Weekday::Mon) else {
        return Vec::new();
    };
    (0..7)
        .filter_map(|d| monday.checked_add_signed(Duration::days(d)))
        .map(|date| format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::sqlite::agent_repo::AgentRepo;
    use crate::infra::sqlite::room_repo::NewRoomRecord;
    use crate::shared::paths::AppPaths;
    use serde_json::Map;
    use std::sync::Mutex;

    #[derive(Default)]
    struct DummyBus {
        events: Mutex<Vec<DomainEvent>>,
    }
    impl EventBus for DummyBus {
        fn emit(&self, event: DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    fn mk_agent(repo: &AgentRepo, name: &str, title: &str, provider: &str) -> crate::domain::agent::Agent {
        repo.create(&CreateAgentInput {
            name: name.to_string(),
            title: title.to_string(),
            personality: String::new(),
            avatar_emoji: "🛠".to_string(),
            avatar_color: "#1456f0".to_string(),
            provider: provider.to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: vec![],
        })
        .unwrap()
    }

    #[test]
    fn tier2_peer_selection_prefers_different_idle_provider_same_role() {
        let dir = std::env::temp_dir().join(format!("one-jrn-peer-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db);

        let dev1 = mk_agent(&agent_repo, "Dev1", "execution", "codex");
        let dev2 = mk_agent(&agent_repo, "Dev2", "execution", "codex");
        let dev3 = mk_agent(&agent_repo, "Dev3", "execution", "claude_code");
        let rev = mk_agent(&agent_repo, "Reviewer", "review", "qoder");

        let room = room_repo
            .create(&NewRoomRecord {
                name: "Team".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![dev1.id.clone(), dev2.id.clone(), dev3.id.clone(), rev.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let activity = ProviderActivityHub::new();
        // Should pick Dev3 (`claude_code`, same `execution` role, DIFFERENT provider from `codex`) over Dev2 (`codex`)!
        let picked = select_same_role_peer(&room, &dev1.id, "execution", "codex", &activity)
            .expect("peer found");
        assert_eq!(picked.agent.id, dev3.id);

        // If `claude_code` is busy in foreground, falls back cleanly to idle Dev2 (`codex`)
        let _fg = activity.acquire_foreground("claude_code", &room.id, &dev3.id);
        let picked_when_busy =
            select_same_role_peer(&room, &dev1.id, "execution", "codex", &activity)
                .expect("peer found");
        assert_eq!(picked_when_busy.agent.id, dev2.id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn service_precheck_extends_previous_stage_report_with_zero_cli_calls() {
        let dir = std::env::temp_dir().join(format!("one-jrn-ext-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(dir.clone());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(DummyBus::default());
        let sidecar = BuiltinSidecarManager::new(paths);
        let activity = ProviderActivityHub::new();

        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let msg_repo = MessageRepo::new(db.clone());
        let jrn_repo = JournalRepo::new(db.clone());

        let dev = mk_agent(&agent_repo, "Dev", "开发工程师", "codex");
        let room = room_repo
            .create(&NewRoomRecord {
                name: "Auth Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![dev.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let m1 = msg_repo
            .add(&room.id, "agent", &dev.id, "Dev", "已完成 JWT 与 Refresh Token 单次轮换防重放机制核心逻辑与并发刷新锁测试", &[], &[], &Map::new(), None)
            .unwrap();

        let prev = jrn_repo
            .create(&NewJournalRecord {
                room_id: room.id.clone(),
                agent_id: dev.id.clone(),
                agent_name: "Dev".to_string(),
                role_key: "execution".to_string(),
                kind: "stage".to_string(),
                period_key: local_day_key(now_epoch()),
                start_msg_id: m1.id,
                end_msg_id: m1.id,
                milestone_id: String::new(),
                milestone_seq: 0,
                summary: "完成了登录鉴权 JWT 与 Refresh Token 单次轮换防重放机制及并发刷新锁单元测试。".to_string(),
                responsibilities: "负责鉴权后端实现".to_string(),
                deliverables: vec!["auth.rs".to_string()],
                open_items: "确认过期时间配置".to_string(),
                source_stage_ids: vec![],
                author_mode: "self_fork".to_string(),
                author_agent_name: "Dev".to_string(),
            })
            .unwrap();
        room_repo.set_last_reported_msg_id(&room.id, &dev.id, m1.id).unwrap();

        // 30 minutes later: substantive (>80 chars) same-topic follow-up message
        let m2 = msg_repo
            .add(
                &room.id,
                "agent",
                &dev.id,
                "Dev",
                "已补充把登录鉴权 JWT 与 Refresh Token 单次轮换防重放机制的默认过期时间配置为 14 天，同步更新了鉴权并发刷新锁配置并重新跑完鉴权单元测试，所有边界用例均继续通过，无需调整其余逻辑。",
                &[],
                &[],
                &Map::new(),
                None,
            )
            .unwrap();

        let svc = JournalService::new(db, sidecar, activity, bus);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = rt
            .block_on(svc.generate_stage_report(&room.id, &dev.id, false, None))
            .unwrap();

        match outcome {
            StageGenerationOutcome::ExtendedExisting(ext) => {
                assert_eq!(ext.id, prev.id);
                assert_eq!(ext.start_msg_id, m1.id);
                assert_eq!(ext.end_msg_id, m2.id);
            }
            other => panic!("expected zero-LLM ExtendedExisting, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
