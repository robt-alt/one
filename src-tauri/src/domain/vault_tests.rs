use super::*;

fn mk_mem(id: &str, status: &str, title: &str, content: &str) -> Memory {
    Memory {
        id: id.to_string(),
        scope: "project".to_string(),
        agent_id: None,
        space_id: "space_default".to_string(),
        root_workspace_id: "ws_1".to_string(),
        status: status.to_string(),
        source_kind: "critique".to_string(),
        evidence_count: 1,
        evidence_refs: vec![],
        title: title.to_string(),
        content: content.to_string(),
        source_room_id: None,
        source_msg_id: None,
        tags: vec![],
        linked_skill_id: String::new(),
        linked_skill_name: String::new(),
        enabled: status == "approved",
        created_at: 100.0,
        updated_at: 100.0,
    }
}

#[test]
fn dedup_blocks_dismissed_blacklist_reinforces_active_and_accepts_novel_lessons() {
    let pool = vec![
        mk_mem(
            "mem_dismissed",
            "dismissed",
            "禁用全局颜色变量覆盖",
            "不要在局部样式中覆盖全局主题颜色变量，保持默认样式即可。",
        ),
        mk_mem(
            "mem_approved",
            "approved",
            "SQLite FTS5 trigram 查询禁止表别名",
            "执行 SQLite FTS5 trigram 虚拟表 MATCH 与 bm25 查询时不能给虚拟表起别名，且不可同时开启 detail=column。",
        ),
    ];

    // 1. Near-duplicate of dismissed lesson -> silently blocked
    let blocked = evaluate_memory_dedup(
        "避免在局部样式里覆盖全局主题颜色变量",
        "局部组件样式不要覆盖全局主题颜色变量，保持默认主题样式。",
        &pool,
    );
    assert!(
        matches!(blocked, MemoryDedupDecision::BlockedByDismissed { ref matched_id, .. } if matched_id == "mem_dismissed"),
        "expected BlockedByDismissed, got {blocked:?}"
    );

    // 2. Near-duplicate (or concise subset) of approved lesson -> reinforces evidence_count instead of duplicating
    let reinforce = evaluate_memory_dedup(
        "FTS5 trigram 查询不要用表别名",
        "SQLite FTS5 trigram 虚拟表执行 MATCH 和 bm25 查询时禁止加表别名。",
        &pool,
    );
    assert!(
        matches!(reinforce, MemoryDedupDecision::ReinforceExisting { ref matched_id, .. } if matched_id == "mem_approved"),
        "expected ReinforceExisting, got {reinforce:?}"
    );

    // 3. Genuinely novel technical pitfall -> accepted as new pending candidate
    let novel = evaluate_memory_dedup(
        "支付回调验签必须使用常量时间比较",
        "Webhook HMAC-SHA256 验签切勿使用普通字符串 == 对比，需采用恒定时间比较函数防止时序侧信道攻击。",
        &pool,
    );
    assert_eq!(novel, MemoryDedupDecision::InsertNewPending);
}

#[test]
fn parses_distilled_lessons_json_and_ignores_empty_or_trivial_items() {
    let raw = r#"```json
        {
          "lessons": [
            {
              "title": "子进程取消需启用 kill_on_drop",
              "content": "后台 CLI 协程通过 tokio::select 取消时必须为 Command 设置 kill_on_drop(true)，避免孤儿子进程占满底座配额。",
              "tags": ["concurrency", "cli"]
            },
            { "title": "短", "content": "太短被过滤" }
          ]
        }
        ```"#;
    let parsed = parse_distilled_lessons_output(raw);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].title, "子进程取消需启用 kill_on_drop");
    assert_eq!(parsed[0].tags, vec!["concurrency".to_string(), "cli".to_string()]);

    assert!(parse_distilled_lessons_output(r#"{"lessons":[]}"#).is_empty());
}
