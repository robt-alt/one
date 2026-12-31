use super::*;
use crate::application::memory::MilestoneService;
use crate::domain::agent::CreateAgentInput;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, milestone_repo::MilestoneRepo, room_repo::NewRoomRecord,
};
use crate::shared::paths::AppPaths;
use tempfile::tempdir;

struct TestNoopBus;
impl EventBus for TestNoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

fn setup_goal_test_fixture() -> (
    tempfile::TempDir,
    Database,
    OrchestratorService,
    String,
    String,
    i64,
    i64,
) {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(TestNoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let work = WorkService::new(paths, db.clone(), events.clone(), sidecar.clone());
    let milestones = MilestoneService::new(db.clone(), sidecar.clone(), events.clone());
    let orch = OrchestratorService::new(db.clone(), events, sidecar, work, None);
    orch.set_milestones(milestones);

    let agent_repo = AgentRepo::new(db.clone());
    let a1 = agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "🧠".to_string(),
            avatar_color: "#1456f0".to_string(),
            provider: "test_noop".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let a2 = agent_repo
        .create(&CreateAgentInput {
            name: "开发专家".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠".to_string(),
            avatar_color: "#1456f0".to_string(),
            provider: "test_noop".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let room_repo = RoomRepo::new(db.clone());
    let room = room_repo
        .create(&NewRoomRecord {
            name: "测试协作群".to_string(),
            kind: "group".to_string(),
            member_ids: vec![a1.id.clone(), a2.id.clone()],
            auto_relay: true,
            admin_enabled: false,
            ..Default::default()
        })
        .unwrap();
    room_repo
        .set_active_goal(&room.id, "政府书库 XML 同步脚本", 1)
        .unwrap();
    let active_t1 = MilestoneRepo::new(db.clone())
        .ensure_active_task(&room.id, "政府书库 XML 同步脚本", 1)
        .unwrap();
    assert_eq!(active_t1.status, "active");

    let msg_repo = MessageRepo::new(db.clone());
    let m1 = msg_repo
        .add(&room.id, "user", "user", "我", "做个书库 XML 同步脚本", &[], &[], &Map::new(), None)
        .unwrap();
    let _m2 = msg_repo
        .add(&room.id, "agent", &a1.id, "方案专家", "方案已定稿。", &[], &[], &Map::new(), None)
        .unwrap();

    // Simulate existing active native CLI sessions before the pivot.
    for aid in [&a1.id, &a2.id] {
        room_repo
            .update_session(
                &room.id,
                aid,
                &SessionPatch {
                    provider_session_id: Some(format!("sess_{aid}")),
                    increment_turn: true,
                    last_seen_msg_id: Some(m1.id + 1),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    let trigger_msg = msg_repo
        .add(
            &room.id,
            "user",
            "user",
            "我",
            "接下来我们做一个全新的登录页权限控制模块",
            &[],
            &[],
            &Map::new(),
            None,
        )
        .unwrap();

    let mut gs_meta = Map::new();
    gs_meta.insert("is_goal_shift_prompt".to_string(), json!(true));
    gs_meta.insert("trace_id".to_string(), json!(trigger_msg.id));
    gs_meta.insert(
        "goal_shift".to_string(),
        json!({
            "status": "pending",
            "old_goal": "政府书库 XML 同步脚本",
            "new_goal": "登录页权限控制模块",
            "reason": "与当前书库同步脚本无关的新需求",
            "trigger_msg_id": trigger_msg.id,
            "target_agent_id": a1.id,
            "detected_by_name": "方案专家",
            "milestone_created": false,
            "milestone_seq": 0,
        }),
    );
    let prompt_msg = msg_repo
        .add(
            &room.id,
            "system",
            "goal_shift",
            "系统",
            "检测到新目标",
            &[],
            &[],
            &gs_meta,
            None,
        )
        .unwrap();

    (dir, db, orch, room.id, a1.id, trigger_msg.id, prompt_msg.id)
}

#[tokio::test]
async fn resolve_goal_shift_switch_archives_milestone_preserves_sessions_and_updates_goal() {
    let (_dir, db, orch, room_id, a1_id, trigger_msg_id, prompt_msg_id) =
        setup_goal_test_fixture();

    let ms_repo = MilestoneRepo::new(db.clone());
    let active_before_id = ms_repo.get_active(&room_id).unwrap().unwrap().id;

    let updated_room = orch
        .resolve_goal_shift(&room_id, prompt_msg_id, "switch")
        .unwrap();
    orch.abort_room_tasks_silently(&room_id);

    assert_eq!(updated_room.active_goal, "登录页权限控制模块");
    assert_eq!(updated_room.active_goal_since_msg_id, trigger_msg_id);

    let milestones = ms_repo.list_by_room(&room_id).unwrap();
    assert_eq!(milestones.len(), 2);
    // Old active task #1 archived IN-PLACE with exact same ID!
    assert_eq!(milestones[0].id, active_before_id);
    assert_eq!(milestones[0].status, "closed");
    assert_eq!(milestones[0].seq, 1);
    assert_eq!(milestones[0].title, "政府书库 XML 同步脚本");
    assert_eq!(milestones[0].end_msg_id, trigger_msg_id - 1);
    // New task #2 created immediately as active with its own permanent ID!
    assert_eq!(milestones[1].status, "active");
    assert_eq!(milestones[1].seq, 2);
    assert_eq!(milestones[1].title, "登录页权限控制模块");
    assert_eq!(milestones[1].start_msg_id, trigger_msg_id);

    // Warm CLI sessions are preserved across same-project task switches.
    let room_repo = RoomRepo::new(db.clone());
    let sess = room_repo.get_session(&room_id, &a1_id).unwrap();
    assert_eq!(sess.provider_session_id, format!("sess_{a1_id}"));
    assert_eq!(sess.turn_count, 1);

    let msg_repo = MessageRepo::new(db.clone());
    let prompt_after = msg_repo.get(prompt_msg_id).unwrap().unwrap();
    let gs = prompt_after.meta.get("goal_shift").unwrap();
    assert_eq!(gs.get("status").and_then(|v| v.as_str()), Some("switched"));
    assert_eq!(gs.get("milestone_created").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(gs.get("milestone_seq").and_then(|v| v.as_i64()), Some(1));

    let trigger_after = msg_repo.get(trigger_msg_id).unwrap().unwrap();
    assert_eq!(
        trigger_after
            .meta
            .get("suppress_goal_shift")
            .and_then(|v| v.as_bool()),
        Some(true)
    );

    // Idempotent second click must not create a duplicate task or archive again.
    let _ = orch
        .resolve_goal_shift(&room_id, prompt_msg_id, "switch")
        .unwrap();
    assert_eq!(
        MilestoneRepo::new(db).list_by_room(&room_id).unwrap().len(),
        2
    );
}

#[tokio::test]
async fn resolve_goal_shift_keep_preserves_goal_sessions_and_suppresses_retrigger() {
    let (_dir, db, orch, room_id, a1_id, trigger_msg_id, prompt_msg_id) =
        setup_goal_test_fixture();

    let room_after = orch
        .resolve_goal_shift(&room_id, prompt_msg_id, "keep")
        .unwrap();
    orch.abort_room_tasks_silently(&room_id);

    assert_eq!(room_after.active_goal, "政府书库 XML 同步脚本");
    let ms_list = MilestoneRepo::new(db.clone())
        .list_by_room(&room_id)
        .unwrap();
    assert_eq!(ms_list.len(), 1);
    assert_eq!(ms_list[0].status, "active");

    let sess = RoomRepo::new(db.clone())
        .get_session(&room_id, &a1_id)
        .unwrap();
    assert_eq!(sess.provider_session_id, format!("sess_{a1_id}"));
    assert_eq!(sess.turn_count, 1);

    let msg_repo = MessageRepo::new(db.clone());
    let prompt_after = msg_repo.get(prompt_msg_id).unwrap().unwrap();
    assert_eq!(
        prompt_after
            .meta
            .get("goal_shift")
            .and_then(|g| g.get("status"))
            .and_then(|v| v.as_str()),
        Some("kept")
    );

    let trigger_after = msg_repo.get(trigger_msg_id).unwrap().unwrap();
    assert_eq!(
        trigger_after
            .meta
            .get("suppress_goal_shift")
            .and_then(|v| v.as_bool()),
        Some(true)
    );
}
