use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

use crate::domain::provider::ProviderTurnResult;
use crate::infra::local_runtime::model_catalog::DEFAULT_MANAGED_MODEL_ID;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::output_parser::split_think_tags;
use crate::infra::providers::{StreamCallback, StreamProgress};

/// Build the ordered `intent` enum for Hop-1 local small-model routing:
/// - Normal Hop 1 (`!must_pick`):
///   1. `"follow_up"` first when there is a single active `prior_speaker` (1-on-1 or paused)
///   2. active canonical worker roles present in candidates
///   3. `"follow_up"` after worker roles when there are multi-step `prior_turn_steps`
///      (so explicit role switches stay sharp while elliptical continuations still route cleanly)
///   4. `"confirm_handoff"` (only when awaiting user decision with a distinct pending handoff target)
///   5. `"broadcast"` (whole-group greetings, introductions, or asking everyone)
///   6. `"others"` (only when there is a single active `prior_speaker`)
///   7. `"no_reply"` strictly LAST so 1.5B–3B models never collapse ordinary queries into silence.
/// - Reroute (`must_pick`): active canonical worker roles only.
fn build_hop1_intent_values(
    candidate_roles: &[String],
    must_pick: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
) -> Vec<String> {
    let mut intents: Vec<String> = Vec::new();
    if !must_pick && has_prior_speaker {
        intents.push("follow_up".to_string());
    }
    for rk in candidate_roles {
        let trimmed = rk.trim();
        if !trimmed.is_empty() && !intents.iter().any(|x| x == trimmed) {
            intents.push(trimmed.to_string());
        }
    }
    if !must_pick {
        if !has_prior_speaker && has_prior_turn_steps {
            intents.push("follow_up".to_string());
        }
        if has_pending_handoff {
            intents.push("confirm_handoff".to_string());
        }
        intents.push("broadcast".to_string());
        if has_prior_speaker {
            intents.push("others".to_string());
        }
        intents.push("no_reply".to_string());
    } else if intents.is_empty() {
        intents.push("general".to_string());
    }
    intents
}

/// Build an ultra-minimal, zero-free-text JSON Schema constraining local small-model (0.5B–7B)
/// routing directly to short permanent agent keys (e.g. `"ag_1"`, `"ag_2"`).
/// - When `allow_stop == false` (Hop 1 or fast-fail reroute): strict 2-field schema
///   `{"intent":"<enum>","agents":["ag_1"]}`.
///   `must_pick` restricts `intent` to active worker roles and sets `agents.minItems = 1`.
/// - When `allow_stop == true` (Hop 2+): `{"action":"done"|"next"|"stop","agents":[...]}` with
///   optional bounded `msg` only needed when `action == "stop"`.
pub fn admin_decision_json_schema_str(
    candidate_keys: &[String],
    candidate_roles: &[String],
    allow_stop: bool,
    must_pick: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
) -> String {
    let items_json = if candidate_keys.is_empty() {
        r#"{"type":"string"}"#.to_string()
    } else {
        let enum_json = serde_json::to_string(candidate_keys).unwrap_or_else(|_| "[]".to_string());
        format!(r#"{{"type":"string","enum":{enum_json}}}"#)
    };
    let max_items = candidate_keys.len().max(1);
    if !allow_stop {
        let intent_values = build_hop1_intent_values(
            candidate_roles,
            must_pick,
            has_prior_speaker,
            has_prior_turn_steps,
            has_pending_handoff,
        );
        let intent_enum_json = serde_json::to_string(&intent_values)
            .unwrap_or_else(|_| r#"["general","broadcast","no_reply"]"#.to_string());
        let min_items = if must_pick && !candidate_keys.is_empty() {
            1
        } else {
            0
        };
        format!(
            r#"{{"type":"object","properties":{{"intent":{{"type":"string","enum":{intent_enum_json}}},"agents":{{"type":"array","items":{items_json},"minItems":{min_items},"maxItems":{max_items}}}}},"required":["intent","agents"],"additionalProperties":false}}"#
        )
    } else {
        format!(
            r#"{{"type":"object","properties":{{"action":{{"type":"string","enum":["done","next","stop"]}},"agents":{{"type":"array","items":{items_json},"maxItems":{max_items}}},"msg":{{"type":"string","maxLength":120}}}},"required":["action","agents"],"additionalProperties":false}}"#
        )
    }
}

/// Parsed `Value` representation of `admin_decision_json_schema_str` for inspection & unit tests.
pub fn admin_decision_json_schema(
    candidate_keys: &[String],
    candidate_roles: &[String],
    allow_stop: bool,
    must_pick: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
) -> Value {
    serde_json::from_str(&admin_decision_json_schema_str(
        candidate_keys,
        candidate_roles,
        allow_stop,
        must_pick,
        has_prior_speaker,
        has_prior_turn_steps,
        has_pending_handoff,
    ))
    .unwrap_or(Value::Null)
}

/// Stage-1 coarse role-selection JSON Schema for large groups (> 8 candidates).
/// On Hop 1, constrains the model strictly to the single zero-free-text `intent` enum.
pub fn admin_coarse_role_json_schema_str(
    candidate_roles: &[String],
    allow_stop: bool,
    must_pick: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
) -> String {
    let mut role_values: Vec<String> = Vec::new();
    for rk in candidate_roles {
        let trimmed = rk.trim();
        if !trimmed.is_empty() && !role_values.iter().any(|x| x == trimmed) {
            role_values.push(trimmed.to_string());
        }
    }
    if !allow_stop {
        let intent_values = build_hop1_intent_values(
            &role_values,
            must_pick,
            has_prior_speaker,
            has_prior_turn_steps,
            has_pending_handoff,
        );
        let intent_enum_json = serde_json::to_string(&intent_values)
            .unwrap_or_else(|_| r#"["general","broadcast","no_reply"]"#.to_string());
        format!(
            r#"{{"type":"object","properties":{{"intent":{{"type":"string","enum":{intent_enum_json}}}}},"required":["intent"],"additionalProperties":false}}"#
        )
    } else {
        let roles_items = if role_values.is_empty() {
            r#"{"type":"string"}"#.to_string()
        } else {
            let enum_json =
                serde_json::to_string(&role_values).unwrap_or_else(|_| "[]".to_string());
            format!(r#"{{"type":"string","enum":{enum_json}}}"#)
        };
        let max_items = role_values.len().clamp(1, 2);
        format!(
            r#"{{"type":"object","properties":{{"action":{{"type":"string","enum":["done","next","stop"]}},"roles":{{"type":"array","items":{roles_items},"maxItems":{max_items}}},"msg":{{"type":"string","maxLength":120}}}},"required":["action","roles"],"additionalProperties":false}}"#
        )
    }
}

/// Parsed `Value` representation of `admin_coarse_role_json_schema_str` for unit tests.
pub fn admin_coarse_role_json_schema(
    candidate_roles: &[String],
    allow_stop: bool,
    must_pick: bool,
    has_prior_speaker: bool,
    has_prior_turn_steps: bool,
    has_pending_handoff: bool,
) -> Value {
    serde_json::from_str(&admin_coarse_role_json_schema_str(
        candidate_roles,
        allow_stop,
        must_pick,
        has_prior_speaker,
        has_prior_turn_steps,
        has_pending_handoff,
    ))
    .unwrap_or(Value::Null)
}

/// Execute one inference turn against One's managed local `llama-server` sidecar.
#[allow(clippy::too_many_arguments)]
pub async fn run_builtin_chat(
    sidecar: &BuiltinSidecarManager,
    model_id: &str,
    system_prompt: &str,
    user_prompt: &str,
    json_schema: Option<String>,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    let effective_model = if model_id.trim().is_empty() {
        DEFAULT_MANAGED_MODEL_ID
    } else {
        model_id.trim()
    };

    let mut messages = Vec::new();
    if !system_prompt.trim().is_empty() {
        messages.push(json!({ "role": "system", "content": system_prompt.trim() }));
    }
    messages.push(json!({ "role": "user", "content": user_prompt }));

    let use_stream = json_schema.is_none() && on_stream.is_some();
    let model_json = serde_json::to_string(effective_model).unwrap_or_else(|_| "\"\"".to_string());
    let messages_json = serde_json::to_string(&messages).unwrap_or_else(|_| "[]".to_string());
    // Send pre-ordered JSON body directly so llama-server's JSON-Schema-to-GBNF keeps exact field order.
    // Keep repeat_penalty=1.0 & frequency_penalty=0.0 on strict JSON-schema routing calls: penalizing
    // recent prompt tokens suppresses valid short keys like `ag_1` when they appeared in recent context.
    let body_str = if let Some(schema_str) = json_schema {
        format!(
            r#"{{"model":{model_json},"messages":{messages_json},"temperature":0.0,"repeat_penalty":1.0,"repeat_last_n":0,"frequency_penalty":0.0,"max_tokens":160,"stream":false,"response_format":{{"type":"json_schema","json_schema":{{"name":"admin_routing_decision","strict":true,"schema":{schema_str}}}}}}}"#
        )
    } else {
        let stream_flag = if use_stream { "true" } else { "false" };
        format!(
            r#"{{"model":{model_json},"messages":{messages_json},"temperature":0.7,"repeat_penalty":1.1,"max_tokens":2048,"stream":{stream_flag}}}"#
        )
    };

    let mut builder = reqwest::Client::builder().no_proxy();
    if timeout_secs > 0 {
        builder = builder.timeout(Duration::from_secs(timeout_secs.max(15)));
    }
    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            return ProviderTurnResult {
                returncode: 1,
                error: e.to_string(),
                ..Default::default()
            }
        }
    };

    // Attempt once against the running sidecar; if llama-server responds with transient HTTP 503
    // (e.g. `"server is shutting down"` / `"Loading model"`) or a dead local socket, seamlessly
    // restart the sidecar and replay the request once so routing never flakes.
    let resp = {
        let mut final_resp = None;
        for attempt in 0..2 {
            let base_url = if attempt == 0 {
                sidecar.ensure_running(effective_model).await
            } else {
                sidecar.restart(effective_model).await
            };
            let base_url = match base_url {
                Ok(u) => u,
                Err(e) => {
                    return ProviderTurnResult {
                        returncode: 1,
                        error: e.to_string(),
                        ..Default::default()
                    };
                }
            };

            match client
                .post(format!("{base_url}/v1/chat/completions"))
                .header("Content-Type", "application/json")
                .body(body_str.clone())
                .send()
                .await
            {
                Ok(r) => {
                    let status_code = r.status();
                    if !status_code.is_success() {
                        let raw = r.text().await.unwrap_or_default();
                        if attempt == 0 && is_retryable_sidecar_http(status_code, &raw) {
                            tracing::warn!(
                                "[builtin_local] llama-server returned transient HTTP {} ({}); restarting sidecar and retrying once",
                                status_code,
                                raw.chars().take(160).collect::<String>()
                            );
                            continue;
                        }
                        return ProviderTurnResult {
                            returncode: status_code.as_u16() as i32,
                            raw_stdout: raw.clone(),
                            error: format!("Built-in runtime HTTP {status_code}: {raw}"),
                            error_code: "provider.builtin_http_error".to_string(),
                            error_params: json!({ "status": status_code.as_u16(), "detail": raw }),
                            ..Default::default()
                        };
                    }
                    final_resp = Some(r);
                    break;
                }
                Err(e) => {
                    if attempt == 0 && is_retryable_sidecar_transport_err(&e) {
                        tracing::warn!(
                            "[builtin_local] llama-server local request failed ({}); restarting sidecar and retrying once",
                            e
                        );
                        continue;
                    }
                    return ProviderTurnResult::coded_error(
                        "",
                        1,
                        "provider.builtin_request_failed",
                        json!({ "detail": e.to_string() }),
                        format!("Built-in local model request failed: {e}"),
                    );
                }
            }
        }
        match final_resp {
            Some(r) => r,
            None => {
                return ProviderTurnResult::coded_error(
                    "",
                    1,
                    "provider.builtin_request_failed",
                    json!({ "detail": "Sidecar retry exhausted" }),
                    "Built-in local model request failed after sidecar restart".to_string(),
                );
            }
        }
    };

    if use_stream {
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut raw_text = String::new();
        let mut explicit_thinking = String::new();
        while let Some(chunk_res) = stream.next().await {
            let Ok(chunk) = chunk_res else {
                break;
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data) {
                    let delta_obj = v
                        .get("choices")
                        .and_then(|c| c.as_array())
                        .and_then(|a| a.first())
                        .and_then(|c0| c0.get("delta"));
                    let mut changed = false;
                    if let Some(th) = delta_obj
                        .and_then(|d| {
                            d.get("reasoning_content")
                                .or_else(|| d.get("reasoning"))
                                .or_else(|| d.get("thinking"))
                        })
                        .and_then(|s| s.as_str())
                    {
                        if !th.is_empty() {
                            explicit_thinking.push_str(th);
                            changed = true;
                        }
                    }
                    if let Some(delta) = delta_obj
                        .and_then(|d| d.get("content"))
                        .and_then(|s| s.as_str())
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
            returncode: 0,
            raw_stdout: String::new(),
            raw_stderr: String::new(),
            error: String::new(),
            ..Default::default()
        };
    }

    let raw = resp.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let msg_obj = parsed
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|first| first.get("message"));
    let explicit_th = msg_obj
        .and_then(|m| {
            m.get("reasoning_content")
                .or_else(|| m.get("reasoning"))
                .or_else(|| m.get("thinking"))
        })
        .and_then(|s| s.as_str())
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

    ProviderTurnResult {
        text: visible.trim().to_string(),
        thinking: final_th,
        session_id: String::new(),
        returncode: 0,
        raw_stdout: raw,
        raw_stderr: String::new(),
        error: String::new(),
        ..Default::default()
    }
}

fn is_retryable_sidecar_http(status: reqwest::StatusCode, raw_body: &str) -> bool {
    if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        return true;
    }
    let low = raw_body.to_ascii_lowercase();
    low.contains("server is shutting down") || low.contains("loading model")
}

fn is_retryable_sidecar_transport_err(err: &reqwest::Error) -> bool {
    if err.is_timeout() {
        return false;
    }
    err.is_connect() || err.is_request()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_sidecar_503_classifier_works() {
        assert!(is_retryable_sidecar_http(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"code":503,"message":"server is shutting down","type":"unavailable_error"}}"#
        ));
        assert!(is_retryable_sidecar_http(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"code":503,"message":"Loading model"}}"#
        ));
        assert!(!is_retryable_sidecar_http(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"code":400,"message":"invalid request"}}"#
        ));
    }
}
