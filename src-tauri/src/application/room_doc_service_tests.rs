use super::*;
use crate::infra::sqlite::room_repo::NewRoomRecord;

struct NoopBus;
impl EventBus for NoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[test]
fn room_doc_stays_isolated_until_explicit_promote_and_sync() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
    let project_docs = ProjectDocService::new(db.clone(), bus.clone());
    let room_docs = RoomDocService::new(db.clone(), project_docs.clone(), bus);

    let room = RoomRepo::new(db.clone())
        .create(&NewRoomRecord {
            name: "方案讨论群".to_string(),
            kind: "group".to_string(),
            cwd: "/tmp".to_string(),
            workspace_id: String::new(),
            member_ids: vec![],
            auto_relay: true,
            admin_enabled: false,
            ..Default::default()
        })
        .unwrap();

    // 1. Create room doc -> invisible in Project Space.
    let rdoc = room_docs
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "接口安全加解密方案".to_string(),
                category: "design".to_string(),
                summary: "独立拦截层实现 SM4-GCM 双向加解密".to_string(),
                content: "## 架构\n采用独立 HTTP 拦截层。".to_string(),
                author_agent_id: "ag_arch".to_string(),
                author_name: "方案专家".to_string(),
                source_msg_id: Some(12),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(rdoc.version, 1);
    assert!(rdoc.promoted_project_doc_id.is_none());
    assert!(project_docs.list_all().unwrap().is_empty());

    // 2. Revise in-place inside room -> v2, still invisible in Project Space.
    let rdoc_v2 = room_docs
        .update(
            &room.id,
            rdoc.id,
            &UpdateRoomDocInput {
                content: Some("## 架构\n采用独立 HTTP 拦截层 + 5分钟防重放窗口。".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(rdoc_v2.version, 2);
    assert!(project_docs.list_all().unwrap().is_empty());

    // 3. Explicit promote -> published in Project Space as v1, linked back to room doc.
    let promoted = room_docs
        .promote_to_project_space(&room.id, rdoc.id, &PromoteRoomDocInput::default())
        .unwrap();
    assert_eq!(promoted.project_doc.status, "published");
    assert_eq!(promoted.project_doc.version, 1);
    assert_eq!(
        promoted.room_doc.promoted_project_doc_id,
        Some(promoted.project_doc.id)
    );
    assert_eq!(promoted.room_doc.promoted_version, 2);
    assert!(!promoted.room_doc.has_unpromoted_updates());
    assert_eq!(project_docs.list_all().unwrap().len(), 1);

    // 4. Subsequent edit in room -> marks unpromoted update, then syncs to Project Space v2.
    let rdoc_v3 = room_docs
        .update(
            &room.id,
            rdoc.id,
            &UpdateRoomDocInput {
                content: Some("## 架构\n新增密钥平滑轮换机制。".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(rdoc_v3.version, 3);
    assert!(rdoc_v3.has_unpromoted_updates());

    let synced = room_docs
        .promote_to_project_space(
            &room.id,
            rdoc.id,
            &PromoteRoomDocInput {
                target_project_doc_id: Some(promoted.project_doc.id),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(synced.project_doc.id, promoted.project_doc.id);
    assert_eq!(synced.project_doc.version, 2);
    assert_eq!(synced.room_doc.promoted_version, 3);
    assert!(!synced.room_doc.has_unpromoted_updates());
}

#[test]
fn room_doc_lineage_enforces_room_isolation_cycle_guard_and_safe_unlink_on_delete() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
    let project_docs = ProjectDocService::new(db.clone(), bus.clone());
    let room_docs = RoomDocService::new(db.clone(), project_docs, bus);
    let room_repo = RoomRepo::new(db);

    let r1 = room_repo
        .create(&NewRoomRecord {
            name: "Room 1".to_string(),
            kind: "group".to_string(),
            ..Default::default()
        })
        .unwrap();
    let r2 = room_repo
        .create(&NewRoomRecord {
            name: "Room 2".to_string(),
            kind: "group".to_string(),
            ..Default::default()
        })
        .unwrap();

    let plan = room_docs
        .create(
            &r1.id,
            &CreateRoomDocInput {
                title: "实施方案".to_string(),
                category: "design".to_string(),
                content: "# 方案".to_string(),
                ..Default::default()
            },
        )
        .unwrap();

    let review = room_docs
        .create(
            &r1.id,
            &CreateRoomDocInput {
                title: "评审报告".to_string(),
                category: "note".to_string(),
                content: "# 评审".to_string(),
                parent_doc_id: Some(plan.id),
                relation: "review".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(review.parent_doc_id, Some(plan.id));
    assert_eq!(review.relation, "review");

    // Linking metadata alone must NOT bump content version.
    let relinked = room_docs
        .update(
            &r1.id,
            review.id,
            &UpdateRoomDocInput {
                parent_doc_id: Some(Some(plan.id)),
                relation: Some("derived".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(relinked.version, 1);
    assert_eq!(relinked.relation, "derived");

    // Self-link & cycle must be rejected.
    assert!(room_docs
        .update(
            &r1.id,
            plan.id,
            &UpdateRoomDocInput {
                parent_doc_id: Some(Some(plan.id)),
                ..Default::default()
            },
        )
        .is_err());
    assert!(room_docs
        .update(
            &r1.id,
            plan.id,
            &UpdateRoomDocInput {
                parent_doc_id: Some(Some(review.id)),
                ..Default::default()
            },
        )
        .is_err());

    // Cross-room parent must be ignored on create and rejected on update.
    let other = room_docs
        .create(
            &r2.id,
            &CreateRoomDocInput {
                title: "跨群文档".to_string(),
                content: "body".to_string(),
                parent_doc_id: Some(plan.id),
                relation: "derived".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(other.parent_doc_id.is_none());
    assert!(other.relation.is_empty());

    // Deleting parent safely detaches child without deleting child.
    room_docs.delete(&r1.id, plan.id).unwrap();
    let child_after = room_docs.get(&r1.id, review.id).unwrap().expect("child still exists");
    assert!(child_after.parent_doc_id.is_none());
    assert!(child_after.relation.is_empty());
}

#[test]
fn legacy_room_docs_table_without_lineage_columns_migrates_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
                CREATE TABLE room_docs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    room_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    category TEXT NOT NULL DEFAULT 'design',
                    summary TEXT NOT NULL DEFAULT '',
                    content TEXT NOT NULL DEFAULT '',
                    author_agent_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    source_msg_id INTEGER,
                    version INTEGER NOT NULL DEFAULT 1,
                    promoted_project_doc_id INTEGER,
                    promoted_version INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL,
                    updated_at REAL NOT NULL
                );
                INSERT INTO room_docs (room_id, title, content, created_at, updated_at)
                VALUES ('rm_1', '旧群文档', '# 正文', 1.0, 1.0);
                "#,
        )
        .unwrap();
    }

    // Opening via `Database::open` must migrate columns BEFORE creating `idx_room_docs_parent`.
    let db = Database::open(&db_path).unwrap();
    let repo = RoomDocRepo::new(db);
    let docs = repo.list_by_room("rm_1", 10).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].title, "旧群文档");
    assert!(docs[0].parent_doc_id.is_none());
    assert!(docs[0].relation.is_empty());
}

#[test]
fn room_doc_and_project_doc_list_and_diff_revisions_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test_diff.sqlite3")).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
    let project_docs = ProjectDocService::new(db.clone(), bus.clone());
    let room_docs = RoomDocService::new(db.clone(), project_docs.clone(), bus);

    let room = RoomRepo::new(db.clone())
        .create(&NewRoomRecord {
            name: "规范群".to_string(),
            kind: "group".to_string(),
            cwd: "/tmp".to_string(),
            workspace_id: String::new(),
            member_ids: vec![],
            auto_relay: true,
            admin_enabled: false,
            ..Default::default()
        })
        .unwrap();

    let v1 = room_docs
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "UI 设计规范".to_string(),
                category: "design".to_string(),
                summary: "v1 初版".to_string(),
                content: "## 1. 布局\n- 左侧 220px 导航\n- 顶部提醒条\n".to_string(),
                author_agent_id: "ag_ui".to_string(),
                author_name: "设计小芳".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    let promoted = room_docs
        .promote_to_project_space(
            &room.id,
            v1.id,
            &PromoteRoomDocInput {
                workspace_id: String::new(),
                ..Default::default()
            },
        )
        .unwrap();

    let v2 = room_docs
        .update(
            &room.id,
            v1.id,
            &UpdateRoomDocInput {
                summary: Some("v2 升级 52px 窄轨".to_string()),
                content: Some("## 1. 布局\n- 左侧 52px 窄轨\n- 右下角 Toast\n".to_string()),
                author_name: Some("设计小芳".to_string()),
                bump_version: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(v2.version, 2);

    let revs = room_docs.list_revisions(&room.id, v1.id).unwrap();
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[0].version, 2);
    assert_eq!(revs[1].version, 1);

    let diff = room_docs.diff_revisions(&room.id, v1.id, 1, 2).unwrap();
    assert_eq!(diff.status, "diff");
    assert_eq!(diff.added_lines, 2);
    assert_eq!(diff.removed_lines, 2);
    assert_eq!(diff.meta_changes.len(), 1);
    assert_eq!(diff.meta_changes[0].field, "summary");

    // Sync update to project doc -> project doc now has v1 and v2 revisions as well.
    let synced = room_docs
        .promote_to_project_space(
            &room.id,
            v1.id,
            &PromoteRoomDocInput {
                workspace_id: promoted.project_doc.root_workspace_id.clone(),
                target_project_doc_id: Some(promoted.project_doc.id),
                ..Default::default()
            },
        )
        .unwrap();
    let p_revs = project_docs.list_revisions(synced.project_doc.id).unwrap();
    assert_eq!(p_revs.len(), 2);
    let p_diff = project_docs
        .diff_revisions(synced.project_doc.id, 1, 2)
        .unwrap();
    assert_eq!(p_diff.status, "diff");
    assert_eq!(p_diff.added_lines, 2);
    assert_eq!(p_diff.removed_lines, 2);
}
