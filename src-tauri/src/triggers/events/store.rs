//! SQLite Persistence & Idempotent Migration (`p5_external_events_v1`) for External Event Gateway.
//!
//! Tables:
//! - `one_event_sources`: per-space Webhook / Feishu / DingTalk / Ticket source configs & secrets
//! - `one_event_rules`: per-source trigger rules (filter, condition, D19 target, local dir, writeback)
//! - `one_event_receipts`: atomic `(space_id, source_id, external_event_id, rule_id)` dedup & audit trail
//! - `one_event_writebacks`: D33 / A75 post-confirmation external writeback drafts & receipts

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::triggers::events::model::{
    EventPlatform, EventReceiptRecord, EventSourceConfig, EventTriggerRule, EventWritebackRecord,
};

const STEP_P5_EXTERNAL_EVENTS: &str = "p5_external_events_v1";
const STEP_P5_EVENT_CAUSATION_TRIAGE_V2: &str = "p5_event_causation_triage_v2";

pub fn apply_p5_external_events_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
            CREATE TABLE IF NOT EXISTS one_event_sources (
                source_id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                name TEXT NOT NULL,
                platform TEXT NOT NULL CHECK(platform IN ('webhook','feishu','dingtalk','ticket')),
                enabled INTEGER NOT NULL DEFAULT 1,
                signing_secret TEXT NOT NULL DEFAULT '',
                config_json TEXT NOT NULL DEFAULT '{}',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_one_event_sources_space
                ON one_event_sources(space_id, updated_at DESC);

            CREATE TABLE IF NOT EXISTS one_event_rules (
                rule_id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                source_id TEXT NOT NULL REFERENCES one_event_sources(source_id) ON DELETE CASCADE,
                version INTEGER NOT NULL DEFAULT 1,
                name TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                rule_json TEXT NOT NULL,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_one_event_rules_source
                ON one_event_rules(space_id, source_id, enabled);

            CREATE TABLE IF NOT EXISTS one_event_receipts (
                receipt_id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                source_id TEXT NOT NULL,
                external_event_id TEXT NOT NULL,
                rule_id TEXT NOT NULL DEFAULT '__ingress__',
                rule_version INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                reason_code TEXT,
                reason_detail TEXT,
                evaluation_path TEXT NOT NULL DEFAULT 'deterministic_filter',
                llm_calls INTEGER NOT NULL DEFAULT 0,
                target_run_id TEXT,
                target_order_id TEXT,
                target_turn_id TEXT,
                source_context_json TEXT NOT NULL DEFAULT '{}',
                received_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                UNIQUE(space_id, source_id, external_event_id, rule_id)
            );
            CREATE INDEX IF NOT EXISTS idx_one_event_receipts_lookup
                ON one_event_receipts(space_id, source_id, external_event_id);
            CREATE INDEX IF NOT EXISTS idx_one_event_receipts_space_recent
                ON one_event_receipts(space_id, received_at DESC);

            CREATE TABLE IF NOT EXISTS one_event_writebacks (
                writeback_id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                receipt_id TEXT NOT NULL,
                run_id TEXT,
                source_id TEXT NOT NULL,
                platform TEXT NOT NULL,
                plugin_id TEXT NOT NULL,
                capability_id TEXT NOT NULL,
                target_channel_id TEXT,
                reply_to_message_id TEXT,
                ticket_id TEXT,
                draft_revision INTEGER NOT NULL DEFAULT 1,
                draft_body TEXT NOT NULL,
                draft_target_key TEXT NOT NULL,
                status TEXT NOT NULL CHECK(status IN ('pending_confirm','confirmed_sent','failed')),
                external_receipt_id TEXT,
                error TEXT,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_one_event_writebacks_space
                ON one_event_writebacks(space_id, updated_at DESC);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_one_event_writebacks_sent_once
                ON one_event_writebacks(space_id, receipt_id, draft_target_key)
                WHERE status = 'confirmed_sent';
        "#,
    )?;

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let already_applied: bool = conn
        .query_row(
            "SELECT 1 FROM one_schema_steps WHERE step = ?1",
            params![STEP_P5_EXTERNAL_EVENTS],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !already_applied {
        conn.execute(
            "INSERT OR IGNORE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, '{}')",
            params![STEP_P5_EXTERNAL_EVENTS, now_epoch()],
        )?;
    }

    // Idempotent v2 upgrade: add host-verified causation lineage & D37 triage audit columns
    let v2_applied: bool = conn
        .query_row(
            "SELECT 1 FROM one_schema_steps WHERE step = ?1",
            params![STEP_P5_EVENT_CAUSATION_TRIAGE_V2],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !v2_applied {
        for sql in [
            "ALTER TABLE one_event_receipts ADD COLUMN causation_root_id TEXT",
            "ALTER TABLE one_event_receipts ADD COLUMN causation_chain_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE one_event_receipts ADD COLUMN hop_depth INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE one_event_receipts ADD COLUMN triage_evidence TEXT",
            "ALTER TABLE one_event_receipts ADD COLUMN triage_decision TEXT",
            "ALTER TABLE one_event_receipts ADD COLUMN triage_provider_id TEXT",
            "ALTER TABLE one_event_writebacks ADD COLUMN causation_root_id TEXT",
            "ALTER TABLE one_event_writebacks ADD COLUMN causation_chain_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE one_event_writebacks ADD COLUMN hop_depth INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(sql, []);
        }
        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_one_event_writebacks_ext_rcpt
                ON one_event_writebacks(space_id, external_receipt_id);
            "#,
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, '{}')",
            params![STEP_P5_EVENT_CAUSATION_TRIAGE_V2, now_epoch()],
        )?;
    }
    Ok(())
}

// ============================================================================
// Event Sources
// ============================================================================

pub fn upsert_event_source_in_tx(conn: &Connection, src: &EventSourceConfig) -> AppResult<()> {
    let config_json = serde_json::to_string(src)
        .map_err(|e| AppError::internal(format!("Failed to serialize event source: {e}")))?;
    conn.execute(
        "INSERT INTO one_event_sources (
            source_id, space_id, name, platform, enabled, signing_secret, config_json,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(source_id) DO UPDATE SET
            space_id = excluded.space_id,
            name = excluded.name,
            platform = excluded.platform,
            enabled = excluded.enabled,
            signing_secret = excluded.signing_secret,
            config_json = excluded.config_json,
            updated_at = excluded.updated_at",
        params![
            src.id,
            src.space_id,
            src.name,
            src.platform.as_str(),
            if src.enabled { 1 } else { 0 },
            src.signing_secret,
            config_json,
            src.created_at,
            src.updated_at,
        ],
    )?;
    Ok(())
}

pub fn get_event_source_by_id_in_tx(
    conn: &Connection,
    source_id: &str,
) -> AppResult<Option<EventSourceConfig>> {
    conn.query_row(
        "SELECT config_json FROM one_event_sources WHERE source_id = ?1",
        params![source_id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| {
        serde_json::from_str::<EventSourceConfig>(&raw)
            .map_err(|e| AppError::internal(format!("Corrupted event source JSON: {e}")))
    })
    .transpose()
}

pub fn list_event_sources_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<Vec<EventSourceConfig>> {
    let mut stmt = conn.prepare(
        "SELECT config_json FROM one_event_sources
         WHERE space_id = ?1
         ORDER BY updated_at DESC, source_id ASC",
    )?;
    let rows = stmt
        .query_map(params![space_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for raw in rows {
        let cfg: EventSourceConfig = serde_json::from_str(&raw)
            .map_err(|e| AppError::internal(format!("Corrupted event source JSON: {e}")))?;
        out.push(cfg);
    }
    Ok(out)
}

pub fn delete_event_source_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM one_event_sources WHERE space_id = ?1 AND source_id = ?2",
        params![space_id, source_id],
    )?;
    Ok(changed > 0)
}

// ============================================================================
// Event Rules
// ============================================================================

pub fn upsert_event_rule_in_tx(conn: &Connection, rule: &EventTriggerRule) -> AppResult<()> {
    let rule_json = serde_json::to_string(rule)
        .map_err(|e| AppError::internal(format!("Failed to serialize event rule: {e}")))?;
    conn.execute(
        "INSERT INTO one_event_rules (
            rule_id, space_id, source_id, version, name, enabled, rule_json, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(rule_id) DO UPDATE SET
            source_id = excluded.source_id,
            version = excluded.version,
            name = excluded.name,
            enabled = excluded.enabled,
            rule_json = excluded.rule_json,
            updated_at = excluded.updated_at",
        params![
            rule.id,
            rule.space_id,
            rule.source_id,
            rule.version,
            rule.name,
            if rule.enabled { 1 } else { 0 },
            rule_json,
            rule.created_at,
            rule.updated_at,
        ],
    )?;
    Ok(())
}

pub fn get_event_rule_in_tx(
    conn: &Connection,
    space_id: &str,
    rule_id: &str,
) -> AppResult<Option<EventTriggerRule>> {
    conn.query_row(
        "SELECT rule_json FROM one_event_rules WHERE space_id = ?1 AND rule_id = ?2",
        params![space_id, rule_id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| {
        serde_json::from_str::<EventTriggerRule>(&raw)
            .map_err(|e| AppError::internal(format!("Corrupted event rule JSON: {e}")))
    })
    .transpose()
}

pub fn list_event_rules_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id_filter: Option<&str>,
    enabled_only: bool,
) -> AppResult<Vec<EventTriggerRule>> {
    let mut sql = String::from("SELECT rule_json FROM one_event_rules WHERE space_id = ?1");
    if source_id_filter.is_some() {
        sql.push_str(" AND source_id = ?2");
    }
    if enabled_only {
        sql.push_str(" AND enabled = 1");
    }
    sql.push_str(" ORDER BY updated_at DESC, rule_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<String> = if let Some(sid) = source_id_filter {
        stmt.query_map(params![space_id, sid], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?
    } else {
        stmt.query_map(params![space_id], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut out = Vec::with_capacity(rows.len());
    for raw in rows {
        let rule: EventTriggerRule = serde_json::from_str(&raw)
            .map_err(|e| AppError::internal(format!("Corrupted event rule JSON: {e}")))?;
        out.push(rule);
    }
    Ok(out)
}

pub fn delete_event_rule_in_tx(
    conn: &Connection,
    space_id: &str,
    rule_id: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM one_event_rules WHERE space_id = ?1 AND rule_id = ?2",
        params![space_id, rule_id],
    )?;
    Ok(changed > 0)
}

// ============================================================================
// Event Receipts (Atomic Dedup & Audit Trail)
// ============================================================================

fn decode_receipt(row: &Row<'_>) -> rusqlite::Result<EventReceiptRecord> {
    Ok(EventReceiptRecord {
        receipt_id: row.get(0)?,
        space_id: row.get(1)?,
        source_id: row.get(2)?,
        external_event_id: row.get(3)?,
        rule_id: row.get(4)?,
        rule_version: row.get(5)?,
        status: row.get(6)?,
        reason_code: row.get(7)?,
        reason_detail: row.get(8)?,
        evaluation_path: row.get(9)?,
        llm_calls: row.get::<_, i64>(10)?.max(0) as u32,
        target_run_id: row.get(11)?,
        target_order_id: row.get(12)?,
        target_turn_id: row.get(13)?,
        source_context_json: row.get(14)?,
        received_at: row.get(15)?,
        updated_at: row.get(16)?,
        causation_root_id: row.get(17)?,
        causation_chain_json: row.get(18)?,
        hop_depth: row.get::<_, i64>(19)?.max(0) as u32,
        triage_evidence: row.get(20)?,
        triage_decision: row.get(21)?,
        triage_provider_id: row.get(22)?,
    })
}

const RECEIPT_SELECT_COLS: &str = "receipt_id, space_id, source_id, external_event_id, rule_id, rule_version,
                status, reason_code, reason_detail, evaluation_path, llm_calls,
                target_run_id, target_order_id, target_turn_id, source_context_json,
                received_at, updated_at, causation_root_id, causation_chain_json, hop_depth,
                triage_evidence, triage_decision, triage_provider_id";

pub fn find_receipts_for_event_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id: &str,
    external_event_id: &str,
) -> AppResult<Vec<EventReceiptRecord>> {
    let sql = format!(
        "SELECT {RECEIPT_SELECT_COLS}
         FROM one_event_receipts
         WHERE space_id = ?1
           AND source_id = ?2
           AND external_event_id = ?3
           AND status != 'skipped_rate_limited'
         ORDER BY received_at ASC, receipt_id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(
            params![space_id, source_id, external_event_id],
            decode_receipt,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_receipt_by_id_in_tx(
    conn: &Connection,
    space_id: &str,
    receipt_id: &str,
) -> AppResult<Option<EventReceiptRecord>> {
    let sql = format!(
        "SELECT {RECEIPT_SELECT_COLS}
         FROM one_event_receipts
         WHERE space_id = ?1 AND receipt_id = ?2"
    );
    conn.query_row(&sql, params![space_id, receipt_id], decode_receipt)
        .optional()
        .map_err(AppError::from)
}

pub fn list_event_receipts_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id_filter: Option<&str>,
    limit: usize,
) -> AppResult<Vec<EventReceiptRecord>> {
    let cap = limit.clamp(1, 200) as i64;
    if let Some(sid) = source_id_filter {
        let sql = format!(
            "SELECT {RECEIPT_SELECT_COLS}
             FROM one_event_receipts
             WHERE space_id = ?1 AND source_id = ?2
             ORDER BY received_at DESC, receipt_id DESC
             LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id, sid, cap], decode_receipt)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    } else {
        let sql = format!(
            "SELECT {RECEIPT_SELECT_COLS}
             FROM one_event_receipts
             WHERE space_id = ?1
             ORDER BY received_at DESC, receipt_id DESC
             LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id, cap], decode_receipt)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// Atomically claim `(space_id, source_id, external_event_id, rule_id)` via `INSERT OR IGNORE`.
/// Returns `Ok(true)` if THIS caller claimed the slot, or `Ok(false)` if another concurrent
/// delivery already claimed it (`A13`, `A45`, `A68`, `A96`).
pub fn try_insert_receipt_in_tx(
    conn: &Connection,
    rec: &EventReceiptRecord,
) -> AppResult<bool> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO one_event_receipts (
            receipt_id, space_id, source_id, external_event_id, rule_id, rule_version,
            status, reason_code, reason_detail, evaluation_path, llm_calls,
            target_run_id, target_order_id, target_turn_id, source_context_json,
            received_at, updated_at, causation_root_id, causation_chain_json, hop_depth,
            triage_evidence, triage_decision, triage_provider_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            rec.receipt_id,
            rec.space_id,
            rec.source_id,
            rec.external_event_id,
            rec.rule_id,
            rec.rule_version,
            rec.status,
            rec.reason_code,
            rec.reason_detail,
            rec.evaluation_path,
            rec.llm_calls as i64,
            rec.target_run_id,
            rec.target_order_id,
            rec.target_turn_id,
            rec.source_context_json,
            rec.received_at,
            rec.updated_at,
            rec.causation_root_id,
            rec.causation_chain_json,
            rec.hop_depth as i64,
            rec.triage_evidence,
            rec.triage_decision,
            rec.triage_provider_id,
        ],
    )?;
    Ok(inserted > 0)
}

#[allow(clippy::too_many_arguments)]
pub fn finalize_receipt_in_tx(
    conn: &Connection,
    receipt_id: &str,
    status: &str,
    reason_code: Option<&str>,
    reason_detail: Option<&str>,
    llm_calls: Option<u32>,
    triage_evidence: Option<&str>,
    triage_decision: Option<&str>,
    triage_provider_id: Option<&str>,
    target_run_id: Option<&str>,
    target_order_id: Option<&str>,
    target_turn_id: Option<&str>,
    causation_root_id: Option<&str>,
    causation_chain_json: Option<&str>,
    hop_depth: Option<u32>,
    source_context_json: Option<&str>,
    now: f64,
) -> AppResult<()> {
    conn.execute(
        "UPDATE one_event_receipts
         SET status = ?2,
             reason_code = ?3,
             reason_detail = ?4,
             llm_calls = COALESCE(?5, llm_calls),
             triage_evidence = COALESCE(?6, triage_evidence),
             triage_decision = COALESCE(?7, triage_decision),
             triage_provider_id = COALESCE(?8, triage_provider_id),
             target_run_id = COALESCE(?9, target_run_id),
             target_order_id = COALESCE(?10, target_order_id),
             target_turn_id = COALESCE(?11, target_turn_id),
             causation_root_id = COALESCE(?12, causation_root_id),
             causation_chain_json = COALESCE(?13, causation_chain_json),
             hop_depth = COALESCE(?14, hop_depth),
             source_context_json = COALESCE(?15, source_context_json),
             updated_at = ?16
         WHERE receipt_id = ?1",
        params![
            receipt_id,
            status,
            reason_code,
            reason_detail,
            llm_calls.map(|c| c as i64),
            triage_evidence,
            triage_decision,
            triage_provider_id,
            target_run_id,
            target_order_id,
            target_turn_id,
            causation_root_id,
            causation_chain_json,
            hop_depth.map(|d| d as i64),
            source_context_json,
            now,
        ],
    )?;
    Ok(())
}

/// Count currently active (non-terminal) workflow runs launched by `source_id` or `rule_id` (`A68`).
pub fn count_active_runs_for_rule_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id: &str,
    rule_id: Option<&str>,
) -> AppResult<u32> {
    let cnt: i64 = if let Some(rid) = rule_id {
        conn.query_row(
            "SELECT COUNT(DISTINCT r.target_run_id)
             FROM one_event_receipts r
             JOIN execution_runs e ON e.run_id = r.target_run_id AND e.space_id = r.space_id
             WHERE r.space_id = ?1
               AND r.source_id = ?2
               AND r.rule_id = ?3
               AND r.target_run_id IS NOT NULL
               AND e.status IN ('pending','running','waiting')",
            params![space_id, source_id, rid],
            |row| row.get(0),
        )?
    } else {
        conn.query_row(
            "SELECT COUNT(DISTINCT r.target_run_id)
             FROM one_event_receipts r
             JOIN execution_runs e ON e.run_id = r.target_run_id AND e.space_id = r.space_id
             WHERE r.space_id = ?1
               AND r.source_id = ?2
               AND r.target_run_id IS NOT NULL
               AND e.status IN ('pending','running','waiting')",
            params![space_id, source_id],
            |row| row.get(0),
        )?
    };
    Ok(cnt.max(0) as u32)
}

// ============================================================================
// Event Writebacks (Post-Confirmation External Delivery)
// ============================================================================

fn decode_writeback(row: &Row<'_>) -> rusqlite::Result<EventWritebackRecord> {
    let plat_raw: String = row.get(5)?;
    let platform = EventPlatform::parse(&plat_raw).unwrap_or(EventPlatform::Webhook);
    Ok(EventWritebackRecord {
        writeback_id: row.get(0)?,
        space_id: row.get(1)?,
        receipt_id: row.get(2)?,
        run_id: row.get(3)?,
        source_id: row.get(4)?,
        platform,
        plugin_id: row.get(6)?,
        capability_id: row.get(7)?,
        target_channel_id: row.get(8)?,
        reply_to_message_id: row.get(9)?,
        ticket_id: row.get(10)?,
        draft_revision: row.get(11)?,
        draft_body: row.get(12)?,
        draft_target_key: row.get(13)?,
        status: row.get(14)?,
        external_receipt_id: row.get(15)?,
        error: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        causation_root_id: row.get(19)?,
        causation_chain_json: row.get(20)?,
        hop_depth: row.get::<_, i64>(21)?.max(0) as u32,
    })
}

const WRITEBACK_SELECT_COLS: &str = "writeback_id, space_id, receipt_id, run_id, source_id, platform,
                plugin_id, capability_id, target_channel_id, reply_to_message_id, ticket_id,
                draft_revision, draft_body, draft_target_key, status,
                external_receipt_id, error, created_at, updated_at,
                causation_root_id, causation_chain_json, hop_depth";

pub fn insert_writeback_in_tx(conn: &Connection, wb: &EventWritebackRecord) -> AppResult<()> {
    conn.execute(
        "INSERT INTO one_event_writebacks (
            writeback_id, space_id, receipt_id, run_id, source_id, platform,
            plugin_id, capability_id, target_channel_id, reply_to_message_id, ticket_id,
            draft_revision, draft_body, draft_target_key, status,
            external_receipt_id, error, created_at, updated_at,
            causation_root_id, causation_chain_json, hop_depth
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
        params![
            wb.writeback_id,
            wb.space_id,
            wb.receipt_id,
            wb.run_id,
            wb.source_id,
            wb.platform.as_str(),
            wb.plugin_id,
            wb.capability_id,
            wb.target_channel_id,
            wb.reply_to_message_id,
            wb.ticket_id,
            wb.draft_revision,
            wb.draft_body,
            wb.draft_target_key,
            wb.status,
            wb.external_receipt_id,
            wb.error,
            wb.created_at,
            wb.updated_at,
            wb.causation_root_id,
            wb.causation_chain_json,
            wb.hop_depth as i64,
        ],
    )?;
    Ok(())
}

pub fn get_writeback_in_tx(
    conn: &Connection,
    space_id: &str,
    writeback_id: &str,
) -> AppResult<Option<EventWritebackRecord>> {
    let sql = format!(
        "SELECT {WRITEBACK_SELECT_COLS}
         FROM one_event_writebacks
         WHERE space_id = ?1 AND writeback_id = ?2"
    );
    conn.query_row(&sql, params![space_id, writeback_id], decode_writeback)
        .optional()
        .map_err(AppError::from)
}

pub fn list_writebacks_in_tx(
    conn: &Connection,
    space_id: &str,
    receipt_id_filter: Option<&str>,
) -> AppResult<Vec<EventWritebackRecord>> {
    if let Some(rid) = receipt_id_filter {
        let sql = format!(
            "SELECT {WRITEBACK_SELECT_COLS}
             FROM one_event_writebacks
             WHERE space_id = ?1 AND receipt_id = ?2
             ORDER BY updated_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id, rid], decode_writeback)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    } else {
        let sql = format!(
            "SELECT {WRITEBACK_SELECT_COLS}
             FROM one_event_writebacks
             WHERE space_id = ?1
             ORDER BY updated_at DESC
             LIMIT 100"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id], decode_writeback)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

pub fn update_writeback_draft_in_tx(
    conn: &Connection,
    wb: &EventWritebackRecord,
) -> AppResult<()> {
    conn.execute(
        "UPDATE one_event_writebacks
         SET ticket_id = ?3,
             target_channel_id = ?4,
             draft_revision = ?5,
             draft_body = ?6,
             draft_target_key = ?7,
             status = ?8,
             external_receipt_id = ?9,
             error = ?10,
             updated_at = ?11
         WHERE space_id = ?1 AND writeback_id = ?2",
        params![
            wb.space_id,
            wb.writeback_id,
            wb.ticket_id,
            wb.target_channel_id,
            wb.draft_revision,
            wb.draft_body,
            wb.draft_target_key,
            wb.status,
            wb.external_receipt_id,
            wb.error,
            wb.updated_at,
        ],
    )?;
    Ok(())
}
