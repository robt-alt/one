use rusqlite::{params, Connection, OptionalExtension};

use crate::execution::wire::{decode_strict_str, encode_strict, CommandResult, V1};
use crate::shared::error::{AppError, AppResult};

/// Distinguishes ownership hierarchy (`parent_order_id`, cascades pause & parent rollup)
/// from independent peer review (`target_order_id`, does NOT cascade pause or own lifecycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderLinkKind {
    OwnedChild,
    IndependentReview,
}

impl OrderLinkKind {
    pub fn classify(parent_order_id: &str, target_order_id: &str) -> Option<Self> {
        if !parent_order_id.trim().is_empty() {
            Some(Self::OwnedChild)
        } else if !target_order_id.trim().is_empty() {
            Some(Self::IndependentReview)
        } else {
            None
        }
    }

    pub fn cascades_pause(self) -> bool {
        matches!(self, Self::OwnedChild)
    }
}

/// Lookup an existing command receipt in `one_command_receipts` for idempotent replay (A31/A32).
pub fn lookup_command_receipt_in_tx(
    conn: &Connection,
    space_id: &str,
    source: &str,
    request_id: &str,
) -> AppResult<Option<(String, CommandResult)>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT payload_key, result_json
             FROM one_command_receipts
             WHERE space_id = ?1 AND source = ?2 AND request_id = ?3",
            params![space_id, source, request_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match row {
        Some((payload_key, result_json)) => {
            let parsed: CommandResult = decode_strict_str(&result_json).map_err(|e| {
                AppError::internal(format!("Corrupt command receipt JSON: {e}"))
            })?;
            Ok(Some((payload_key, parsed)))
        }
        None => Ok(None),
    }
}

/// Record a command receipt atomically inside the caller's write transaction.
/// If `(space_id, source, request_id)` already exists:
/// - Same `payload_key` -> returns existing receipt idempotently;
/// - Different `payload_key` -> returns `work.request_id_conflict`!
#[allow(clippy::too_many_arguments)]
pub fn record_command_receipt_in_tx(
    conn: &Connection,
    space_id: &str,
    source: &str,
    request_id: &str,
    actor_id: &str,
    command: &str,
    payload_key: &str,
    owner_kind: &str,
    owner_id: &str,
    result: &CommandResult,
    now: f64,
) -> AppResult<CommandResult> {
    if let Some((existing_key, existing_res)) =
        lookup_command_receipt_in_tx(conn, space_id, source, request_id)?
    {
        if existing_key != payload_key {
            return Err(AppError::with_detail(
                "work.request_id_conflict",
                format!(
                    "request_id `{request_id}` already committed with different payload key"
                ),
            ));
        }
        return Ok(existing_res);
    }

    let result_json = encode_strict(result)
        .map_err(|e| AppError::internal(format!("Failed to encode CommandResult: {e}")))?;
    conn.execute(
        "INSERT INTO one_command_receipts (
            space_id, source, request_id, actor_id, command, payload_key,
            result_json, committed_at, owner_kind, owner_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            space_id,
            source,
            request_id,
            actor_id,
            command,
            payload_key,
            result_json,
            now,
            owner_kind,
            owner_id,
        ],
    )?;
    Ok(result.clone())
}

/// Record an unconfirmed AI work proposal without creating any `work_orders` row (A31).
#[allow(clippy::too_many_arguments)]
pub fn record_work_proposal_in_tx(
    conn: &Connection,
    space_id: &str,
    source: &str,
    request_id: &str,
    actor_id: &str,
    proposal_id: &str,
    room_id: &str,
    source_msg_id: i64,
    topic_key: &str,
    proposal_ref: &str,
    now: f64,
) -> AppResult<CommandResult> {
    let res = CommandResult::Proposal {
        v: V1,
        proposal_id: proposal_id.to_string(),
        room_id: room_id.to_string(),
        source_msg_id,
        topic_key: topic_key.to_string(),
        proposal_ref: proposal_ref.to_string(),
        proposed_at: now,
    };
    record_command_receipt_in_tx(
        conn,
        space_id,
        source,
        request_id,
        actor_id,
        "work.propose",
        proposal_ref,
        "proposal",
        proposal_id,
        &res,
        now,
    )
}

/// Record an explicit user rejection of a work proposal with ZERO `work_orders` created (A32).
#[allow(clippy::too_many_arguments)]
pub fn record_work_rejection_in_tx(
    conn: &Connection,
    space_id: &str,
    source: &str,
    request_id: &str,
    actor_id: &str,
    proposal_id: &str,
    room_id: &str,
    answer_msg_id: i64,
    topic_key: &str,
    reason: Option<String>,
    now: f64,
) -> AppResult<CommandResult> {
    let res = CommandResult::Rejected {
        v: V1,
        proposal_id: proposal_id.to_string(),
        room_id: room_id.to_string(),
        answer_msg_id,
        topic_key: topic_key.to_string(),
        reason,
        decided_at: now,
    };
    record_command_receipt_in_tx(
        conn,
        space_id,
        source,
        request_id,
        actor_id,
        "work.reject_proposal",
        proposal_id,
        "proposal",
        proposal_id,
        &res,
        now,
    )
}
