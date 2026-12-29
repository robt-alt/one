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

#[test]
fn context_weight_persists_without_version_bump_and_enforces_agent_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let svc = ProjectDocService::new(db.clone(), Arc::new(NoopBus));
    let repo = ProjectDocRepo::new(db);

    let mk_input = |title: &str, body: &str| CreateProjectDocInput {
        workspace_id: String::new(),
        parent_id: None,
        node_type: "doc".to_string(),
        title: title.to_string(),
        category: "decision".to_string(),
        summary: String::new(),
        content: body.to_string(),
        source_room_id: String::new(),
        source_room_name: String::new(),
        source_msg_id: None,
        author_name: "我".to_string(),
    };

    let d_core = svc.create(&mk_input("核心架构决议", "所有接口必须走幂等校验")).unwrap();
    let d_norm = svc.create(&mk_input("常规接口文档", "按需读取的接口契约")).unwrap();
    let d_excl = svc.create(&mk_input("私密草稿笔记", "仅人工可见不给 Agent")).unwrap();
    assert_eq!(d_core.context_weight, "on_demand");

    // Promote d_core -> core & mark d_excl -> excluded without bumping document version
    let d_core = svc
        .update(
            d_core.id,
            &UpdateProjectDocInput {
                context_weight: Some("core".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(d_core.context_weight, "core");
    assert_eq!(d_core.version, 1);
    assert!(d_core.is_core_context());

    let d_excl = svc
        .update(
            d_excl.id,
            &UpdateProjectDocInput {
                context_weight: Some("excluded".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(d_excl.context_weight, "excluded");
    assert_eq!(d_excl.version, 1);
    assert!(d_excl.is_excluded_from_agent());

    // Formal Agent reads strictly filter out `excluded` docs while keeping `core` + `on_demand`
    let visible = repo
        .list_published_by_root(&d_core.root_workspace_id, 50)
        .unwrap();
    let visible_ids: Vec<i64> = visible.iter().map(|d| d.id).collect();
    assert!(visible_ids.contains(&d_core.id));
    assert!(visible_ids.contains(&d_norm.id));
    assert!(!visible_ids.contains(&d_excl.id));
    assert!(repo
        .get_published_in_root(&d_core.root_workspace_id, d_excl.id)
        .unwrap()
        .is_none());

    // Priority core reader returns ONLY `core` context docs
    let cores = repo.list_core_by_root(&d_core.root_workspace_id, 10).unwrap();
    assert_eq!(cores.len(), 1);
    assert_eq!(cores[0].id, d_core.id);

    // Human UI management listing still sees all 3 documents including `excluded`
    let all_for_human = repo.list_by_root(&d_core.root_workspace_id, 50).unwrap();
    assert_eq!(all_for_human.len(), 3);
}

#[test]
fn proposal_diff_accept_reject_and_draft_isolation_lifecycle() {
    use crate::domain::project_doc::CreateProjectDocProposalInput;
    use std::sync::Mutex;

    struct RecordingBus {
        events: Mutex<Vec<String>>,
    }
    impl EventBus for RecordingBus {
        fn emit(&self, event: DomainEvent) {
            let name = match event {
                DomainEvent::ProjectDocsChanged { .. } => "project_docs_changed",
                DomainEvent::ProjectDocProposalsChanged { .. } => "project_doc_proposals_changed",
                _ => "other",
            };
            self.events.lock().unwrap().push(name.to_string());
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let bus = Arc::new(RecordingBus {
        events: Mutex::new(Vec::new()),
    });
    let svc = ProjectDocService::new(db.clone(), bus.clone());
    let repo = ProjectDocRepo::new(db);

    let doc = svc
        .create(&CreateProjectDocInput {
            workspace_id: String::new(),
            parent_id: None,
            node_type: "doc".to_string(),
            title: "鉴权设计规范".to_string(),
            category: "decision".to_string(),
            summary: "旧摘要".to_string(),
            content: "## 1. 令牌策略\n- 固定 24h 静态令牌\n- 无自动轮换".to_string(),
            source_room_id: String::new(),
            source_room_name: String::new(),
            source_msg_id: None,
            author_name: "我".to_string(),
        })
        .unwrap();
    assert_eq!(doc.version, 1);

    // Save an independent human shadow draft on v1; Agent proposal acceptance must NOT clobber it.
    let _ = svc
        .save_draft(
            doc.id,
            &UpdateProjectDocInput {
                content: Some("用户正在写的手动草稿".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    let p1 = repo
        .create_proposal(&CreateProjectDocProposalInput {
            doc_id: doc.id,
            root_workspace_id: doc.root_workspace_id.clone(),
            base_version: doc.version,
            author_agent_id: "ag_arch".to_string(),
            author_name: "架构师".to_string(),
            source_room_id: "rm_1".to_string(),
            source_work_order_id: "wo_1".to_string(),
            reason: "安全评审要求切换为短期 JWT + Refresh 轮换".to_string(),
            proposed_title: "鉴权设计规范（v2 轮换版）".to_string(),
            proposed_summary: "短期 JWT + Refresh 轮换".to_string(),
            proposed_content: "## 1. 令牌策略\n- 15m 短期 JWT\n- 强制 Refresh Token 轮换".to_string(),
        })
        .unwrap();
    let p2 = repo
        .create_proposal(&CreateProjectDocProposalInput {
            doc_id: doc.id,
            root_workspace_id: doc.root_workspace_id.clone(),
            base_version: doc.version,
            author_agent_id: "ag_dev".to_string(),
            author_name: "开发专家".to_string(),
            source_room_id: "rm_1".to_string(),
            source_work_order_id: "wo_2".to_string(),
            reason: "补充错误码说明".to_string(),
            proposed_title: String::new(),
            proposed_summary: String::new(),
            proposed_content: "## 1. 令牌策略\n- 固定 24h 静态令牌\n- 错误码 401".to_string(),
        })
        .unwrap();

    // Structured diff compares live formal v1 against proposal p1 accurately
    let diff = svc.diff_proposal(p1.id).unwrap();
    assert_eq!(diff.status, "diff");
    assert_eq!(diff.from_version, 1);
    assert_eq!(diff.to_version, 2);
    assert_eq!(diff.added_lines, 2);
    assert_eq!(diff.removed_lines, 2);
    assert!(diff.meta_changes.iter().any(|m| m.field == "title"));
    assert!(diff.meta_changes.iter().any(|m| m.field == "summary"));

    // Accept p1 -> formal doc atomically bumps v1 -> v2, snapshots preserved, human draft untouched
    let accepted = svc.accept_proposal(p1.id).unwrap();
    assert_eq!(accepted.doc.version, 2);
    assert_eq!(accepted.doc.title, "鉴权设计规范（v2 轮换版）");
    assert!(accepted.doc.content.contains("15m 短期 JWT"));
    assert_eq!(accepted.doc.author_name, "架构师");
    assert!(accepted.doc.has_draft);
    assert_eq!(accepted.doc.draft_content, "用户正在写的手动草稿");
    assert_eq!(accepted.proposal.status, "accepted");
    assert!(accepted.proposal.resolved_at > 0.0);

    // Revision history contains both v1 and v2
    let revs = svc.list_revisions(doc.id).unwrap();
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[0].version, 2);
    assert_eq!(revs[1].version, 1);

    // Double-accept is rejected cleanly
    assert!(svc.accept_proposal(p1.id).is_err());

    // Reject p2 -> leaves formal v2 untouched and drains pending queue
    let rejected = svc.reject_proposal(p2.id).unwrap();
    assert_eq!(rejected.status, "rejected");
    assert!(rejected.resolved_at > 0.0);
    let after = repo.get(doc.id).unwrap().unwrap();
    assert_eq!(after.version, 2);
    assert!(after.content.contains("15m 短期 JWT"));
    assert!(svc
        .list_proposals(Some(doc.id), Some("pending"))
        .unwrap()
        .is_empty());

    let emitted = bus.events.lock().unwrap();
    assert!(emitted.iter().any(|e| e == "project_docs_changed"));
    assert!(emitted.iter().any(|e| e == "project_doc_proposals_changed"));
}
