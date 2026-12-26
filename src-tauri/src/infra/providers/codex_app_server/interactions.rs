use serde_json::{json, Map, Value};
use std::collections::HashSet;

use crate::domain::activity::{now_epoch_ms, path_basename, strip_shell_wrapper};
use crate::domain::runtime_interaction::{
    is_high_risk_w4_command, ApprovalCategory, ApprovalDecision, RuntimeInteractionContext,
    RuntimeInteractionKind, RuntimeInteractionOption, RuntimeInteractionQuestion,
    RuntimeInteractionRequest, RuntimeInteractionResponse, RuntimePermissionMode,
};
use crate::shared::text::take_chars;

use super::buffer::CodexAppServerBuffer;

const PROTOCOL_ERROR_CODE: i64 = -32601;

/// Build a safe non-interactive fallback reply to any reverse `codex app-server` `ServerRequest`
/// when no interactive handler is attached or when the active permission tier auto-resolves it.
pub fn build_server_request_reply(
    method: &str,
    req_id: Value,
    sandbox_mode: &str,
) -> Value {
    let allow = RuntimePermissionMode::from_str_lossy(sandbox_mode) == RuntimePermissionMode::FullAuto;
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let decision = if allow { "accept" } else { "decline" };
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "decision": decision }
            })
        }
        "item/permissions/requestApproval" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "permissions": {} }
        }),
        "mcpServer/elicitation/request" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "action": "decline", "content": Value::Null }
        }),
        "item/tool/requestUserInput" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "answers": {} }
        }),
        "execCommandApproval" | "applyPatchApproval" => {
            let decision = if allow {
                json!("approved")
            } else {
                json!({
                    "denied": {
                        "rejection": "Interactive approval is unavailable in this non-interactive turn"
                    }
                })
            };
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "decision": decision }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": PROTOCOL_ERROR_CODE,
                "message": format!("Client method `{method}` is not supported")
            }
        }),
    }
}

fn summarize_requested_permissions(perms: &Value) -> (String, Vec<String>) {
    let mut parts: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    if perms
        .get("network")
        .and_then(|n| n.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        parts.push("Network access".to_string());
    }
    if let Some(fs) = perms.get("fileSystem") {
        if let Some(entries) = fs.get("entries").and_then(|v| v.as_array()) {
            for e in entries {
                let mode = e.get("access").and_then(|v| v.as_str()).unwrap_or("access");
                let path = e
                    .get("path")
                    .and_then(|p| {
                        p.get("path")
                            .or_else(|| p.get("pattern"))
                            .and_then(|v| v.as_str())
                    })
                    .unwrap_or("");
                if !path.is_empty() {
                    paths.push(format!("{mode}: {path}"));
                }
            }
        }
        for key in ["write", "read"] {
            if let Some(arr) = fs.get(key).and_then(|v| v.as_array()) {
                for p in arr.iter().filter_map(|v| v.as_str()) {
                    if !p.trim().is_empty() {
                        paths.push(format!("{key}: {}", p.trim()));
                    }
                }
            }
        }
        if !paths.is_empty() {
            parts.push(format!("Filesystem ({})", paths.len()));
        }
    }
    let title = if parts.is_empty() {
        "Additional runtime permissions".to_string()
    } else {
        parts.join(" · ")
    };
    (title, paths)
}

fn extract_command_text(params: &Value) -> String {
    if let Some(s) = params
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return s.to_string();
    }
    // v1 legacy `execCommandApproval` sends `command` as `string[]` argv.
    if let Some(arr) = params.get("command").and_then(|v| v.as_array()) {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            return joined.join(" ");
        }
    }
    if let Some(cmd) = params
        .get("commandActions")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|a| a.get("command").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return cmd.to_string();
    }
    String::new()
}

fn extract_legacy_patch_changes(params: &Value) -> (Vec<String>, String) {
    let mut paths: Vec<String> = Vec::new();
    let mut diffs: Vec<String> = Vec::new();
    if let Some(map) = params.get("fileChanges").and_then(|v| v.as_object()) {
        for (path, change) in map {
            if !path.trim().is_empty() {
                paths.push(path.trim().to_string());
            }
            if diffs.len() < 4 {
                let snippet = change
                    .get("unified_diff")
                    .or_else(|| change.get("content"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !snippet.is_empty() {
                    diffs.push(format!("--- {path}\n{}", take_chars(snippet, 600)));
                }
            }
        }
    }
    (paths, take_chars(&diffs.join("\n\n"), 1800))
}

fn parse_mcp_elicitation_form_questions(params: &Value) -> Vec<RuntimeInteractionQuestion> {
    let mode = params.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    if !matches!(mode, "form" | "openai/form" | "openaiForm") {
        return Vec::new();
    }
    let Some(schema_obj) = params.get("requestedSchema") else {
        return Vec::new();
    };
    let Some(props) = schema_obj.get("properties").and_then(|p| p.as_object()) else {
        return Vec::new();
    };
    let required_keys: HashSet<&str> = schema_obj
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();

    let mut questions = Vec::new();
    for key in keys {
        let Some(schema) = props.get(key).and_then(|v| v.as_object()) else {
            continue;
        };
        let header = schema
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key.as_str())
            .to_string();
        let question = schema
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(header.as_str())
            .to_string();
        let prop_type = schema.get("type").and_then(|v| v.as_str()).unwrap_or("string");
        let mut options: Vec<RuntimeInteractionOption> = Vec::new();

        if prop_type == "boolean" {
            options.push(RuntimeInteractionOption {
                label: "true".to_string(),
                description: String::new(),
            });
            options.push(RuntimeInteractionOption {
                label: "false".to_string(),
                description: String::new(),
            });
        } else if let Some(one_of) = schema.get("oneOf").and_then(|v| v.as_array()) {
            for item in one_of {
                if let Some(val) = item.get("const").and_then(|v| v.as_str()) {
                    let desc = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .filter(|t| *t != val)
                        .unwrap_or("")
                        .to_string();
                    options.push(RuntimeInteractionOption {
                        label: val.to_string(),
                        description: desc,
                    });
                }
            }
        } else if let Some(enum_vals) = schema.get("enum").and_then(|v| v.as_array()) {
            let names = schema.get("enumNames").and_then(|v| v.as_array());
            for (idx, item) in enum_vals.iter().enumerate() {
                if let Some(val) = item.as_str() {
                    let desc = names
                        .and_then(|n| n.get(idx))
                        .and_then(|v| v.as_str())
                        .filter(|t| *t != val)
                        .unwrap_or("")
                        .to_string();
                    options.push(RuntimeInteractionOption {
                        label: val.to_string(),
                        description: desc,
                    });
                }
            }
        } else if let Some(items_obj) = schema.get("items").and_then(|v| v.as_object()) {
            if let Some(any_of) = items_obj.get("anyOf").and_then(|v| v.as_array()) {
                for item in any_of {
                    if let Some(val) = item.get("const").and_then(|v| v.as_str()) {
                        let desc = item
                            .get("title")
                            .and_then(|v| v.as_str())
                            .filter(|t| *t != val)
                            .unwrap_or("")
                            .to_string();
                        options.push(RuntimeInteractionOption {
                            label: val.to_string(),
                            description: desc,
                        });
                    }
                }
            } else if let Some(enum_vals) = items_obj.get("enum").and_then(|v| v.as_array()) {
                for item in enum_vals {
                    if let Some(val) = item.as_str() {
                        options.push(RuntimeInteractionOption {
                            label: val.to_string(),
                            description: String::new(),
                        });
                    }
                }
            }
        }

        let is_secret = key.to_ascii_lowercase().contains("secret")
            || key.to_ascii_lowercase().contains("token")
            || key.to_ascii_lowercase().contains("password");
        questions.push(RuntimeInteractionQuestion {
            id: key.clone(),
            header,
            question,
            allow_other: options.is_empty(),
            is_secret,
            required: required_keys.contains(key.as_str()),
            multi_select: prop_type == "array",
            options,
        });
    }
    questions
}

pub(super) fn build_codex_interaction_request(
    method: &str,
    params: &Value,
    buf: &CodexAppServerBuffer,
    ctx: Option<&RuntimeInteractionContext>,
) -> Option<RuntimeInteractionRequest> {
    let base_provider = ctx
        .map(|c| c.provider_id.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "codex".to_string());
    let base_agent_id = ctx.map(|c| c.agent_id.clone()).unwrap_or_default();
    let base_agent_name = ctx
        .map(|c| c.agent_name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Codex".to_string());
    let base_room_id = ctx.map(|c| c.room_id.clone()).unwrap_or_default();
    let base_order_id = ctx.map(|c| c.order_id.clone()).unwrap_or_default();
    let base_unit_id = ctx.map(|c| c.unit_id.clone()).unwrap_or_default();
    let request_id = format!("ri_{}", uuid::Uuid::new_v4().simple());
    let created_at_ms = now_epoch_ms();

    match method {
        "item/commandExecution/requestApproval" | "execCommandApproval" => {
            let cmd = extract_command_text(params);
            let reason = params
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let cwd = params
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let net_summary = params.get("networkApprovalContext").and_then(|net| {
                let host = net.get("host").and_then(|v| v.as_str())?.trim();
                if host.is_empty() {
                    return None;
                }
                let proto = net
                    .get("protocol")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("network");
                Some(format!("{proto}://{host}"))
            });
            let mut summary_parts: Vec<String> = Vec::new();
            if let Some(net) = net_summary {
                summary_parts.push(net);
            }
            if !reason.is_empty() {
                summary_parts.push(reason.to_string());
            } else if !cwd.is_empty() {
                summary_parts.push(cwd.to_string());
            }
            let summary = summary_parts.join(" · ");
            let title = if !cmd.is_empty() {
                take_chars(&strip_shell_wrapper(&cmd), 140)
            } else if !summary.is_empty() {
                take_chars(&summary, 140)
            } else {
                "Command execution".to_string()
            };
            // Per Codex v2 schema, `kind: "humanCommand"` only accepts `accept`, `decline`, or `cancel`.
            // W4 high-risk commands likewise must never allow blanket session grants.
            let is_human_only = params
                .get("kind")
                .and_then(|v| v.as_str())
                .is_some_and(|k| k.eq_ignore_ascii_case("humanCommand"));
            let is_w4_cmd = !cmd.is_empty() && is_high_risk_w4_command(&cmd);
            Some(RuntimeInteractionRequest {
                request_id,
                provider_id: base_provider,
                agent_id: base_agent_id,
                agent_name: base_agent_name,
                room_id: base_room_id,
                order_id: base_order_id,
                unit_id: base_unit_id,
                kind: RuntimeInteractionKind::Approval,
                category: ApprovalCategory::Command,
                title,
                summary,
                command: cmd,
                file_paths: Vec::new(),
                diff_preview: String::new(),
                allow_session_option: !is_human_only && !is_w4_cmd,
                questions: Vec::new(),
                created_at_ms,
            })
        }
        "item/fileChange/requestApproval" | "applyPatchApproval" => {
            let grant_root = params
                .get("grantRoot")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let reason = params
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let (mut file_paths, mut diff_preview) = if method == "applyPatchApproval" {
                extract_legacy_patch_changes(params)
            } else {
                params
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .and_then(|id| buf.file_changes_by_item.get(id))
                    .cloned()
                    .unwrap_or_default()
            };
            if let Some(ref root) = grant_root {
                if !file_paths.iter().any(|p| p == root) {
                    file_paths.push(root.clone());
                }
            }
            let title = if file_paths.len() == 1 {
                path_basename(&file_paths[0])
            } else if file_paths.len() > 1 {
                format!("{} (+{})", path_basename(&file_paths[0]), file_paths.len() - 1)
            } else {
                "File modification".to_string()
            };
            if diff_preview.trim().is_empty() {
                diff_preview.clear();
            }
            Some(RuntimeInteractionRequest {
                request_id,
                provider_id: base_provider,
                agent_id: base_agent_id,
                agent_name: base_agent_name,
                room_id: base_room_id,
                order_id: base_order_id,
                unit_id: base_unit_id,
                kind: RuntimeInteractionKind::Approval,
                category: ApprovalCategory::FileChange,
                title,
                summary: reason.to_string(),
                command: String::new(),
                file_paths,
                diff_preview,
                allow_session_option: true,
                questions: Vec::new(),
                created_at_ms,
            })
        }
        "item/permissions/requestApproval" => {
            let perms = params.get("permissions").unwrap_or(&Value::Null);
            let (title, file_paths) = summarize_requested_permissions(perms);
            let reason = params
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let cwd = params
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let summary = if !reason.is_empty() {
                reason.to_string()
            } else {
                cwd.to_string()
            };
            Some(RuntimeInteractionRequest {
                request_id,
                provider_id: base_provider,
                agent_id: base_agent_id,
                agent_name: base_agent_name,
                room_id: base_room_id,
                order_id: base_order_id,
                unit_id: base_unit_id,
                kind: RuntimeInteractionKind::Approval,
                category: ApprovalCategory::Permissions,
                title,
                summary,
                command: String::new(),
                file_paths,
                diff_preview: String::new(),
                allow_session_option: true,
                questions: Vec::new(),
                created_at_ms,
            })
        }
        "mcpServer/elicitation/request" => {
            let server_name = params
                .get("serverName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("mcp");
            let message = params
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let url = params
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let form_questions = parse_mcp_elicitation_form_questions(params);
            let kind = if form_questions.is_empty() {
                RuntimeInteractionKind::Approval
            } else {
                RuntimeInteractionKind::UserInput
            };
            let summary = match (message.is_empty(), url.is_empty()) {
                (false, false) => format!("{message}\n{url}"),
                (false, true) => message.to_string(),
                (true, false) => url.to_string(),
                (true, true) => String::new(),
            };
            Some(RuntimeInteractionRequest {
                request_id,
                provider_id: base_provider,
                agent_id: base_agent_id,
                agent_name: base_agent_name,
                room_id: base_room_id,
                order_id: base_order_id,
                unit_id: base_unit_id,
                kind,
                category: ApprovalCategory::Mcp,
                title: format!("MCP: {server_name}"),
                summary,
                command: String::new(),
                file_paths: Vec::new(),
                diff_preview: String::new(),
                allow_session_option: false,
                questions: form_questions,
                created_at_ms,
            })
        }
        "item/tool/requestUserInput" => {
            let raw_qs = params
                .get("questions")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut questions: Vec<RuntimeInteractionQuestion> = Vec::new();
            for q in raw_qs {
                let id = q
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let question = q
                    .get("question")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if id.is_empty() || question.is_empty() {
                    continue;
                }
                let header = q
                    .get("header")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let allow_other = q.get("isOther").and_then(|v| v.as_bool()).unwrap_or(false);
                let is_secret = q.get("isSecret").and_then(|v| v.as_bool()).unwrap_or(false);
                let options: Vec<RuntimeInteractionOption> = q
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|o| {
                                let label = o.get("label").and_then(|v| v.as_str())?.trim();
                                if label.is_empty() {
                                    return None;
                                }
                                let description = o
                                    .get("description")
                                    .and_then(|v| v.as_str())
                                    .map(str::trim)
                                    .unwrap_or("")
                                    .to_string();
                                Some(RuntimeInteractionOption {
                                    label: label.to_string(),
                                    description,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                questions.push(RuntimeInteractionQuestion {
                    id,
                    header,
                    question,
                    options,
                    allow_other,
                    is_secret,
                    required: true,
                    multi_select: false,
                });
            }
            if questions.is_empty() {
                return None;
            }
            let title = questions
                .first()
                .map(|q| {
                    if !q.header.is_empty() {
                        q.header.clone()
                    } else {
                        take_chars(&q.question, 100)
                    }
                })
                .unwrap_or_else(|| "User input required".to_string());
            Some(RuntimeInteractionRequest {
                request_id,
                provider_id: base_provider,
                agent_id: base_agent_id,
                agent_name: base_agent_name,
                room_id: base_room_id,
                order_id: base_order_id,
                unit_id: base_unit_id,
                kind: RuntimeInteractionKind::UserInput,
                category: ApprovalCategory::Other,
                title,
                summary: String::new(),
                command: String::new(),
                file_paths: Vec::new(),
                diff_preview: String::new(),
                allow_session_option: false,
                questions,
                created_at_ms,
            })
        }
        _ => None,
    }
}

pub(super) fn translate_codex_interaction_response(
    method: &str,
    req_id: Value,
    params: &Value,
    resp: &RuntimeInteractionResponse,
) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let decision = match resp.decision {
                ApprovalDecision::AllowOnce => "accept",
                ApprovalDecision::AllowSession => "acceptForSession",
                ApprovalDecision::Deny => "decline",
            };
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "decision": decision }
            })
        }
        "item/permissions/requestApproval" => match resp.decision {
            ApprovalDecision::AllowOnce => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "permissions": params.get("permissions").cloned().unwrap_or_else(|| json!({})),
                    "scope": "turn"
                }
            }),
            ApprovalDecision::AllowSession => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "permissions": params.get("permissions").cloned().unwrap_or_else(|| json!({})),
                    "scope": "session"
                }
            }),
            ApprovalDecision::Deny => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "permissions": {} }
            }),
        },
        "mcpServer/elicitation/request" => match resp.decision {
            ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession => {
                let mode = params.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                let content = if mode == "url" {
                    Value::Null
                } else {
                    let props = params
                        .get("requestedSchema")
                        .and_then(|s| s.get("properties"))
                        .and_then(|p| p.as_object());
                    let mut map = Map::new();
                    for (k, vals) in &resp.answers {
                        let prop_type = props
                            .and_then(|p| p.get(k))
                            .and_then(|s| s.get("type"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("string");
                        let first = vals.first().map(String::as_str).unwrap_or("");
                        let typed_val = match prop_type {
                            "boolean" => Value::Bool(first.eq_ignore_ascii_case("true")),
                            "integer" => first
                                .parse::<i64>()
                                .map(Value::from)
                                .unwrap_or_else(|_| Value::String(first.to_string())),
                            "number" => first
                                .parse::<f64>()
                                .ok()
                                .and_then(serde_json::Number::from_f64)
                                .map(Value::Number)
                                .unwrap_or_else(|| Value::String(first.to_string())),
                            "array" => Value::Array(
                                vals.iter().map(|s| Value::String(s.clone())).collect(),
                            ),
                            _ => Value::String(first.to_string()),
                        };
                        map.insert(k.clone(), typed_val);
                    }
                    Value::Object(map)
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "action": "accept", "content": content }
                })
            }
            ApprovalDecision::Deny => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "action": "decline", "content": Value::Null }
            }),
        },
        "item/tool/requestUserInput" => {
            let mut mapped = Map::new();
            if resp.decision != ApprovalDecision::Deny {
                for (q_id, vals) in &resp.answers {
                    mapped.insert(q_id.clone(), json!({ "answers": vals }));
                }
            }
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "answers": Value::Object(mapped) }
            })
        }
        "execCommandApproval" | "applyPatchApproval" => {
            let decision = match resp.decision {
                ApprovalDecision::AllowOnce => json!("approved"),
                ApprovalDecision::AllowSession => json!("approved_for_session"),
                ApprovalDecision::Deny => json!({
                    "denied": {
                        "rejection": if resp.note.trim().is_empty() {
                            "User declined approval"
                        } else {
                            resp.note.trim()
                        }
                    }
                }),
            };
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "decision": decision }
            })
        }
        _ => build_server_request_reply(method, req_id, "readonly"),
    }
}

pub(super) fn thread_sandbox_mode(mode: RuntimePermissionMode) -> &'static str {
    match mode {
        RuntimePermissionMode::ReadOnly => "read-only",
        RuntimePermissionMode::FullAuto => "danger-full-access",
        RuntimePermissionMode::Supervised | RuntimePermissionMode::SandboxAskEscalation => {
            "workspace-write"
        }
    }
}

pub(super) fn codex_approval_policy(mode: RuntimePermissionMode, interactive: bool) -> (&'static str, Option<&'static str>) {
    match mode {
        RuntimePermissionMode::ReadOnly | RuntimePermissionMode::FullAuto => ("never", None),
        RuntimePermissionMode::Supervised => {
            if interactive {
                ("untrusted", Some("user"))
            } else {
                ("never", None)
            }
        }
        RuntimePermissionMode::SandboxAskEscalation => {
            if interactive {
                ("on-request", Some("user"))
            } else {
                ("never", None)
            }
        }
    }
}

pub(super) fn turn_sandbox_policy(mode: RuntimePermissionMode) -> Option<Value> {
    match mode {
        RuntimePermissionMode::ReadOnly => Some(json!({
            "type": "readOnly",
            "networkAccess": false
        })),
        RuntimePermissionMode::FullAuto => Some(json!({
            "type": "dangerFullAccess"
        })),
        RuntimePermissionMode::Supervised | RuntimePermissionMode::SandboxAskEscalation => {
            Some(json!({
                "type": "workspaceWrite"
            }))
        }
    }
}
