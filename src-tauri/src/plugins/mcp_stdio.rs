use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::plugins::manifest::{LocalMcpRuntimeSpec, PluginCapability, PluginCapabilityKind};
use crate::shared::error::{AppError, AppResult};

const DEFAULT_MCP_TIMEOUT_SECS: u64 = 20;

/// Probe a local stdio MCP server via JSON-RPC (`initialize` -> `notifications/initialized` -> `tools/list`)
/// to auto-discover its real callable tools.
pub fn probe_local_mcp_tools(
    plugin_id: &str,
    runtime: &LocalMcpRuntimeSpec,
) -> AppResult<Vec<PluginCapability>> {
    let resp = run_stdio_mcp_request(runtime, "tools/list", json!({}))?;
    let tools = resp
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut caps = Vec::with_capacity(tools.len());
    for tool in tools {
        let Some(name) = tool.get("name").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let description = tool
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let input_schema = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}, "additionalProperties": true}));
        let read_only = tool
            .get("annotations")
            .and_then(|a| a.get("readOnlyHint"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        caps.push(PluginCapability {
            id: format!("{plugin_id}:{name}"),
            name: name.to_string(),
            kind: PluginCapabilityKind::McpTool,
            description,
            categories: Vec::new(),
            risk_level: if read_only {
                "read_only".to_string()
            } else {
                "write".to_string()
            },
            input_schema,
            verify_tool: None,
        });
    }
    Ok(caps)
}

/// Invoke a single tool on a local stdio MCP server via JSON-RPC (`tools/call`).
pub fn call_local_mcp_tool(
    runtime: &LocalMcpRuntimeSpec,
    tool_name: &str,
    arguments: Value,
) -> AppResult<String> {
    let result = run_stdio_mcp_request(
        runtime,
        "tools/call",
        json!({
            "name": tool_name,
            "arguments": arguments,
        }),
    )?;

    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let text = if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        let parts: Vec<String> = content
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(|t| t.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| serde_json::to_string(item).ok())
            })
            .collect();
        if parts.is_empty() {
            serde_json::to_string_pretty(&result).unwrap_or_default()
        } else {
            parts.join("\n")
        }
    } else {
        serde_json::to_string_pretty(&result).unwrap_or_default()
    };

    if is_error {
        Err(AppError::with_detail("plugin.mcp_tool_error", text))
    } else {
        Ok(text)
    }
}

fn run_stdio_mcp_request(
    runtime: &LocalMcpRuntimeSpec,
    method: &str,
    params: Value,
) -> AppResult<Value> {
    let timeout = Duration::from_secs(
        runtime
            .timeout_secs
            .unwrap_or(DEFAULT_MCP_TIMEOUT_SECS)
            .clamp(3, 120),
    );
    let mut cmd = Command::new(runtime.command.trim());
    cmd.args(&runtime.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(ref cwd) = runtime.cwd {
        let trimmed = cwd.trim();
        if !trimmed.is_empty() {
            cmd.current_dir(trimmed);
        }
    }
    for (k, v) in &runtime.env {
        cmd.env(k, v);
    }

    let child = cmd.spawn().map_err(|err| {
        AppError::with_detail(
            "plugin.mcp_spawn_failed",
            format!("Failed to start local MCP command `{}`: {err}", runtime.command),
        )
    })?;

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut guard = ChildGuard(child);
    let mut stdin = guard
        .0
        .stdin
        .take()
        .ok_or_else(|| AppError::internal("Local MCP stdin unavailable"))?;
    let stdout = guard
        .0
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("Local MCP stdout unavailable"))?;

    let mut reader = BufReader::new(stdout);
    let deadline = Instant::now() + timeout;

    // 1. initialize
    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "one-platform", "version": "0.1.0" }
            }
        }),
    )?;
    let _init_resp = read_json_response(&mut reader, 1, deadline)?;

    // 2. notifications/initialized
    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    )?;

    // 3. target method
    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": method,
            "params": params
        }),
    )?;
    let target_resp = read_json_response(&mut reader, 2, deadline)?;
    drop(stdin);

    if let Some(err_obj) = target_resp.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| err_obj.to_string());
        return Err(AppError::with_detail("plugin.mcp_rpc_error", msg));
    }

    Ok(target_resp.get("result").cloned().unwrap_or(Value::Null))
}

fn write_json_line(stdin: &mut impl Write, payload: &Value) -> AppResult<()> {
    let serialized = serde_json::to_string(payload)
        .map_err(|e| AppError::internal(format!("Failed to serialize MCP request: {e}")))?;
    stdin
        .write_all(serialized.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| AppError::with_detail("plugin.mcp_io_error", format!("MCP write failed: {e}")))
}

fn read_json_response(
    reader: &mut BufReader<std::process::ChildStdout>,
    expected_id: i64,
    deadline: Instant,
) -> AppResult<Value> {
    let mut line = String::new();
    loop {
        if Instant::now() > deadline {
            return Err(AppError::with_detail(
                "plugin.mcp_timeout",
                "Timed out waiting for local MCP response",
            ));
        }
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| {
            AppError::with_detail("plugin.mcp_io_error", format!("MCP read failed: {e}"))
        })?;
        if n == 0 {
            return Err(AppError::with_detail(
                "plugin.mcp_eof",
                "Local MCP server closed stdout before replying",
            ));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("id").and_then(|v| v.as_i64()) == Some(expected_id) {
            return Ok(val);
        }
    }
}
