use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use chrono::{Datelike, Duration, NaiveDate};
use tokio::sync::Mutex as AsyncMutex;

use crate::application::memory::cleanup_disposable_cli_session;
use crate::application::memory::experience_distiller::ExperienceDistiller;
use crate::application::memory::provider_activity::{BackgroundCancelToken, ProviderActivityHub};
use crate::domain::agent::{normalize_role_key, role_label};
use crate::domain::journal::{
    build_rule_based_stage_report, build_weekly_rollup_draft, format_stages_for_weekly_prompt,
    local_day_key, local_iso_week_key, parse_stage_report_output, passes_min_activity_guard,
    should_extend_previous_stage_report, AgentJournal, StageReportDraft,
};
use crate::domain::message::Message;
use crate::domain::milestone::{active_phase_start_msg_id, current_phase_seq, RoomMilestone};
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::orchestration::unread_minutes::build_compact_transcript;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::{Room, RoomMember};
use crate::domain::settings::AppSettings;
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
use crate::shared::time::now_epoch;

const STAGE_REPORT_TIMEOUT_SECS: u64 = 55;

type MemberLockMap = Arc<StdMutex<HashMap<(String, String), Arc<AsyncMutex<()>>>>>;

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
    experience_distiller: Option<ExperienceDistiller>,
    member_locks: MemberLockMap,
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
            experience_distiller: None,
            member_locks: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn with_experience_distiller(mut self, distiller: ExperienceDistiller) -> Self {
        self.experience_distiller = Some(distiller);
        self
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn activity(&self) -> &ProviderActivityHub {
        &self.activity
    }

    fn member_lock(&self, room_id: &str, agent_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self
            .member_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .entry((room_id.to_string(), agent_id.to_string()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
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
        self.activity.cancel_background_job(room_id, agent_id);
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
    /// Uses 3-tier fault-tolerant generation with real mid-flight subprocess cancellation:
    ///   Tier 1: Self native forked side-session (or self session) — zero raw-transcript re-feed
    ///   Tier 2: Same-role teammate (preferring a different idle provider) — fed `[start..end]` transcript
    ///   Tier 3: Group Admin fallback — fed `[start..end]` transcript
    ///   Safety net: Deterministic rule-based summary if all model tiers are unavailable.
    pub async fn generate_stage_report(
        &self,
        room_id: &str,
        agent_id: &str,
        force_manual: bool,
        cancel_token: Option<BackgroundCancelToken>,
    ) -> AppResult<StageGenerationOutcome> {
        // Per-member anti-reentrancy serialization:
        // - Manual user clicks cancel any in-flight background job for this member and wait cleanly.
        // - Background jobs yield immediately if a manual or duplicate run already owns the lock.
        let mlock = self.member_lock(room_id, agent_id);
        let _member_guard = if force_manual {
            self.activity.cancel_background_job(room_id, agent_id);
            mlock.lock_owned().await
        } else {
            match mlock.try_lock_owned() {
                Ok(g) => g,
                Err(_) => return Ok(StageGenerationOutcome::SkippedMinActivity),
            }
        };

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
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);

        let milestones = self.milestone_repo.list_by_room(room_id).unwrap_or_default();
        let current_seq = current_phase_seq(&milestones) as i32;
        let active_start = active_phase_start_msg_id(&milestones);
        let latest_ms_id = milestones
            .iter()
            .rfind(|m| m.status == "closed")
            .map(|m| m.id.clone())
            .unwrap_or_default();

        let last_reported = self
            .room_repo
            .get_last_reported_msg_id(room_id, agent_id)
            .unwrap_or(0);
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
            .filter(|m| {
                m.sender_type == "agent"
                    && m.sender_id == agent_id
                    && !m
                        .meta
                        .get("is_error")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            })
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

        if is_cancelled(&cancel_token) {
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
                &settings,
                &local_ctx,
                locale,
                force_manual,
                &cancel_token,
            )
            .await;

        if is_cancelled(&cancel_token) {
            let _ = self.room_repo.touch_member_activity(room_id, agent_id, now_epoch());
            return Ok(StageGenerationOutcome::CancelledForForeground);
        }

        let piggyback_lessons = draft.critique_lessons;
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

        // Phase 4 Path ②: Zero-extra-CLI piggyback critique lessons -> deduped pending review queue.
        if !piggyback_lessons.is_empty() {
            if let Some(ref distiller) = self.experience_distiller {
                let (root_ws_id, room_name) = distiller.resolve_room_root_workspace(room_id);
                let _ = distiller.ingest_piggyback_lessons(
                    room_id,
                    &room_name,
                    &root_ws_id,
                    end_msg_id,
                    &piggyback_lessons,
                );
            }
        }

        // Weekly rollups are NEVER auto-generated mid-week after 2 stage reports (avoids
        // mid-week token waste & duplicate handover entries); completed past ISO weeks are
        // distilled once via `JournalScheduler` cross-week settlement, or on explicit user click.

        self.events.emit(DomainEvent::RoomMemoryChanged {
            room_id: room_id.to_string(),
        });

        Ok(StageGenerationOutcome::Created {
            journal: created,
            used_cli,
        })
    }

    /// Manually distill current ISO-week Stage Reports into high-signal Weekly Rollups via LLM
    /// (with idempotent skip when already freshly distilled for the same stage reports).
    pub async fn generate_weekly_rollup(
        &self,
        room_id: &str,
        agent_id: Option<&str>,
    ) -> AppResult<Vec<AgentJournal>> {
        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.dissolved_at.is_some() {
            return Err(AppError::invalid("room.dissolved"));
        }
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
            if let Ok(Some((weekly, _used_cli))) = self
                .distill_weekly_rollup_for_member(room_id, &member.agent.id, &week_key, true, None)
                .await
            {
                results.push(weekly);
            }
        }
        Ok(results)
    }

    /// Semantically distill a member's Stage Reports for `week_key` into one high-signal Weekly
    /// Rollup using 3-tier model fallback (self -> same-role peer -> group admin -> rule safety net).
    ///
    /// Token-saving invariants:
    /// - Background cross-week settlement requires `>= 2` stage reports (a 1-report past week is
    ///   already concise and stays recalled directly without wasting tokens).
    /// - Idempotency check skips re-calling any model when an LLM-distilled weekly rollup already
    ///   covers the exact same set of stage reports.
    /// - Manual trigger on a 1-report week reuses that stage report's distilled fields directly
    ///   with 0 extra model calls.
    pub async fn distill_weekly_rollup_for_member(
        &self,
        room_id: &str,
        agent_id: &str,
        week_key: &str,
        force_manual: bool,
        cancel_token: Option<BackgroundCancelToken>,
    ) -> AppResult<Option<(AgentJournal, bool)>> {
        let mlock = self.member_lock(room_id, agent_id);
        let _member_guard = if force_manual {
            self.activity.cancel_background_job(room_id, agent_id);
            mlock.lock_owned().await
        } else {
            match mlock.try_lock_owned() {
                Ok(g) => g,
                Err(_) => return Ok(None),
            }
        };

        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.dissolved_at.is_some() {
            return Err(AppError::invalid("room.dissolved"));
        }
        let Some(member) = room.members.iter().find(|m| m.agent.id == agent_id).cloned() else {
            return Ok(None);
        };

        let day_keys = iso_week_day_keys(week_key);
        let stages = self
            .journal_repo
            .list_stages_for_member_in_days(room_id, agent_id, &day_keys)?;
        let min_stages = if force_manual { 1 } else { 2 };
        if stages.len() < min_stages {
            return Ok(None);
        }

        let source_ids: Vec<String> = stages.iter().map(|s| s.id.clone()).collect();
        if let Some(existing) =
            self.journal_repo
                .get_weekly_for_member_week(room_id, agent_id, week_key)?
        {
            let covers_all = source_ids
                .iter()
                .all(|sid| existing.source_stage_ids.contains(sid));
            let up_to_date = stages
                .iter()
                .all(|s| s.updated_at <= existing.updated_at + 1.0);
            if existing.author_mode != "rule_fallback" && covers_all && up_to_date {
                return Ok(Some((existing, false)));
            }
        }

        if is_cancelled(&cancel_token) {
            return Ok(None);
        }

        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);
        let role_key = normalize_role_key(&member.agent.title).to_string();
        let role_disp = role_label(&role_key, locale);

        let min_start = stages
            .iter()
            .map(|s| s.start_msg_id)
            .filter(|&id| id > 0)
            .min()
            .unwrap_or(0);
        let max_end = stages.iter().map(|s| s.end_msg_id).max().unwrap_or(0);
        let last = stages.last();

        let (draft, author_mode, author_agent_name, used_cli) = if stages.len() == 1 {
            // Single-stage manual rollup: reuse its already-distilled fields with 0 wasted tokens
            let only = &stages[0];
            (
                StageReportDraft {
                    summary: only.summary.clone(),
                    responsibilities: only.responsibilities.clone(),
                    deliverables: only.deliverables.clone(),
                    open_items: only.open_items.clone(),
                    critique_lessons: Vec::new(),
                },
                only.author_mode.clone(),
                only.author_agent_name.clone(),
                false,
            )
        } else {
            let local_ctx = self.build_readonly_local_ctx(&settings);
            self.run_three_tier_weekly_distillation(
                &room,
                &member,
                &role_key,
                role_disp,
                week_key,
                &stages,
                &settings,
                &local_ctx,
                locale,
                force_manual,
                &cancel_token,
            )
            .await
        };

        if is_cancelled(&cancel_token) {
            return Ok(None);
        }

        let rec = NewJournalRecord {
            room_id: room_id.to_string(),
            agent_id: member.agent.id.clone(),
            agent_name: member.effective_name().to_string(),
            role_key,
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
            author_mode,
            author_agent_name,
        };
        let saved = self.journal_repo.upsert_weekly(&rec)?;
        self.events.emit(DomainEvent::RoomMemoryChanged {
            room_id: room_id.to_string(),
        });
        tracing::info!(
            "[journal:weekly] distilled {} for {}/{} from {} stage(s) (mode={}, used_cli={})",
            week_key,
            room_id,
            agent_id,
            stages.len(),
            saved.author_mode,
            used_cli
        );
        Ok(Some((saved, used_cli)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_three_tier_weekly_distillation(
        &self,
        room: &Room,
        member: &RoomMember,
        role_key: &str,
        role_disp: &str,
        week_key: &str,
        stages: &[AgentJournal],
        settings: &AppSettings,
        local_ctx: &LocalProviderContext,
        locale: PromptLocale,
        force_manual: bool,
        cancel_token: &Option<BackgroundCancelToken>,
    ) -> (StageReportDraft, String, String, bool) {
        let mut used_cli = false;
        let digest = format_stages_for_weekly_prompt(stages, locale);
        let prompt = render_weekly_rollup_prompt(
            &room.name,
            member.effective_name(),
            role_disp,
            week_key,
            stages.len(),
            &digest,
            locale,
        );
        let fallback_resp = role_disp.to_string();
        let runtime_dir = local_ctx.runtime_dir.as_deref();

        // Tier 1: Self provider (stateless readonly disposable turn — never touches active chat session)
        let can_run_tier1 = !member.agent.provider.trim().is_empty()
            && !is_cancelled(cancel_token)
            && (force_manual || !self.activity.is_provider_busy(&member.agent.provider));
        if can_run_tier1 {
            let mut readonly_self = member.agent.clone();
            readonly_self.sandbox_mode = "readonly".to_string();
            used_cli = true;
            let Some(res) = run_cancellable_turn(
                &readonly_self.provider,
                &readonly_self,
                room,
                &prompt,
                "",
                "",
                local_ctx,
                cancel_token,
            )
            .await
            else {
                return (
                    StageReportDraft::default(),
                    "self_session".to_string(),
                    member.effective_name().to_string(),
                    used_cli,
                );
            };
            cleanup_disposable_cli_session(
                &readonly_self.provider,
                &res.session_id,
                member.session.provider_session_id.trim(),
                settings,
                runtime_dir,
            );
            if res.error.trim().is_empty() {
                if let Some(parsed) = parse_stage_report_output(&res.text, &fallback_resp) {
                    return (
                        parsed,
                        "self_session".to_string(),
                        member.effective_name().to_string(),
                        true,
                    );
                }
            } else {
                tracing::warn!(
                    "[journal:weekly:tier1] self distillation failed for {} ({}): {}",
                    member.agent.id,
                    member.agent.provider,
                    res.error
                );
            }
        }

        // Tier 2: Same-role idle peer fallback (preferring a different provider)
        if let Some(peer) = select_same_role_peer(
            room,
            &member.agent.id,
            role_key,
            &member.agent.provider,
            &self.activity,
        ) {
            if !is_cancelled(cancel_token) {
                let mut readonly_peer = peer.agent.clone();
                readonly_peer.sandbox_mode = "readonly".to_string();
                used_cli = true;
                let Some(res) = run_cancellable_turn(
                    &readonly_peer.provider,
                    &readonly_peer,
                    room,
                    &prompt,
                    "",
                    "",
                    local_ctx,
                    cancel_token,
                )
                .await
                else {
                    return (
                        StageReportDraft::default(),
                        "peer_fallback".to_string(),
                        peer.effective_name().to_string(),
                        used_cli,
                    );
                };
                cleanup_disposable_cli_session(
                    &readonly_peer.provider,
                    &res.session_id,
                    peer.session.provider_session_id.trim(),
                    settings,
                    runtime_dir,
                );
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
        if room.admin_enabled && !is_cancelled(cancel_token) {
            if let Some(admin) = room.admin_agent.clone() {
                if !admin.provider.trim().is_empty() {
                    let mut readonly_admin = admin.clone();
                    readonly_admin.sandbox_mode = "readonly".to_string();
                    used_cli = true;
                    let Some(res) = run_cancellable_turn(
                        &readonly_admin.provider,
                        &readonly_admin,
                        room,
                        &prompt,
                        "",
                        "",
                        local_ctx,
                        cancel_token,
                    )
                    .await
                    else {
                        return (
                            StageReportDraft::default(),
                            "admin_fallback".to_string(),
                            admin.name.clone(),
                            used_cli,
                        );
                    };
                    cleanup_disposable_cli_session(
                        &readonly_admin.provider,
                        &res.session_id,
                        "",
                        settings,
                        runtime_dir,
                    );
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

        // Deterministic rule-based safety net only when every model tier fails
        let fallback_draft = build_weekly_rollup_draft(stages, week_key, locale)
            .map(|(_, _, _, d)| d)
            .unwrap_or_default();
        (
            fallback_draft,
            "rule_fallback".to_string(),
            "One".to_string(),
            used_cli,
        )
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
        settings: &AppSettings,
        local_ctx: &LocalProviderContext,
        locale: PromptLocale,
        force_manual: bool,
        cancel_token: &Option<BackgroundCancelToken>,
    ) -> (StageReportDraft, String, String, bool) {
        let mut used_cli = false;
        let transcript = build_compact_transcript(window_msgs, 36, 120, 160, locale);
        let fallback_resp = role_disp.to_string();
        let runtime_dir = local_ctx.runtime_dir.as_deref();

        // Tier 1: Self native session (preferring disposable native fork so main session stays clean!)
        let sess_id = member.session.provider_session_id.trim();
        let supports_fork = adapter_capabilities(&member.agent.provider)
            .map(|c| c.supports_native_fork)
            .unwrap_or(false);

        let can_run_tier1 = !member.agent.provider.trim().is_empty()
            && !is_cancelled(cancel_token)
            && (force_manual || !self.activity.is_provider_busy(&member.agent.provider));

        if can_run_tier1 {
            let mut readonly_self = member.agent.clone();
            readonly_self.sandbox_mode = "readonly".to_string();

            let (prompt, call_sid, fork_sid, mode_label, is_disposable) =
                if !sess_id.is_empty() && supports_fork {
                    (
                        render_self_stage_prompt(
                            &room.name,
                            member.effective_name(),
                            start_msg_id,
                            end_msg_id,
                            locale,
                        ),
                        "",
                        sess_id,
                        "self_fork",
                        true,
                    )
                } else if !sess_id.is_empty() {
                    (
                        render_self_stage_prompt(
                            &room.name,
                            member.effective_name(),
                            start_msg_id,
                            end_msg_id,
                            locale,
                        ),
                        sess_id,
                        "",
                        "self_session",
                        false,
                    )
                } else {
                    (
                        render_transcript_stage_prompt(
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
                        true,
                    )
                };

            used_cli = true;
            let Some(res) = run_cancellable_turn(
                &readonly_self.provider,
                &readonly_self,
                room,
                &prompt,
                call_sid,
                fork_sid,
                local_ctx,
                cancel_token,
            )
            .await
            else {
                return (
                    StageReportDraft::default(),
                    mode_label.to_string(),
                    member.effective_name().to_string(),
                    used_cli,
                );
            };

            if is_disposable {
                cleanup_disposable_cli_session(
                    &readonly_self.provider,
                    &res.session_id,
                    sess_id,
                    settings,
                    runtime_dir,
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

        // Tier 2: Same-role peer fallback (preferring a teammate on a different idle provider!)
        if let Some(peer) = select_same_role_peer(
            room,
            &member.agent.id,
            role_key,
            &member.agent.provider,
            &self.activity,
        ) {
            if !is_cancelled(cancel_token) {
                let mut readonly_peer = peer.agent.clone();
                readonly_peer.sandbox_mode = "readonly".to_string();
                let prompt = render_transcript_stage_prompt(
                    &room.name,
                    member.effective_name(),
                    role_disp,
                    start_msg_id,
                    end_msg_id,
                    &transcript,
                    locale,
                );
                used_cli = true;
                let Some(res) = run_cancellable_turn(
                    &readonly_peer.provider,
                    &readonly_peer,
                    room,
                    &prompt,
                    "",
                    "",
                    local_ctx,
                    cancel_token,
                )
                .await
                else {
                    return (
                        StageReportDraft::default(),
                        "peer_fallback".to_string(),
                        peer.effective_name().to_string(),
                        used_cli,
                    );
                };
                cleanup_disposable_cli_session(
                    &readonly_peer.provider,
                    &res.session_id,
                    peer.session.provider_session_id.trim(),
                    settings,
                    runtime_dir,
                );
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
        if room.admin_enabled && !is_cancelled(cancel_token) {
            if let Some(admin) = room.admin_agent.clone() {
                if !admin.provider.trim().is_empty() {
                    let mut readonly_admin = admin.clone();
                    readonly_admin.sandbox_mode = "readonly".to_string();
                    let prompt = render_transcript_stage_prompt(
                        &room.name,
                        member.effective_name(),
                        role_disp,
                        start_msg_id,
                        end_msg_id,
                        &transcript,
                        locale,
                    );
                    used_cli = true;
                    let Some(res) = run_cancellable_turn(
                        &readonly_admin.provider,
                        &readonly_admin,
                        room,
                        &prompt,
                        "",
                        "",
                        local_ctx,
                        cancel_token,
                    )
                    .await
                    else {
                        return (
                            StageReportDraft::default(),
                            "admin_fallback".to_string(),
                            admin.name.clone(),
                            used_cli,
                        );
                    };
                    cleanup_disposable_cli_session(
                        &readonly_admin.provider,
                        &res.session_id,
                        "",
                        settings,
                        runtime_dir,
                    );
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

    fn build_readonly_local_ctx(&self, settings: &AppSettings) -> LocalProviderContext {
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

/// Zero-latency (0 CLI calls) continuity snapshot invoked right before a 25-turn auto-rollover
/// when a member chatted nonstop without hitting the 30m quiet threshold yet.
/// Ensures the freshly rolled-over CLI session always receives a structured handover Stage Report.
pub fn ensure_rollover_handover_snapshot(
    db: &Database,
    events: &Arc<dyn EventBus>,
    room_id: &str,
    member: &RoomMember,
    milestones: &[RoomMilestone],
    locale: PromptLocale,
) -> Option<AgentJournal> {
    let room_repo = RoomRepo::new(db.clone());
    let msg_repo = MessageRepo::new(db.clone());
    let journal_repo = JournalRepo::new(db.clone());

    let last_reported = room_repo
        .get_last_reported_msg_id(room_id, &member.agent.id)
        .unwrap_or(0);
    let latest_room_id = msg_repo.latest_msg_id(room_id).unwrap_or(0);
    if latest_room_id <= last_reported {
        return None;
    }

    let window_msgs = msg_repo
        .list_range_for_milestone(room_id, (last_reported + 1).max(1), latest_room_id, 100)
        .unwrap_or_default();
    if !passes_min_activity_guard(&member.agent.id, &window_msgs) {
        return None;
    }
    let authored_ids: Vec<i64> = window_msgs
        .iter()
        .filter(|m| m.sender_type == "agent" && m.sender_id == member.agent.id)
        .map(|m| m.id)
        .collect();
    let end_msg_id = *authored_ids.last()?;
    let start_msg_id = window_msgs.first().map(|m| m.id).unwrap_or(authored_ids[0]);

    let now = now_epoch();
    let day_key = local_day_key(now);
    let current_seq = current_phase_seq(milestones) as i32;
    let latest_ms_id = milestones
        .iter()
        .rfind(|m| m.status == "closed")
        .map(|m| m.id.clone())
        .unwrap_or_default();

    // If a same-day, same-milestone Stage Report already covers the exact same topic, extend in place.
    if let Ok(Some(prev)) = journal_repo.get_latest_stage_for_member(room_id, &member.agent.id) {
        if should_extend_previous_stage_report(
            &member.agent.id,
            &window_msgs,
            &prev,
            current_seq,
            &day_key,
        ) {
            if let Ok(Some(ext)) = journal_repo.extend_range(&prev.id, end_msg_id) {
                let _ = room_repo.set_last_reported_msg_id(room_id, &member.agent.id, end_msg_id);
                events.emit(DomainEvent::RoomMemoryChanged {
                    room_id: room_id.to_string(),
                });
                return Some(ext);
            }
        }
    }

    let role_key = normalize_role_key(&member.agent.title).to_string();
    let role_disp = role_label(&role_key, locale);
    let draft = build_rule_based_stage_report(&member.agent.id, role_disp, &window_msgs, locale);
    let created = journal_repo
        .create(&NewJournalRecord {
            room_id: room_id.to_string(),
            agent_id: member.agent.id.clone(),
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
            author_mode: "rule_fallback".to_string(),
            author_agent_name: "One".to_string(),
        })
        .ok()?;
    let _ = room_repo.set_last_reported_msg_id(room_id, &member.agent.id, end_msg_id);
    events.emit(DomainEvent::RoomMemoryChanged {
        room_id: room_id.to_string(),
    });
    tracing::info!(
        "[journal:rollover_snapshot] created continuity report {} (#{}~#{}) for {}/{}",
        created.id,
        created.start_msg_id,
        created.end_msg_id,
        room_id,
        member.agent.id
    );
    Some(created)
}

#[allow(clippy::too_many_arguments)]
async fn run_cancellable_turn(
    provider: &str,
    agent: &crate::domain::agent::Agent,
    room: &Room,
    prompt: &str,
    session_id: &str,
    fork_from_session_id: &str,
    local_ctx: &LocalProviderContext,
    cancel_token: &Option<BackgroundCancelToken>,
) -> Option<ProviderTurnResult> {
    let fut = run_provider_turn(
        provider,
        agent,
        room,
        prompt,
        session_id,
        fork_from_session_id,
        &[],
        STAGE_REPORT_TIMEOUT_SECS,
        Some(local_ctx),
        None,
    );
    match cancel_token {
        Some(tok) => tokio::select! {
            biased;
            _ = tok.cancelled() => {
                // Dropping `fut` triggers `kill_on_drop(true)` in `cli_executor`, aborting the child CLI immediately.
                None
            }
            res = fut => Some(res),
        },
        None => Some(fut.await),
    }
}

fn is_cancelled(token: &Option<BackgroundCancelToken>) -> bool {
    token.as_ref().map(|t| t.is_cancelled()).unwrap_or(false)
}

fn render_self_stage_prompt(
    room_name: &str,
    member_name: &str,
    start_msg_id: i64,
    end_msg_id: i64,
    locale: PromptLocale,
) -> String {
    let start_s = start_msg_id.to_string();
    let end_s = end_msg_id.to_string();
    render_template(
        PromptId::MemoryStageReportSelf,
        locale,
        &[
            ("room_name", room_name),
            ("member_name", member_name),
            ("start_msg_id", &start_s),
            ("end_msg_id", &end_s),
        ],
    )
}

fn render_transcript_stage_prompt(
    room_name: &str,
    member_name: &str,
    role_disp: &str,
    start_msg_id: i64,
    end_msg_id: i64,
    transcript: &str,
    locale: PromptLocale,
) -> String {
    let start_s = start_msg_id.to_string();
    let end_s = end_msg_id.to_string();
    render_template(
        PromptId::MemoryStageReportTranscript,
        locale,
        &[
            ("room_name", room_name),
            ("member_name", member_name),
            ("role_label", role_disp),
            ("start_msg_id", &start_s),
            ("end_msg_id", &end_s),
            ("transcript", transcript),
        ],
    )
}

fn render_weekly_rollup_prompt(
    room_name: &str,
    member_name: &str,
    role_disp: &str,
    week_key: &str,
    stage_count: usize,
    stages_digest: &str,
    locale: PromptLocale,
) -> String {
    let count_s = stage_count.to_string();
    render_template(
        PromptId::MemoryWeeklyRollup,
        locale,
        &[
            ("room_name", room_name),
            ("member_name", member_name),
            ("role_label", role_disp),
            ("week_key", week_key),
            ("stage_count", &count_s),
            ("stages_digest", stages_digest),
        ],
    )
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
        let picked = select_same_role_peer(&room, &dev1.id, "execution", "codex", &activity)
            .expect("peer found");
        assert_eq!(picked.agent.id, dev3.id);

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

        let dev = mk_agent(&agent_repo, "Dev", "execution", "codex");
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

    #[test]
    fn rollover_handover_snapshot_captures_nonstop_work_with_zero_cli_calls() {
        let dir = std::env::temp_dir().join(format!("one-jrn-rollover-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let bus: Arc<dyn EventBus> = Arc::new(DummyBus::default());
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let msg_repo = MessageRepo::new(db.clone());

        let dev = mk_agent(&agent_repo, "Dev", "execution", "codex");
        let room = room_repo
            .create(&NewRoomRecord {
                name: "Sprint Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![dev.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let m1 = msg_repo
            .add(
                &room.id,
                "agent",
                &dev.id,
                "Dev",
                "已完成订单支付回调幂等表与分布式锁落地，并补充全量重试边界测试，准备继续对接对账任务。",
                &[],
                &[],
                &Map::new(),
                None,
            )
            .unwrap();
        let m2 = msg_repo
            .add(
                &room.id,
                "agent",
                &dev.id,
                "Dev",
                "已同步补齐对账脚本的超时告警阈值与幂等去重索引，全量集成测试通过。",
                &[],
                &[],
                &Map::new(),
                None,
            )
            .unwrap();
        let member = room.members.iter().find(|m| m.agent.id == dev.id).unwrap();

        let snap = ensure_rollover_handover_snapshot(&db, &bus, &room.id, member, &[], PromptLocale::ZhCn)
            .expect("continuity snapshot created");
        assert_eq!(snap.start_msg_id, m1.id);
        assert_eq!(snap.end_msg_id, m2.id);
        assert_eq!(snap.author_mode, "rule_fallback");
        assert_eq!(room_repo.get_last_reported_msg_id(&room.id, &dev.id).unwrap(), m2.id);

        // Calling again with no new messages is a no-op
        assert!(ensure_rollover_handover_snapshot(&db, &bus, &room.id, member, &[], PromptLocale::ZhCn).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
