use super::*;
use crate::shared::events::DomainEvent;

struct NoopBus;
impl EventBus for NoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[test]
fn draft_isolation_autosave_publish_and_discard_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let svc = ProjectDocService::new(db.clone(), Arc::new(NoopBus));
    let repo = ProjectDocRepo::new(db);

    // 1. Create instant draft doc -> invisible to formal published readers.
    let draft = svc
        .create_draft(&CreateProjectDocInput {
            workspace_id: String::new(),
            parent_id: None,
            node_type: "doc".to_string(),
            title: "未命名文档".to_string(),
            category: "design".to_string(),
            summary: String::new(),
            content: String::new(),
            source_room_id: String::new(),
            source_room_name: String::new(),
            source_msg_id: None,
            author_name: "我".to_string(),
        })
        .unwrap();
    assert_eq!(draft.status, "draft");
    assert_eq!(draft.version, 0);
    assert!(draft.has_draft);
    assert!(draft.is_draft_only());
    assert!(!draft.is_published());
    assert!(repo
        .list_published_by_root(&draft.root_workspace_id, 50)
        .unwrap()
        .is_empty());
    assert!(repo
        .get_published_in_root(&draft.root_workspace_id, draft.id)
        .unwrap()
        .is_none());

    // 2. Auto-save draft -> persists to shadow columns; still invisible to formal readers.
    let saved = svc
        .save_draft(
            draft.id,
            &UpdateProjectDocInput {
                title: Some("DevOps 发布规范".to_string()),
                content: Some("## 第一节\n草稿正文".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(saved.status, "draft");
    assert_eq!(saved.version, 0);
    assert_eq!(saved.draft_title, "DevOps 发布规范");
    assert_eq!(saved.draft_content, "## 第一节\n草稿正文");
    assert_eq!(saved.content, "");
    assert!(repo
        .get_published_in_root(&draft.root_workspace_id, draft.id)
        .unwrap()
        .is_none());

    // 3. Explicit publish -> promotes to formal v1, now visible to formal readers.
    let pub_v1 = svc
        .publish(draft.id, &UpdateProjectDocInput::default())
        .unwrap();
    assert_eq!(pub_v1.status, "published");
    assert_eq!(pub_v1.version, 1);
    assert!(!pub_v1.has_draft);
    assert_eq!(pub_v1.title, "DevOps 发布规范");
    assert_eq!(pub_v1.content, "## 第一节\n草稿正文");
    let formal = repo
        .get_published_in_root(&draft.root_workspace_id, draft.id)
        .unwrap()
        .unwrap();
    assert_eq!(formal.content, "## 第一节\n草稿正文");

    // 4. Editing published v1 auto-saves into shadow draft; formal v1 stays untouched.
    let editing = svc
        .save_draft(
            draft.id,
            &UpdateProjectDocInput {
                content: Some("## 第一节\n未确认修改".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(editing.has_draft);
    assert_eq!(editing.version, 1);
    assert_eq!(editing.content, "## 第一节\n草稿正文");
    assert_eq!(editing.draft_content, "## 第一节\n未确认修改");
    let formal_during_edit = repo
        .get_published_in_root(&draft.root_workspace_id, draft.id)
        .unwrap()
        .unwrap();
    assert_eq!(formal_during_edit.content, "## 第一节\n草稿正文");
    assert_eq!(formal_during_edit.version, 1);

    // 4b. Reverting draft edits back to match formal v1 automatically clears `has_draft`.
    let reverted = svc
        .save_draft(
            draft.id,
            &UpdateProjectDocInput {
                title: Some(pub_v1.title.clone()),
                category: Some(pub_v1.category.clone()),
                summary: Some(pub_v1.summary.clone()),
                content: Some(pub_v1.content.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!reverted.has_draft);
    assert_eq!(reverted.draft_content, "");

    // 5. Re-edit and discard draft on a published doc keeps formal v1 clean.
    let _ = svc
        .save_draft(
            draft.id,
            &UpdateProjectDocInput {
                content: Some("## 第一节\n临时草稿".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let discarded = svc.discard_draft(draft.id).unwrap().unwrap();
    assert!(!discarded.has_draft);
    assert_eq!(discarded.draft_content, "");
    assert_eq!(discarded.content, "## 第一节\n草稿正文");
    assert_eq!(discarded.version, 1);

    // 6. Edit again and confirm publish -> bumps to v2 and clears draft.
    let _ = svc
        .save_draft(
            draft.id,
            &UpdateProjectDocInput {
                content: Some("## 第二版\n正式生效".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let pub_v2 = svc
        .publish(draft.id, &UpdateProjectDocInput::default())
        .unwrap();
    assert_eq!(pub_v2.version, 2);
    assert!(!pub_v2.has_draft);
    assert_eq!(pub_v2.content, "## 第二版\n正式生效");
}
