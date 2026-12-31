use super::*;
use crate::domain::agent::CreateAgentInput;
use crate::shared::events::DomainEvent;
use std::sync::Mutex;

#[derive(Default)]
struct RecordingBus {
    events: Mutex<Vec<&'static str>>,
}

impl EventBus for RecordingBus {
    fn emit(&self, event: DomainEvent) {
        let tag = match event {
            DomainEvent::MemoriesChanged {} => "memories_changed",
            DomainEvent::SkillsChanged {} => "skills_changed",
            DomainEvent::AgentsChanged { .. } => "agents_changed",
            _ => "other",
        };
        self.events.lock().unwrap().push(tag);
    }
}

#[test]
fn adopt_memory_to_new_and_existing_skill_binds_explicit_agent_allowlist_and_cleans_up_on_delete() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let bus = Arc::new(RecordingBus::default());
    let svc = VaultService::new(db.clone(), bus.clone());
    let agent_repo = AgentRepo::new(db.clone());
    let vault_repo = VaultRepo::new(db);

    // Seed two agents: one with an explicit skill allowlist, one with open allowlist (`[]`).
    let existing_skill = svc
        .create_skill(&CreateSkillInput {
            name: "代码审查规范".to_string(),
            description: "通用审查准则".to_string(),
            instructions: "### 基础规则\n检查空指针与边界条件".to_string(),
            enabled: true,
        })
        .unwrap();

    let mk_agent = |name: &str, skills: Vec<String>| {
        agent_repo
            .create(&CreateAgentInput {
                name: name.into(),
                provider: "claude".into(),
                title: "execution".into(),
                personality: String::new(),
                avatar_emoji: "🛠️".into(),
                avatar_color: "#2563eb".into(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "safe".into(),
                enabled_skills: skills,
                node_id: String::new(),
                max_parallel_tasks: None,
            })
            .unwrap()
    };
    let restricted_agent = mk_agent("开发甲", vec![existing_skill.id.clone()]);
    let open_agent = mk_agent("开发乙", vec![]);

    // 1. Pending memory bound to `restricted_agent` -> adopt into a NEW skill
    let mem1 = svc
        .create_memory(&CreateMemoryInput {
            title: "数据库迁移必须幂等".to_string(),
            content: "所有 ALTER TABLE 新增列前必须先检查 PRAGMA table_info，避免重复执行报错。".to_string(),
            scope: "agent".to_string(),
            agent_id: Some(restricted_agent.id.clone()),
            root_workspace_id: "ws_1".to_string(),
            status: Some("pending".to_string()),
            source_kind: Some("critique".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec!["sqlite".to_string()],
        })
        .unwrap();
    assert_eq!(mem1.status, "pending");

    let res1 = svc
        .adopt_memory_to_skill(&AdoptMemoryToSkillInput {
            mem_id: mem1.id.clone(),
            review_action: None,
            root_workspace_id: None,
            skill_id: None,
            new_skill_name: Some("SQLite 工程实践".to_string()),
            new_skill_description: Some("SQLite 持久化与迁移避坑".to_string()),
            rule_markdown: None,
            bind_agent: true,
        })
        .unwrap();
    assert_eq!(res1.memory.status, "approved");
    assert_eq!(res1.memory.linked_skill_id, res1.skill.id);
    assert_eq!(res1.memory.linked_skill_name, "SQLite 工程实践");
    assert!(res1.skill.instructions.contains("### 数据库迁移必须幂等"));
    assert!(res1.agent_updated);

    let updated_restricted = agent_repo.get(&restricted_agent.id).unwrap().unwrap();
    assert!(updated_restricted.enabled_skills.contains(&existing_skill.id));
    assert!(updated_restricted.enabled_skills.contains(&res1.skill.id));

    // 2. Pending memory bound to `open_agent` (empty allowlist) -> adopt into EXISTING skill
    //    Must append idempotently WITHOUT shrinking `open_agent.enabled_skills` from `[]` to `[sid]`.
    let mem2 = svc
        .create_memory(&CreateMemoryInput {
            title: "SSE 转发清理 hop-by-hop 头".to_string(),
            content: "转发流式响应前移除 Connection 与 Transfer-Encoding。".to_string(),
            scope: "agent".to_string(),
            agent_id: Some(open_agent.id.clone()),
            root_workspace_id: "ws_1".to_string(),
            status: Some("pending".to_string()),
            source_kind: Some("critique".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .unwrap();

    let res2 = svc
        .adopt_memory_to_skill(&AdoptMemoryToSkillInput {
            mem_id: mem2.id.clone(),
            review_action: Some("approve_agent".to_string()),
            root_workspace_id: None,
            skill_id: Some(existing_skill.id.clone()),
            new_skill_name: None,
            new_skill_description: None,
            rule_markdown: None,
            bind_agent: true,
        })
        .unwrap();
    assert_eq!(res2.memory.status, "approved");
    assert_eq!(res2.memory.linked_skill_id, existing_skill.id);
    assert_eq!(res2.memory.linked_skill_name, "代码审查规范");
    assert!(res2.skill.instructions.contains("检查空指针与边界条件"));
    assert!(res2.skill.instructions.contains("### SSE 转发清理 hop-by-hop 头"));
    assert!(!res2.agent_updated);
    assert!(agent_repo.get(&open_agent.id).unwrap().unwrap().enabled_skills.is_empty());

    // 3. Renaming the Skill updates `linked_skill_name` on referencing memory; deleting clears link
    let renamed = svc
        .update_skill(
            &existing_skill.id,
            &UpdateSkillInput {
                name: Some("代码与协议审查规范".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.name, "代码与协议审查规范");
    let mem2_after_rename = vault_repo.get_memory(&mem2.id).unwrap().unwrap();
    assert_eq!(mem2_after_rename.linked_skill_name, "代码与协议审查规范");

    svc.delete_skill(&existing_skill.id).unwrap();
    let mem2_after_delete = vault_repo.get_memory(&mem2.id).unwrap().unwrap();
    assert!(mem2_after_delete.linked_skill_id.is_empty());
    assert!(mem2_after_delete.linked_skill_name.is_empty());

    let emitted = bus.events.lock().unwrap();
    assert!(emitted.contains(&"skills_changed"));
    assert!(emitted.contains(&"memories_changed"));
    assert!(emitted.contains(&"agents_changed"));
}
