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
        node_id: String::new(),
        max_parallel_tasks: None,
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
            milestone_ids: vec![],
            room_doc_ids: vec![],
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

#[tokio::test]
async fn stage_report_spanning_quick_pivot_tasks_a_and_b_binds_both_task_ids_and_propagates_to_weekly() {
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::sqlite::{agent_repo::AgentRepo, room_repo::NewRoomRecord};
    use crate::shared::events::EventBus;
    use serde_json::Map;

    struct NoopBus;
    impl EventBus for NoopBus {
        fn emit(&self, _event: DomainEvent) {}
    }

    let dir = std::env::temp_dir().join(format!("one-jrn-multitask-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::shared::paths::AppPaths::from_data_dir(dir.clone());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths);
    let activity = ProviderActivityHub::new();
    let svc = JournalService::new(db.clone(), sidecar, activity, bus);

    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let msg_repo = MessageRepo::new(db.clone());
    let ms_repo = MilestoneRepo::new(db.clone());

    let dev = agent_repo
        .create(&CreateAgentInput {
            name: "开发专家".to_string(),
            provider: String::new(), // triggers deterministic rule fallback with 0 CLI calls
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠".to_string(),
            avatar_color: "#2563eb".to_string(),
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
            name: "多任务联动测试群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![dev.id.clone()],
            ..Default::default()
        })
        .unwrap();

    // Task A born with permanent ID, user chats briefly, then pivots to Task B BEFORE 30m idle report!
    let m_a1 = msg_repo
        .add(&room.id, "user", "user", "我", "开始设计接口安全加解密方案", &[], &[], &Map::new(), None)
        .unwrap();
    let task_a = ms_repo
        .ensure_active_task(&room.id, "设计接口安全加解密方案", m_a1.id)
        .unwrap();
    let m_a2 = msg_repo
        .add(
            &room.id,
            "agent",
            &dev.id,
            "开发专家",
            "已梳理接口加解密拦截层与双向签名验签边界，待确认算法标准与密钥分发机制。",
            &[],
            &[],
            &Map::new(),
            None,
        )
        .unwrap();

    // User quickly pivots to Task B: Task A archived IN-PLACE (same ID!), Task B created active.
    let closed_a = ms_repo
        .close_active_in_place(&task_a.id, &task_a.title, m_a1.id, m_a2.id, "加密方案前提梳理", &[])
        .unwrap()
        .unwrap();
    assert_eq!(closed_a.id, task_a.id);

    let m_b1 = msg_repo
        .add(&room.id, "user", "user", "我", "先做接收数据的建模", &[], &[], &Map::new(), None)
        .unwrap();
    let task_b = ms_repo
        .ensure_active_task(&room.id, "建立接口接收数据模型", m_b1.id)
        .unwrap();
    room_repo
        .set_active_goal(&room.id, "建立接口接收数据模型", m_b1.id)
        .unwrap();
    let _m_b2 = msg_repo
        .add(
            &room.id,
            "agent",
            &dev.id,
            "开发专家",
            "已完成接收数据 XML 实体建模，包含书目主字段、幂等主键、页码元信息与校验错误模型，准备进入联调。",
            &[],
            &[],
            &Map::new(),
            None,
        )
        .unwrap();

    // Now Stage Report runs once covering the whole quiet window (both Task A and Task B!)
    let outcome = svc
        .generate_stage_report(&room.id, &dev.id, true, None)
        .await
        .unwrap();
    let StageGenerationOutcome::Created { journal, .. } = outcome else {
        panic!("expected Created stage report");
    };
    assert_eq!(journal.milestone_ids, vec![task_a.id.clone(), task_b.id.clone()]);
    assert_eq!(journal.milestone_id, task_b.id);
    assert_eq!(journal.milestone_seq, task_b.seq);

    // Weekly rollup generated from this Stage Report inherits BOTH Task A and Task B!
    let weeklies = svc
        .generate_weekly_rollup(&room.id, Some(&dev.id))
        .await
        .unwrap();
    assert_eq!(weeklies.len(), 1);
    assert_eq!(weeklies[0].source_stage_ids, vec![journal.id]);
    assert_eq!(weeklies[0].milestone_ids, vec![task_a.id, task_b.id]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stage_report_and_weekly_rollup_bind_room_docs_and_unlink_on_delete() {
    use crate::application::project_doc_service::ProjectDocService;
    use crate::application::room_doc_service::RoomDocService;
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::room_doc::CreateRoomDocInput;
    use crate::infra::sqlite::agent_repo::AgentRepo;
    use crate::infra::sqlite::room_repo::NewRoomRecord;
    use serde_json::{json, Map};

    let dir =
        std::env::temp_dir().join(format!("one-jrn-rdoc-link-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::shared::paths::AppPaths::from_data_dir(dir.clone());
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let msg_repo = MessageRepo::new(db.clone());
    let jrn_repo = JournalRepo::new(db.clone());
    let events: Arc<dyn EventBus> = Arc::new(DummyBus {
        events: std::sync::Mutex::new(Vec::new()),
    });
    let pdoc_svc = ProjectDocService::new(db.clone(), events.clone());
    let rdoc_svc = RoomDocService::new(db.clone(), pdoc_svc, events.clone());
    let svc = JournalService::new(
        db.clone(),
        BuiltinSidecarManager::new(paths),
        ProviderActivityHub::new(),
        events,
    );

    let arch = agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            provider: "ollama".to_string(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "🧠".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: "nonexistent-local-model".to_string(),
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
            name: "Doc Link Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![arch.id.clone()],
            ..Default::default()
        })
        .unwrap();

    let doc1 = rdoc_svc
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "接口国密安全方案".to_string(),
                category: "design".to_string(),
                summary: "SM4-GCM 方案".to_string(),
                content: "# 方案正文".to_string(),
                author_agent_id: arch.id.clone(),
                author_name: "方案专家".to_string(),
                source_msg_id: None,
                ..Default::default()
            },
        )
        .unwrap();
    let mut meta = Map::new();
    meta.insert(
        "room_docs".to_string(),
        json!([{ "id": doc1.id, "title": doc1.title, "version": 1, "action": "created" }]),
    );
    // Short chat prose alone (<80 chars) would fail Min-Activity Guard without room_docs signal!
    let m1 = msg_repo
        .add(&room.id, "agent", &arch.id, "方案专家", "已整理方案文档。", &[], &[], &meta, None)
        .unwrap();
    let _ = RoomDocRepo::new(db.clone()).bind_source_msg_id(&room.id, &[doc1.id], m1.id);

    let outcome = svc
        .generate_stage_report(&room.id, &arch.id, false, None)
        .await
        .unwrap();
    let StageGenerationOutcome::Created { journal, .. } = outcome else {
        panic!("expected Created stage report triggered by room_doc artifact");
    };
    assert_eq!(journal.room_doc_ids, vec![doc1.id]);

    let weeklies = svc
        .generate_weekly_rollup(&room.id, Some(&arch.id))
        .await
        .unwrap();
    assert_eq!(weeklies.len(), 1);
    assert_eq!(weeklies[0].room_doc_ids, vec![doc1.id]);

    // Deleting the room doc cleanly prunes its ID from both stage report and weekly rollup.
    rdoc_svc.delete(&room.id, doc1.id).unwrap();
    assert!(jrn_repo.get(&journal.id).unwrap().unwrap().room_doc_ids.is_empty());
    assert!(jrn_repo.get(&weeklies[0].id).unwrap().unwrap().room_doc_ids.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}
