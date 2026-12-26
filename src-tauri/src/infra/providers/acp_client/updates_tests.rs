use super::*;
use crate::infra::providers::output_parser::has_explicit_write_denial;
use serde_json::json;

#[test]
fn acp_failed_disallowed_write_and_bash_tools_record_denied_actions() {
    let mut buf = AcpTurnBuffer::default();
    apply_acp_session_update(
        &json!({
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "c1",
                "kind": "read",
                "title": "Read missing.rs",
                "status": "failed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "Error: file not found: missing.rs" } }]
            }
        }),
        &mut buf,
    );
    assert!(buf.denied_actions.is_empty(), "unrelated file-not-found must not record denial");

    apply_acp_session_update(
        &json!({
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "c2",
                "kind": "execute",
                "title": "Bash",
                "status": "failed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "Error: Tool \"Bash\" not found" } }]
            }
        }),
        &mut buf,
    );
    assert_eq!(buf.denied_actions, vec!["Bash".to_string()]);
    assert!(!has_explicit_write_denial(&buf.denied_actions));

    apply_acp_session_update(
        &json!({
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "c3",
                "kind": "edit",
                "title": "Write",
                "status": "failed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "Error: Tool \"Write\" not found" } }]
            }
        }),
        &mut buf,
    );
    assert!(buf.denied_actions.contains(&"Write".to_string()));
    assert!(has_explicit_write_denial(&buf.denied_actions));
}
