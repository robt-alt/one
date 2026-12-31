use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::execution::wire::{
    decode_strict_str, encode_strict, GrantSnapshot, Mode, OperationInput, OperationReceipt,
    ProviderEnvironment, V1,
};
use crate::sessions::lease::{OpenedSession, RefChange, TurnEnd, TurnIntent};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;

/// Post-delivery managed temporary session retention window (24 hours = 86,400 seconds; 3.1 / D72).
pub const POST_DELIVERY_SESSION_TTL_SECS: f64 = 86_400.0;

#[derive(Debug, Clone)]
pub struct SessionRefCandidate {
    pub ref_id: String,
    pub session_id: String,
    pub native_id: Option<String>,
    pub revision: i64,
    pub provider_scope: String,
    pub environment: ProviderEnvironment,
}

/// Look up an active, non-expired, compatible reusable session reference in `space_id` (3.1 / D84).
#[allow(clippy::too_many_arguments)]
pub fn find_reusable_session_in_tx(
    conn: &Connection,
    space_id: &str,
    agent_id: &str,
    responsibility: &str,
    subject_key: &str,
    provider_scope: &str,
    expected_env: &ProviderEnvironment,
    now: f64,
) -> AppResult<Option<SessionRefCandidate>> {
    let mut stmt = conn.prepare(
        "SELECT f.ref_id, f.session_id, s.native_id, f.revision, s.provider_scope, s.environment_json
         FROM one_session_refs AS f
         JOIN one_sessions AS s ON s.session_id = f.session_id
         WHERE f.space_id = ?1
           AND f.agent_id = ?2
           AND f.responsibility = ?3
           AND f.subject_key = ?4
           AND f.revoked_at IS NULL
           AND (f.expires_at IS NULL OR f.expires_at > ?5)
           AND s.state = 'available'
           AND s.provider_scope = ?6
           AND s.native_id IS NOT NULL
         ORDER BY COALESCE(f.last_used_at, 0) DESC, f.revision DESC
         LIMIT 8",
    )?;
    let rows = stmt.query_map(
        params![space_id, agent_id, responsibility, subject_key, now, provider_scope],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        },
    )?;

    for item in rows {
        let (ref_id, session_id, native_id, revision, p_scope, env_json) = item?;
        let Ok(env) = decode_strict_str::<ProviderEnvironment>(&env_json) else {
            continue;
        };
        // Strict environment compatibility check (harness, model, account, cwd, sandbox, isolation)
        if env.provider_id == expected_env.provider_id
            && env.account_ref == expected_env.account_ref
            && env.harness == expected_env.harness
            && env.model == expected_env.model
            && env.cwd_identity == expected_env.cwd_identity
            && env.sandbox_mode == expected_env.sandbox_mode
            && env.isolation_ref == expected_env.isolation_ref
        {
            return Ok(Some(SessionRefCandidate {
                ref_id,
                session_id,
                native_id,
                revision,
                provider_scope: p_scope,
                environment: env,
            }));
        }
    }
    Ok(None)
}

/// Create a new One-managed `one_sessions` row and an active `one_session_refs` row in one tx.
pub fn create_session_and_ref_in_tx(
    tx: &Transaction<'_>,
    intent: &TurnIntent,
    provider_scope: &str,
    native_id: Option<&str>,
    now: f64,
) -> AppResult<(String, String, i64)> {
    let session_id = uid("osess");
    let ref_id = uid("osref");
    let env_json = encode_strict(&intent.environment)?;
    let access_json = encode_strict(&intent.grant)?;
    let clean_native = native_id.map(str::trim).filter(|s| !s.is_empty());

    tx.execute(
        "INSERT INTO one_sessions(session_id, provider_scope, native_id, environment_json, managed, state, updated_at)
         VALUES (?1, ?2, ?3, ?4, 1, 'available', ?5)",
        params![session_id, provider_scope, clean_native, env_json, now],
    )?;

    tx.execute(
        "INSERT INTO one_session_refs
            (ref_id, session_id, space_id, owner_kind, owner_id, agent_id, responsibility,
             subject_key, access_json, revision, expires_at, revoked_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, NULL, NULL, ?10)",
        params![
            ref_id,
            session_id,
            intent.space_id,
            intent.owner_kind,
            intent.owner_id,
            intent.agent_id,
            intent.responsibility,
            intent.subject_key,
            access_json,
            now
        ],
    )?;

    Ok((session_id, ref_id, 1))
}

/// Re-authorize or touch an existing `one_session_refs` row before turn checkout.
pub fn update_ref_access_in_tx(
    tx: &Transaction<'_>,
    ref_id: &str,
    grant: &GrantSnapshot,
    now: f64,
) -> AppResult<i64> {
    let access_json = encode_strict(grant)?;
    tx.execute(
        "UPDATE one_session_refs
         SET access_json=?1, revision=revision+1, last_used_at=?2
         WHERE ref_id=?3 AND revoked_at IS NULL",
        params![access_json, now, ref_id],
    )?;
    let rev: i64 = tx.query_row(
        "SELECT revision FROM one_session_refs WHERE ref_id=?1",
        params![ref_id],
        |r| r.get(0),
    )?;
    Ok(rev)
}

/// Insert a `pending` `provider_turn` row in `execution_operations` verifying no other active
/// `provider_turn` holds the same `session_id` (02#resume-cas).
#[allow(clippy::too_many_arguments)]
pub fn record_provider_turn_pending_in_tx(
    tx: &Transaction<'_>,
    intent: &TurnIntent,
    session_id: &str,
    ref_id: &str,
    ref_rev: i64,
    mode: Mode,
    fork_source_id: Option<String>,
    owner_instance: &str,
    lease_fence: i64,
    provider_scope: &str,
    now: f64,
) -> AppResult<bool> {
    let input = OperationInput::ProviderTurn {
        v: V1,
        agent_id: intent.agent_id.clone(),
        session_id: session_id.to_string(),
        ref_rev,
        mode,
        fence: lease_fence,
        task_key: intent.task_key.clone(),
        fork_source_id,
    };
    let input_json = encode_strict(&input)?;

    let (op_owner_kind, op_owner_id, op_key) = match &intent.attempt {
        Some(att) => (
            "attempt".to_string(),
            att.attempt_id.clone(),
            format!("turn:{}", intent.request_id),
        ),
        None => (
            intent.owner_kind.clone(),
            intent.owner_id.clone(),
            format!("turn:{}", intent.request_id),
        ),
    };

    let inserted = tx.execute(
        "INSERT INTO execution_operations
            (operation_id, space_id, owner_kind, owner_id, operation_key, handler,
             target_kind, target_id, input_json, status, revision, owner_instance,
             next_check_at, created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?5, 'provider_turn', 'session_ref', f.ref_id,
                ?6, 'pending', 1, ?7, ?8, ?9, ?9
         FROM one_session_refs f
         JOIN one_sessions s ON s.session_id = f.session_id
         WHERE f.ref_id = ?10 AND f.session_id = ?11 AND f.space_id = ?2
           AND f.agent_id = ?12 AND f.revision = ?13
           AND f.revoked_at IS NULL AND (f.expires_at IS NULL OR f.expires_at > ?9)
           AND s.state = 'available' AND s.provider_scope = ?14
           AND NOT EXISTS (
               SELECT 1 FROM execution_operations op
               JOIN one_session_refs other ON other.ref_id = op.target_id
               WHERE op.handler = 'provider_turn' AND op.target_kind = 'session_ref'
                 AND other.session_id = f.session_id
                 AND op.status NOT IN ('done', 'void')
           )
         ON CONFLICT DO NOTHING",
        params![
            intent.turn_id,
            intent.space_id,
            op_owner_kind,
            op_owner_id,
            op_key,
            input_json,
            owner_instance,
            now + 60.0,
            now,
            ref_id,
            session_id,
            intent.agent_id,
            ref_rev,
            provider_scope
        ],
    )?;

    Ok(inserted == 1)
}

/// Bind observed `native_id` (if newly discovered on `Fresh`/`Fork`) and atomically transition
/// `provider_turn` from `pending -> sent` ONLY if ref, session, fence, and instance still match
/// (02#resume-cas / P0-8).
#[allow(clippy::too_many_arguments)]
pub fn commit_send_permit_in_tx(
    tx: &Transaction<'_>,
    turn_id: &str,
    space_id: &str,
    session_id: &str,
    ref_id: &str,
    ref_rev: i64,
    owner_instance: &str,
    lease_fence: i64,
    expected_op_rev: i64,
    provider_scope: &str,
    opened: &OpenedSession,
    now: f64,
) -> AppResult<i64> {
    // If a new native_id was established during handshake, bind it conditionally on one_sessions
    // (unique index one_native_session prevents silently hijacking another session!).
    if let Some(native) = opened
        .native_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let existing_native: Option<String> = tx
            .query_row(
                "SELECT native_id FROM one_sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        match existing_native {
            None => {
                // Ensure no other session already owns this native_id
                let conflict: i64 = tx.query_row(
                    "SELECT COUNT(1) FROM one_sessions
                     WHERE provider_scope = ?1 AND native_id = ?2 AND session_id <> ?3",
                    params![provider_scope, native, session_id],
                    |r| r.get(0),
                )?;
                if conflict > 0 {
                    return Err(AppError::conflict("session.native_id_collision"));
                }
                tx.execute(
                    "UPDATE one_sessions SET native_id=?1, updated_at=?2
                     WHERE session_id=?3 AND native_id IS NULL",
                    params![native, now, session_id],
                )?;
            }
            Some(ref stored) if stored != native => {
                return Err(AppError::conflict("session.native_id_mismatch"));
            }
            Some(_) => {}
        }
    }

    let receipt = OperationReceipt::ProviderTurn {
        v: V1,
        mode: opened.observed_mode,
        handshake_ref: opened.handshake_ref.clone(),
        native_turn_id: None,
        process: opened.process.clone(),
        remote_job_id: opened.remote_job_id.clone(),
        accepted_at: Some(now),
        end_evidence_ref: None,
        usage: None,
        result_ref: None,
    };
    let receipt_json = encode_strict(&receipt)?;

    let updated = tx.execute(
        "UPDATE execution_operations AS op
         SET status='sent', revision=revision+1, receipt_json=?1, updated_at=?2, next_check_at=?3
         WHERE operation_id=?4 AND handler='provider_turn' AND status='pending'
           AND space_id=?5 AND owner_instance=?6 AND revision=?7
           AND target_kind='session_ref' AND target_id=?8
           AND json_extract(input_json, '$.v') = 1
           AND json_extract(input_json, '$.kind') = 'provider_turn'
           AND json_extract(input_json, '$.fence') = ?9
           AND EXISTS (
               SELECT 1 FROM one_session_refs f
               JOIN one_sessions s ON s.session_id = f.session_id
               WHERE f.ref_id = op.target_id AND f.space_id = op.space_id
                 AND f.revoked_at IS NULL
                 AND (f.expires_at IS NULL OR f.expires_at > ?2)
                 AND s.state = 'available' AND s.provider_scope = ?10
                 AND f.session_id = ?11 AND f.revision = ?12
           )",
        params![
            receipt_json,
            now,
            now + 60.0,
            turn_id,
            space_id,
            owner_instance,
            expected_op_rev,
            ref_id,
            lease_fence,
            provider_scope,
            session_id,
            ref_rev
        ],
    )?;

    if updated != 1 {
        return Err(AppError::conflict("session.send_permit_rejected"));
    }

    Ok(expected_op_rev + 1)
}

/// Settle a `provider_turn` operation (`done` / `void` / `unknown`) and optionally update ref expiry.
#[allow(clippy::too_many_arguments)]
pub fn finish_provider_turn_in_tx(
    tx: &Transaction<'_>,
    turn_id: &str,
    space_id: &str,
    ref_id: &str,
    owner_instance: &str,
    lease_fence: i64,
    end: &TurnEnd,
    now: f64,
) -> AppResult<bool> {
    let existing_receipt: Option<String> = tx
        .query_row(
            "SELECT receipt_json FROM execution_operations
             WHERE operation_id=?1 AND space_id=?2 AND handler='provider_turn'
               AND owner_instance=?3 AND json_extract(input_json, '$.fence') = ?4
               AND status NOT IN ('done', 'void')",
            params![turn_id, space_id, owner_instance, lease_fence],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    let next_receipt_json = if let Some(raw) = existing_receipt {
        let mut r: OperationReceipt = decode_strict_str(&raw)?;
        if let OperationReceipt::ProviderTurn {
            ref mut native_turn_id,
            ref mut end_evidence_ref,
            ref mut result_ref,
            ..
        } = r
        {
            if end.native_turn_id.is_some() {
                *native_turn_id = end.native_turn_id.clone();
            }
            if end.end_evidence_ref.is_some() {
                *end_evidence_ref = end.end_evidence_ref.clone();
            }
            if end.result_ref.is_some() {
                *result_ref = end.result_ref.clone();
            }
        }
        Some(encode_strict(&r)?)
    } else {
        None
    };

    let target_status = match end.status.as_str() {
        "done" | "void" | "unknown" => end.status.as_str(),
        _ => "done",
    };

    let updated = tx.execute(
        "UPDATE execution_operations
         SET status=?1, revision=revision+1,
             receipt_json=COALESCE(?2, receipt_json),
             next_check_at=?3, updated_at=?4
         WHERE operation_id=?5 AND space_id=?6 AND handler='provider_turn'
           AND owner_instance=?7 AND json_extract(input_json, '$.fence') = ?8
           AND status NOT IN ('done', 'void')",
        params![
            target_status,
            next_receipt_json,
            if target_status == "unknown" {
                Some(now + 15.0)
            } else {
                None
            },
            now,
            turn_id,
            space_id,
            owner_instance,
            lease_fence
        ],
    )?;

    if updated == 1 {
        tx.execute(
            "UPDATE one_session_refs SET last_used_at=?1 WHERE ref_id=?2",
            params![now, ref_id],
        )?;
        // 3.1 24h TTL law: ONLY extend `expires_at` on actual normal completion (`done` + confirmed stopped).
        // Failed / void / unknown / fresh-fallback turns NEVER extend an existing ref!
        if target_status == "done" && end.confirmed_stopped {
            if let Some(ttl_secs) = end.extend_expiry_secs {
                let new_exp = now + ttl_secs;
                tx.execute(
                    "UPDATE one_session_refs
                     SET expires_at = CASE WHEN expires_at IS NULL OR expires_at < ?1 THEN ?1 ELSE expires_at END
                     WHERE ref_id = ?2 AND revoked_at IS NULL",
                    params![new_exp, ref_id],
                )?;
            }
        }
    }

    Ok(updated == 1)
}

/// Set the initial 24-hour post-delivery TTL (`delivered_at + 86400.0`) on active session refs
/// belonging to `(space_id, owner_kind, owner_id)` strictly where `expires_at IS NULL`.
///
/// Idempotent on delivery replay: already-stamped refs are NEVER extended by a replay (3.1).
pub fn mark_delivered_session_ttl_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    owner_kind: &str,
    owner_id: &str,
    delivered_at: f64,
) -> AppResult<usize> {
    let expires_at = delivered_at + POST_DELIVERY_SESSION_TTL_SECS;
    let updated = tx.execute(
        "UPDATE one_session_refs
         SET expires_at = ?1, revision = revision + 1
         WHERE space_id = ?2
           AND owner_kind = ?3
           AND owner_id = ?4
           AND revoked_at IS NULL
           AND expires_at IS NULL",
        params![expires_at, space_id, owner_kind, owner_id],
    )?;
    Ok(updated)
}

/// Retire a session produced by a non-resumable provider (`builtin` / `ollama`) once its single
/// turn finishes cleanly so it exits reusable candidates with 0 24h retention and 0 native delete.
pub fn retire_non_resumable_session_in_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    ref_id: &str,
    now: f64,
) -> AppResult<()> {
    tx.execute(
        "UPDATE one_session_refs SET revoked_at = ?1, revision = revision + 1
         WHERE ref_id = ?2 AND revoked_at IS NULL",
        params![now, ref_id],
    )?;
    tx.execute(
        "UPDATE one_sessions SET state = 'retired', updated_at = ?1
         WHERE session_id = ?2 AND state = 'available'",
        params![now, session_id],
    )?;
    Ok(())
}

/// Create an imported (`managed = 0`) session & ref row (e.g. external imported history).
/// Cleanup will ONLY unlink its refs and invoke 0 native delete calls.
#[allow(clippy::too_many_arguments)]
pub fn create_imported_session_and_ref_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    owner_kind: &str,
    owner_id: &str,
    agent_id: &str,
    responsibility: &str,
    subject_key: &str,
    provider_scope: &str,
    native_id: &str,
    env: &ProviderEnvironment,
    grant: &GrantSnapshot,
    expires_at: Option<f64>,
    now: f64,
) -> AppResult<(String, String)> {
    let session_id = uid("osess");
    let ref_id = uid("osref");
    let env_json = encode_strict(env)?;
    let access_json = encode_strict(grant)?;
    tx.execute(
        "INSERT INTO one_sessions(session_id, provider_scope, native_id, environment_json, managed, state, updated_at)
         VALUES (?1, ?2, ?3, ?4, 0, 'available', ?5)",
        params![session_id, provider_scope, native_id, env_json, now],
    )?;
    tx.execute(
        "INSERT INTO one_session_refs
            (ref_id, session_id, space_id, owner_kind, owner_id, agent_id, responsibility,
             subject_key, access_json, revision, expires_at, revoked_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, NULL, ?11)",
        params![
            ref_id,
            session_id,
            space_id,
            owner_kind,
            owner_id,
            agent_id,
            responsibility,
            subject_key,
            access_json,
            expires_at,
            now
        ],
    )?;
    Ok((session_id, ref_id))
}

/// Outcome of claiming an expired `one_sessions` row inside a write transaction (3.1 cleanup state machine).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpiredSessionClaim {
    /// Skipped (already cleaning/retired, active turn in flight, or fork-source protected).
    Skipped,
    /// One or more expired refs were revoked, but another live unexpired ref still shares this session!
    SharedRefProtected { revoked_expired_refs: usize },
    /// Imported session (`managed = 0`): expired refs revoked and session retired with 0 native deletes.
    ImportedUnlinked { revoked_expired_refs: usize },
    /// Managed session (`managed = 1`): transitioned `available -> cleaning` with durable cleanup op.
    ManagedNeedsDelete {
        operation_id: String,
        space_id: String,
        provider_scope: String,
        native_id: Option<String>,
        revoked_expired_refs: usize,
    },
}

/// Scan distinct `session_id`s that currently have at least one non-revoked expired ref (`expires_at <= now`).
pub fn list_expired_cleanup_candidates_in_tx(
    conn: &Connection,
    now: f64,
) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT s.session_id
         FROM one_sessions AS s
         JOIN one_session_refs AS f ON f.session_id = s.session_id
         WHERE s.state = 'available'
           AND f.revoked_at IS NULL
           AND f.expires_at IS NOT NULL
           AND f.expires_at <= ?1
         ORDER BY s.updated_at ASC, s.session_id ASC
         LIMIT 64",
    )?;
    let rows = stmt.query_map(params![now], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Transactionally re-check shared refs, unresolved turns, fork-source protection, and `managed`
/// before transitioning a managed expired session `available -> cleaning` (3.1).
pub fn claim_expired_session_cleanup_in_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    owner_instance: &str,
    now: f64,
) -> AppResult<ExpiredSessionClaim> {
    let row: Option<(String, Option<String>, i64, String)> = tx
        .query_row(
            "SELECT provider_scope, native_id, managed, state FROM one_sessions WHERE session_id = ?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((provider_scope, native_id, managed, state)) = row else {
        return Ok(ExpiredSessionClaim::Skipped);
    };
    if state != "available" {
        return Ok(ExpiredSessionClaim::Skipped);
    }

    // 1. Protect any in-flight or unresolved `provider_turn` (including cross-expiry active turns!).
    let unresolved_turns: i64 = tx.query_row(
        "SELECT COUNT(1)
         FROM execution_operations AS op
         JOIN one_session_refs AS f ON f.ref_id = op.target_id
         WHERE op.handler = 'provider_turn'
           AND op.target_kind = 'session_ref'
           AND f.session_id = ?1
           AND op.status NOT IN ('done', 'void')",
        params![session_id],
        |r| r.get(0),
    )?;
    if unresolved_turns > 0 {
        return Ok(ExpiredSessionClaim::Skipped);
    }

    // 2. Fork-source protection: never clean a native session referenced as `fork_source_id` by an active turn.
    if let Some(ref nid) = native_id {
        let active_fork_users: i64 = tx.query_row(
            "SELECT COUNT(1)
             FROM execution_operations
             WHERE handler = 'provider_turn'
               AND status NOT IN ('done', 'void')
               AND json_extract(input_json, '$.fork_source_id') = ?1",
            params![nid],
            |r| r.get(0),
        )?;
        if active_fork_users > 0 {
            return Ok(ExpiredSessionClaim::Skipped);
        }
    }

    // 3. Look up a representative `space_id` before revoking expired refs.
    let sample_space_id: String = tx
        .query_row(
            "SELECT space_id FROM one_session_refs WHERE session_id = ?1 LIMIT 1",
            params![session_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "space_default".to_string());

    // 4. Revoke expired refs only; check whether any non-expired / infinite ref still shares this session!
    let revoked_expired_refs = tx.execute(
        "UPDATE one_session_refs
         SET revoked_at = ?1, revision = revision + 1
         WHERE session_id = ?2
           AND revoked_at IS NULL
           AND expires_at IS NOT NULL
           AND expires_at <= ?1",
        params![now, session_id],
    )?;

    let remaining_live_refs: i64 = tx.query_row(
        "SELECT COUNT(1)
         FROM one_session_refs
         WHERE session_id = ?1
           AND revoked_at IS NULL
           AND (expires_at IS NULL OR expires_at > ?2)",
        params![session_id, now],
        |r| r.get(0),
    )?;
    if remaining_live_refs > 0 {
        return Ok(ExpiredSessionClaim::SharedRefProtected {
            revoked_expired_refs,
        });
    }

    // 5. Imported session (`managed == 0`): unlink/retire ONLY — ZERO native delete calls!
    if managed == 0 {
        tx.execute(
            "UPDATE one_sessions SET state = 'retired', updated_at = ?1
             WHERE session_id = ?2 AND state = 'available'",
            params![now, session_id],
        )?;
        return Ok(ExpiredSessionClaim::ImportedUnlinked {
            revoked_expired_refs,
        });
    }

    // 6. Managed session (`managed == 1`): transition `available -> cleaning` + durable Cleanup op.
    let transitioned = tx.execute(
        "UPDATE one_sessions SET state = 'cleaning', updated_at = ?1
         WHERE session_id = ?2 AND state = 'available'",
        params![now, session_id],
    )?;
    if transitioned != 1 {
        return Ok(ExpiredSessionClaim::Skipped);
    }

    let operation_id = uid("scln");
    let op_input = OperationInput::Cleanup {
        v: V1,
        resource_id: session_id.to_string(),
        revision: 1,
        evidence_refs: Vec::new(),
    };
    let input_json = encode_strict(&op_input)?;
    tx.execute(
        "INSERT OR IGNORE INTO execution_operations
            (operation_id, space_id, owner_kind, owner_id, operation_key, handler,
             target_kind, target_id, input_json, status, revision, owner_instance,
             next_check_at, created_at, updated_at)
         VALUES (?1, ?2, 'session', ?3, ?4, 'session_cleanup', 'session', ?3,
                 ?5, 'sent', 1, ?6, ?7, ?8, ?8)",
        params![
            operation_id,
            sample_space_id,
            session_id,
            format!("session_cleanup:{session_id}"),
            input_json,
            owner_instance,
            now + 60.0,
            now
        ],
    )?;

    Ok(ExpiredSessionClaim::ManagedNeedsDelete {
        operation_id,
        space_id: sample_space_id,
        provider_scope,
        native_id,
        revoked_expired_refs,
    })
}

/// Settle a claimed managed session cleanup operation (`cleaning -> retired` + `done`, or `unknown`).
pub fn settle_session_cleanup_in_tx(
    tx: &Transaction<'_>,
    operation_id: &str,
    session_id: &str,
    deleted_ok: bool,
    proof_ref: &str,
    now: f64,
) -> AppResult<()> {
    if deleted_ok {
        let receipt = OperationReceipt::Cleanup {
            v: V1,
            resource_id: session_id.to_string(),
            revision: 1,
            proof_ref: proof_ref.to_string(),
        };
        let receipt_json = encode_strict(&receipt)?;
        tx.execute(
            "UPDATE one_sessions SET state = 'retired', updated_at = ?1
             WHERE session_id = ?2 AND state = 'cleaning'",
            params![now, session_id],
        )?;
        tx.execute(
            "UPDATE execution_operations
             SET status = 'done', revision = revision + 1, receipt_json = ?1,
                 next_check_at = NULL, updated_at = ?2
             WHERE operation_id = ?3 AND handler = 'session_cleanup'",
            params![receipt_json, now, operation_id],
        )?;
    } else {
        tx.execute(
            "UPDATE execution_operations
             SET status = 'unknown', revision = revision + 1, next_check_at = ?1, updated_at = ?2
             WHERE operation_id = ?3 AND handler = 'session_cleanup'",
            params![now + 60.0, now, operation_id],
        )?;
    }
    Ok(())
}

/// Apply a synchronous `RefChange` inside the caller's transaction (`SessionManager::release_ref_in_tx`).
pub fn release_ref_in_tx(tx: &Transaction<'_>, change: &RefChange) -> AppResult<()> {
    match change {
        RefChange::Revoke { ref_id, now } => {
            tx.execute(
                "UPDATE one_session_refs SET revoked_at=?1, revision=revision+1
                 WHERE ref_id=?2 AND revoked_at IS NULL",
                params![now, ref_id],
            )?;
        }
        RefChange::SetExpiry { ref_id, expires_at } => {
            tx.execute(
                "UPDATE one_session_refs SET expires_at=?1, revision=revision+1
                 WHERE ref_id=?2 AND revoked_at IS NULL",
                params![expires_at, ref_id],
            )?;
        }
        RefChange::TouchUsed { ref_id, now } => {
            tx.execute(
                "UPDATE one_session_refs SET last_used_at=?1 WHERE ref_id=?2",
                params![now, ref_id],
            )?;
        }
    }
    Ok(())
}

/// Scan all unresolved `provider_turn` operations across ALL spaces on Core startup (D87 / A265).
pub fn scan_unresolved_provider_turns_in_tx(
    conn: &Connection,
) -> AppResult<Vec<(String, String, String, String, i64, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT op.operation_id, op.space_id, f.session_id, f.agent_id,
                COALESCE(json_extract(op.input_json, '$.fence'), 1),
                json_extract(op.input_json, '$.task_key')
         FROM execution_operations AS op
         JOIN one_session_refs AS f ON f.ref_id = op.target_id
         WHERE op.handler = 'provider_turn'
           AND op.target_kind = 'session_ref'
           AND op.status NOT IN ('done', 'void')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}
