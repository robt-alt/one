use super::*;
use crate::domain::activity::StepKind;
use crate::infra::providers::stream_decoder::decode_acp_tool_update;

fn sample_mount() -> PlatformMcpMount {
    PlatformMcpMount {
        server_name: "one".to_string(),
        url: "http://127.0.0.1:12345/mcp".to_string(),
        allowed_tools: vec![
            "write_room_doc".to_string(),
            "handoff_to_member".to_string(),
        ],
    }
}

fn standard_options() -> Value {
    json!([
        { "optionId": "allow_1", "kind": "allow_once" },
        { "optionId": "reject_1", "kind": "reject_once" }
    ])
}

#[test]
fn agy_execute_kind_mcp_tool_is_allowed_in_readonly_while_shell_and_foreign_mcp_stay_blocked() {
    let mount = sample_mount();

    // 1. Real Agy payload: kind="execute" + title="MCP Tool write_room_doc"
    let agy_doc = json!({
        "toolCall": {
            "kind": "execute",
            "title": "MCP Tool write_room_doc",
            "rawInput": { "title": "方案", "content": "# 正文" }
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&agy_doc, "readonly", Some(&mount))["outcome"]["optionId"],
        "allow_1"
    );
    assert!(!should_prompt_acp_permission(
        &agy_doc,
        RuntimePermissionMode::Supervised,
        Some(&mount),
        None,
    ));

    // 2. Server-prefixed MCP wrapper: "MCP Tool one/handoff_to_member"
    let agy_handoff = json!({
        "toolCall": {
            "kind": "execute",
            "title": "MCP Tool one/handoff_to_member"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&agy_handoff, "readonly", Some(&mount))["outcome"]["optionId"],
        "allow_1"
    );

    // 3. T-P0-06: Unauthorized external MCP tools MUST be rejected in strict ReadOnly mode
    //    (only explicitly authorized One Platform MCP and pure read/search/fetch kinds pass),
    //    and Supervised mode continues to prompt for non-One MCP tools.
    let external_prefix = json!({
        "toolCall": {
            "kind": "execute",
            "title": "MCP Tool other/search_docs"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&external_prefix, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );
    assert!(should_prompt_acp_permission(
        &external_prefix,
        RuntimePermissionMode::Supervised,
        Some(&mount),
        None,
    ));

    let external_server_field = json!({
        "toolCall": {
            "kind": "execute",
            "serverName": "github",
            "title": "MCP Tool list_issues"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&external_server_field, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );

    let web_fetch = json!({
        "toolCall": {
            "kind": "fetch",
            "title": "Fetch https://raw.githubusercontent.com/ArtifexSoftware/pdf2docx/master/README.md"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&web_fetch, "readonly", Some(&mount))["outcome"]["optionId"],
        "allow_1"
    );
    assert!(!should_prompt_acp_permission(
        &web_fetch,
        RuntimePermissionMode::ReadOnly,
        Some(&mount),
        None,
    ));

    // 4. Shell command spoofing MCP title MUST be rejected
    let spoofed_shell = json!({
        "toolCall": {
            "kind": "execute",
            "title": "MCP Tool write_room_doc",
            "rawInput": { "command": "rm -rf /tmp/evil" }
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&spoofed_shell, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );

    // 5. Bare execute title without MCP marker or One server namespace MUST be rejected
    let bare_exec = json!({
        "toolCall": {
            "kind": "execute",
            "title": "write_room_doc"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&bare_exec, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );

    // 6. File edit kind MUST be rejected even with MCP title
    let file_edit = json!({
        "toolCall": {
            "kind": "edit",
            "title": "MCP Tool write_room_doc"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&file_edit, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );

    // 7. Non-ASCII UTF-8 title must never panic on prefix check
    let utf8_exec = json!({
        "toolCall": {
            "kind": "execute",
            "title": "运行本地测试脚本"
        },
        "options": standard_options()
    });
    assert_eq!(
        select_permission_outcome_with_mcp(&utf8_exec, "readonly", Some(&mount))["outcome"]["optionId"],
        "reject_1"
    );

    // 8. Step decoder classifies Agy's `execute` + `MCP Tool ...` as StepKind::Mcp
    let mut steps = Vec::new();
    let step = decode_acp_tool_update(
        &json!({
            "toolCallId": "call_1",
            "kind": "execute",
            "title": "MCP Tool write_room_doc",
            "status": "completed"
        }),
        &mut steps,
    )
    .unwrap();
    assert_eq!(step.kind, StepKind::Mcp);
    assert!(step.command.is_empty());
}

#[test]
fn approved_work_order_auto_allows_shell_without_keyword_blacklist_and_enables_host_session_grants() {
    let mount = sample_mount();
    let work_ctx = RuntimeInteractionContext {
        provider_id: "agy".to_string(),
        agent_id: "ag_7".to_string(),
        agent_name: "设计小芳".to_string(),
        room_id: "rm_1".to_string(),
        order_id: "wo_650fd14ee3".to_string(),
        unit_id: "wu_a19be86bdb".to_string(),
    };
    let chat_ctx = RuntimeInteractionContext {
        provider_id: "agy".to_string(),
        agent_id: "ag_7".to_string(),
        agent_name: "设计小芳".to_string(),
        room_id: "rm_1".to_string(),
        order_id: String::new(),
        unit_id: String::new(),
    };

    // 1. Shell commands inside an approved WorkOrder (`safe`) auto-run without static keyword filtering,
    //    including container inspection touching `/etc/nginx/...` and routine checks.
    for cmd in [
        "ps aux | grep -i penpot || true\nlsof -nP -iTCP -sTCP:LISTEN",
        "curl -sI http://localhost:9001/font.ttf | head -n 10 && docker exec penpot-penpot-frontend-1 sh -c 'grep -n internal/gfonts /etc/nginx/nginx.conf 2>/dev/null'",
    ] {
        let shell_req = json!({
            "toolCall": {
                "kind": "execute",
                "title": "Run shell command",
                "rawInput": { "command": cmd }
            },
            "options": standard_options()
        });
        assert!(
            !should_prompt_acp_permission(
                &shell_req,
                RuntimePermissionMode::SandboxAskEscalation,
                Some(&mount),
                Some(&work_ctx),
            ),
            "approved WorkOrder shell command must run without static-rule interruption: {cmd}"
        );
        // Same command in Supervised mode or unapproved chat `safe` still prompts WITH host AllowSession!
        assert!(should_prompt_acp_permission(
            &shell_req,
            RuntimePermissionMode::Supervised,
            Some(&mount),
            Some(&work_ctx),
        ));
        assert!(should_prompt_acp_permission(
            &shell_req,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&chat_ctx),
        ));
        let built = build_acp_interaction_request(&shell_req, Some(&work_ctx));
        assert!(
            built.allow_session_option,
            "host-managed AllowSession must be available even when agy only advertises allow_once"
        );
    }

    // 2. File delete/move/fetch inside an approved WorkOrder (`safe`) also auto-run smoothly.
    for kind in ["delete", "move", "fetch"] {
        let req = json!({
            "toolCall": {
                "kind": kind,
                "title": format!("{kind} item")
            },
            "options": standard_options()
        });
        assert!(!should_prompt_acp_permission(
            &req,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&work_ctx),
        ));
    }

    // 3. External 3rd-party MCP inside an approved WorkOrder (`safe`) prompts ONCE with host AllowSession!
    let penpot_mcp = json!({
        "toolCall": {
            "kind": "execute",
            "title": "MCP Tool penpot/execute_code",
            "rawInput": { "code": "return penpot.currentFile.name;" }
        },
        "options": standard_options()
    });
    assert!(should_prompt_acp_permission(
        &penpot_mcp,
        RuntimePermissionMode::SandboxAskEscalation,
        Some(&mount),
        Some(&work_ctx),
    ));
    let mcp_req = build_acp_interaction_request(&penpot_mcp, Some(&work_ctx));
    assert!(mcp_req.allow_session_option);
}
