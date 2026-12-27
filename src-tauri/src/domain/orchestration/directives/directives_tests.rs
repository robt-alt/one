use super::*;
use crate::domain::room::RoomMember;

fn mk_member(id: &str, name: &str) -> RoomMember {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "name": name,
        "title": "planning",
        "personality": "",
        "avatar_emoji": "",
        "avatar_color": "",
        "provider": "test",
        "model": "",
        "reasoning_effort": "",
        "sandbox_mode": "readonly",
        "role_prompt": "",
        "default_cwd": "",
        "enabled_skills": [],
        "created_at": 0.0,
        "updated_at": 0.0,
        "room_nickname": "",
        "display_name": name,
        "last_seen_msg_id": 0,
        "session": {
            "provider_session_id": "",
            "fork_from_session_id": "",
            "turn_count": 0,
            "status": "idle",
            "last_error": ""
        }
    }))
    .expect("valid test RoomMember")
}

#[test]
fn extract_goal_directive_handles_canonical_tags_fences_and_empty_tokens() {
    let reply = "好的，我先梳理分页 XML 拉取方案。\n[GOAL: 政府书库 XML 同步与 Word 导出]";
    assert_eq!(
        extract_goal_directive(reply).as_deref(),
        Some("政府书库 XML 同步与 Word 导出")
    );

    let keyed = "开始设计。\n[GOAL: goal=登录页权限控制]";
    assert_eq!(extract_goal_directive(keyed).as_deref(), Some("登录页权限控制"));

    let fenced = "示例：\n```\n[GOAL: 假目标不应被提取]\n```\n正文而已。";
    assert_eq!(extract_goal_directive(fenced), None);

    assert_eq!(extract_goal_directive("[GOAL: none]"), None);
    assert_eq!(extract_goal_directive("[GOAL: null]"), None);
    assert_eq!(extract_goal_directive("[GOAL: -]"), None);
}

#[test]
fn extract_goal_shift_directive_supports_canonical_kv_positional_and_empty_goal() {
    let kv = "[GOAL_SHIFT: new_goal=Auth RBAC | reason=Unrelated to XML sync]";
    assert_eq!(
        extract_goal_shift_directive(kv),
        Some(GoalShiftDirective {
            new_goal: "Auth RBAC".to_string(),
            reason: "Unrelated to XML sync".to_string(),
        })
    );

    let positional = "[GOAL_SHIFT: 支付模块重构 | 用户切换到新需求]";
    assert_eq!(
        extract_goal_shift_directive(positional),
        Some(GoalShiftDirective {
            new_goal: "支付模块重构".to_string(),
            reason: "用户切换到新需求".to_string(),
        })
    );

    let abandon = "[GOAL_SHIFT: new_goal= | reason=User paused current goal]";
    assert_eq!(
        extract_goal_shift_directive(abandon),
        Some(GoalShiftDirective {
            new_goal: String::new(),
            reason: "User paused current goal".to_string(),
        })
    );

    let fenced = "```\n[GOAL_SHIFT: new_goal=X | reason=Y]\n```";
    assert_eq!(extract_goal_shift_directive(fenced), None);

    let only_shift = "[GOAL_SHIFT: new_goal=登录页 | reason=独立新任务]";
    assert!(strip_self_directives_allow_empty(only_shift).is_empty());
    assert!(sanitize_stream_preview("[GOAL_SHIFT: new_goal=登录页", &["方案专家"], "规划与方案").is_empty());
}

#[test]
fn parses_canonical_handoff_card_directives_with_docs() {
    let card = "已完成方案初稿。\n[HANDOFF: to=@ag_3|task=评审接口安全边界|provided=SM4-GCM方案;XML数据模型|docs=#1, #2]\n[SUMMARY: 提交方案交审核专家评审]";
    let parsed = extract_handoff_card_directive(card).expect("handoff parsed");
    assert_eq!(parsed.to_raw, vec!["ag_3"]);
    assert_eq!(parsed.task, "评审接口安全边界");
    assert_eq!(parsed.provided, vec!["SM4-GCM方案", "XML数据模型"]);
    assert_eq!(parsed.room_doc_ids, vec![1, 2]);

    let multi = "[HANDOFF: to=@ag_3,@ag_4|task=Review auth contract|provided=Updated OpenAPI spec;Added error codes|docs=#4]";
    let parsed_multi = extract_handoff_card_directive(multi).expect("multi handoff parsed");
    assert_eq!(parsed_multi.to_raw, vec!["ag_3", "ag_4"]);
    assert_eq!(parsed_multi.task, "Review auth contract");
    assert_eq!(parsed_multi.room_doc_ids, vec![4]);

    let two_lines = "审查完成。\n\
        [HANDOFF: to=@ag_7|task=按 #40 出四屏原型|provided=不阻塞出图|docs=#40]\n\
        [HANDOFF: to=@ag_2|task=升版 #36 至 v2.1|provided=2 项 P1 裁定|docs=#36,#41]";
    let parsed_merged = extract_handoff_card_directive(two_lines).expect("merged handoff parsed");
    assert_eq!(parsed_merged.to_raw, vec!["ag_7", "ag_2"]);
    assert!(parsed_merged.task.contains("@ag_7：按 #40 出四屏原型"));
    assert!(parsed_merged.task.contains("@ag_2：升版 #36 至 v2.1"));
    assert_eq!(parsed_merged.room_doc_ids, vec![40, 36, 41]);
}

#[test]
fn extracts_and_strips_canonical_room_doc_with_nested_fences_and_tables() {
    let raw = r#"已整理接口加解密方案。

[ROOM_DOC: title=接口安全加解密方案|category=design|summary=SM4-GCM+SM3 方案]
# 一、算法选型

| 维度 | 算法 |
| --- | --- |
| 对称加密 | SM4-GCM |

```java
public class Sm4Cipher {
    // nested code block inside room doc must stay intact
}
```
[/ROOM_DOC]

[SUMMARY: 敲定接口加解密方案并写入群文档]
[NEXT: @ag_3 评审方案]"#;

    let docs = extract_room_doc_directives(raw);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].doc_id, None);
    assert_eq!(docs[0].title, "接口安全加解密方案");
    assert_eq!(docs[0].category.as_deref(), Some("design"));
    assert_eq!(docs[0].summary.as_deref(), Some("SM4-GCM+SM3 方案"));
    assert!(docs[0].content.contains("public class Sm4Cipher"));
    assert!(docs[0].content.contains("| 对称加密 | SM4-GCM |"));

    let stripped = strip_room_doc_blocks(raw);
    assert!(stripped.contains("已整理接口加解密方案"));
    assert!(!stripped.contains("public class Sm4Cipher"));
    assert!(stripped.contains("[SUMMARY:"));
}

#[test]
fn extracts_room_doc_update_and_tolerates_missing_closing_tag() {
    let raw = r#"已按评审意见补充防重放校验。

[ROOM_DOC: id=3|title=接口安全加解密方案|summary=补充防重放校验]
# 修订正文
增加 5 分钟时间戳窗口与 Redis nonce 去重。
[SUMMARY: 补充防重放机制升级群文档 v2]"#;

    let docs = extract_room_doc_directives(raw);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].doc_id, Some(3));
    assert_eq!(docs[0].title, "接口安全加解密方案");
    assert!(!docs[0].content.contains("[SUMMARY:"));

    let stripped = strip_room_doc_blocks(raw);
    assert!(stripped.contains("已按评审意见补充"));
    assert!(!stripped.contains("Redis nonce 去重"));
    assert!(stripped.contains("[SUMMARY:"));

    assert_eq!(extract_read_room_doc_ids("[READ_ROOM_DOC: #2, #5]", 5), vec![2, 5]);
    assert!(has_streaming_room_doc_block("要点总结\n[ROOM_DOC: title=测试]\n正文写到一半"));
    assert!(!has_streaming_room_doc_block(
        "要点总结\n[ROOM_DOC: title=测试]\n完整正文\n[/ROOM_DOC]"
    ));
}

#[test]
fn key_mentions_and_structured_status_tags_parse_cleanly() {
    let members = vec![
        mk_member("ag_1", "方案专家"),
        mk_member("ag_10", "架构十号"),
        mk_member("ag_3", "审核专家"),
    ];

    let ids = extract_mentions(
        "@ag_1 is requested to revise the plan, then hand off to <@ag_3> (ignore user@ag_10.com)",
        &members,
        "",
        false,
    );
    assert_eq!(ids, vec!["ag_1".to_string(), "ag_3".to_string()]);

    let id10 = extract_mentions("ask @ag_10 for review", &members, "", false);
    assert_eq!(id10, vec!["ag_10".to_string()]);

    let rendered = render_member_key_mentions(
        "Ask @ag_1 and <@ag_3> (and @ag_1 方案专家) to sync with @ag_10.\nEmail: dev@ag_1.com\n```\n@ag_1 inside code\n```",
        &members,
    );
    assert_eq!(
        rendered,
        "Ask @方案专家 and @审核专家 (and @方案专家) to sync with @架构十号.\nEmail: dev@ag_1.com\n```\n@ag_1 inside code\n```"
    );

    assert_eq!(
        extract_handoff_status("【Verdict: APPROVED】 (conditions: P0 items 1, 2)"),
        "APPROVED"
    );
    assert_eq!(
        extract_handoff_status("【Conclusion: BLOCK】 missing error handling"),
        "BLOCK"
    );
    assert_eq!(extract_handoff_status("[VERDICT: need_human]"), "NEED_HUMAN");
    assert_eq!(extract_handoff_status("请登录确认。\n[WAIT_USER]"), "NEED_HUMAN");
    assert_eq!(
        extract_handoff_status("请点击连接插件。\n[WAIT_USER: browser connect]"),
        "NEED_HUMAN"
    );
}

#[test]
fn extract_mentions_preserves_text_appearance_order_for_lead_selection() {
    let members = vec![
        mk_member("ag_2", "方案专家"),
        mk_member("ag_3", "审核专家"),
        mk_member("ag_7", "设计小芳"),
    ];
    // Even though `ag_2` appears before `ag_7` in the roster, mentioning `@设计小芳` first
    // must keep `ag_7` at index 0 so she leads and `ag_2` comments second.
    let ids = extract_mentions(
        "由@设计小芳联动@方案专家并请@审核专家把关",
        &members,
        "",
        false,
    );
    assert_eq!(
        ids,
        vec!["ag_7".to_string(), "ag_2".to_string(), "ag_3".to_string()]
    );
}
