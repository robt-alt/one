//! Cross-Event `causation_chain` & `hop_depth` Loop Prevention (`T-P3-03` / `Slice 2D-2`).
//!
//! Enforces strict anti-loop protection for A -> writeback -> B -> writeback -> A cycles:
//! 1. **Host-Reconstructed Lineage**: One NEVER grants exemption or trust to self-reported
//!    body fields. Lineage is reconstructed from One's OWN persisted `one_event_writebacks`
//!    and `one_event_receipts` tables (persisted across Core restarts!).
//! 2. **Hard Zero-Dispatch Guards** (evaluated BEFORE AI triage or target execution):
//!    - `hop_depth >= MAX_CAUSATION_HOPS` (`8`) -> `event.causation_max_hops`
//!    - Same `(space_id, rule_id)` already present in `chain` -> `event.causation_rule_reentry`
//!    - Same `(space_id, target_kind, target_id)` already present in `chain` -> `event.causation_target_reentry`
//!    - Uncorrelated suspicious self-echo within recent writeback window (`120s`) ->
//!      `event.causation_unverified_self_echo` (handed off to user instead of auto-looping!).
//! 3. **Fresh Root**: Independent external events or explicit user/cron runs start cleanly at `hop_depth = 0`.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::triggers::events::model::InboundEventEnvelope;

/// Finalized P0/P5 cross-event causation hop limit (`T-P3-03`, matching `MAX_EVENT_HOPS`).
pub const MAX_CAUSATION_HOPS: u32 = 8;

/// Time window (seconds) to detect ambiguous self-echoes lacking explicit platform receipt correlation.
const SUSPECTED_ECHO_WINDOW_SECS: f64 = 120.0;

/// Single verified hop recorded by One in `causation_chain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CausationHop {
    pub space_id: String,
    pub rule_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub receipt_id: String,
}

/// Host-reconstructed causation lineage for an inbound event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCausationLineage {
    pub root_id: String,
    pub chain: Vec<CausationHop>,
    pub hop_depth: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_writeback_id: Option<String>,
    #[serde(default)]
    pub suspected_unverified_self_echo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo_detail: Option<String>,
}

/// Result of evaluating loop-guard constraints for a candidate `(space_id, rule_id, target)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopCheckVerdict {
    Allowed {
        next_chain: Vec<CausationHop>,
        next_hop_depth: u32,
    },
    Blocked {
        reason_code: &'static str,
        detail: String,
    },
}

/// Reconstruct verified causation lineage strictly from One's OWN SQLite outbound writeback &
/// receipt history (`one_event_writebacks` + `one_event_receipts`).
pub fn resolve_host_causation_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id: &str,
    envelope: &InboundEventEnvelope,
    now_secs: f64,
) -> AppResult<HostCausationLineage> {
    // Collect candidate external receipt IDs from verified envelope metadata & platform fields
    let mut receipt_candidates: Vec<String> = Vec::new();
    for cand in [
        envelope.message_id.as_deref(),
        Some(envelope.external_event_id.as_str()),
        field_str(&envelope.fields, "source_receipt_id"),
        field_str(&envelope.fields, "external_receipt_id"),
        field_str(&envelope.fields, "comment_id"),
        field_str(&envelope.fields, "reply_id"),
        field_str(&envelope.fields, "in_reply_to"),
        field_str(&envelope.fields, "parent_message_id"),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    {
        if !receipt_candidates.iter().any(|x| x == cand) {
            receipt_candidates.push(cand.to_string());
        }
    }

    // 1. Direct host correlation against `one_event_writebacks.external_receipt_id` (ANY space_id
    //    match inside this space so cross-source A -> writeback -> B -> writeback -> A is caught!)
    for ext_rcpt in &receipt_candidates {
        let hit: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT writeback_id, causation_root_id, causation_chain_json, hop_depth
                 FROM one_event_writebacks
                 WHERE space_id = ?1
                   AND status = 'confirmed_sent'
                   AND external_receipt_id = ?2
                 ORDER BY updated_at DESC LIMIT 1",
                params![space_id, ext_rcpt],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((wb_id, root_id, chain_raw, depth)) = hit {
            return build_lineage_from_row(wb_id, root_id, chain_raw, depth);
        }
    }

    // 2. Correlation via One-issued `writeback_id` present in platform correlation fields
    for wb_cand in [
        field_str(&envelope.fields, "one_writeback_id"),
        field_str(&envelope.fields, "correlation_id"),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    {
        let hit: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT writeback_id, causation_root_id, causation_chain_json, hop_depth
                 FROM one_event_writebacks
                 WHERE space_id = ?1
                   AND status = 'confirmed_sent'
                   AND writeback_id = ?2
                 LIMIT 1",
                params![space_id, wb_cand],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((wb_id, root_id, chain_raw, depth)) = hit {
            return build_lineage_from_row(wb_id, root_id, chain_raw, depth);
        }
    }

    // 3. Suspicious unverified self-echo detection (`T-P3-03`):
    //    If One just wrote back to the exact same `(ticket_id or channel_id)` within the last 120s
    //    and the inbound text closely mirrors One's own writeback draft body, pause auto-dispatch!
    let inbound_norm = normalize_text(&envelope.text);
    if !inbound_norm.is_empty() && (envelope.ticket_id.is_some() || envelope.channel_id.is_some()) {
        let cutoff = now_secs - SUSPECTED_ECHO_WINDOW_SECS;
        let mut stmt = conn.prepare(
            "SELECT writeback_id, ticket_id, target_channel_id, draft_body, updated_at
             FROM one_event_writebacks
             WHERE space_id = ?1
               AND status = 'confirmed_sent'
               AND updated_at >= ?2
             ORDER BY updated_at DESC
             LIMIT 20",
        )?;
        let recent_rows = stmt
            .query_map(params![space_id, cutoff], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        for (wb_id, wb_ticket, wb_channel, wb_body, wb_ts) in recent_rows {
            if wb_ts > now_secs + 5.0 {
                continue;
            }
            let same_ticket = envelope
                .ticket_id
                .as_deref()
                .zip(wb_ticket.as_deref())
                .is_some_and(|(a, b)| !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim()));
            let same_channel = envelope
                .channel_id
                .as_deref()
                .zip(wb_channel.as_deref())
                .is_some_and(|(a, b)| !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim()));
            if !same_ticket && !same_channel {
                continue;
            }
            let wb_norm = normalize_text(&wb_body);
            if wb_norm.len() >= 8
                && (inbound_norm == wb_norm
                    || inbound_norm.contains(&wb_norm)
                    || wb_norm.contains(&inbound_norm))
            {
                return Ok(HostCausationLineage {
                    root_id: uid("croot"),
                    chain: Vec::new(),
                    hop_depth: 0,
                    matched_writeback_id: Some(wb_id.clone()),
                    suspected_unverified_self_echo: true,
                    echo_detail: Some(format!(
                        "Inbound event on source `{source_id}` mirrors recent One writeback `{wb_id}` without reliable platform receipt correlation; halted for user confirmation"
                    )),
                });
            }
        }
    }

    // 4. Independent inbound event -> brand new root at `hop_depth = 0`!
    Ok(HostCausationLineage {
        root_id: uid("croot"),
        chain: Vec::new(),
        hop_depth: 0,
        matched_writeback_id: None,
        suspected_unverified_self_echo: false,
        echo_detail: None,
    })
}

/// Evaluate whether dispatching `(space_id, rule_id, target_kind, target_id)` under `lineage`
/// violates any cross-event loop invariant (`T-P3-03`).
pub fn evaluate_causation_guard(
    lineage: &HostCausationLineage,
    space_id: &str,
    rule_id: &str,
    target_kind: &str,
    target_id: &str,
    receipt_id: &str,
) -> LoopCheckVerdict {
    if lineage.suspected_unverified_self_echo {
        return LoopCheckVerdict::Blocked {
            reason_code: "event.causation_unverified_self_echo",
            detail: lineage.echo_detail.clone().unwrap_or_else(|| {
                "Suspected self-writeback echo without verified receipt correlation".to_string()
            }),
        };
    }

    if lineage.hop_depth >= MAX_CAUSATION_HOPS || lineage.chain.len() as u32 >= MAX_CAUSATION_HOPS {
        return LoopCheckVerdict::Blocked {
            reason_code: "event.causation_max_hops",
            detail: format!(
                "Cross-event causation depth {} reached safety cap ({MAX_CAUSATION_HOPS}) for root `{}`",
                lineage.hop_depth, lineage.root_id
            ),
        };
    }

    if lineage
        .chain
        .iter()
        .any(|h| h.space_id == space_id && h.rule_id == rule_id)
    {
        return LoopCheckVerdict::Blocked {
            reason_code: "event.causation_rule_reentry",
            detail: format!(
                "Rule `{rule_id}` already executed in causation root `{}` (blocked A->B->A loop)",
                lineage.root_id
            ),
        };
    }

    if !target_id.trim().is_empty()
        && lineage.chain.iter().any(|h| {
            h.space_id == space_id
                && h.target_kind == target_kind
                && h.target_id == target_id
        })
    {
        return LoopCheckVerdict::Blocked {
            reason_code: "event.causation_target_reentry",
            detail: format!(
                "Target `{target_kind}:{target_id}` already executed in causation root `{}` (blocked same-target cross-rule loop)",
                lineage.root_id
            ),
        };
    }

    let mut next_chain = lineage.chain.clone();
    next_chain.push(CausationHop {
        space_id: space_id.to_string(),
        rule_id: rule_id.to_string(),
        target_kind: target_kind.to_string(),
        target_id: target_id.to_string(),
        receipt_id: receipt_id.to_string(),
    });
    let next_hop_depth = next_chain.len() as u32;
    LoopCheckVerdict::Allowed {
        next_chain,
        next_hop_depth,
    }
}

fn build_lineage_from_row(
    wb_id: String,
    root_id: String,
    chain_raw: String,
    depth: i64,
) -> AppResult<HostCausationLineage> {
    let chain: Vec<CausationHop> = serde_json::from_str(&chain_raw).map_err(|e| {
        AppError::internal(format!(
            "Corrupted causation_chain_json on writeback `{wb_id}`: {e}"
        ))
    })?;
    let effective_depth = (depth.max(0) as u32).max(chain.len() as u32);
    let effective_root = if root_id.trim().is_empty() {
        uid("croot")
    } else {
        root_id
    };
    Ok(HostCausationLineage {
        root_id: effective_root,
        chain,
        hop_depth: effective_depth,
        matched_writeback_id: Some(wb_id),
        suspected_unverified_self_echo: false,
        echo_detail: None,
    })
}

fn field_str<'a>(fields: &'a std::collections::BTreeMap<String, Value>, key: &str) -> Option<&'a str> {
    fields.get(key).and_then(Value::as_str)
}

fn normalize_text(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}
