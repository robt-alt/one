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
            max_parallel_tasks: None,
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
            space_id: String::new(),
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
            parent_order_id: String::new(),
            depends_on_order_ids: Vec::new(),
            execution_mode: String::new(),
            raw_input: String::new(),
            task_meta: serde_json::Map::new(),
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
