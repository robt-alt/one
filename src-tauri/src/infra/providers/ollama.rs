use futures_util::StreamExt;
use serde_json::{json, Value};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::domain::local_runtime::OllamaStatus;
use crate::domain::provider::ProviderTurnResult;
use crate::infra::providers::cli_locator::{build_augmented_path, resolve_cli};
use crate::infra::providers::output_parser::split_think_tags;
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::shared::error::{AppError, AppResult};

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";

pub fn normalize_ollama_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_OLLAMA_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_ollama_client(url: &str, timeout: Option<Duration>) -> Result<reqwest::Client, reqwest::Error> {
    let mut b = reqwest::Client::builder();
    if url.contains("127.0.0.1") || url.contains("localhost") {
        b = b.no_proxy();
    }
    if let Some(t) = timeout {
        b = b.timeout(t);
    } else {
        b = b.connect_timeout(Duration::from_secs(15));
    }
    b.build()
}

/// Probe Ollama installation, service health, and locally installed model tags.
/// Uses a tight 400ms timeout on loopback addresses so offline machines never stall startup or Settings.
pub async fn probe_ollama(base_url: &str) -> OllamaStatus {
    let url = normalize_ollama_url(base_url);
    let cli_installed = resolve_cli("ollama").is_some();
    let probe_timeout = if url.contains("127.0.0.1") || url.contains("localhost") {
        Duration::from_millis(400)
    } else {
        Duration::from_millis(2500)
    };

    let client = match build_ollama_client(&url, Some(probe_timeout)) {
        Ok(c) => c,
        Err(e) => {
            return OllamaStatus {
                base_url: url,
                cli_installed,
                running: false,
                models: Vec::new(),
                error: e.to_string(),
            }
        }
    };

    match client.get(format!("{url}/api/tags")).send().await {
        Ok(resp) if resp.status().is_success() => {
            let mut models = Vec::new();
            if let Ok(body) = resp.json::<Value>().await {
                if let Some(arr) = body.get("models").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                            let clean = name.trim();
                            if !clean.is_empty() {
                                models.push(clean.to_string());
                            }
                        }
                    }
                }
            }
            OllamaStatus {
                base_url: url,
                cli_installed,
                running: true,
                models,
                error: String::new(),
            }
        }
        Ok(resp) => OllamaStatus {
            base_url: url,
            cli_installed,
            running: false,
            models: Vec::new(),
            error: format!("HTTP {}", resp.status()),
        },
        Err(e) => OllamaStatus {
            base_url: url,
            cli_installed,
            running: false,
            models: Vec::new(),
            error: e.to_string(),
        },
    }
}

/// Synchronous tag listing helper for `catalog.rs` / `list_providers`.
pub fn list_ollama_models_sync(base_url: &str) -> Vec<String> {
    let url = normalize_ollama_url(base_url);
    // Prefer running `ollama list` when querying loopback if HTTP client isn't used synchronously,
    // or spawn a tiny runtime-safe HTTP probe via blocking thread if needed.
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let u = url.clone();
        if let Ok(status) = std::thread::spawn(move || rt.block_on(probe_ollama(&u))).join() {
            if status.running {
                return status.models;
            }
        }
    } else if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        let status = rt.block_on(probe_ollama(&url));
        if status.running {
            return status.models;
        }
    }

    // Fallback to `ollama list` CLI output
    let Some(exe) = resolve_cli("ollama") else {
        return Vec::new();
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("list").env("PATH", build_augmented_path());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// If Ollama CLI is installed locally and loopback service isn't running yet, try starting `ollama serve` silently.
pub async fn ensure_ollama_serving(base_url: &str) -> OllamaStatus {
    let status = probe_ollama(base_url).await;
    if status.running {
        return status;
    }
    let url = normalize_ollama_url(base_url);
    let is_local = url.contains("127.0.0.1") || url.contains("localhost");
    if !is_local {
        return status;
    }
    let Some(exe) = resolve_cli("ollama") else {
        return status;
    };

    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg("serve")
        .env("PATH", build_augmented_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.spawn();

    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let next = probe_ollama(&url).await;
        if next.running {
            return next;
        }
    }
    probe_ollama(&url).await
}

/// Execute one chat turn against Ollama `/api/chat`, with optional streaming or JSON Schema grammar constraint.
#[allow(clippy::too_many_arguments)]
pub async fn run_ollama_chat(
    base_url: &str,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    json_schema: Option<String>,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    let url = normalize_ollama_url(base_url);
    let status = ensure_ollama_serving(&url).await;
    if !status.running {
        return ProviderTurnResult::coded_error(
            "",
            1,
            "provider.ollama_unreachable",
            json!({ "url": url, "detail": status.error }),
            format!("Ollama service unreachable ({url}): {}", status.error),
        );
    }

    let chosen_model = if !model.trim().is_empty() {
        model.trim().to_string()
    } else if let Some(first) = status.models.first() {
        first.clone()
    } else {
        return ProviderTurnResult::coded_error(
            "",
            1,
            "provider.ollama_no_models",
            json!({}),
            "No Ollama models available",
        );
    };

    let mut messages = Vec::new();
    if !system_prompt.trim().is_empty() {
        messages.push(json!({ "role": "system", "content": system_prompt.trim() }));
    }
    messages.push(json!({ "role": "user", "content": user_prompt }));

    let use_stream = json_schema.is_none() && on_stream.is_some();
    let model_json = serde_json::to_string(&chosen_model).unwrap_or_else(|_| "\"\"".to_string());
    let messages_json = serde_json::to_string(&messages).unwrap_or_else(|_| "[]".to_string());
    let body_str = if let Some(schema_str) = json_schema {
        format!(
            r#"{{"model":{model_json},"messages":{messages_json},"stream":false,"format":{schema_str},"options":{{"temperature":0.0,"repeat_penalty":1.0,"repeat_last_n":0,"num_predict":160}}}}"#
        )
    } else {
        let stream_flag = if use_stream { "true" } else { "false" };
        format!(
            r#"{{"model":{model_json},"messages":{messages_json},"stream":{stream_flag},"options":{{"temperature":0.7,"repeat_penalty":1.1}}}}"#
        )
    };

    let timeout_opt = if timeout_secs == 0 {
        None
    } else {
        Some(Duration::from_secs(timeout_secs.max(15)))
    };
    let client = match build_ollama_client(&url, timeout_opt) {
        Ok(c) => c,
        Err(e) => {
            return ProviderTurnResult {
                returncode: 1,
                error: e.to_string(),
                ..Default::default()
            }
        }
    };

    match client
        .post(format!("{url}/api/chat"))
        .header("Content-Type", "application/json")
        .body(body_str)
        .send()
        .await
    {
        Ok(resp) => {
            let status_code = resp.status();
            if !status_code.is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return ProviderTurnResult {
                    returncode: status_code.as_u16() as i32,
                    raw_stdout: raw.clone(),
                    error: format!("Ollama HTTP {status_code}: {raw}"),
                    ..Default::default()
                };
            }

            if use_stream {
                let mut stream = resp.bytes_stream();
                let mut buf = String::new();
                let mut raw_text = String::new();
                let mut explicit_thinking = String::new();
                let mut err = String::new();
                while let Some(chunk_res) = stream.next().await {
                    let Ok(chunk) = chunk_res else {
                        break;
                    };
                    buf.push_str(&String::from_utf8_lossy(&chunk));
                    while let Some(pos) = buf.find('\n') {
                        let line = buf[..pos].trim().to_string();
                        buf.drain(..=pos);
                        if line.is_empty() {
                            continue;
                        }
                        if let Ok(v) = serde_json::from_str::<Value>(&line) {
                            if let Some(e) = v.get("error").and_then(|s| s.as_str()) {
                                if !e.is_empty() {
                                    err = e.to_string();
                                }
                            }
                            let msg_obj = v.get("message");
                            let mut changed = false;
                            if let Some(th) = msg_obj
                                .and_then(|m| m.get("thinking").or_else(|| m.get("reasoning")))
                                .and_then(|c| c.as_str())
                            {
                                if !th.is_empty() {
                                    explicit_thinking.push_str(th);
                                    changed = true;
                                }
                            }
                            if let Some(delta) = msg_obj
                                .and_then(|m| m.get("content"))
                                .and_then(|c| c.as_str())
                            {
                                if !delta.is_empty() {
                                    raw_text.push_str(delta);
                                    changed = true;
                                }
                            }
                            if changed {
                                let (tag_th, visible) = split_think_tags(&raw_text);
                                let merged_th = if !explicit_thinking.is_empty() && !tag_th.is_empty() {
                                    format!("{explicit_thinking}\n\n{tag_th}")
                                } else if !explicit_thinking.is_empty() {
                                    explicit_thinking.clone()
                                } else {
                                    tag_th
                                };
                                let act = if visible.is_empty() && !merged_th.is_empty() {
                                    "thinking".to_string()
                                } else {
                                    String::new()
                                };
                                if let Some(ref cb) = on_stream {
                                    cb(StreamProgress {
                                        text: visible,
                                        thinking: merged_th,
                                        activity: act,
                                        step_update: None,
                                        session_id: None,
                                    });
                                }
                            }
                        }
                    }
                }
                let (tag_th, visible) = split_think_tags(&raw_text);
                let final_th = if !explicit_thinking.is_empty() && !tag_th.is_empty() {
                    format!("{}\n\n{}", explicit_thinking.trim(), tag_th.trim())
                } else if !explicit_thinking.is_empty() {
                    explicit_thinking.trim().to_string()
                } else {
                    tag_th.trim().to_string()
                };
                return ProviderTurnResult {
                    text: visible.trim().to_string(),
                    thinking: final_th,
                    session_id: String::new(),
                    returncode: if err.is_empty() { 0 } else { 1 },
                    raw_stdout: String::new(),
                    raw_stderr: String::new(),
                    error: err,
                    ..Default::default()
                };
            }

            let raw = resp.text().await.unwrap_or_default();
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
            let msg_obj = parsed.get("message");
            let explicit_th = msg_obj
                .and_then(|m| m.get("thinking").or_else(|| m.get("reasoning")))
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let raw_content = msg_obj
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
                .unwrap_or("");
            let (tag_th, visible) = split_think_tags(raw_content);
            let final_th = if !explicit_th.is_empty() && !tag_th.is_empty() {
                format!("{explicit_th}\n\n{tag_th}")
            } else if !explicit_th.is_empty() {
                explicit_th
            } else {
                tag_th
            };
            let err = parsed
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .to_string();
            ProviderTurnResult {
                text: visible.trim().to_string(),
                thinking: final_th,
                session_id: String::new(),
                returncode: if err.is_empty() { 0 } else { 1 },
                raw_stdout: raw,
                raw_stderr: String::new(),
                error: err,
                ..Default::default()
            }
        }
        Err(e) => ProviderTurnResult::coded_error(
            "",
            1,
            "provider.ollama_unreachable",
            json!({ "url": url, "detail": e.to_string() }),
            format!("Ollama request failed: {e}"),
        ),
    }
}

pub struct OllamaPullSample {
    pub status: String,
    pub completed: u64,
    pub total: u64,
}

/// Stream `POST /api/pull` from Ollama and emit real-time progress samples.
pub async fn pull_ollama_model<F>(
    base_url: &str,
    model_name: &str,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> AppResult<()>
where
    F: FnMut(OllamaPullSample),
{
    let url = normalize_ollama_url(base_url);
    let status = ensure_ollama_serving(&url).await;
    if !status.running {
        return Err(AppError::internal(format!(
            "Ollama service not reachable at {url}"
        )));
    }

    let client = build_ollama_client(&url, None)
        .map_err(|e| AppError::internal(e.to_string()))?;

    let resp = client
        .post(format!("{url}/api/pull"))
        .json(&json!({ "name": model_name.trim(), "stream": true }))
        .send()
        .await
        .map_err(|e| AppError::internal(format!("Ollama pull failed: {e}")))?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AppError::internal(format!("Ollama pull HTTP {code}: {body}")));
    }

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();

    while let Some(chunk_res) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::invalid("runtime.download_cancelled"));
        }
        let chunk = chunk_res.map_err(|e| AppError::internal(e.to_string()))?;
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim().to_string();
            buf.drain(..=pos);
            if line.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
                    return Err(AppError::internal(format!("Ollama pull error: {err}")));
                }
                on_progress(OllamaPullSample {
                    status: v
                        .get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("pulling")
                        .to_string(),
                    completed: v.get("completed").and_then(|n| n.as_u64()).unwrap_or(0),
                    total: v.get("total").and_then(|n| n.as_u64()).unwrap_or(0),
                });
            }
        }
    }
    Ok(())
}
