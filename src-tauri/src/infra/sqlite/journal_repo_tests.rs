use super::*;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

#[test]
fn journal_repo_crud_extend_range_and_weekly_upsert_work() {
    let dir = std::env::temp_dir().join(format!("one-jrn-repo-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let repo = JournalRepo::new(db);

    let room = room_repo
        .create(&NewRoomRecord {
            name: "Journal Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();

    let created = repo
        .create(&NewJournalRecord {
            room_id: room.id.clone(),
            agent_id: "dev".to_string(),
            agent_name: "开发工程师".to_string(),
            role_key: "execution".to_string(),
            kind: "stage".to_string(),
            period_key: "2026-12-23".to_string(),
            start_msg_id: 10,
            end_msg_id: 20,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "完成登录鉴权".to_string(),
            responsibilities: "后端编码".to_string(),
            deliverables: vec!["auth.rs".to_string()],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".to_string(),
            author_agent_name: "开发工程师".to_string(),
        })
        .unwrap();

    // Range extension updates end_msg_id in place
    let extended = repo.extend_range(&created.id, 28).unwrap().unwrap();
    assert_eq!(extended.start_msg_id, 10);
    assert_eq!(extended.end_msg_id, 28);

    // ACT-R access count bump
    repo.increment_access_count(&created.id).unwrap();
    assert_eq!(repo.get(&created.id).unwrap().unwrap().access_count, 1);

    // Weekly upsert updates same (room, agent, week) in place without duplicates
    let w1 = repo
        .upsert_weekly(&NewJournalRecord {
            room_id: room.id.clone(),
            agent_id: "dev".to_string(),
            agent_name: "开发工程师".to_string(),
            role_key: "execution".to_string(),
            kind: "weekly".to_string(),
            period_key: "2026-W52".to_string(),
            start_msg_id: 10,
            end_msg_id: 28,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "周报 v1".to_string(),
            responsibilities: "后端编码".to_string(),
            deliverables: vec!["auth.rs".to_string()],
            open_items: String::new(),
            source_stage_ids: vec![created.id.clone()],
            author_mode: "rule_fallback".to_string(),
            author_agent_name: "One".to_string(),
        })
        .unwrap();
    let w2 = repo
        .upsert_weekly(&NewJournalRecord {
            room_id: room.id.clone(),
            agent_id: "dev".to_string(),
            agent_name: "开发工程师".to_string(),
            role_key: "execution".to_string(),
            kind: "weekly".to_string(),
            period_key: "2026-W52".to_string(),
            start_msg_id: 10,
            end_msg_id: 40,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "周报 v2".to_string(),
            responsibilities: "后端编码".to_string(),
            deliverables: vec!["auth.rs".to_string(), "test.rs".to_string()],
            open_items: String::new(),
            source_stage_ids: vec![created.id.clone()],
            author_mode: "rule_fallback".to_string(),
            author_agent_name: "One".to_string(),
        })
        .unwrap();
    assert_eq!(w1.id, w2.id);
    assert_eq!(w2.end_msg_id, 40);
    assert_eq!(repo.list_by_room(&room.id, None, Some("weekly"), 10).unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pending_past_week_rollups_skips_current_week_and_solo_past_week() {
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::sqlite::agent_repo::AgentRepo;

    let dir = std::env::temp_dir().join(format!("one-jrn-past-week-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let repo = JournalRepo::new(db);

    let dev = agent_repo
        .create(&CreateAgentInput {
            name: "开发老王".to_string(),
            provider: "codex".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠️".to_string(),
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
            name: "Weekly Rollup Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![dev.id.clone()],
            ..Default::default()
        })
        .unwrap();

    let mk_stage = |day: &str, start: i64, end: i64| NewJournalRecord {
        room_id: room.id.clone(),
        agent_id: dev.id.clone(),
        agent_name: dev.name.clone(),
        role_key: "execution".to_string(),
        kind: "stage".to_string(),
        period_key: day.to_string(),
        start_msg_id: start,
        end_msg_id: end,
        milestone_id: String::new(),
        milestone_ids: vec![],
        room_doc_ids: vec![],
        milestone_seq: 1,
        summary: format!("阶段产出 {day}"),
        responsibilities: "后端实现".to_string(),
        deliverables: vec![],
        open_items: String::new(),
        source_stage_ids: vec![],
        author_mode: "self_session".to_string(),
        author_agent_name: dev.name.clone(),
    };

    // Current week 2026-W52 (2 stages) -> MUST NOT trigger mid-week auto rollup
    repo.create(&mk_stage("2026-12-22", 30, 40)).unwrap();
    repo.create(&mk_stage("2026-12-24", 41, 50)).unwrap();
    // Past week 2026-W50 (only 1 stage) -> MUST NOT waste tokens on solo past week
    repo.create(&mk_stage("2026-12-10", 1, 5)).unwrap();
    // Past week 2026-W51 (2 stages) -> MUST be selected for cross-week settlement
    let s1 = repo.create(&mk_stage("2026-12-15", 6, 15)).unwrap();
    let s2 = repo.create(&mk_stage("2026-12-18", 16, 29)).unwrap();

    let pending = repo.list_pending_past_week_rollups("2026-W52").unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].week_key, "2026-W51");
    assert_eq!(pending[0].agent_id, dev.id);
    assert_eq!(pending[0].provider, "codex");

    // Once settled covering both stages, author_mode updates cleanly and pending becomes empty
    let w = repo
        .upsert_weekly(&NewJournalRecord {
            room_id: room.id.clone(),
            agent_id: dev.id.clone(),
            agent_name: dev.name.clone(),
            role_key: "execution".to_string(),
            kind: "weekly".to_string(),
            period_key: "2026-W51".to_string(),
            start_msg_id: 6,
            end_msg_id: 29,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "W51 精炼周报".to_string(),
            responsibilities: "后端实现".to_string(),
            deliverables: vec!["sync.java".to_string()],
            open_items: String::new(),
            source_stage_ids: vec![s1.id.clone(), s2.id.clone()],
            author_mode: "self_session".to_string(),
            author_agent_name: dev.name.clone(),
        })
        .unwrap();
    assert_eq!(w.author_mode, "self_session");
    assert!(repo.list_pending_past_week_rollups("2026-W52").unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}
