use std::sync::Arc;

use serde_json::{json, Map};

use crate::application::memory::{cleanup_disposable_cli_session, spawn_memory_task};
use crate::domain::agent::Agent;
use crate::domain::message::attach_sys_msg;
use crate::domain::milestone::{
    active_phase_start_msg_id, build_rule_based_milestone_summary, CreateMilestoneInput,
    RoomMilestone, UpdateMilestoneInput,
};
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::orchestration::unread_minutes::build_compact_transcript;
use crate::domain::room::Room;
use crate::domain::settings::AppSettings;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::process_runner::run_provider_turn;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    journal_repo::JournalRepo, message_repo::MessageRepo, milestone_repo::MilestoneRepo,
    room_repo::RoomRepo, settings_repo::SettingsRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::take_chars;

const ASYNC_SUMMARY_TIMEOUT_SECS: u64 = 35;

#[derive(Clone)]
pub struct MilestoneService {
    db: Database,
    milestone_repo: MilestoneRepo,
    room_repo: RoomRepo,
    msg_repo: MessageRepo,
    settings_repo: SettingsRepo,
    sidecar: BuiltinSidecarManager,
    events: Arc<dyn EventBus>,
}

impl MilestoneService {
    pub fn new(
        db: Database,
        sidecar: BuiltinSidecarManager,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            milestone_repo: MilestoneRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            msg_repo: MessageRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            sidecar,
            events,
        }
    }

    pub fn list_milestones(&self, room_id: &str) -> AppResult<Vec<RoomMilestone>> {
        let mut list = self.milestone_repo.list_by_room(room_id)?;
        // Lazily ensure any live room that already has an `active_goal` owns a real `status='active'`
        // task row with a permanent ID (smooth migration without requiring an app restart).
        if !list.iter().any(|m| m.status == "active") {
            if let Ok(Some(room)) = self.room_repo.get(room_id) {
                if room.kind == "group" && !room.is_dissolved() && !room.active_goal.trim().is_empty() {
                    if let Ok(active) = self.milestone_repo.ensure_active_task(
                        room_id,
                        room.active_goal.trim(),
                        room.active_goal_since_msg_id,
                    ) {
                        list.push(active);
                    }
                }
            }
        }
        Ok(list)
    }

    pub fn create_milestone(
        &self,
        room_id: &str,
        input: &CreateMilestoneInput,
    ) -> AppResult<RoomMilestone> {
        let room = self
            .room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.dissolved_at.is_some() {
            return Err(AppError::invalid("room.dissolved"));
        }

        let existing = self.milestone_repo.list_by_room(room_id)?;
        let prev_end = active_phase_start_msg_id(&existing);
        let latest_id = self.msg_repo.latest_msg_id(room_id)?;

        if let Some(req_end) = input.end_msg_id.filter(|&n| n > 0) {
            if req_end <= prev_end {
                return Err(AppError::invalid("milestone.already_sealed"));
            }
        }

        let raw_target_end = match input.end_msg_id.filter(|&n| n > 0) {
            Some(req_end) if latest_id > 0 => req_end.min(latest_id),
            Some(req_end) => req_end,
            None => latest_id,
        };
        if raw_target_end <= prev_end {
            return Err(AppError::invalid("milestone.empty_range"));
        }

        let raw_range_msgs = self
            .msg_repo
            .list_range_for_milestone(room_id, (prev_end + 1).max(1), raw_target_end, 100)
            .unwrap_or_default();
        // Exclude previous milestone divider system notices when verifying new phase activity.
        let phase_msgs: Vec<crate::domain::message::Message> = raw_range_msgs
            .into_iter()
            .filter(|m| {
                m.sender_type != "system"
                    || (m.sender_id != "milestone" && m.meta.get("work_milestone").is_some())
            })
            .collect();

        if phase_msgs.is_empty() {
            return Err(AppError::invalid("milestone.empty_range"));
        }

        let start_id = phase_msgs
            .first()
            .map(|m| m.id)
            .unwrap_or(prev_end + 1);
        let target_end = if input.end_msg_id.is_some() {
            raw_target_end
        } else {
            phase_msgs.last().map(|m| m.id).unwrap_or(raw_target_end)
        };

        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);

        let user_summary = input
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (rule_summary, deliverables) =
            build_rule_based_milestone_summary(&phase_msgs, &input.title, locale);
        let initial_summary = user_summary.unwrap_or(&rule_summary);

        let active_existing = existing.iter().rfind(|m| m.status == "active").cloned();
        let created = if let Some(ref act) = active_existing {
            let final_start = if act.start_msg_id > 0 && act.start_msg_id <= target_end {
                act.start_msg_id.min(start_id)
            } else {
                start_id
            };
            self.milestone_repo
                .close_active_in_place(
                    &act.id,
                    &input.title,
                    final_start,
                    target_end,
                    initial_summary,
                    &deliverables,
                )?
                .unwrap_or_else(|| {
                    self.milestone_repo
                        .create_closed(
                            room_id,
                            &input.title,
                            start_id,
                            target_end,
                            initial_summary,
                            &deliverables,
                        )
                        .expect("fallback create_closed")
                })
        } else {
            self.milestone_repo.create_closed(
                room_id,
                &input.title,
                start_id,
                target_end,
                initial_summary,
                &deliverables,
            )?
        };

        // Ensure any existing Stage Reports (and their Weekly Rollups) overlapping this sealed
        // task range carry `created.id` in `milestone_ids` (handles pre-upgrade reports cleanly).
        let _ = JournalRepo::new(self.db.clone())
            .link_overlapping_journals_to_milestone(room_id, &created);

        // Post a clean timeline phase-boundary marker into the room chat log.
        let mut meta = Map::new();
        meta.insert("is_room_milestone_marker".to_string(), json!(true));
        meta.insert("milestone_id".to_string(), json!(created.id));
        meta.insert("milestone_seq".to_string(), json!(created.seq));
        meta.insert("start_msg_id".to_string(), json!(created.start_msg_id));
        meta.insert("end_msg_id".to_string(), json!(created.end_msg_id));
        let next_seq = created.seq + 1;
        attach_sys_msg(
            &mut meta,
            "room_milestone_split",
            json!({
                "seq": created.seq,
                "next_seq": next_seq,
                "title": created.title,
            }),
        );
        let fallback_text = match locale {
            PromptLocale::ZhCn => format!("任务「{}」已归档 · 开启新任务", created.title),
            PromptLocale::EnUs => format!("Task \"{}\" archived · Starting next task", created.title),
        };
        if let Ok(msg) = self.msg_repo.add(
            room_id,
            "system",
            "milestone",
            "Milestone",
            &fallback_text,
            &[],
            &[],
            &meta,
            None,
        ) {
            self.events.emit(DomainEvent::MessageCreated { message: msg });
        }

        // Optional clean-slate session rollover for all non-admin members.
        if input.reset_member_sessions {
            let admin_exclude = if room.admin_agent_id.trim().is_empty() {
                None
            } else {
                Some(room.admin_agent_id.trim())
            };
            let _ = self.room_repo.reset_all_member_sessions_for_phase(
                room_id,
                created.end_msg_id,
                admin_exclude,
            );
        }

        if let Ok(Some(updated_room)) = self.room_repo.get(room_id) {
            self.events.emit(DomainEvent::RoomUpdated { room: updated_room });
        }
        self.events.emit(DomainEvent::RoomMemoryChanged {
            room_id: room_id.to_string(),
        });

        // Fire-and-forget async Group Admin summary refinement when the user left summary blank
        // and there is real dialogue in the sealed range. Never blocks or fails the milestone call.
        if user_summary.is_none() && !phase_msgs.is_empty() {
            if let Some(admin) = room.admin_agent.clone() {
                if !admin.provider.trim().is_empty() && room.admin_enabled {
                    self.spawn_async_summary_refinement(
                        room,
                        admin,
                        created.clone(),
                        phase_msgs,
                        locale,
                    );
                }
            }
        }

        Ok(created)
    }

    pub fn update_milestone(
        &self,
        milestone_id: &str,
        input: &UpdateMilestoneInput,
    ) -> AppResult<RoomMilestone> {
        let updated = self
            .milestone_repo
            .update(milestone_id, input)?
            .ok_or_else(|| AppError::not_found("milestone.not_found"))?;
        self.events.emit(DomainEvent::RoomMemoryChanged {
            room_id: updated.room_id.clone(),
        });
        Ok(updated)
    }

    pub fn delete_milestone(&self, milestone_id: &str) -> AppResult<bool> {
        let Some(room_id) = self.milestone_repo.delete(milestone_id)? else {
            return Ok(false);
        };
        self.events.emit(DomainEvent::RoomMemoryChanged { room_id });
        Ok(true)
    }

    fn spawn_async_summary_refinement(
        &self,
        room: Room,
        admin: Agent,
        milestone: RoomMilestone,
        range_msgs: Vec<crate::domain::message::Message>,
        locale: PromptLocale,
    ) {
        let db = self.db.clone();
        let sidecar = self.sidecar.clone();
        let events = self.events.clone();
        let initial_summary = milestone.summary.clone();

        spawn_memory_task(async move {
            let settings = SettingsRepo::new(db.clone())
                .get(&default_workspace_dir())
                .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
            let runtime_dir = sidecar.runtime_dir().to_path_buf();
            let local_ctx = LocalProviderContext {
                sidecar: sidecar.clone(),
                runtime_dir: Some(runtime_dir.clone()),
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

            let transcript = build_compact_transcript(&range_msgs, 40, 100, 120, locale);
            if transcript.trim().is_empty() {
                return;
            }

            let seq_s = milestone.seq.to_string();
            let prompt = render_template(
                PromptId::MemoryMilestoneClosingSummary,
                locale,
                &[
                    ("room_name", &room.name),
                    ("milestone_seq", &seq_s),
                    ("milestone_title", &milestone.title),
                    ("transcript", &transcript),
                ],
            );

            // Enforce strict read-only sandbox boundary on background summary refinement turns.
            let mut readonly_admin = admin.clone();
            readonly_admin.sandbox_mode = "readonly".to_string();

            let result = run_provider_turn(
                &readonly_admin.provider,
                &readonly_admin,
                &room,
                &prompt,
                "",
                "",
                &[],
                ASYNC_SUMMARY_TIMEOUT_SECS,
                Some(&local_ctx),
                None,
            )
            .await;

            cleanup_disposable_cli_session(
                &readonly_admin.provider,
                &result.session_id,
                "",
                &settings,
                Some(runtime_dir.as_path()),
            );

            if !result.error.trim().is_empty() {
                return;
            }
            let refined = take_chars(result.text.trim(), 420);
            if refined.chars().count() < 12 {
                return;
            }

            // Only apply if the user has not manually edited the summary in the meantime.
            let repo = MilestoneRepo::new(db);
            if let Ok(Some(current)) = repo.get(&milestone.id) {
                if current.summary.trim() == initial_summary.trim() {
                    if let Ok(Some(updated)) = repo.update(
                        &milestone.id,
                        &UpdateMilestoneInput {
                            title: None,
                            summary: Some(refined),
                            deliverables: None,
                        },
                    ) {
                        events.emit(DomainEvent::RoomMemoryChanged {
                            room_id: updated.room_id,
                        });
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::sqlite::agent_repo::AgentRepo;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, SessionPatch};
    use crate::shared::paths::AppPaths;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingBus {
        events: Mutex<Vec<DomainEvent>>,
    }
    impl EventBus for RecordingBus {
        fn emit(&self, event: DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    #[test]
    fn create_milestone_seals_range_posts_marker_and_rejects_empty_or_already_sealed_ranges() {
        let dir = std::env::temp_dir().join(format!("one-ms-svc-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(dir.clone());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(RecordingBus::default());
        let sidecar = BuiltinSidecarManager::new(paths);

        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let msg_repo = MessageRepo::new(db.clone());

        let dev = agent_repo
            .create(&CreateAgentInput {
                name: "Dev".to_string(),
                title: "execution".to_string(),
                personality: String::new(),
                avatar_emoji: "🛠".to_string(),
                avatar_color: "#1456f0".to_string(),
                provider: "codex".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: vec![],
                node_id: String::new(),
            })
            .unwrap();

        let room = room_repo
            .create(&NewRoomRecord {
                name: "Dev Group".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![dev.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let svc = MilestoneService::new(db.clone(), sidecar, bus.clone());

        // Empty room cannot seal a milestone
        let empty_err = svc
            .create_milestone(
                &room.id,
                &CreateMilestoneInput {
                    title: "空阶段".to_string(),
                    summary: None,
                    end_msg_id: None,
                    reset_member_sessions: false,
                },
            )
            .expect_err("empty room must fail");
        assert_eq!(empty_err.code, "milestone.empty_range");

        let m1 = msg_repo
            .add(&room.id, "user", "user", "User", "搭建鉴权服务", &[], &[], &Map::new(), None)
            .unwrap();
        let mut dev_meta = Map::new();
        dev_meta.insert("summary".to_string(), json!("完成 JWT 鉴权模块并通过单测"));
        let m2 = msg_repo
            .add(&room.id, "agent", &dev.id, "Dev", "已完成实现", &[], &[], &dev_meta, None)
            .unwrap();

        room_repo
            .update_session(
                &room.id,
                &dev.id,
                &SessionPatch {
                    provider_session_id: Some("sess_old_123".to_string()),
                    last_seen_msg_id: Some(m1.id),
                    ..Default::default()
                },
            )
            .unwrap();

        let ms = svc
            .create_milestone(
                &room.id,
                &CreateMilestoneInput {
                    title: "鉴权模块交付".to_string(),
                    summary: None,
                    end_msg_id: None,
                    reset_member_sessions: true,
                },
            )
            .unwrap();

        assert_eq!(ms.seq, 1);
        assert_eq!(ms.start_msg_id, m1.id);
        assert_eq!(ms.end_msg_id, m2.id);
        assert!(ms.summary.contains("完成 JWT 鉴权模块并通过单测"));

        // Immediately trying to seal again (only M1's own marker exists) -> rejected cleanly
        let dup_empty = svc
            .create_milestone(
                &room.id,
                &CreateMilestoneInput {
                    title: "重复空切分".to_string(),
                    summary: None,
                    end_msg_id: None,
                    reset_member_sessions: false,
                },
            )
            .expect_err("must reject empty phase after M1 marker");
        assert_eq!(dup_empty.code, "milestone.empty_range");

        // Trying to split at an already-sealed message ID -> rejected cleanly
        let sealed_err = svc
            .create_milestone(
                &room.id,
                &CreateMilestoneInput {
                    title: "回溯旧交付卡".to_string(),
                    summary: None,
                    end_msg_id: Some(m1.id),
                    reset_member_sessions: false,
                },
            )
            .expect_err("must reject already-sealed end_msg_id");
        assert_eq!(sealed_err.code, "milestone.already_sealed");

        let updated_room = room_repo.get(&room.id).unwrap().unwrap();
        let member = updated_room.members.iter().find(|m| m.agent.id == dev.id).unwrap();
        assert!(member.session.provider_session_id.is_empty());
        assert_eq!(member.last_seen_msg_id, m2.id);

        let events = bus.events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(e, DomainEvent::RoomMemoryChanged { room_id } if room_id == &room.id)));
        assert!(events.iter().any(|e| matches!(e, DomainEvent::MessageCreated { message } if message.meta.get("is_room_milestone_marker").and_then(|v| v.as_bool()) == Some(true))));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
