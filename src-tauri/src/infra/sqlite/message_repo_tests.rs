use super::*;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

fn setup_room_with_db() -> (Database, String, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("one-msg-fts-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let room = room_repo
        .create(&NewRoomRecord {
            name: "FTS Test Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();
    (db, room.id, dir)
}

#[test]
fn fts5_trigram_bm25_and_short_query_and_range_and_concurrency_work() {
    let (db, room_id, dir) = setup_room_with_db();
    let repo = MessageRepo::new(db.clone());
    let room_repo = RoomRepo::new(db);
    let other_room = room_repo
        .create(&NewRoomRecord {
            name: "Other Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();

    let m1 = repo
        .add(&room_id, "user", "user", "老大", "请设计 token-meter 流式代理超时重试", &[], &[], &Map::new(), None)
        .unwrap();
    let m2 = repo
        .add(&room_id, "agent", "arch", "架构师", "已确认启用本地缓存并支持 SSE 透传", &[], &[], &Map::new(), None)
        .unwrap();
    let m3 = repo
        .add(&room_id, "agent", "rev", "审查官", "注意检查空指针边界", &[], &[], &Map::new(), None)
        .unwrap();
    // Insert matching text into another room to prove strict room isolation
    repo.add(&other_room.id, "user", "user", "老大", "token-meter 隔离校验", &[], &[], &Map::new(), None)
        .unwrap();

    // 1. FTS5 >=3 char search (English code identifier + Chinese phrase) strictly locked to room_id
    {
        let conn = repo.db.lock();
        let fts_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH '\"token-meter\"' AND room_id = ?1",
                params![&room_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_count, 1, "FTS5 trigram MATCH must hit directly without LIKE fallback");
    }
    let hits = repo.search_room_history(&room_id, "token-meter 超时重试", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, m1.id);

    // 2. Short 2-char Chinese query falls back cleanly to LIKE
    let short_hits = repo.search_room_history(&room_id, "缓存", 10).unwrap();
    assert_eq!(short_hits.len(), 1);
    assert_eq!(short_hits[0].id, m2.id);

    // 3. Message range fetch strictly locked to room_id
    let range = repo.list_range(&room_id, m1.id, m3.id, 20).unwrap();
    assert_eq!(range.len(), 3);
    assert!(repo.list_range(&other_room.id, m1.id, m3.id, 20).unwrap().is_empty());

    // 4. Concurrent wave intervening message check
    assert!(repo.has_intervening_visible_messages(&room_id, m1.id, m3.id, "rev").unwrap());
    assert!(!repo.has_intervening_visible_messages(&room_id, m1.id, m3.id, "arch").unwrap());

    // 5. Unread catch-up excluding self-authored normal chat message `m3` still sees `m2`,
    //    while self-attributed `is_work_conclusion` and `is_huddle_conclusion` messages from
    //    ephemeral sessions MUST remain visible.
    let mut work_meta = Map::new();
    work_meta.insert("is_work_conclusion".to_string(), Value::from(true));
    work_meta.insert("work_order_id".to_string(), Value::from("wo_test_1"));
    let m_work = repo
        .add(
            &room_id,
            "agent",
            "rev",
            "审查官",
            "工作台任务已完成：验证通过",
            &[],
            &[],
            &work_meta,
            None,
        )
        .unwrap();
    let mut huddle_meta = Map::new();
    huddle_meta.insert("is_huddle_conclusion".to_string(), Value::from(true));
    huddle_meta.insert("huddle_room_id".to_string(), Value::from("rm_huddle_1"));
    let m_huddle = repo
        .add(
            &room_id,
            "agent",
            "rev",
            "审查官",
            "跨角色小群已对齐：先打通单管家闭环",
            &[],
            &[],
            &huddle_meta,
            None,
        )
        .unwrap();
    let unread_for_rev = repo
        .list_unread_visible_for_member(&room_id, m1.id, Some("rev"), 20)
        .unwrap();
    let unread_ids: Vec<i64> = unread_for_rev.iter().map(|m| m.id).collect();
    assert_eq!(
        unread_ids,
        vec![m2.id, m_work.id, m_huddle.id],
        "normal self message m3 stays skipped while self work & huddle conclusions must surface"
    );

    // 6. In-place message update (failed-turn retry) refreshes content, meta, and FTS5 index cleanly
    let mut retry_meta = Map::new();
    retry_meta.insert("hop".to_string(), Value::from(1));
    let replaced = repo
        .update_in_place(
            &room_id,
            m3.id,
            "审查官",
            "已重试成功：补齐分页对账与防重放校验",
            &[],
            &retry_meta,
        )
        .unwrap();
    assert_eq!(replaced.id, m3.id);
    assert!(replaced.content.contains("分页对账"));
    let updated_hits = repo.search_room_history(&room_id, "分页对账", 10).unwrap();
    assert_eq!(updated_hits.len(), 1);
    assert_eq!(updated_hits[0].id, m3.id);
    assert!(
        repo.search_room_history(&room_id, "缓存未设置上限", 10)
            .unwrap()
            .is_empty(),
        "old replaced text must be purged from FTS5 index"
    );

    // 7. Deleting a room cleans up its FTS5 index rows via trg_rooms_fts_delete (no orphans on cascade)
    assert!(room_repo.delete(&other_room.id).unwrap());
    {
        let conn = repo.db.lock();
        let orphan_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages_fts WHERE room_id = ?1",
                params![&other_room.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphan_count, 0, "room delete must remove FTS5 rows cleanly");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
