use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::stdio_rpc::write_json_line;

pub(super) const ACP_PROTOCOL_VERSION: u64 = 1;

type AcpProbeCache = HashMap<(PathBuf, Vec<String>, Option<SystemTime>), bool>;

fn acp_probe_cache() -> &'static StdMutex<AcpProbeCache> {
    static CACHE: OnceLock<StdMutex<AcpProbeCache>> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Offline, cached capability probe verifying whether an executable speaks ACP JSON-RPC 2.0
/// (`initialize` -> JSON-RPC result) when launched with `probe_args`.
/// Only caches completed probes so transient cold-start timeouts are never pinned.
pub async fn probe_acp_stdio(
    exe: &Path,
    probe_args: &[&str],
    extra_env: &[(String, String)],
) -> bool {
    let args_owned: Vec<String> = probe_args.iter().map(|s| (*s).to_string()).collect();
    let mtime = std::fs::metadata(exe).and_then(|m| m.modified()).ok();
    let cache_key = (exe.to_path_buf(), args_owned.clone(), mtime);
    if let Ok(guard) = acp_probe_cache().lock() {
        if let Some(&cached) = guard.get(&cache_key) {
            return cached;
        }
    }

    let mut cmd = if is_windows_cmd_shim(exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.args(&args_owned)
        .current_dir(std::env::temp_dir())
        .env("PATH", build_augmented_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }

    let (supported, completed) = match cmd.spawn() {
        Ok(mut child) => {
            let mut stdin_opt = child.stdin.take();
            let stdout_opt = child.stdout.take();
            let mut probe_ok = false;
            let mut probe_done = false;
            if let (Some(stdin), Some(stdout)) = (stdin_opt.as_mut(), stdout_opt) {
                let init_req = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": ACP_PROTOCOL_VERSION,
                        "clientCapabilities": {}
                    }
                });
                if write_json_line(stdin, &init_req).await.is_ok() {
                    let mut lines = BufReader::new(stdout).lines();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        match tokio::time::timeout(rem, lines.next_line()).await {
                            Ok(Ok(Some(line))) => {
                                let trimmed = line.trim();
                                if !trimmed.starts_with('{') {
                                    continue;
                                }
                                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                                    if val.get("id").and_then(|v| v.as_u64()) == Some(1) {
                                        probe_ok = val.get("result").is_some()
                                            && val.get("error").is_none();
                                        probe_done = true;
                                        break;
                                    }
                                }
                            }
                            Ok(Ok(None)) | Ok(Err(_)) => {
                                probe_done = true;
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                } else {
                    probe_done = true;
                }
            }
            if let Some(mut stdin) = stdin_opt {
                let _ = stdin.shutdown().await;
            }
            if tokio::time::timeout(Duration::from_millis(500), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
            (probe_ok, probe_done)
        }
        Err(_) => (false, false),
    };

    if completed {
        if let Ok(mut guard) = acp_probe_cache().lock() {
            guard.insert(cache_key, supported);
        }
    }
    supported
}

/// Split a shell-like argument string into tokens while respecting single and double quotes.
pub fn split_command_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
        } else if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    if matches!(next, '"' | '\\') {
                        cur.push(chars.next().unwrap());
                        continue;
                    }
                }
                cur.push(ch);
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                '\'' => in_single = true,
                '"' => in_double = true,
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}
