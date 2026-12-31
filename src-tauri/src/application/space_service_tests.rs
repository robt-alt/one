use std::sync::Arc;
use tempfile::TempDir;

use crate::application::AppServices;
use crate::domain::agent::CreateAgentInput;
use crate::domain::project_doc::CreateProjectDocInput;
use crate::domain::room::CreateRoomInput;
use crate::domain::space::{CreateSpaceInput, UpdateSpaceInput, DEFAULT_SPACE_ID};
use crate::domain::vault::{CreateMemoryInput, CreateSkillInput};
use crate::domain::work::{
    CreateWorkOrderInput, CreateWorkStageInput, CreateWorkUnitInput, WorkStageKind,
};
use crate::domain::workspace::CreateWorkspaceInput;
use crate::infra::sqlite::{seed::seed_defaults_if_empty, vault_repo::VaultRepo, Database};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::AppPaths;

struct NoopBus;
impl EventBus for NoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

fn setup_services() -> (TempDir, AppServices) {
    let dir = TempDir::new().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    seed_defaults_if_empty(&db, "").unwrap();
    let services = AppServices::new(paths, db, Arc::new(NoopBus));
    (dir, services)
}

#[test]
fn spaces_strictly_isolate_business_data_while_sharing_agents_and_skills() {
    let (_dir, services) = setup_services();

    // Create shared agent & shared skill in default space.
    let architect = services
        .agents
        .create(&CreateAgentInput {
            name: "架构师".to_string(),
            provider: "codex".to_string(),
            title: "architecture".to_string(),
            personality: String::new(),
            avatar_emoji: "🏗️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "Architecture".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let skill = services
        .vault
        .create_skill(&CreateSkillInput {
            name: "API Review".to_string(),
            description: "Check OpenAPI contracts".to_string(),
            instructions: "Verify schemas".to_string(),
            enabled: true,
        })
        .unwrap();

    // Create business data inside Space A (default space).
    let proj_a = services
        .workspaces
        .create(&CreateWorkspaceInput {
            name: "电商主站".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(proj_a.space_id, DEFAULT_SPACE_ID);

    let room_a = services
        .rooms
        .create(&CreateRoomInput {
            name: "电商需求群".to_string(),
            kind: "group".to_string(),
            chat_mode: Some("chief".to_string()),
            workspace_id: proj_a.id.clone(),
            member_ids: vec![architect.id.clone()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(room_a.space_id, DEFAULT_SPACE_ID);

    let dm_a = services.agents.open_or_create_dm(&architect.id, "").unwrap();
    assert_eq!(dm_a.space_id, DEFAULT_SPACE_ID);
    let memo_a = services.rooms.open_or_create_self_memo().unwrap();
    assert_eq!(memo_a.space_id, DEFAULT_SPACE_ID);

    let doc_a = services
        .project_docs
        .create(&CreateProjectDocInput {
            workspace_id: proj_a.id.clone(),
            parent_id: None,
            node_type: "doc".to_string(),
            title: "电商架构规格".to_string(),
            category: "design".to_string(),
            summary: "核心架构".to_string(),
            content: "# 电商".to_string(),
            source_room_id: String::new(),
            source_room_name: String::new(),
            source_msg_id: None,
            author_name: "我".to_string(),
        })
        .unwrap();
    assert_eq!(doc_a.root_workspace_id, proj_a.id);

    let order_a = services
        .work
        .create_order(&CreateWorkOrderInput {
            title: "搭建订单服务".to_string(),
            brief: "实现下单接口".to_string(),
            root_workspace_id: proj_a.id.clone(),
            source_room_id: room_a.id.clone(),
            stages: vec![CreateWorkStageInput {
                title: "执行".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "写代码".to_string(),
                    brief_override: String::new(),
                    workspace_id: proj_a.id.clone(),
                    target_cwd: String::new(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: architect.id.clone(),
                    spawn_spec: None,
                    target_subdir: String::new(),
                }],
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(order_a.space_id, DEFAULT_SPACE_ID);

    // Space A memories: 1 project, 1 global (space-wide), 1 shared agent.
    let mem_a_proj = services
        .vault
        .create_memory(&CreateMemoryInput {
            title: "电商项目规范".to_string(),
            content: "仅电商项目".to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: proj_a.id.clone(),
            status: None,
            source_kind: None,
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .unwrap();
    let mem_a_global = services
        .vault
        .create_memory(&CreateMemoryInput {
            title: "公司空间规范".to_string(),
            content: "仅默认空间".to_string(),
            scope: "global".to_string(),
            agent_id: None,
            root_workspace_id: String::new(),
            status: None,
            source_kind: None,
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .unwrap();
    let mem_shared_agent = services
        .vault
        .create_memory(&CreateMemoryInput {
            title: "架构师个人习惯".to_string(),
            content: "先给结论再给细节".to_string(),
            scope: "agent".to_string(),
            agent_id: Some(architect.id.clone()),
            root_workspace_id: String::new(),
            status: None,
            source_kind: None,
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .unwrap();

    // Create Space B and switch to it.
    let space_b = services
        .spaces
        .create(&CreateSpaceInput {
            name: "个人游戏空间".to_string(),
            icon: "🎮".to_string(),
            color: "#7c3aed".to_string(),
            description: "独立游戏研发".to_string(),
            default_cwd: String::new(),
        })
        .unwrap();

    let snap_b = services.spaces.switch(&space_b.id).unwrap();
    assert_eq!(snap_b.active_space_id, space_b.id);
    assert_eq!(snap_b.workspaces.len(), 1); // Only Space B's default project
    assert!(snap_b.workspaces[0].is_default);
    assert_eq!(snap_b.workspaces[0].space_id, space_b.id);
    assert!(snap_b.rooms.is_empty());
    assert!(snap_b.project_docs.is_empty());
    assert!(snap_b.work_orders.is_empty());

    // Only the shared agent memory should appear in Space B (Space A's project & global rules stay hidden!).
    let b_mem_ids: Vec<&str> = snap_b.memories.iter().map(|m| m.id.as_str()).collect();
    assert!(b_mem_ids.contains(&mem_shared_agent.id.as_str()));
    assert!(!b_mem_ids.contains(&mem_a_proj.id.as_str()));
    assert!(!b_mem_ids.contains(&mem_a_global.id.as_str()));

    // Verify AI runtime memory injection inside Space B never sees Space A's global or project memories.
    let vault_repo = VaultRepo::new(services.db.clone());
    let applicable_b = vault_repo
        .list_applicable_memories(&architect.id, &snap_b.workspaces[0].id)
        .unwrap();
    let app_b_ids: Vec<&str> = applicable_b.iter().map(|m| m.id.as_str()).collect();
    assert!(app_b_ids.contains(&mem_shared_agent.id.as_str()));
    assert!(!app_b_ids.contains(&mem_a_global.id.as_str()));
    assert!(!app_b_ids.contains(&mem_a_proj.id.as_str()));

    // Shared agents & skills remain available in Space B.
    assert!(services.agents.list().unwrap().iter().any(|a| a.id == architect.id));
    assert!(services.vault.list_skills().unwrap().iter().any(|s| s.id == skill.id));

    // DM & self-memo in Space B create distinct rooms isolated from Space A.
    let dm_b = services.agents.open_or_create_dm(&architect.id, "").unwrap();
    assert_ne!(dm_b.id, dm_a.id);
    assert_eq!(dm_b.space_id, space_b.id);
    let memo_b = services.rooms.open_or_create_self_memo().unwrap();
    assert_ne!(memo_b.id, memo_a.id);
    assert_eq!(memo_b.space_id, space_b.id);

    // Create a project, doc, and order inside Space B.
    let proj_b = services
        .workspaces
        .create(&CreateWorkspaceInput {
            name: "像素 RPG".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(proj_b.space_id, space_b.id);
    let _doc_b = services
        .project_docs
        .create(&CreateProjectDocInput {
            workspace_id: proj_b.id.clone(),
            parent_id: None,
            node_type: "doc".to_string(),
            title: "战斗数值表".to_string(),
            category: "design".to_string(),
            summary: String::new(),
            content: "# RPG".to_string(),
            source_room_id: String::new(),
            source_room_name: String::new(),
            source_msg_id: None,
            author_name: "我".to_string(),
        })
        .unwrap();

    // Update space metadata.
    let renamed = services
        .spaces
        .update(
            &space_b.id,
            &UpdateSpaceInput {
                name: Some("独立游戏工坊".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.name, "独立游戏工坊");

    // Verify summaries distinguish Space A vs Space B cleanly.
    let summaries = services.spaces.list_summaries().unwrap();
    let sum_a = summaries.iter().find(|s| s.space_id == DEFAULT_SPACE_ID).unwrap();
    let sum_b = summaries.iter().find(|s| s.space_id == space_b.id).unwrap();
    assert_eq!(sum_a.project_count, 2); // default + proj_a
    assert_eq!(sum_a.doc_count, 1);
    assert_eq!(sum_a.work_order_count, 1);
    assert_eq!(sum_b.project_count, 2); // default + proj_b
    assert_eq!(sum_b.doc_count, 1);
    assert_eq!(sum_b.work_order_count, 0);

    // Default space cannot be deleted.
    assert_eq!(
        services.spaces.delete(DEFAULT_SPACE_ID).unwrap_err().code,
        "space.default_protected"
    );

    // Deleting active Space B cascades its data cleanly, switches back to Space A,
    // and keeps Space A & shared agents/skills 100% intact.
    let snap_after_delete = services.spaces.delete(&space_b.id).unwrap();
    assert_eq!(snap_after_delete.active_space_id, DEFAULT_SPACE_ID);
    assert_eq!(snap_after_delete.spaces.len(), 1);
    assert!(snap_after_delete.workspaces.iter().any(|w| w.id == proj_a.id));
    assert!(!snap_after_delete.workspaces.iter().any(|w| w.id == proj_b.id));
    assert!(snap_after_delete.project_docs.iter().any(|d| d.id == doc_a.id));
    assert!(snap_after_delete.work_orders.iter().any(|o| o.id == order_a.id));
    assert!(services.agents.list().unwrap().iter().any(|a| a.id == architect.id));
    assert!(services.vault.list_skills().unwrap().iter().any(|s| s.id == skill.id));
}
