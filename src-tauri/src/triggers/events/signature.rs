//! Cryptographic Signature Verification (Pure RFC 2104 HMAC-SHA256) & Platform Payload Parsers.
//!
//! Supports zero-new-crate signature validation and unified envelope normalization for:
//! - Generic One Webhook (`X-One-Signature: sha256=<hex>` with optional `X-One-Timestamp` replay window, or `X-One-Secret`)
//! - Feishu / Lark v2 (`X-Lark-Signature: hex(SHA256(timestamp + nonce + encrypt_key + raw_body))` + `url_verification`)
//! - DingTalk (`timestamp` + `sign: base64(HMAC-SHA256(secret, timestamp + "\n" + secret))`)
//! - Generic Ticket / Jira / Issue Webhook (`X-Hub-Signature-256` / `X-One-Signature` / `X-Ticket-Token`)

use std::collections::{BTreeMap, HashMap};

use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::triggers::events::model::{EventPlatform, EventSourceConfig, InboundEventEnvelope};

const MAX_TIMESTAMP_SKEW_SECS: i64 = 300;

/// Pure RFC 2104 HMAC-SHA256 using the workspace's locked `sha2` crate (zero new dependencies).
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK_LEN: usize = 64;
    let mut k_pad = [0u8; BLOCK_LEN];
    if key.len() > BLOCK_LEN {
        let hashed = Sha256::digest(key);
        k_pad[..32].copy_from_slice(&hashed);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_LEN];
    let mut opad = [0x5cu8; BLOCK_LEN];
    for i in 0..BLOCK_LEN {
        ipad[i] ^= k_pad[i];
        opad[i] ^= k_pad[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let outer_hash = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_hash);
    out
}

/// Constant-time byte slice comparison preventing signature timing side channels.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Compute lowercase hex SHA-256 digest (also used for deterministic writeback draft fingerprints).
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Compute `sha256=<hex>` signature for One generic webhook / ticket payloads.
pub fn sign_webhook_body(secret: &str, timestamp: Option<&str>, raw_body: &[u8]) -> String {
    let mac = if let Some(ts) = timestamp.map(str::trim).filter(|s| !s.is_empty()) {
        let mut msg = Vec::with_capacity(ts.len() + 1 + raw_body.len());
        msg.extend_from_slice(ts.as_bytes());
        msg.push(b'.');
        msg.extend_from_slice(raw_body);
        hmac_sha256(secret.as_bytes(), &msg)
    } else {
        hmac_sha256(secret.as_bytes(), raw_body)
    };
    format!("sha256={}", hex::encode(mac))
}

/// Compute Feishu v2 `X-Lark-Signature`: `hex(SHA256(timestamp + nonce + secret + raw_body))`.
pub fn sign_feishu_v2(secret: &str, timestamp: &str, nonce: &str, raw_body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(timestamp.as_bytes());
    hasher.update(nonce.as_bytes());
    hasher.update(secret.as_bytes());
    hasher.update(raw_body);
    hex::encode(hasher.finalize())
}

/// Compute DingTalk robot/event signature: `base64(HMAC-SHA256(secret, timestamp + "\n" + secret))`.
pub fn sign_dingtalk(secret: &str, timestamp_ms: &str) -> String {
    let payload = format!("{timestamp_ms}\n{secret}");
    let mac = hmac_sha256(secret.as_bytes(), payload.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac)
}

fn header_ci<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    let target = name.to_ascii_lowercase();
    headers
        .get(&target)
        .or_else(|| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&target))
                .map(|(_, v)| v)
        })
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn check_timestamp_freshness(ts_raw: &str, now_secs: f64, is_millis: bool) -> AppResult<()> {
    let parsed: i64 = ts_raw.trim().parse().map_err(|_| {
        AppError::with_detail(
            "event.invalid_signature",
            "Malformed event signature timestamp",
        )
    })?;
    let ts_secs = if is_millis { parsed / 1000 } else { parsed };
    let skew = (now_secs as i64 - ts_secs).abs();
    if skew > MAX_TIMESTAMP_SKEW_SECS {
        return Err(AppError::with_detail(
            "event.signature_expired",
            format!("Event signature timestamp skew ({skew}s) exceeded {MAX_TIMESTAMP_SKEW_SECS}s"),
        ));
    }
    Ok(())
}

/// Verify platform cryptographic signature or secret BEFORE parsing untrusted event payload.
/// Rejects unconfigured secrets (fail-closed) and mismatched signatures with `event.invalid_signature`.
pub fn verify_platform_signature(
    source: &EventSourceConfig,
    headers: &HashMap<String, String>,
    raw_body: &[u8],
    now_secs: f64,
) -> AppResult<()> {
    let secret = source.signing_secret.trim();
    if secret.is_empty() {
        return Err(AppError::with_detail(
            "event.source_secret_unconfigured",
            format!(
                "Event source `{}` has no signing secret configured (fail-closed)",
                source.id
            ),
        ));
    }

    // Explicit per-source custom signature header override (always HMAC-SHA256 `sha256=<hex>` or `<hex>`)
    if let Some(ref custom_hdr) = source
        .signature_header
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let provided = header_ci(headers, custom_hdr).ok_or_else(|| {
            AppError::with_detail(
                "event.invalid_signature",
                format!("Missing required signature header `{custom_hdr}`"),
            )
        })?;
        let ts = header_ci(headers, "x-one-timestamp");
        if let Some(ts_str) = ts {
            check_timestamp_freshness(ts_str, now_secs, false)?;
        }
        let expected = sign_webhook_body(secret, ts, raw_body);
        let expected_hex = expected.trim_start_matches("sha256=");
        let provided_hex = provided
            .strip_prefix("sha256=")
            .or_else(|| provided.strip_prefix("SHA256="))
            .unwrap_or(provided);
        if ct_eq(provided_hex.as_bytes(), expected_hex.as_bytes()) {
            return Ok(());
        }
        return Err(AppError::with_detail(
            "event.invalid_signature",
            "Webhook signature verification failed",
        ));
    }

    match source.platform {
        EventPlatform::Webhook => verify_hmac_or_secret(
            secret,
            headers,
            raw_body,
            now_secs,
            &["x-one-signature", "x-hub-signature-256"],
            &["x-one-secret"],
        ),
        EventPlatform::Ticket => verify_hmac_or_secret(
            secret,
            headers,
            raw_body,
            now_secs,
            &["x-one-signature", "x-hub-signature-256", "x-ticket-signature"],
            &["x-ticket-token", "x-one-secret"],
        ),
        EventPlatform::Feishu => {
            if let Some(sig) = header_ci(headers, "x-lark-signature") {
                let ts = header_ci(headers, "x-lark-request-timestamp").ok_or_else(|| {
                    AppError::with_detail(
                        "event.invalid_signature",
                        "Missing X-Lark-Request-Timestamp header",
                    )
                })?;
                let nonce = header_ci(headers, "x-lark-request-nonce").ok_or_else(|| {
                    AppError::with_detail(
                        "event.invalid_signature",
                        "Missing X-Lark-Request-Nonce header",
                    )
                })?;
                check_timestamp_freshness(ts, now_secs, false)?;
                let expected = sign_feishu_v2(secret, ts, nonce, raw_body);
                if ct_eq(sig.as_bytes(), expected.as_bytes()) {
                    return Ok(());
                }
                return Err(AppError::with_detail(
                    "event.invalid_signature",
                    "Feishu X-Lark-Signature mismatch",
                ));
            }
            // Fallback: Feishu verification token inside JSON header or X-One-Signature
            if verify_hmac_or_secret(
                secret,
                headers,
                raw_body,
                now_secs,
                &["x-one-signature"],
                &["x-lark-token", "x-one-secret"],
            )
            .is_ok()
            {
                return Ok(());
            }
            if let Ok(val) = serde_json::from_slice::<Value>(raw_body) {
                let body_tok = val
                    .get("header")
                    .and_then(|h| h.get("token"))
                    .and_then(Value::as_str)
                    .or_else(|| val.get("token").and_then(Value::as_str));
                if let Some(tok) = body_tok {
                    if ct_eq(tok.trim().as_bytes(), secret.as_bytes()) {
                        return Ok(());
                    }
                }
            }
            Err(AppError::with_detail(
                "event.invalid_signature",
                "Feishu event signature/token verification failed",
            ))
        }
        EventPlatform::Dingtalk => {
            if let (Some(ts), Some(sign)) = (
                header_ci(headers, "timestamp"),
                header_ci(headers, "sign"),
            ) {
                check_timestamp_freshness(ts, now_secs, true)?;
                let expected = sign_dingtalk(secret, ts);
                if ct_eq(sign.as_bytes(), expected.as_bytes()) {
                    return Ok(());
                }
                return Err(AppError::with_detail(
                    "event.invalid_signature",
                    "DingTalk HMAC signature mismatch",
                ));
            }
            verify_hmac_or_secret(
                secret,
                headers,
                raw_body,
                now_secs,
                &["x-one-signature"],
                &["x-dingtalk-token", "x-one-secret"],
            )
        }
    }
}

fn verify_hmac_or_secret(
    secret: &str,
    headers: &HashMap<String, String>,
    raw_body: &[u8],
    now_secs: f64,
    hmac_headers: &[&str],
    secret_headers: &[&str],
) -> AppResult<()> {
    for hdr in hmac_headers {
        if let Some(provided) = header_ci(headers, hdr) {
            let ts = header_ci(headers, "x-one-timestamp");
            if let Some(ts_str) = ts {
                check_timestamp_freshness(ts_str, now_secs, false)?;
            }
            let expected = sign_webhook_body(secret, ts, raw_body);
            let expected_hex = expected.trim_start_matches("sha256=");
            let provided_hex = provided
                .strip_prefix("sha256=")
                .or_else(|| provided.strip_prefix("SHA256="))
                .unwrap_or(provided);
            if ct_eq(provided_hex.as_bytes(), expected_hex.as_bytes()) {
                return Ok(());
            }
            return Err(AppError::with_detail(
                "event.invalid_signature",
                format!("Invalid HMAC signature in `{hdr}`"),
            ));
        }
    }
    for hdr in secret_headers {
        if let Some(provided) = header_ci(headers, hdr) {
            if ct_eq(provided.as_bytes(), secret.as_bytes()) {
                return Ok(());
            }
            return Err(AppError::with_detail(
                "event.invalid_signature",
                format!("Invalid shared secret in `{hdr}`"),
            ));
        }
    }
    Err(AppError::with_detail(
        "event.invalid_signature",
        "Missing event authentication signature or secret header",
    ))
}

/// Parsed result of a verified inbound HTTP payload.
#[derive(Debug, Clone)]
pub enum ParsedInboundPayload {
    /// Verified Feishu `url_verification` handshake challenge.
    Challenge(String),
    /// Normalized event envelope ready for deduplication, rate limiting, and rule evaluation.
    Event(InboundEventEnvelope),
}

fn opt_non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_fields_map(val: Option<&Value>) -> BTreeMap<String, Value> {
    val.and_then(Value::as_object)
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

/// Normalize a verified raw JSON body into a unified [`InboundEventEnvelope`].
pub fn parse_platform_payload(
    platform: EventPlatform,
    source_id: &str,
    raw_body: &[u8],
) -> AppResult<ParsedInboundPayload> {
    let val: Value = serde_json::from_slice(raw_body).map_err(|e| {
        AppError::with_detail("event.invalid_payload", format!("Malformed JSON body: {e}"))
    })?;

    // Handle Feishu URL verification handshake cleanly
    if platform == EventPlatform::Feishu
        && val.get("type").and_then(Value::as_str) == Some("url_verification")
    {
        let challenge = opt_non_empty_str(val.get("challenge")).ok_or_else(|| {
            AppError::validation("event.invalid_payload:Missing Feishu url_verification challenge")
        })?;
        return Ok(ParsedInboundPayload::Challenge(challenge));
    }

    let now = now_epoch();
    let envelope = match platform {
        EventPlatform::Feishu => parse_feishu_envelope(source_id, &val, now)?,
        EventPlatform::Dingtalk => parse_dingtalk_envelope(source_id, &val, now)?,
        EventPlatform::Ticket => parse_ticket_envelope(source_id, &val, now)?,
        EventPlatform::Webhook => parse_generic_webhook_envelope(source_id, &val, now)?,
    };
    if envelope.external_event_id.trim().is_empty() {
        return Err(AppError::with_detail(
            "event.missing_event_id",
            "Inbound event payload must include a stable external event ID for deduplication",
        ));
    }
    Ok(ParsedInboundPayload::Event(envelope))
}

fn parse_feishu_envelope(
    source_id: &str,
    val: &Value,
    now: f64,
) -> AppResult<InboundEventEnvelope> {
    let header = val.get("header");
    let event = val.get("event").unwrap_or(val);
    let message = event.get("message");
    let sender = event.get("sender");

    let external_event_id = opt_non_empty_str(header.and_then(|h| h.get("event_id")))
        .or_else(|| opt_non_empty_str(val.get("event_id")))
        .or_else(|| opt_non_empty_str(message.and_then(|m| m.get("message_id"))))
        .unwrap_or_default();
    let event_type = opt_non_empty_str(header.and_then(|h| h.get("event_type")))
        .or_else(|| opt_non_empty_str(val.get("event_type")))
        .unwrap_or_else(|| "im.message.receive_v1".to_string());
    let channel_id = opt_non_empty_str(message.and_then(|m| m.get("chat_id")))
        .or_else(|| opt_non_empty_str(event.get("chat_id")));
    let message_id = opt_non_empty_str(message.and_then(|m| m.get("message_id")))
        .or_else(|| opt_non_empty_str(event.get("message_id")));
    let sender_id = opt_non_empty_str(
        sender
            .and_then(|s| s.get("sender_id"))
            .and_then(|sid| sid.get("open_id").or_else(|| sid.get("user_id"))),
    )
    .or_else(|| opt_non_empty_str(event.get("sender_id")));
    let sender_name = opt_non_empty_str(sender.and_then(|s| s.get("name")))
        .or_else(|| opt_non_empty_str(event.get("sender_name")));

    // Feishu message.content is often a JSON-encoded string like `{"text":"..."}`
    let raw_content = opt_non_empty_str(message.and_then(|m| m.get("content")))
        .or_else(|| opt_non_empty_str(event.get("text")))
        .unwrap_or_default();
    let text = serde_json::from_str::<Value>(&raw_content)
        .ok()
        .and_then(|inner| opt_non_empty_str(inner.get("text")))
        .unwrap_or(raw_content);

    let mut fields = extract_fields_map(event.get("fields"));
    if let Some(mt) = opt_non_empty_str(message.and_then(|m| m.get("message_type"))) {
        fields.insert("message_type".to_string(), Value::String(mt));
    }

    Ok(InboundEventEnvelope {
        source_id: source_id.to_string(),
        platform: EventPlatform::Feishu,
        external_event_id,
        event_type,
        channel_id,
        message_id,
        sender_id,
        sender_name,
        ticket_id: opt_non_empty_str(event.get("ticket_id")),
        project_key: opt_non_empty_str(event.get("project_key")),
        text,
        quoted_text: opt_non_empty_str(event.get("quoted_text")),
        fields,
        occurred_at: now,
        causation_root_id: None,
        causation_chain: Vec::new(),
        hop_depth: 0,
    })
}

fn parse_dingtalk_envelope(
    source_id: &str,
    val: &Value,
    now: f64,
) -> AppResult<InboundEventEnvelope> {
    let external_event_id = opt_non_empty_str(val.get("msgId"))
        .or_else(|| opt_non_empty_str(val.get("eventId")))
        .or_else(|| opt_non_empty_str(val.get("event_id")))
        .unwrap_or_default();
    let event_type = opt_non_empty_str(val.get("msgtype"))
        .or_else(|| opt_non_empty_str(val.get("eventType")))
        .or_else(|| opt_non_empty_str(val.get("event_type")))
        .unwrap_or_else(|| "dingtalk.message".to_string());
    let channel_id = opt_non_empty_str(val.get("conversationId"))
        .or_else(|| opt_non_empty_str(val.get("channel_id")));
    let message_id = opt_non_empty_str(val.get("msgId"));
    let sender_id = opt_non_empty_str(val.get("senderStaffId"))
        .or_else(|| opt_non_empty_str(val.get("senderId")))
        .or_else(|| opt_non_empty_str(val.get("sender_id")));
    let sender_name = opt_non_empty_str(val.get("senderNick"))
        .or_else(|| opt_non_empty_str(val.get("sender_name")));
    let text = opt_non_empty_str(val.get("text").and_then(|t| t.get("content")))
        .or_else(|| opt_non_empty_str(val.get("text")))
        .unwrap_or_default();
    let fields = extract_fields_map(val.get("fields"));

    Ok(InboundEventEnvelope {
        source_id: source_id.to_string(),
        platform: EventPlatform::Dingtalk,
        external_event_id,
        event_type,
        channel_id,
        message_id,
        sender_id,
        sender_name,
        ticket_id: opt_non_empty_str(val.get("ticket_id")),
        project_key: opt_non_empty_str(val.get("project_key")),
        text,
        quoted_text: opt_non_empty_str(val.get("quoted_text")),
        fields,
        occurred_at: now,
        causation_root_id: None,
        causation_chain: Vec::new(),
        hop_depth: 0,
    })
}

fn parse_ticket_envelope(
    source_id: &str,
    val: &Value,
    now: f64,
) -> AppResult<InboundEventEnvelope> {
    let issue = val.get("issue");
    let external_event_id = opt_non_empty_str(val.get("event_id"))
        .or_else(|| opt_non_empty_str(val.get("eventId")))
        .or_else(|| opt_non_empty_str(val.get("delivery_id")))
        .unwrap_or_default();
    let event_type = opt_non_empty_str(val.get("event_type"))
        .or_else(|| opt_non_empty_str(val.get("eventType")))
        .or_else(|| opt_non_empty_str(val.get("webhookEvent")))
        .unwrap_or_else(|| "ticket.updated".to_string());
    let ticket_id = opt_non_empty_str(val.get("ticket_id"))
        .or_else(|| opt_non_empty_str(val.get("ticketId")))
        .or_else(|| opt_non_empty_str(issue.and_then(|i| i.get("key"))));
    let project_key = opt_non_empty_str(val.get("project_key"))
        .or_else(|| opt_non_empty_str(val.get("projectKey")))
        .or_else(|| {
            opt_non_empty_str(
                issue
                    .and_then(|i| i.get("fields"))
                    .and_then(|f| f.get("project"))
                    .and_then(|p| p.get("key")),
            )
        });
    let channel_id = opt_non_empty_str(val.get("channel_id"))
        .or_else(|| opt_non_empty_str(val.get("channelId")))
        .or_else(|| project_key.clone());
    let sender_id = opt_non_empty_str(val.get("sender_id"))
        .or_else(|| opt_non_empty_str(val.get("actor_id")));
    let sender_name = opt_non_empty_str(val.get("sender_name"))
        .or_else(|| opt_non_empty_str(val.get("actor_name")));

    let mut fields = extract_fields_map(val.get("fields"));
    if let Some(issue_fields) = issue.and_then(|i| i.get("fields")).and_then(Value::as_object) {
        for (k, v) in issue_fields {
            fields.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    for key in ["assignee", "issue_type", "priority", "status", "action"] {
        if let Some(v) = val.get(key) {
            fields.entry(key.to_string()).or_insert_with(|| v.clone());
        }
    }
    if let Some(ref tid) = ticket_id {
        fields
            .entry("ticket_id".to_string())
            .or_insert_with(|| Value::String(tid.clone()));
    }
    if let Some(ref pk) = project_key {
        fields
            .entry("project_key".to_string())
            .or_insert_with(|| Value::String(pk.clone()));
    }

    let text = opt_non_empty_str(val.get("text"))
        .or_else(|| opt_non_empty_str(val.get("summary")))
        .or_else(|| {
            opt_non_empty_str(
                issue
                    .and_then(|i| i.get("fields"))
                    .and_then(|f| f.get("summary")),
            )
        })
        .unwrap_or_default();

    Ok(InboundEventEnvelope {
        source_id: source_id.to_string(),
        platform: EventPlatform::Ticket,
        external_event_id,
        event_type,
        channel_id,
        message_id: opt_non_empty_str(val.get("message_id")),
        sender_id,
        sender_name,
        ticket_id,
        project_key,
        text,
        quoted_text: opt_non_empty_str(val.get("quoted_text")),
        fields,
        occurred_at: now,
        causation_root_id: None,
        causation_chain: Vec::new(),
        hop_depth: 0,
    })
}

fn parse_generic_webhook_envelope(
    source_id: &str,
    val: &Value,
    now: f64,
) -> AppResult<InboundEventEnvelope> {
    let external_event_id = opt_non_empty_str(val.get("external_event_id"))
        .or_else(|| opt_non_empty_str(val.get("externalEventId")))
        .or_else(|| opt_non_empty_str(val.get("event_id")))
        .or_else(|| opt_non_empty_str(val.get("eventId")))
        .or_else(|| opt_non_empty_str(val.get("id")))
        .unwrap_or_default();
    let event_type = opt_non_empty_str(val.get("event_type"))
        .or_else(|| opt_non_empty_str(val.get("eventType")))
        .or_else(|| opt_non_empty_str(val.get("type")))
        .unwrap_or_else(|| "webhook.event".to_string());
    let channel_id = opt_non_empty_str(val.get("channel_id"))
        .or_else(|| opt_non_empty_str(val.get("channelId")));
    let message_id = opt_non_empty_str(val.get("message_id"))
        .or_else(|| opt_non_empty_str(val.get("messageId")));
    let sender_id = opt_non_empty_str(val.get("sender_id"))
        .or_else(|| opt_non_empty_str(val.get("senderId")));
    let sender_name = opt_non_empty_str(val.get("sender_name"))
        .or_else(|| opt_non_empty_str(val.get("senderName")));
    let ticket_id = opt_non_empty_str(val.get("ticket_id"))
        .or_else(|| opt_non_empty_str(val.get("ticketId")));
    let project_key = opt_non_empty_str(val.get("project_key"))
        .or_else(|| opt_non_empty_str(val.get("projectKey")));
    let text = opt_non_empty_str(val.get("text"))
        .or_else(|| opt_non_empty_str(val.get("content")))
        .or_else(|| opt_non_empty_str(val.get("message")))
        .unwrap_or_default();
    let fields = extract_fields_map(val.get("fields"));

    Ok(InboundEventEnvelope {
        source_id: source_id.to_string(),
        platform: EventPlatform::Webhook,
        external_event_id,
        event_type,
        channel_id,
        message_id,
        sender_id,
        sender_name,
        ticket_id,
        project_key,
        text,
        quoted_text: opt_non_empty_str(val.get("quoted_text"))
            .or_else(|| opt_non_empty_str(val.get("quotedText"))),
        fields,
        occurred_at: now,
        causation_root_id: None,
        causation_chain: Vec::new(),
        hop_depth: 0,
    })
}
