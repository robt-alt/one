use rusqlite::{params, OptionalExtension};
use serde_json::{Map, Value};

use crate::domain::room_doc::CreateRoomDocInput;
use crate::execution::wire::{
    decode_strict_str, encode_strict, MaterialVersion, Materials, OperationInput, OperationReceipt,
    V1,
};
use crate::infra::sqlite::{message_repo::MessageRepo, room_doc_repo::RoomDocRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone)]
pub struct RoomReportRequest {
    pub space_id: String,
    pub order_id: String,
    pub decision_id: String,
    pub room_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub doc_title: Option<String>,
    pub doc_content: Option<String>,
    pub chat_digest: String,
    pub purpose: String,
    pub outputs: Materials,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomReportOutcome {
    pub operation_id: String,
    pub replayed: bool,
    pub skipped_roomless: bool,
    pub conclusion_msg_id: Option<i64>,
    pub doc_id: Option<i64>,
    pub handoff_key: Option<String>,
}

/// Idempotent post-delivery room reporting backed by `execution_operations` (`3.3` / `A207–A208`):
/// - Roomless work orders (`room_id.is_empty()`) commit a succeeded operation with **0** room/doc/message writes!
/// - Room-backed work orders atomically create any long-report room doc, post the chat summary message,
///   backfill `room_docs.source_msg_id`, and store the `OperationReceipt::RoomReporting` in ONE `write_tx`.
/// - Replaying the same `(space_id, order_id, decision_id)` returns the original receipt with **0** duplicate writes!
pub fn commit_room_reporting_idempotent(
    db: &Database,
    req: &RoomReportRequest,
) -> AppResult<RoomReportOutcome> {
    let op_key = format!("room_report:{}:{}", req.order_id, req.decision_id);
    let target_room = req.room_id.trim();
    let target_id = if target_room.is_empty() {
        "roomless"
    } else {
        target_room
    };
    let now = now_epoch();

    db.write_tx(|tx| {
        // 1. Check existing idempotent operation receipt
        let existing: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT operation_id, status, receipt_json
                 FROM execution_operations
                 WHERE space_id = ?1
                   AND owner_kind = 'work'
                   AND owner_id = ?2
                   AND operation_key = ?3
                   AND handler = 'room_reporting'
                   AND target_kind = 'room'
                   AND target_id = ?4",
                params![req.space_id, req.order_id, op_key, target_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        if let Some((op_id, status, receipt_json)) = existing {
            if status == "done" {
                if target_room.is_empty() {
                    return Ok(RoomReportOutcome {
                        operation_id: op_id,
                        replayed: true,
                        skipped_roomless: true,
                        conclusion_msg_id: None,
                        doc_id: None,
                        handoff_key: None,
                    });
                }
                if let Some(raw) = receipt_json {
                    let parsed: OperationReceipt = decode_strict_str(&raw).map_err(|e| {
                        AppError::internal(format!("Corrupt room_reporting receipt: {e}"))
                    })?;
                    if let OperationReceipt::RoomReporting {
                        conclusion_msg_id,
                        document,
                        handoff_key,
                        ..
                    } = parsed
                    {
                        let doc_id = document.and_then(|d| d.resource_id.parse::<i64>().ok());
                        return Ok(RoomReportOutcome {
                            operation_id: op_id,
                            replayed: true,
                            skipped_roomless: false,
                            conclusion_msg_id: Some(conclusion_msg_id),
                            doc_id,
                            handoff_key,
                        });
                    }
                }
            }
        }

        let op_id = uid("op");
        let input_json = encode_strict(&OperationInput::RoomReporting {
            v: V1,
            order_id: req.order_id.clone(),
            decision_id: req.decision_id.clone(),
            purpose: req.purpose.clone(),
            outputs: req.outputs.clone(),
        })
        .map_err(|e| AppError::internal(format!("Failed to encode RoomReporting input: {e}")))?;

        // 2. Roomless orders complete immediately with ZERO room/doc/message writes!
        if target_room.is_empty() {
            let receipt_json = encode_strict(&OperationReceipt::Notify {
                v: V1,
                event_id: op_key.clone(),
                receipt_id: "skipped_roomless".to_string(),
            })
            .map_err(|e| AppError::internal(format!("Failed to encode roomless receipt: {e}")))?;

            tx.execute(
                "INSERT INTO execution_operations (
                    operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                    target_kind, target_id, input_json, status, revision, owner_instance,
                    receipt_json, next_check_at, created_at, updated_at
                 ) VALUES (?1, ?2, 'work', ?3, ?4, 'room_reporting', 'room', 'roomless', ?5, 'done', 1, 'core', ?6, NULL, ?7, ?7)",
                params![op_id, req.space_id, req.order_id, op_key, input_json, receipt_json, now],
            )?;

            return Ok(RoomReportOutcome {
                operation_id: op_id,
                replayed: false,
                skipped_roomless: true,
                conclusion_msg_id: None,
                doc_id: None,
                handoff_key: None,
            });
        }

        // 3. Room-backed order: optionally create RoomDoc + post summary Message + bind source_msg_id atomically!
        let mut created_doc_id: Option<i64> = None;
        let mut doc_material: Option<MaterialVersion> = None;
        if let (Some(title), Some(content)) = (
            req.doc_title.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            req.doc_content.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            let doc = RoomDocRepo::create_in_tx(
                tx,
                target_room,
                &CreateRoomDocInput {
                    title: title.to_string(),
                    category: "decision".to_string(),
                    summary: String::new(),
                    content: content.to_string(),
                    author_agent_id: req.sender_id.clone(),
                    author_name: req.sender_name.clone(),
                    source_msg_id: None,
                    parent_doc_id: None,
                    relation: String::new(),
                },
                now,
            )?;
            created_doc_id = Some(doc.id);
            doc_material = Some(MaterialVersion {
                resource_kind: "room_doc".to_string(),
                resource_id: doc.id.to_string(),
                version: format!("v{}", doc.version),
                unit_id: None,
                origin: None,
                verification_ids: Vec::new(),
            });
        }

        let mut meta = Map::new();
        meta.insert("work_order_id".to_string(), Value::String(req.order_id.clone()));
        meta.insert("decision_id".to_string(), Value::String(req.decision_id.clone()));
        if let Some(did) = created_doc_id {
            meta.insert("room_doc_id".to_string(), Value::Number(did.into()));
        }

        let msg = MessageRepo::add_in_tx(
            tx,
            target_room,
            if req.sender_id.trim().is_empty() {
                "system"
            } else {
                "agent"
            },
            &req.sender_id,
            &req.sender_name,
            &req.chat_digest,
            &[],
            &[],
            &meta,
            Some(now),
        )?;

        if let Some(did) = created_doc_id {
            RoomDocRepo::bind_source_msg_id_in_tx(tx, target_room, did, msg.id)?;
        }

        let handoff_key = format!("group_handoff:{target_room}:{}", msg.id);
        let receipt_json = encode_strict(&OperationReceipt::RoomReporting {
            v: V1,
            order_id: req.order_id.clone(),
            room_id: target_room.to_string(),
            conclusion_msg_id: msg.id,
            document: doc_material,
            handoff_key: Some(handoff_key.clone()),
        })
        .map_err(|e| AppError::internal(format!("Failed to encode RoomReporting receipt: {e}")))?;

        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'work', ?3, ?4, 'room_reporting', 'room', ?5, ?6, 'done', 1, 'core', ?7, NULL, ?8, ?8)",
            params![
                op_id,
                req.space_id,
                req.order_id,
                op_key,
                target_room,
                input_json,
                receipt_json,
                now
            ],
        )?;

        Ok(RoomReportOutcome {
            operation_id: op_id,
            replayed: false,
            skipped_roomless: false,
            conclusion_msg_id: Some(msg.id),
            doc_id: created_doc_id,
            handoff_key: Some(handoff_key),
        })
    })
}
