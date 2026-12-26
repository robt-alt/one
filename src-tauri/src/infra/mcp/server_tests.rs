use super::*;
use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::infra::mcp::types::{
    McpHuddleOpenRequest, McpReviewVerdict, McpToolAnnotations, McpWrittenRoomDoc,
};

struct SideEffectTestGroup;

impl PlatformToolGroup for SideEffectTestGroup {
    fn list_tools(&self, _scope: &McpTurnScope) -> Vec<McpToolSpec> {
        vec![
            McpToolSpec {
                name: "test_write_doc",
                description: "write room doc",
                input_schema: json!({ "type": "object" }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
            McpToolSpec {
                name: "test_read_doc",
                description: "read room doc",
                input_schema: json!({ "type": "object" }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: "test_handoff",
                description: "handoff with auto-link",
                input_schema: json!({ "type": "object" }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
            McpToolSpec {
                name: "test_open_huddle",
                description: "open huddle once per turn",
                input_schema: json!({ "type": "object" }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
            McpToolSpec {
                name: "test_conclude_and_verdict",
                description: "conclude huddle and submit review verdict",
                input_schema: json!({ "type": "object" }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
        ]
    }

    fn call_tool(
        &self,
        tool_name: &str,
        _args: &Map<String, Value>,
        _scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "test_write_doc" => {
                effects.push_written_room_doc(McpWrittenRoomDoc {
                    id: 3,
                    title: "PDF 转 Word 实施方案".to_string(),
                    category: "design".to_string(),
                    summary: "CLI 一期方案".to_string(),
                    version: 1,
                    action: "created".to_string(),
                });
                Some(Ok("wrote doc #3".to_string()))
            }
            "test_read_doc" => {
                effects.push_fetched_room_doc(3, "PDF 转 Word 实施方案".to_string(), 1);
                Some(Ok("read doc #3".to_string()))
            }
            "test_handoff" => {
                let docs: Vec<HandoffDocRef> = effects
                    .written_room_docs
                    .iter()
                    .map(|d| HandoffDocRef {
                        id: d.id,
                        title: d.title.clone(),
                        version: d.version,
                    })
                    .collect();
                let linked_count = docs.len();
                effects.handoff_card = Some(HandoffCard {
                    to_agent_ids: vec!["ag_rev".to_string()],
                    to_names: vec!["审核专家".to_string()],
                    task: "评审群文档 #3".to_string(),
                    provided: vec!["实施方案 v1".to_string()],
                    room_docs: docs,
                });
                Some(Ok(format!("handoff linked={linked_count}")))
            }
            "test_open_huddle" => {
                if effects.opened_huddle.is_some() {
                    return Some(Err("already opened".to_string()));
                }
                effects.opened_huddle = Some(McpHuddleOpenRequest {
                    title: "PDF 解析选型讨论".to_string(),
                    brief: "对比 pdf2docx 与 PyMuPDF".to_string(),
                    member_names: vec!["ag_6".to_string()],
                    ..Default::default()
                });
                Some(Ok("huddle requested".to_string()))
            }
            "test_conclude_and_verdict" => {
                effects.concluded_huddle = Some("达成统一方案".to_string());
                effects.review_verdict = Some(McpReviewVerdict {
                    verdict: "approved".to_string(),
                    summary: "单测全绿".to_string(),
                    target_unit_ids: vec![],
                    checks_run: vec!["cargo test".to_string()],
                    blocker_role: String::new(),
                });
                Some(Ok("recorded".to_string()))
            }
            _ => None,
        }
    }
}

fn post_mcp_in_memory(
    token: &str,
    groups: &[Arc<dyn PlatformToolGroup>],
    turns: &StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>,
    url: &str,
    body: &Value,
) -> (u16, String) {
    let rest = url.strip_prefix("http://").expect("http url");
    let (addr, path_and_query) = rest.split_once('/').expect("url path");
    let payload = body.to_string();
    let req = format!(
        "POST /{path_and_query} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let mut reader = std::io::Cursor::new(req.into_bytes());
    let mut out = Vec::new();
    handle_http_exchange(&mut reader, &mut out, token, groups, turns);
    let raw = String::from_utf8(out).expect("utf8 http response");
    let (head, resp_body) = raw.split_once("\r\n\r\n").expect("http separator");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("http status code");
    (status, resp_body.to_string())
}

fn rpc_call_tool(id: i64, name: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": {}
        }
    })
}

#[test]
fn http_mcp_turn_persists_all_effects_and_shares_state_across_calls() {
    let groups: Vec<Arc<dyn PlatformToolGroup>> = vec![Arc::new(SideEffectTestGroup)];
    let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
        Arc::new(StdMutex::new(HashMap::new()));
    let token = "test_secret_token";
    let scope = McpTurnScope {
        turn_key: "turn_e2e_1".to_string(),
        room_id: "rm_test".to_string(),
        agent_id: "ag_arch".to_string(),
        agent_name: "方案专家".to_string(),
        is_group_chat: true,
        allow_room_docs: true,
        allow_handoff: true,
        allow_open_huddle: true,
        allow_conclude_huddle: true,
        allow_review_verdict: true,
        ..Default::default()
    };
    let url = format!(
        "http://127.0.0.1:0/mcp?token={}&turn={}",
        percent_encode(token),
        percent_encode(&scope.turn_key)
    );
    turns.lock().unwrap().insert(
        scope.turn_key.clone(),
        Arc::new(StdMutex::new(RegisteredTurn {
            scope: scope.clone(),
            effects: McpTurnEffects::default(),
            lease_id: 1,
            active: true,
        })),
    );
    let scoped = collect_scoped_tools(&groups, &scope);
    let lease = McpTurnLease {
        turns: turns.clone(),
        turn_key: scope.turn_key.clone(),
        lease_id: 1,
        persistent_slot: false,
        mount: PlatformMcpMount {
            server_name: ONE_MCP_SERVER_NAME.to_string(),
            url: url.clone(),
            allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
        },
        tool_catalog: scoped
            .iter()
            .map(|s| (s.name.to_string(), s.one_line_summary()))
            .collect(),
        consumed: false,
    };
    assert_eq!(lease.tool_catalog().len(), 5);

    let (s1, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(1, "test_write_doc"));
    assert_eq!(s1, 200);

    let (s2, b2) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(2, "test_handoff"));
    assert_eq!(s2, 200);
    // Proves call #2 saw `written_room_docs` populated by call #1 on the same turn lease.
    assert!(b2.contains("handoff linked=1"), "response was: {b2}");

    let (s3, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(3, "test_read_doc"));
    assert_eq!(s3, 200);

    let (s4, b4) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(4, "test_open_huddle"));
    assert_eq!(s4, 200);
    assert!(b4.contains("huddle requested"), "response was: {b4}");

    // Second `open_role_huddle` in the same turn must observe `opened_huddle.is_some()`.
    let (s5, b5) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(5, "test_open_huddle"));
    assert_eq!(s5, 200);
    assert!(b5.contains("already opened"), "response was: {b5}");

    let (s6, _) = post_mcp_in_memory(
        token,
        &groups,
        &turns,
        &url,
        &rpc_call_tool(6, "test_conclude_and_verdict"),
    );
    assert_eq!(s6, 200);

    let effects = lease.finish();
    assert_eq!(effects.written_room_docs.len(), 1);
    assert_eq!(effects.written_room_docs[0].id, 3);
    assert_eq!(effects.fetched_room_docs.len(), 1);
    assert_eq!(effects.fetched_room_docs[0].0, 3);

    let card = effects.handoff_card.expect("handoff_card must survive finish");
    assert_eq!(card.to_agent_ids, vec!["ag_rev"]);
    assert_eq!(card.room_docs.len(), 1);
    assert_eq!(card.room_docs[0].id, 3);

    let huddle = effects
        .opened_huddle
        .expect("opened_huddle must survive finish");
    assert_eq!(huddle.title, "PDF 解析选型讨论");
    assert_eq!(effects.concluded_huddle.as_deref(), Some("达成统一方案"));

    let verdict = effects
        .review_verdict
        .expect("review_verdict must survive finish");
    assert_eq!(verdict.verdict, "approved");

    // Expired turn must immediately reject subsequent calls.
    let (s7, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(7, "test_write_doc"));
    assert_eq!(s7, 401);
}

#[test]
fn persistent_slot_stays_dormant_between_turns_and_blocks_tool_calls() {
    let groups: Vec<Arc<dyn PlatformToolGroup>> = vec![Arc::new(SideEffectTestGroup)];
    let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
        Arc::new(StdMutex::new(HashMap::new()));
    let token = "slot_secret_token";
    let slot_key = "slot:chat:rm_1:ag_1".to_string();
    let scope = McpTurnScope {
        turn_key: slot_key.clone(),
        room_id: "rm_1".to_string(),
        agent_id: "ag_1".to_string(),
        agent_name: "方案专家".to_string(),
        is_group_chat: true,
        allow_room_docs: true,
        ..Default::default()
    };
    let url = format!(
        "http://127.0.0.1:0/mcp?token={}&turn={}",
        percent_encode(token),
        percent_encode(&slot_key)
    );
    turns.lock().unwrap().insert(
        slot_key.clone(),
        Arc::new(StdMutex::new(RegisteredTurn {
            scope: scope.clone(),
            effects: McpTurnEffects::default(),
            lease_id: 1,
            active: true,
        })),
    );
    let scoped = collect_scoped_tools(&groups, &scope);
    let lease1 = McpTurnLease {
        turns: turns.clone(),
        turn_key: slot_key.clone(),
        lease_id: 1,
        persistent_slot: true,
        mount: PlatformMcpMount {
            server_name: ONE_MCP_SERVER_NAME.to_string(),
            url: url.clone(),
            allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
        },
        tool_catalog: scoped
            .iter()
            .map(|s| (s.name.to_string(), s.one_line_summary()))
            .collect(),
        consumed: false,
    };

    // Turn 1 active: tool call works
    let (st1, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(1, "test_write_doc"));
    assert_eq!(st1, 200);
    let fx1 = lease1.finish();
    assert_eq!(fx1.written_room_docs.len(), 1);

    // Between turns (dormant): ping & tools/list succeed (HTTP 200), tools/call rejected (-32000)
    let (st_ping, body_ping) = post_mcp_in_memory(
        token,
        &groups,
        &turns,
        &url,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    );
    assert_eq!(st_ping, 200);
    assert!(body_ping.contains("\"result\":{}"), "ping body: {body_ping}");

    let (st_list, body_list) = post_mcp_in_memory(
        token,
        &groups,
        &turns,
        &url,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    );
    assert_eq!(st_list, 200);
    assert!(body_list.contains("test_write_doc"), "list body: {body_list}");

    let (st_call, body_call) =
        post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(4, "test_write_doc"));
    assert_eq!(st_call, 200);
    assert!(body_call.contains("-32000") && body_call.contains("Turn is not active"), "dormant call body: {body_call}");

    // Reactivate for Turn 2 on the exact same slot URL
    {
        let entry = turns.lock().unwrap().get(&slot_key).cloned().unwrap();
        let mut g = entry.lock().unwrap();
        g.lease_id = 2;
        g.active = true;
        g.effects = McpTurnEffects::default();
    }
    let lease2 = McpTurnLease {
        turns: turns.clone(),
        turn_key: slot_key.clone(),
        lease_id: 2,
        persistent_slot: true,
        mount: PlatformMcpMount {
            server_name: ONE_MCP_SERVER_NAME.to_string(),
            url: url.clone(),
            allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
        },
        tool_catalog: Vec::new(),
        consumed: false,
    };
    let (st2, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(5, "test_read_doc"));
    assert_eq!(st2, 200);
    let fx2 = lease2.finish();
    assert_eq!(fx2.written_room_docs.len(), 0);
    assert_eq!(fx2.fetched_room_docs.len(), 1);
}
