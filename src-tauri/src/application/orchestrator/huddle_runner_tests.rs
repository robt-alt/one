use super::*;
use std::sync::Arc;

use crate::application::mcp_tools::knowledge_tools::KnowledgeToolGroup;
use crate::application::mcp_tools::room_doc_tools::RoomDocToolGroup;
use crate::infra::mcp::{handle_mcp_rpc_request, McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::journal_repo::NewJournalRecord;
use crate::shared::events::EventBus;
use crate::shared::id::uid;

struct TestNoopBus;
impl EventBus for TestNoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[test]
fn explicit_brief_extractors_ignore_bare_hashes_and_capture_explicit_refs() {
    let brief = "请看群文档 #3、#4 以及 Room Doc #12，顺便核查 jrn_alpha123 与任务板 #1 #2 的边界。";
    assert_eq!(extract_explicit_room_doc_ids_from_brief(brief), vec![3, 4, 12]);
    assert_eq!(
        extract_explicit_journal_ids_from_brief(brief),
        vec!["jrn_alpha123".to_string()]
    );
    // Bare `#1`, `#2`, or `群文档 3 份` without `#` must never false-match.
    assert!(extract_explicit_room_doc_ids_from_brief("任务板 #1 和群文档 3 份").is_empty());
}

#[test]
fn huddle_lead_scoped_parent_context_is_strictly_enforced_readonly() {
    let db_path = std::env::temp_dir().join(format!("one_huddle_scope_{}.db", uid("tst")));
    let db = Database::open(&db_path).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let doc_repo = RoomDocRepo::new(db.clone());
    let journal_repo = JournalRepo::new(db.clone());
    let msg_repo = MessageRepo::new(db.clone());

    let parent = room_repo
        .create(&NewRoomRecord {
            name: "主群".into(),
            kind: "group".into(),
            ..Default::default()
        })
        .unwrap();
    let other = room_repo
        .create(&NewRoomRecord {
            name: "他群".into(),
            kind: "group".into(),
            ..Default::default()
        })
        .unwrap();

    let doc_shared = doc_repo
        .create(
            &parent.id,
            &CreateRoomDocInput {
                title: "实施方案".into(),
                category: "design".into(),
                summary: "共享给小群的方案".into(),
                content: "SHARED_DOC_BODY".into(),
                author_agent_id: "ag_1".into(),
                author_name: "方案专家".into(),
                source_msg_id: None,
                parent_doc_id: None,
                relation: String::new(),
            },
        )
        .unwrap();
    let doc_secret = doc_repo
        .create(
            &parent.id,
            &CreateRoomDocInput {
                title: "未授权敏感草稿".into(),
                category: "note".into(),
                summary: "不应被小群读取".into(),
                content: "SECRET_DOC_BODY".into(),
                author_agent_id: "ag_1".into(),
                author_name: "方案专家".into(),
                source_msg_id: None,
                parent_doc_id: None,
                relation: String::new(),
            },
        )
        .unwrap();
    let doc_other = doc_repo
        .create(
            &other.id,
            &CreateRoomDocInput {
                title: "他群文档".into(),
                category: "design".into(),
                summary: "跨群隔离".into(),
                content: "OTHER_ROOM_DOC".into(),
                author_agent_id: "ag_2".into(),
                author_name: "他群成员".into(),
                source_msg_id: None,
                parent_doc_id: None,
                relation: String::new(),
            },
        )
        .unwrap();

    let jrn_shared = journal_repo
        .create(&NewJournalRecord {
            room_id: parent.id.clone(),
            agent_id: "ag_1".into(),
            agent_name: "方案专家".into(),
            role_key: "planning".into(),
            kind: "stage".into(),
            period_key: "2026-12-25".into(),
            start_msg_id: 1,
            end_msg_id: 2,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![doc_shared.id, doc_secret.id],
            milestone_seq: 1,
            summary: "SHARED_JOURNAL_SUMMARY".into(),
            responsibilities: "架构设计".into(),
            deliverables: vec!["实施方案".into()],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".into(),
            author_agent_name: "方案专家".into(),
        })
        .unwrap();
    let jrn_secret = journal_repo
        .create(&NewJournalRecord {
            room_id: parent.id.clone(),
            agent_id: "ag_3".into(),
            agent_name: "审核专家".into(),
            role_key: "review".into(),
            kind: "stage".into(),
            period_key: "2026-12-25".into(),
            start_msg_id: 3,
            end_msg_id: 4,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "SECRET_JOURNAL_SUMMARY".into(),
            responsibilities: String::new(),
            deliverables: vec![],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".into(),
            author_agent_name: "审核专家".into(),
        })
        .unwrap();
    let jrn_other = journal_repo
        .create(&NewJournalRecord {
            room_id: other.id.clone(),
            agent_id: "ag_2".into(),
            agent_name: "他群成员".into(),
            role_key: "execution".into(),
            kind: "stage".into(),
            period_key: "2026-12-25".into(),
            start_msg_id: 1,
            end_msg_id: 1,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "OTHER_ROOM_JOURNAL".into(),
            responsibilities: String::new(),
            deliverables: vec![],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".into(),
            author_agent_name: "他群成员".into(),
        })
        .unwrap();

    let m1 = msg_repo
        .add(&parent.id, "user", "user", "用户", "OUTSIDE_MSG_1", &[], &[], &Map::new(), None)
        .unwrap();
    let m2 = msg_repo
        .add(&parent.id, "agent", "ag_1", "方案专家", "ALLOWED_MSG_2", &[], &[], &Map::new(), None)
        .unwrap();
    let m3 = msg_repo
        .add(&parent.id, "agent", "ag_3", "审核专家", "ALLOWED_MSG_3", &[], &[], &Map::new(), None)
        .unwrap();
    let m4 = msg_repo
        .add(&parent.id, "user", "user", "用户", "OUTSIDE_MSG_4", &[], &[], &Map::new(), None)
        .unwrap();

    // Lead cites doc_shared explicitly & tries cross-room IDs (which must be stripped).
    let req = McpHuddleOpenRequest {
        title: "技术路线讨论".into(),
        brief: format!("基于群文档 #{} 与 {} 评估", doc_shared.id, jrn_shared.id),
        member_names: vec![],
        room_doc_ids: vec![doc_other.id],
        journal_ids: vec![jrn_other.id.clone()],
        message_ranges: vec![(m2.id, m3.id)],
    };
    let resolved = resolve_huddle_context_scope(&db, &parent.id, &req);
    assert_eq!(resolved.room_doc_ids, vec![doc_shared.id]);
    assert_eq!(resolved.journal_ids, vec![jrn_shared.id.clone()]);
    assert_eq!(resolved.message_ranges, vec![(m2.id, m3.id)]);

    let huddle = room_repo
        .create(&NewRoomRecord {
            name: "小群".into(),
            kind: "group".into(),
            parent_room_id: parent.id.clone(),
            huddle_role_key: "execution".into(),
            huddle_lead_agent_id: "ag_lead".into(),
            huddle_status: "active".into(),
            huddle_context_scope: resolved.clone(),
            ..Default::default()
        })
        .unwrap();
    let reloaded = room_repo.get(&huddle.id).unwrap().unwrap();
    assert_eq!(reloaded.huddle_context_scope, resolved);

    let groups: Vec<Arc<dyn PlatformToolGroup>> = vec![
        Arc::new(RoomDocToolGroup::new(db.clone(), Arc::new(TestNoopBus))),
        Arc::new(KnowledgeToolGroup::new(db.clone())),
    ];
    let huddle_scope = McpTurnScope {
        turn_key: "t_huddle".into(),
        room_id: huddle.id.clone(),
        agent_id: "ag_peer".into(),
        is_group_chat: true,
        allow_room_docs: false,
        allow_room_topics: true,
        parent_room_id: parent.id.clone(),
        huddle_allowed_room_doc_ids: resolved.room_doc_ids.clone(),
        huddle_allowed_journal_ids: resolved.journal_ids.clone(),
        huddle_allowed_message_ranges: resolved.message_ranges.clone(),
        ..Default::default()
    };
    let mut fx = McpTurnEffects::default();

    // 1. tools/list exposes ONLY read-only scoped tools (never write_room_doc / search_room_history / fetch_room_topic).
    let listed = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    assert!(names.contains(&"list_room_docs"));
    assert!(names.contains(&"read_room_doc"));
    assert!(!names.contains(&"write_room_doc"));
    assert!(names.contains(&"list_journals"));
    assert!(names.contains(&"read_journal"));
    assert!(names.contains(&"fetch_message_range"));
    assert!(!names.contains(&"search_room_history"));
    assert!(!names.contains(&"fetch_room_topic"));

    // 2. list_room_docs & read_room_doc return ONLY doc_shared, blocking doc_secret.
    let list_docs = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_room_docs","arguments":{}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let list_docs_text = list_docs["result"]["content"][0]["text"].as_str().unwrap();
    assert!(list_docs_text.contains("实施方案"));
    assert!(!list_docs_text.contains("未授权敏感草稿"));

    let read_docs = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_room_doc","arguments":{"doc_ids":[doc_shared.id, doc_secret.id]}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let read_docs_text = read_docs["result"]["content"][0]["text"].as_str().unwrap();
    assert!(read_docs_text.contains("SHARED_DOC_BODY"));
    assert!(!read_docs_text.contains("SECRET_DOC_BODY"));
    assert!(read_docs_text.contains("Access denied"));

    // 3. write_room_doc is rejected in huddle.
    let write_attempt = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"write_room_doc","arguments":{"title":"hack","content":"nope"}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    assert_eq!(write_attempt["result"]["isError"].as_bool(), Some(true));

    // 3b. Active huddle with `allow_huddle_working_docs = true` enables pass-by-reference
    //     huddle-local working drafts while keeping ALL main-group docs strictly read-only.
    let mut active_huddle_scope = huddle_scope.clone();
    active_huddle_scope.allow_huddle_working_docs = true;
    let mut fx_draft = McpTurnEffects::default();
    let create_draft = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"write_room_doc","arguments":{"title":"Kernel Matrix","summary":"pdf2docx vs LO","content":"MATRIX_DETAIL_BODY"}}}),
        &active_huddle_scope,
        &groups,
        &mut fx_draft,
    )
    .unwrap();
    assert_ne!(create_draft["result"]["isError"].as_bool(), Some(true));
    let draft_id = fx_draft.written_room_docs[0].id;
    assert!(doc_repo.get_in_room(&huddle.id, draft_id).unwrap().is_some());
    assert!(doc_repo.get_in_room(&parent.id, draft_id).unwrap().is_none());

    // Attempting to overwrite even an authorized main-group doc from inside the huddle is blocked!
    let overwrite_main = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":"write_room_doc","arguments":{"doc_id":doc_shared.id,"content":"HACKED"}}}),
        &active_huddle_scope,
        &groups,
        &mut fx_draft,
    )
    .unwrap();
    assert_eq!(overwrite_main["result"]["isError"].as_bool(), Some(true));
    assert_eq!(
        doc_repo.get_in_room(&parent.id, doc_shared.id).unwrap().unwrap().content,
        "SHARED_DOC_BODY"
    );

    // Reading both the huddle working draft and the Lead-shared main doc works; secret doc stays blocked.
    let read_mixed = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":43,"method":"tools/call","params":{"name":"read_room_doc","arguments":{"doc_ids":[draft_id, doc_shared.id, doc_secret.id]}}}),
        &active_huddle_scope,
        &groups,
        &mut fx_draft,
    )
    .unwrap();
    let read_mixed_text = read_mixed["result"]["content"][0]["text"].as_str().unwrap();
    assert!(read_mixed_text.contains("MATRIX_DETAIL_BODY"));
    assert!(read_mixed_text.contains("SHARED_DOC_BODY"));
    assert!(!read_mixed_text.contains("SECRET_DOC_BODY"));
    assert!(read_mixed_text.contains("Access denied"));

    // 4. list_journals & read_journal return ONLY jrn_shared (and strip unauthorized doc_secret link), blocking jrn_secret.
    let list_jrn = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_journals","arguments":{}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let list_jrn_text = list_jrn["result"]["content"][0]["text"].as_str().unwrap();
    assert!(list_jrn_text.contains("SHARED_JOURNAL_SUMMARY"));
    assert!(!list_jrn_text.contains("SECRET_JOURNAL_SUMMARY"));

    let read_jrn_ok = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"read_journal","arguments":{"journal_id":jrn_shared.id}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let read_jrn_ok_text = read_jrn_ok["result"]["content"][0]["text"].as_str().unwrap();
    assert!(read_jrn_ok_text.contains("SHARED_JOURNAL_SUMMARY"));
    assert!(read_jrn_ok_text.contains("实施方案"));
    assert!(!read_jrn_ok_text.contains("未授权敏感草稿"));

    let read_jrn_denied = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"read_journal","arguments":{"journal_id":jrn_secret.id}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    assert_eq!(read_jrn_denied["result"]["isError"].as_bool(), Some(true));

    // 5. fetch_message_range allows [m2..m3] and rejects [m1..m4].
    let range_ok = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"fetch_message_range","arguments":{"start_msg_id":m2.id,"end_msg_id":m3.id}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    let range_ok_text = range_ok["result"]["content"][0]["text"].as_str().unwrap();
    assert!(range_ok_text.contains("ALLOWED_MSG_2"));
    assert!(range_ok_text.contains("ALLOWED_MSG_3"));
    assert!(!range_ok_text.contains("OUTSIDE_MSG_1"));

    let range_denied = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"fetch_message_range","arguments":{"start_msg_id":m1.id,"end_msg_id":m4.id}}}),
        &huddle_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    assert_eq!(range_denied["result"]["isError"].as_bool(), Some(true));

    // 6. Empty Lead scope exposes ZERO room-doc, journal, or message-range tools.
    let empty_scope = McpTurnScope {
        turn_key: "t_empty".into(),
        room_id: huddle.id.clone(),
        agent_id: "ag_peer".into(),
        is_group_chat: true,
        allow_room_docs: false,
        allow_room_topics: true,
        parent_room_id: parent.id.clone(),
        ..Default::default()
    };
    let empty_listed = handle_mcp_rpc_request(
        &json!({"jsonrpc":"2.0","id":10,"method":"tools/list"}),
        &empty_scope,
        &groups,
        &mut fx,
    )
    .unwrap();
    assert!(empty_listed["result"]["tools"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn needs_human_decoding_catches_agent_first_wire_and_huddle_doc_refs_without_false_positives() {
    let huddle_docs = [6_i64, 7_i64];

    // 1. Raw Agent-First wire with REF:#N, ⇒ arrows, and English telegraphic shorthand.
    let leaked_wire = "REF:#7 (delta on #6)\n1. KERNEL: pdf2docx default, CONF 0.7 — conditional on scenario A.\n2. DECISIVE: soffice = external binary ⇒ 保留 as phase-2 optional engine.";
    assert!(needs_human_decoding(leaked_wire, PromptLocale::ZhCn, &huddle_docs));
    assert!(needs_human_decoding(leaked_wire, PromptLocale::EnUs, &huddle_docs));

    // 2. Dangling huddle-local working doc ID (#7) fails even inside Chinese prose.
    let dangling_huddle_ref = "经过内部对齐，我们综合了 #7 中的接口预留方案，建议一期先采用方案 A。";
    assert!(needs_human_decoding(dangling_huddle_ref, PromptLocale::ZhCn, &huddle_docs));

    // 3. Legitimate main-group doc citation (#3) + heavy code identifiers MUST pass!
    let clean_zh = "基于主群文档 #3 v2 的约束，开发侧统一建议一期默认采用 `pdf2docx`，并将 `soffice --headless` 保留为二期可选引擎。\n- 接口预留：`ConverterEngine.convert()` 预留 `workdir` 与 `timeout_s`，原子重命名由外层 service 统一接管。\n- 许可风险：内部小工具使用无传播触发；若未来随产品分发需提前评估 PyMuPDF AGPL-3.0 隔离。";
    assert!(!needs_human_decoding(clean_zh, PromptLocale::ZhCn, &huddle_docs));

    // 4. Clean Chinese conclusion with high technical term density passes cleanly.
    let code_heavy_zh = "最终建议采用 Redis 主存 + 30s 本地弱一致缓存，配合 `singleflight` 防击穿。";
    assert!(!needs_human_decoding(code_heavy_zh, PromptLocale::ZhCn, &huddle_docs));

    // 5. Explicit Agent-First protocol markers caught regardless of locale.
    assert!(needs_human_decoding(
        "POS: option A > option B\nEVID[inferred]: lower cold start latency.",
        PromptLocale::EnUs,
        &[]
    ));
    assert!(needs_human_decoding(
        "建议如下：DECIDE[human]: choose license model A or B",
        PromptLocale::ZhCn,
        &[]
    ));

    // 6. English-only telegraphic conclusion on ZhCn room triggers Chinese decoding,
    //    whereas normal English prose on EnUs room passes without extra roundtrip.
    let english_prose = "We recommend keeping pdf2docx as the default phase-1 engine while reserving workdir and timeout parameters on the converter interface for optional phase-2 backends.";
    assert!(needs_human_decoding(english_prose, PromptLocale::ZhCn, &[]));
    assert!(!needs_human_decoding(english_prose, PromptLocale::EnUs, &[]));
}

#[test]
fn build_huddle_synthesis_input_inlines_opening_chat_working_docs_and_raw_draft() {
    let mut opening_meta = Map::new();
    opening_meta.insert("is_huddle_opening".into(), json!(true));
    let messages = vec![
        Message {
            id: 10,
            room_id: "h1".into(),
            sender_type: "agent".into(),
            sender_id: "ag_4".into(),
            sender_name: "开发专家".into(),
            content: "[TOPIC] 转换内核选型".into(),
            attachments: vec![],
            mentions: vec![],
            meta: opening_meta,
            created_at: 1.0,
        },
        Message {
            id: 11,
            room_id: "h1".into(),
            sender_type: "agent".into(),
            sender_id: "ag_5".into(),
            sender_name: "开发老王".into(),
            content: "REF:#6\nPOS: pdf2docx default".into(),
            attachments: vec![],
            mentions: vec![],
            meta: Map::new(),
            created_at: 2.0,
        },
    ];
    let docs = vec![
        RoomDoc {
            id: 7,
            room_id: "h1".into(),
            title: "Lead delta notes".into(),
            category: "note".into(),
            summary: "delta".into(),
            content: "DOC7_RESERVE_WORKDIR_AND_TIMEOUT".into(),
            author_agent_id: "ag_4".into(),
            author_name: "开发专家".into(),
            source_msg_id: Some(12),
            parent_doc_id: Some(6),
            relation: "review".into(),
            version: 1,
            promoted_project_doc_id: None,
            promoted_version: 0,
            created_at: 3.0,
            updated_at: 3.0,
        },
        RoomDoc {
            id: 6,
            room_id: "h1".into(),
            title: "Peer kernel analysis".into(),
            category: "decision".into(),
            summary: "kernel".into(),
            content: "DOC6_IN_PROCESS_REPRODUCIBILITY".into(),
            author_agent_id: "ag_5".into(),
            author_name: "开发老王".into(),
            source_msg_id: Some(11),
            parent_doc_id: None,
            relation: String::new(),
            version: 1,
            promoted_project_doc_id: None,
            promoted_version: 0,
            created_at: 2.0,
            updated_at: 2.0,
        },
    ];

    let input = build_huddle_synthesis_input(
        &messages,
        &docs,
        Some("REF:#7 raw shorthand draft"),
        PromptLocale::ZhCn,
    );
    assert!(input.contains("转换内核选型"));
    assert!(input.contains("REF:#6"));
    assert!(input.contains("DOC6_IN_PROCESS_REPRODUCIBILITY"));
    assert!(input.contains("DOC7_RESERVE_WORKDIR_AND_TIMEOUT"));
    assert!(input.contains("REF:#7 raw shorthand draft"));
    // Working docs are ordered chronologically (#6 before #7) for coherent decoding.
    assert!(input.find("DOC6_IN_PROCESS_REPRODUCIBILITY").unwrap() < input.find("DOC7_RESERVE_WORKDIR_AND_TIMEOUT").unwrap());
}

#[test]
fn huddle_conclusion_protects_main_group_focus_unless_explicit_agent_handoff() {
    // Plain executive report (no [NEXT]) -> NEVER wakes Group Admin.
    assert_eq!(
        should_resume_parent_admin_after_huddle(
            "已完成方案与开发的跨角色对齐，推荐采用路线 B。",
        ),
        (false, String::new())
    );

    // NEED_HUMAN report (even if it mentions another role in [NEXT]) -> NEVER wakes Group Admin.
    assert_eq!(
        should_resume_parent_admin_after_huddle(
            "请拍板路线 A 或 B。\n【结论: NEED_HUMAN】\n[NEXT: @开发专家 拍板后实施]",
        ),
        (false, String::new())
    );

    // Explicit [WAIT_USER] token -> NEVER wakes Group Admin.
    assert_eq!(
        should_resume_parent_admin_after_huddle(
            "方案已整理完毕，请确认。\n[WAIT_USER]",
        ),
        (false, String::new())
    );

    // Explicit downstream agent [NEXT] without NEED_HUMAN -> resumes Group Admin cleanly.
    let (resume, hint) = should_resume_parent_admin_after_huddle(
        "已完成架构与接口对齐。\n[NEXT: @审查专家 评审接口安全边界]",
    );
    assert!(resume);
    assert!(hint.contains("审查专家"));
}

#[test]
fn attach_huddle_conclusion_routing_meta_persists_status_summary_and_rendered_next_hint() {
    let members: Vec<RoomMember> = vec![serde_json::from_value(json!({
        "id": "ag_4",
        "name": "开发专家",
        "title": "execution",
        "personality": "",
        "avatar_emoji": "🤖",
        "avatar_color": "#1456f0",
        "provider": "codex",
        "model": "",
        "reasoning_effort": "",
        "role_prompt": "",
        "default_cwd": "",
        "sandbox_mode": "readonly",
        "enabled_skills": [],
        "created_at": 0.0,
        "updated_at": 0.0,
        "room_nickname": "",
        "display_name": "开发专家",
        "last_seen_msg_id": 0,
        "session": {
            "provider_session_id": "",
            "fork_from_session_id": "",
            "turn_count": 0,
            "status": "idle",
            "last_error": ""
        }
    }))
    .unwrap()];
    let raw = "请拍板两个小问题。\n【结论: NEED_HUMAN】\n[SUMMARY: 待用户拍板是否先画 3 张核心主屏]\n[NEXT: 待确认后交 <@ag_4> 落地]";
    let mut cmeta = Map::new();
    attach_huddle_conclusion_routing_meta(&mut cmeta, raw, &members);

    assert_eq!(
        cmeta.get("handoff_status").and_then(|v| v.as_str()),
        Some("NEED_HUMAN")
    );
    assert_eq!(
        cmeta.get("summary").and_then(|v| v.as_str()),
        Some("待用户拍板是否先画 3 张核心主屏")
    );
    assert_eq!(
        cmeta.get("next_hint").and_then(|v| v.as_str()),
        Some("待确认后交 @开发专家 落地")
    );
}
