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
            max_parallel_tasks: None,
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
