use rusqlite::{params, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::domain::activity::ExecutionStep;
use crate::domain::space::DEFAULT_SPACE_ID;
use crate::domain::work::{
    ApprovalPolicy, EffectLevel, IsolationMode, UpdateWorkOrderMetaInput, WorkArtifact,
    WorkCheckpoint, WorkOrder, WorkOrderStatus, WorkReview, WorkStage, WorkStageKind,
    WorkStageStatus, WorkUnit, WorkUnitStatus, WorkVerification,
};
use crate::infra::sqlite::db::Database;
use crate::infra::work::driver::CapturedArtifact;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone)]
pub struct NewWorkUnitRecord {
    pub title: String,
    pub brief_override: String,
    pub workspace_id: String,
    pub target_cwd: String,
    pub driver_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone)]
pub struct NewWorkStageRecord {
    pub title: String,
    pub role_key: String,
    pub stage_kind: WorkStageKind,
    pub units: Vec<NewWorkUnitRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct NewWorkOrderRecord {
    pub space_id: String,
    pub title: String,
    pub brief: String,
    pub root_workspace_id: String,
    pub source_room_id: String,
    pub source_msg_id: Option<i64>,
    pub source_doc_ids: Vec<i64>,
    pub isolation_mode: IsolationMode,
    pub approval_policy: ApprovalPolicy,
    pub effect_level: EffectLevel,
    pub status: WorkOrderStatus,
    pub max_rework_rounds: i32,
    pub parent_agent_id: String,
    pub next_role: String,
    pub target_order_id: String,
    pub parent_order_id: String,
    pub depends_on_order_ids: Vec<String>,
    pub execution_mode: String,
    pub raw_input: String,
    pub task_meta: Map<String, Value>,
    pub stages: Vec<NewWorkStageRecord>,
}

#[derive(Clone)]
pub struct WorkRepo {
    db: Database,
}

impl WorkRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn resolve_order_space_id(&self, rec: &NewWorkOrderRecord) -> String {
        let conn = self.db.lock();
        let root_ws = rec.root_workspace_id.trim();
        if !root_ws.is_empty() {
            if let Ok(Some(sid)) = conn
                .query_row(
                    "SELECT space_id FROM workspaces WHERE id = ?1",
                    params![root_ws],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                let clean = sid.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
        let room_id = rec.source_room_id.trim();
        if !room_id.is_empty() {
            if let Ok(Some(sid)) = conn
                .query_row(
                    "SELECT space_id FROM rooms WHERE id = ?1",
                    params![room_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                let clean = sid.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
        drop(conn);
        let explicit = rec.space_id.trim();
        if !explicit.is_empty() {
            return explicit.to_string();
        }
        DEFAULT_SPACE_ID.to_string()
    }

    /// Atomically persist a WorkOrder with all of its serial Stages and parallel Units.
    pub fn create_order(&self, rec: &NewWorkOrderRecord) -> AppResult<WorkOrder> {
        let order_id = uid("wo");
        let ts = now_epoch();
        let resolved_space_id = self.resolve_order_space_id(rec);
        let doc_ids_json = serde_json::to_string(&rec.source_doc_ids)?;
        let deps_json = serde_json::to_string(&rec.depends_on_order_ids)?;
        let task_meta_json = serde_json::to_string(&rec.task_meta)?;

        {
            let conn = self.db.lock();
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: AppResult<()> = (|| {
                conn.execute(
                    r#"
                    INSERT INTO work_orders (
                        id, space_id, title, brief, root_workspace_id, source_room_id, source_msg_id,
                        card_msg_id, source_doc_ids_json, isolation_mode, approval_policy,
                        effect_level, status, current_stage_index, max_rework_rounds, rework_count,
                        delivery_summary, parent_agent_id, next_role, parent_summary,
                        target_order_id, parent_order_id, depends_on_order_ids_json,
                        execution_mode, raw_input, task_meta_json, created_at, updated_at
                    ) VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?10, ?11, ?12, 0, ?13, 0, '',
                        ?14, ?15, '', ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23
                    )
                    "#,
                    params![
                        order_id,
                        resolved_space_id,
                        rec.title.trim(),
                        rec.brief.trim(),
                        rec.root_workspace_id.trim(),
                        rec.source_room_id.trim(),
                        rec.source_msg_id,
                        doc_ids_json,
                        rec.isolation_mode.as_str(),
                        rec.approval_policy.as_str(),
                        rec.effect_level.as_str(),
                        rec.status.as_str(),
                        rec.max_rework_rounds.clamp(0, 10),
                        rec.parent_agent_id.trim(),
                        rec.next_role.trim(),
                        rec.target_order_id.trim(),
                        rec.parent_order_id.trim(),
                        deps_json,
                        rec.execution_mode.trim(),
                        rec.raw_input.trim(),
                        task_meta_json,
                        ts,
                        ts,
                    ],
                )?;

                for (s_idx, st) in rec.stages.iter().enumerate() {
                    let stage_id = uid("ws");
                    conn.execute(
                        r#"
                        INSERT INTO work_stages (
                            id, order_id, stage_index, title, role_key, stage_kind,
                            status, join_summary, created_at, updated_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', '', ?7, ?8)
                        "#,
                        params![
                            stage_id,
                            order_id,
                            s_idx as i32,
                            st.title.trim(),
                            st.role_key.trim(),
                            st.stage_kind.as_str(),
                            ts,
                            ts,
                        ],
                    )?;

                    for unit in &st.units {
                        let unit_id = uid("wu");
                        conn.execute(
                            r#"
                            INSERT INTO work_units (
                                id, order_id, stage_id, title, brief_override,
                                workspace_id, target_cwd, driver_id, agent_id,
                                provider_session_id, sandbox_path, sandbox_meta_json,
                                status, current_round, retry_count, summary, error,
                                created_at, updated_at
                            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', '', '{}', 'pending', 0, 0, '', '', ?10, ?11)
                            "#,
                            params![
                                unit_id,
                                order_id,
                                stage_id,
                                unit.title.trim(),
                                unit.brief_override.trim(),
                                unit.workspace_id.trim(),
                                unit.target_cwd.trim(),
                                unit.driver_id.trim(),
                                unit.agent_id.trim(),
                                ts,
                                ts,
                            ],
                        )?;
                    }
                }
                Ok(())
            })();
            match res {
                Ok(()) => conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }

        Ok(self.get_order(&order_id)?.expect("work order just inserted"))
    }

    /// Atomically append a new `WorkStage` (and its parallel `WorkUnit`s) to an existing WorkOrder,
    /// returning the newly assigned `stage_index`.
    pub fn append_stage(&self, order_id: &str, stage: &NewWorkStageRecord) -> AppResult<i32> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res: AppResult<i32> = (|| {
            let next_idx: i32 = conn.query_row(
                "SELECT COALESCE(MAX(stage_index), -1) + 1 FROM work_stages WHERE order_id = ?1",
                params![order_id],
                |r| r.get(0),
            )?;
            let stage_id = uid("ws");
            conn.execute(
                r#"
                INSERT INTO work_stages (
                    id, order_id, stage_index, title, role_key, stage_kind,
                    status, join_summary, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', '', ?7, ?8)
                "#,
                params![
                    stage_id,
                    order_id,
                    next_idx,
                    stage.title.trim(),
                    stage.role_key.trim(),
                    stage.stage_kind.as_str(),
                    ts,
                    ts,
                ],
            )?;
            for unit in &stage.units {
                let unit_id = uid("wu");
                conn.execute(
                    r#"
                    INSERT INTO work_units (
                        id, order_id, stage_id, title, brief_override,
                        workspace_id, target_cwd, driver_id, agent_id,
                        provider_session_id, sandbox_path, sandbox_meta_json,
                        status, current_round, retry_count, summary, error,
                        created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', '', '{}', 'pending', 0, 0, '', '', ?10, ?11)
                    "#,
                    params![
                        unit_id,
                        order_id,
                        stage_id,
                        unit.title.trim(),
                        unit.brief_override.trim(),
                        unit.workspace_id.trim(),
                        unit.target_cwd.trim(),
                        unit.driver_id.trim(),
                        unit.agent_id.trim(),
                        ts,
                        ts,
                    ],
                )?;
            }
            conn.execute(
                "UPDATE work_orders SET updated_at = ?2 WHERE id = ?1",
                params![order_id, ts],
            )?;
            Ok(next_idx)
        })();
        match res {
            Ok(idx) => {
                conn.execute_batch("COMMIT")?;
                Ok(idx)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn list_orders(&self) -> AppResult<Vec<WorkOrder>> {
        let ids: Vec<String> = {
            let conn = self.db.lock();
            let mut stmt =
                conn.prepare("SELECT id FROM work_orders ORDER BY updated_at DESC, created_at DESC")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut orders = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(o) = self.get_order(&id)? {
                orders.push(o);
            }
        }
        Ok(orders)
    }

    pub fn list_orders_in_space(&self, space_id: &str) -> AppResult<Vec<WorkOrder>> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let ids: Vec<String> = {
            let conn = self.db.lock();
            let mut stmt = conn.prepare(
                "SELECT id FROM work_orders WHERE space_id = ?1 ORDER BY updated_at DESC, created_at DESC",
            )?;
            let rows = stmt
                .query_map(params![sid], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut orders = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(o) = self.get_order(&id)? {
                orders.push(o);
            }
        }
        Ok(orders)
    }

    pub fn get_order(&self, order_id: &str) -> AppResult<Option<WorkOrder>> {
        let conn = self.db.lock();
        let (mut order, raw_effect_level) = match conn
            .query_row(
                "SELECT * FROM work_orders WHERE id = ?1",
                params![order_id],
                |row| {
                    let doc_ids_raw: String = row.get("source_doc_ids_json")?;
                    let source_doc_ids: Vec<i64> =
                        serde_json::from_str(&doc_ids_raw).unwrap_or_default();
                    let deps_raw: String = row
                        .get::<_, String>("depends_on_order_ids_json")
                        .unwrap_or_else(|_| "[]".to_string());
                    let depends_on_order_ids: Vec<String> =
                        serde_json::from_str(&deps_raw).unwrap_or_default();
                    let task_meta_raw: String = row
                        .get::<_, String>("task_meta_json")
                        .unwrap_or_else(|_| "{}".to_string());
                    let task_meta: Map<String, Value> =
                        serde_json::from_str(&task_meta_raw).unwrap_or_default();
                    let iso_raw: String = row.get("isolation_mode")?;
                    let pol_raw: String = row.get("approval_policy")?;
                    let eff_raw: String = row.get::<_, String>("effect_level").unwrap_or_default();
                    let status_raw: String = row.get("status")?;
                    Ok((
                        WorkOrder {
                            id: row.get("id")?,
                            space_id: row
                                .get::<_, String>("space_id")
                                .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string()),
                            title: row.get("title")?,
                            brief: row.get("brief")?,
                            root_workspace_id: row.get("root_workspace_id")?,
                            source_room_id: row.get("source_room_id")?,
                            source_msg_id: row.get("source_msg_id")?,
                            card_msg_id: row.get("card_msg_id")?,
                            source_doc_ids,
                            isolation_mode: IsolationMode::from_str_lossy(&iso_raw),
                            approval_policy: ApprovalPolicy::from_str_lossy(&pol_raw),
                            effect_level: EffectLevel::from_str_lossy(&eff_raw),
                            status: WorkOrderStatus::from_str_lossy(&status_raw),
                            current_stage_index: row.get("current_stage_index")?,
                            max_rework_rounds: row.get("max_rework_rounds")?,
                            rework_count: row.get("rework_count")?,
                            delivery_summary: row.get("delivery_summary")?,
                            parent_agent_id: row
                                .get::<_, String>("parent_agent_id")
                                .unwrap_or_default(),
                            next_role: row.get::<_, String>("next_role").unwrap_or_default(),
                            parent_summary: row
                                .get::<_, String>("parent_summary")
                                .unwrap_or_default(),
                            target_order_id: row
                                .get::<_, String>("target_order_id")
                                .unwrap_or_default(),
                            parent_order_id: row
                                .get::<_, String>("parent_order_id")
                                .unwrap_or_default(),
                            depends_on_order_ids,
                            execution_mode: row
                                .get::<_, String>("execution_mode")
                                .unwrap_or_default(),
                            raw_input: row.get::<_, String>("raw_input").unwrap_or_default(),
                            task_meta,
                            created_at: row.get("created_at")?,
                            updated_at: row.get("updated_at")?,
                            stages: Vec::new(),
                        },
                        eff_raw,
                    ))
                },
            )
            .optional()?
        {
            Some(pair) => pair,
            None => return Ok(None),
        };

        let mut st_stmt = conn.prepare(
            "SELECT * FROM work_stages WHERE order_id = ?1 ORDER BY stage_index ASC",
        )?;
        let mut stages: Vec<WorkStage> = st_stmt
            .query_map(params![order_id], |row| {
                let kind_raw: String = row.get("stage_kind")?;
                let status_raw: String = row.get("status")?;
                Ok(WorkStage {
                    id: row.get("id")?,
                    order_id: row.get("order_id")?,
                    stage_index: row.get("stage_index")?,
                    title: row.get("title")?,
                    role_key: row.get("role_key")?,
                    stage_kind: WorkStageKind::from_str_lossy(&kind_raw),
                    status: WorkStageStatus::from_str_lossy(&status_raw),
                    join_summary: row.get("join_summary")?,
                    created_at: row.get("created_at")?,
                    updated_at: row.get("updated_at")?,
                    units: Vec::new(),
                    reviews: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(st_stmt);

        for stage in &mut stages {
            let mut u_stmt = conn.prepare(
                "SELECT * FROM work_units WHERE stage_id = ?1 ORDER BY rowid ASC",
            )?;
            let mut units: Vec<WorkUnit> = u_stmt
                .query_map(params![&stage.id], |row| {
                    let meta_raw: String = row.get("sandbox_meta_json")?;
                    let sandbox_meta: Map<String, Value> =
                        serde_json::from_str(&meta_raw).unwrap_or_default();
                    let status_raw: String = row.get("status")?;
                    let steps_raw: String = row
                        .get::<_, String>("activity_steps_json")
                        .unwrap_or_else(|_| "[]".to_string());
                    let activity_steps: Vec<ExecutionStep> =
                        serde_json::from_str(&steps_raw).unwrap_or_default();
                    Ok(WorkUnit {
                        id: row.get("id")?,
                        order_id: row.get("order_id")?,
                        stage_id: row.get("stage_id")?,
                        title: row.get("title")?,
                        brief_override: row.get("brief_override")?,
                        workspace_id: row.get("workspace_id")?,
                        target_cwd: row.get("target_cwd")?,
                        driver_id: row.get("driver_id")?,
                        agent_id: row.get("agent_id")?,
                        provider_session_id: row.get("provider_session_id")?,
                        sandbox_path: row.get("sandbox_path")?,
                        sandbox_meta,
                        status: WorkUnitStatus::from_str_lossy(&status_raw),
                        current_round: row.get("current_round")?,
                        retry_count: row.get("retry_count")?,
                        summary: row.get("summary")?,
                        error: row.get("error")?,
                        created_at: row.get("created_at")?,
                        updated_at: row.get("updated_at")?,
                        checkpoints: Vec::new(),
                        latest_artifacts: Vec::new(),
                        latest_verification: None,
                        activity_steps,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(u_stmt);

            for unit in &mut units {
                let mut cp_stmt = conn.prepare(
                    "SELECT * FROM work_checkpoints WHERE unit_id = ?1 ORDER BY round ASC",
                )?;
                unit.checkpoints = cp_stmt
                    .query_map(params![&unit.id], |row| {
                        Ok(WorkCheckpoint {
                            id: row.get("id")?,
                            unit_id: row.get("unit_id")?,
                            round: row.get("round")?,
                            ref_token: row.get("ref_token")?,
                            summary: row.get("summary")?,
                            artifact_count: row.get("artifact_count")?,
                            created_at: row.get("created_at")?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                drop(cp_stmt);

                if let Some(last_cp) = unit.checkpoints.last() {
                    let mut art_stmt = conn.prepare(
                        "SELECT * FROM work_artifacts WHERE checkpoint_id = ?1 ORDER BY id ASC",
                    )?;
                    unit.latest_artifacts = art_stmt
                        .query_map(params![&last_cp.id], |row| {
                            let meta_raw: String = row.get("meta_json")?;
                            let meta: Map<String, Value> =
                                serde_json::from_str(&meta_raw).unwrap_or_default();
                            let sz: i64 = row.get("size_bytes")?;
                            Ok(WorkArtifact {
                                id: row.get("id")?,
                                unit_id: row.get("unit_id")?,
                                checkpoint_id: row.get("checkpoint_id")?,
                                relative_path: row.get("relative_path")?,
                                change_kind: row.get("change_kind")?,
                                artifact_kind: row.get("artifact_kind")?,
                                size_bytes: sz.max(0) as u64,
                                meta,
                            })
                        })?
                        .collect::<Result<Vec<_>, _>>()?;
                    drop(art_stmt);
                }

                unit.latest_verification = conn
                    .query_row(
                        "SELECT * FROM work_verifications WHERE unit_id = ?1 ORDER BY id DESC LIMIT 1",
                        params![&unit.id],
                        |row| {
                            let ev_raw: String = row.get("evidence_paths_json")?;
                            let evidence_paths: Vec<String> =
                                serde_json::from_str(&ev_raw).unwrap_or_default();
                            let passed_i: i64 = row.get("passed")?;
                            Ok(WorkVerification {
                                id: row.get("id")?,
                                unit_id: row.get("unit_id")?,
                                checkpoint_id: row.get("checkpoint_id")?,
                                verifier_id: row.get("verifier_id")?,
                                command_label: row.get("command_label")?,
                                passed: passed_i != 0,
                                exit_code: row.get("exit_code")?,
                                summary: row.get("summary")?,
                                log_tail: row.get("log_tail")?,
                                evidence_paths,
                                duration_ms: row.get("duration_ms")?,
                                created_at: row.get("created_at")?,
                            })
                        },
                    )
                    .optional()?;
            }

            stage.units = units;

            let mut rev_stmt = conn.prepare(
                "SELECT * FROM work_reviews WHERE stage_id = ?1 ORDER BY id DESC",
            )?;
            stage.reviews = rev_stmt
                .query_map(params![&stage.id], |row| {
                    let targets_raw: String = row.get("target_unit_ids_json")?;
                    let target_unit_ids: Vec<String> =
                        serde_json::from_str(&targets_raw).unwrap_or_default();
                    Ok(WorkReview {
                        id: row.get("id")?,
                        stage_id: row.get("stage_id")?,
                        order_id: row.get("order_id")?,
                        reviewer_agent_id: row.get("reviewer_agent_id")?,
                        reviewer_name: row.get("reviewer_name")?,
                        verdict: row.get("verdict")?,
                        summary: row.get("summary")?,
                        target_unit_ids,
                        created_at: row.get("created_at")?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(rev_stmt);
        }

        order.stages = stages;
        if EffectLevel::parse_opt(&raw_effect_level).is_none() {
            order.effect_level = if order.is_knowledge_only() {
                EffectLevel::ReadOnly
            } else if order.is_direct_action_only() {
                EffectLevel::Action
            } else {
                EffectLevel::Mutating
            };
        }
        Ok(Some(order))
    }

    pub fn set_card_msg_id(&self, order_id: &str, msg_id: i64) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_orders SET card_msg_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![msg_id, now_epoch(), order_id],
        )?;
        Ok(())
    }

    pub fn update_parent_summary(&self, order_id: &str, summary: &str) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_orders SET parent_summary = ?1, updated_at = ?2 WHERE id = ?3",
            params![summary.trim(), now_epoch(), order_id],
        )?;
        Ok(())
    }

    pub fn update_order_isolation_mode(
        &self,
        order_id: &str,
        isolation_mode: &IsolationMode,
    ) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_orders SET isolation_mode = ?1, updated_at = ?2 WHERE id = ?3",
            params![isolation_mode.as_str(), now_epoch(), order_id],
        )?;
        Ok(())
    }

    /// Persist a partial Task-Shell metadata update on an existing WorkOrder, shallow-merging
    /// `task_meta_patch` into `task_meta_json` (with `null` values deleting keys).
    pub fn update_order_meta(
        &self,
        order_id: &str,
        patch: &UpdateWorkOrderMetaInput,
    ) -> AppResult<Option<WorkOrder>> {
        let ts = now_epoch();
        let found = {
            let conn = self.db.lock();
            let row_opt = conn
                .query_row(
                    "SELECT parent_order_id, depends_on_order_ids_json, execution_mode, raw_input, task_meta_json FROM work_orders WHERE id = ?1",
                    params![order_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0).unwrap_or_default(),
                            r.get::<_, String>(1).unwrap_or_else(|_| "[]".to_string()),
                            r.get::<_, String>(2).unwrap_or_default(),
                            r.get::<_, String>(3).unwrap_or_default(),
                            r.get::<_, String>(4).unwrap_or_else(|_| "{}".to_string()),
                        ))
                    },
                )
                .optional()?;

            let Some((cur_parent, cur_deps_raw, cur_mode, cur_raw, cur_meta_raw)) = row_opt else {
                return Ok(None);
            };

            let next_parent = patch
                .parent_order_id
                .as_deref()
                .map(|s| s.trim().to_string())
                .unwrap_or(cur_parent);
            let next_deps_json = match &patch.depends_on_order_ids {
                Some(list) => serde_json::to_string(list)?,
                None => cur_deps_raw,
            };
            let next_mode = patch
                .execution_mode
                .as_deref()
                .map(|s| s.trim().to_string())
                .unwrap_or(cur_mode);
            let next_raw_input = patch
                .raw_input
                .as_deref()
                .map(|s| s.trim().to_string())
                .unwrap_or(cur_raw);

            let mut meta_map: Map<String, Value> =
                serde_json::from_str(&cur_meta_raw).unwrap_or_default();
            if let Some(ref patch_map) = patch.task_meta_patch {
                for (k, v) in patch_map {
                    if v.is_null() {
                        meta_map.remove(k);
                    } else {
                        meta_map.insert(k.clone(), v.clone());
                    }
                }
            }
            let next_meta_json = serde_json::to_string(&meta_map)?;

            conn.execute(
                r#"
                UPDATE work_orders
                SET parent_order_id = ?1,
                    depends_on_order_ids_json = ?2,
                    execution_mode = ?3,
                    raw_input = ?4,
                    task_meta_json = ?5,
                    updated_at = ?6
                WHERE id = ?7
                "#,
                params![
                    next_parent,
                    next_deps_json,
                    next_mode,
                    next_raw_input,
                    next_meta_json,
                    ts,
                    order_id,
                ],
            )?;
            true
        };
        if !found {
            return Ok(None);
        }
        self.get_order(order_id)
    }

    pub fn update_order_state(
        &self,
        order_id: &str,
        status: &WorkOrderStatus,
        current_stage_index: i32,
        rework_count: i32,
        delivery_summary: Option<&str>,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        if let Some(ds) = delivery_summary {
            conn.execute(
                "UPDATE work_orders SET status = ?1, current_stage_index = ?2, rework_count = ?3, delivery_summary = ?4, updated_at = ?5 WHERE id = ?6",
                params![status.as_str(), current_stage_index, rework_count, ds, ts, order_id],
            )?;
        } else {
            conn.execute(
                "UPDATE work_orders SET status = ?1, current_stage_index = ?2, rework_count = ?3, updated_at = ?4 WHERE id = ?5",
                params![status.as_str(), current_stage_index, rework_count, ts, order_id],
            )?;
        }
        Ok(())
    }

    pub fn update_order_effect_level(&self, order_id: &str, effect: &EffectLevel) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_orders SET effect_level = ?1, updated_at = ?2 WHERE id = ?3",
            params![effect.as_str(), now_epoch(), order_id],
        )?;
        Ok(())
    }

    pub fn update_unit_agent_id(&self, unit_id: &str, agent_id: &str) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET agent_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![agent_id.trim(), now_epoch(), unit_id],
        )?;
        Ok(())
    }

    pub fn update_stage_state(
        &self,
        stage_id: &str,
        status: &WorkStageStatus,
        join_summary: Option<&str>,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        if let Some(js) = join_summary {
            conn.execute(
                "UPDATE work_stages SET status = ?1, join_summary = ?2, updated_at = ?3 WHERE id = ?4",
                params![status.as_str(), js, ts, stage_id],
            )?;
        } else {
            conn.execute(
                "UPDATE work_stages SET status = ?1, updated_at = ?2 WHERE id = ?3",
                params![status.as_str(), ts, stage_id],
            )?;
        }
        Ok(())
    }

    pub fn update_unit_sandbox(
        &self,
        unit_id: &str,
        driver_id: &str,
        sandbox_path: &str,
        sandbox_meta: &Map<String, Value>,
    ) -> AppResult<()> {
        let meta_json = serde_json::to_string(sandbox_meta)?;
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET driver_id = ?1, sandbox_path = ?2, sandbox_meta_json = ?3, updated_at = ?4 WHERE id = ?5",
            params![driver_id, sandbox_path, meta_json, now_epoch(), unit_id],
        )?;
        Ok(())
    }

    /// Update only `sandbox_meta_json` (e.g. token/cache/I/O observability telemetry) without
    /// mutating `sandbox_path`, `driver_id`, or historical `updated_at` timestamps.
    pub fn update_unit_sandbox_meta(
        &self,
        unit_id: &str,
        sandbox_meta: &Map<String, Value>,
    ) -> AppResult<()> {
        let meta_json = serde_json::to_string(sandbox_meta)?;
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET sandbox_meta_json = ?1 WHERE id = ?2",
            params![meta_json, unit_id],
        )?;
        Ok(())
    }

    /// Clear a unit's sandbox directory path after its temporary worktree/sandbox has been removed,
    /// while preserving `sandbox_meta_json` (such as delivered branch name) for audit inspection.
    pub fn clear_unit_sandbox_path(&self, unit_id: &str) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET sandbox_path = '', updated_at = ?1 WHERE id = ?2",
            params![now_epoch(), unit_id],
        )?;
        Ok(())
    }

    /// Persist compacted execution activity steps for a WorkUnit so completed/failed runs retain
    /// their structured timeline across page switches and application restarts.
    pub fn update_unit_activity_steps(
        &self,
        unit_id: &str,
        steps: &[ExecutionStep],
    ) -> AppResult<()> {
        let steps_json = serde_json::to_string(steps)?;
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET activity_steps_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![steps_json, now_epoch(), unit_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_unit_state(
        &self,
        unit_id: &str,
        status: &WorkUnitStatus,
        current_round: Option<i32>,
        retry_count: Option<i32>,
        provider_session_id: Option<&str>,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            r#"
            UPDATE work_units SET
                status = ?1,
                current_round = COALESCE(?2, current_round),
                retry_count = COALESCE(?3, retry_count),
                provider_session_id = COALESCE(?4, provider_session_id),
                summary = COALESCE(?5, summary),
                error = COALESCE(?6, error),
                updated_at = ?7
            WHERE id = ?8
            "#,
            params![
                status.as_str(),
                current_round,
                retry_count,
                provider_session_id,
                summary,
                error,
                ts,
                unit_id,
            ],
        )?;
        Ok(())
    }

    /// Persist a unit's provider-native session/thread ID as soon as it is discovered mid-stream,
    /// without altering status, round, summary, or error fields.
    pub fn set_unit_provider_session_id(
        &self,
        unit_id: &str,
        provider_session_id: &str,
    ) -> AppResult<()> {
        let sid = provider_session_id.trim();
        if sid.is_empty() {
            return Ok(());
        }
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET provider_session_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![sid, ts, unit_id],
        )?;
        Ok(())
    }

    /// Clear a unit's ephemeral provider session ID once the WorkOrder finishes or is cancelled.
    pub fn clear_unit_provider_session_id(&self, unit_id: &str) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            "UPDATE work_units SET provider_session_id = '', updated_at = ?1 WHERE id = ?2",
            params![ts, unit_id],
        )?;
        Ok(())
    }

    /// Return all non-empty ephemeral provider session IDs currently held by other non-terminal
    /// WorkOrders so terminal cleanup can never reap a session still referenced elsewhere.
    pub fn list_active_unit_provider_session_ids(
        &self,
        exclude_order_id: &str,
    ) -> AppResult<std::collections::HashSet<String>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT u.provider_session_id
            FROM work_units u
            JOIN work_orders o ON o.id = u.order_id
            WHERE u.order_id != ?1
              AND COALESCE(u.provider_session_id, '') != ''
              AND o.status NOT IN ('delivered', 'cancelled')
            "#,
        )?;
        let rows = stmt
            .query_map(params![exclude_order_id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Ok(rows)
    }

    pub fn record_checkpoint(
        &self,
        unit_id: &str,
        round: i32,
        ref_token: &str,
        summary: &str,
        artifacts: &[CapturedArtifact],
    ) -> AppResult<WorkCheckpoint> {
        let cp_id = uid("wcp");
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res: AppResult<()> = (|| {
            conn.execute(
                r#"
                INSERT INTO work_checkpoints (id, unit_id, round, ref_token, summary, artifact_count, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
                params![cp_id, unit_id, round, ref_token, summary, artifacts.len() as i64, ts],
            )?;
            for art in artifacts {
                let meta_json = serde_json::to_string(&art.meta)?;
                conn.execute(
                    r#"
                    INSERT INTO work_artifacts (unit_id, checkpoint_id, relative_path, change_kind, artifact_kind, size_bytes, meta_json)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                    "#,
                    params![
                        unit_id,
                        cp_id,
                        art.relative_path,
                        art.change_kind,
                        art.artifact_kind,
                        art.size_bytes as i64,
                        meta_json,
                    ],
                )?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        Ok(WorkCheckpoint {
            id: cp_id,
            unit_id: unit_id.to_string(),
            round,
            ref_token: ref_token.to_string(),
            summary: summary.to_string(),
            artifact_count: artifacts.len() as i64,
            created_at: ts,
        })
    }

    pub fn list_checkpoint_artifacts(&self, checkpoint_id: &str) -> AppResult<Vec<WorkArtifact>> {
        let conn = self.db.lock();
        let mut stmt =
            conn.prepare("SELECT * FROM work_artifacts WHERE checkpoint_id = ?1 ORDER BY id ASC")?;
        let rows = stmt
            .query_map(params![checkpoint_id], |row| {
                let meta_raw: String = row.get("meta_json")?;
                let meta: Map<String, Value> =
                    serde_json::from_str(&meta_raw).unwrap_or_default();
                let sz: i64 = row.get("size_bytes")?;
                Ok(WorkArtifact {
                    id: row.get("id")?,
                    unit_id: row.get("unit_id")?,
                    checkpoint_id: row.get("checkpoint_id")?,
                    relative_path: row.get("relative_path")?,
                    change_kind: row.get("change_kind")?,
                    artifact_kind: row.get("artifact_kind")?,
                    size_bytes: sz.max(0) as u64,
                    meta,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_verification(
        &self,
        unit_id: &str,
        checkpoint_id: &str,
        verifier_id: &str,
        command_label: &str,
        passed: bool,
        exit_code: i32,
        summary: &str,
        log_tail: &str,
        evidence_paths: &[String],
        duration_ms: i64,
    ) -> AppResult<()> {
        let ev_json = serde_json::to_string(evidence_paths)?;
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO work_verifications (
                unit_id, checkpoint_id, verifier_id, command_label, passed, exit_code,
                summary, log_tail, evidence_paths_json, duration_ms, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            "#,
            params![
                unit_id,
                checkpoint_id,
                verifier_id,
                command_label,
                i64::from(passed),
                exit_code,
                summary,
                log_tail,
                ev_json,
                duration_ms,
                now_epoch(),
            ],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_review(
        &self,
        stage_id: &str,
        order_id: &str,
        reviewer_agent_id: &str,
        reviewer_name: &str,
        verdict: &str,
        summary: &str,
        target_unit_ids: &[String],
    ) -> AppResult<()> {
        let targets_json = serde_json::to_string(target_unit_ids)?;
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO work_reviews (
                stage_id, order_id, reviewer_agent_id, reviewer_name,
                verdict, summary, target_unit_ids_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                stage_id,
                order_id,
                reviewer_agent_id,
                reviewer_name,
                verdict,
                summary,
                targets_json,
                now_epoch(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_order(&self, order_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let n = conn.execute("DELETE FROM work_orders WHERE id = ?1", params![order_id])?;
        Ok(n > 0)
    }

    /// Return all unit IDs whose sandboxes MUST be protected from maintenance cleanup (`N-P1-07` / `A265`):
    /// 1. Every unit belonging to any non-terminal WorkOrder (`status NOT IN ('delivered', 'cancelled')`),
    ///    **regardless of whether its source room was dissolved** (`dissolved_at` MUST NOT drop protection!).
    /// 2. Every unit linked via `work_node_bindings` to an active `execution_attempts` row
    ///    (`phase IN ('claimed', 'started', 'waiting', 'unknown')`).
    /// 3. Every unit referenced directly (`target_id = wu.id`) or via its order/run (`owner_id` /
    ///    `target_id`) by any unresolved `execution_operations` row
    ///    (`status IN ('pending', 'sent', 'unknown', 'retry')`).
    ///
    /// Fails closed by returning `Err` on any SQL/row error so maintenance cleanup aborts instead
    /// of treating a partial/empty set as safe to delete.
    pub fn active_unit_ids_checked(&self) -> AppResult<HashSet<String>> {
        let conn = self.db.lock();
        let mut set = HashSet::new();
        for sql in [
            r#"
            SELECT wu.id FROM work_units wu
            JOIN work_orders wo ON wo.id = wu.order_id
            WHERE wo.status NOT IN ('delivered', 'cancelled')
            "#,
            r#"
            SELECT DISTINCT wnb.unit_id
            FROM work_node_bindings wnb
            JOIN execution_attempts ea
              ON ea.run_id = wnb.run_id
             AND ea.node_id = wnb.node_id
            WHERE wnb.unit_id IS NOT NULL
              AND wnb.unit_id != ''
              AND ea.phase IN ('claimed', 'started', 'waiting', 'unknown')
            "#,
            r#"
            SELECT DISTINCT wu.id
            FROM work_units wu
            JOIN execution_operations eo
              ON (eo.target_id = wu.id OR eo.target_id = wu.order_id OR eo.owner_id = wu.order_id)
            WHERE eo.status IN ('pending', 'sent', 'unknown', 'retry')
            "#,
            r#"
            SELECT DISTINCT wu.id
            FROM work_units wu
            JOIN work_node_bindings wnb ON wnb.order_id = wu.order_id
            JOIN execution_operations eo
              ON (eo.owner_id = wnb.run_id OR eo.target_id = wnb.run_id)
            WHERE eo.status IN ('pending', 'sent', 'unknown', 'retry')
            "#,
        ] {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                set.insert(row?);
            }
        }
        Ok(set)
    }

    /// Backwards-compatible wrapper around [`active_unit_ids_checked`].
    pub fn active_unit_ids(&self) -> HashSet<String> {
        self.active_unit_ids_checked().unwrap_or_default()
    }

    /// Return all `source_msg_id` values already launched as non-cancelled WorkOrders in `room_id`.
    pub fn list_launched_source_msg_ids(&self, room_id: &str) -> HashSet<i64> {
        let conn = self.db.lock();
        let mut set = HashSet::new();
        if let Ok(mut stmt) = conn.prepare(
            r#"
            SELECT source_msg_id FROM work_orders
            WHERE source_room_id = ?1 AND source_msg_id IS NOT NULL AND status != 'cancelled'
            "#,
        ) {
            if let Ok(rows) = stmt.query_map(params![room_id], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    set.insert(id);
                }
            }
        }
        set
    }

    /// Find an existing non-cancelled WorkOrder ID already launched from `(room_id, source_msg_id)`.
    pub fn find_existing_order_id_for_source_msg(
        &self,
        room_id: &str,
        source_msg_id: i64,
    ) -> AppResult<Option<String>> {
        let conn = self.db.lock();
        let res = conn
            .query_row(
                r#"
                SELECT id FROM work_orders
                WHERE source_room_id = ?1 AND source_msg_id = ?2 AND status != 'cancelled'
                ORDER BY created_at DESC
                LIMIT 1
                "#,
                params![room_id, source_msg_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(res)
    }

    /// Find the most recently updated WorkOrder in `room_id` whose status matches any entry in `statuses`.
    pub fn find_latest_order_by_statuses_in_room(
        &self,
        room_id: &str,
        statuses: &[WorkOrderStatus],
    ) -> AppResult<Option<WorkOrder>> {
        if statuses.is_empty() || room_id.trim().is_empty() {
            return Ok(None);
        }
        let wanted: HashSet<&'static str> = statuses.iter().map(WorkOrderStatus::as_str).collect();
        let order_id_opt: Option<String> = {
            let conn = self.db.lock();
            let mut stmt = conn.prepare(
                "SELECT id, status FROM work_orders WHERE source_room_id = ?1 ORDER BY updated_at DESC, created_at DESC LIMIT 20",
            )?;
            let mut found = None;
            let rows = stmt.query_map(params![room_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows.flatten() {
                if wanted.contains(row.1.as_str()) {
                    found = Some(row.0);
                    break;
                }
            }
            found
        };
        match order_id_opt {
            Some(oid) => self.get_order(&oid),
            None => Ok(None),
        }
    }

    /// Aggregate recent delivered/completed artifact relative paths grouped by `agent_id`
    /// (scoped to `workspace_id` when non-empty) for Roster-Aware planning.
    pub fn list_agent_recent_delivered_paths(
        &self,
        workspace_id: &str,
        limit_rows: usize,
    ) -> AppResult<std::collections::HashMap<String, Vec<String>>> {
        let ws = workspace_id.trim();
        let cap = limit_rows.clamp(1, 2000) as i64;
        let conn = self.db.lock();
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        if ws.is_empty() {
            let mut stmt = conn.prepare(
                r#"
                SELECT u.agent_id, a.relative_path
                FROM work_artifacts a
                JOIN work_units u ON u.id = a.unit_id
                JOIN work_orders o ON o.id = u.order_id
                WHERE u.agent_id != ''
                  AND (o.status = 'delivered' OR u.status IN ('completed', 'delivered'))
                ORDER BY u.updated_at DESC, a.id DESC
                LIMIT ?1
                "#,
            )?;
            let rows = stmt.query_map(params![cap], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows.flatten() {
                if !row.1.trim().is_empty() {
                    out.entry(row.0).or_default().push(row.1);
                }
            }
        } else {
            let mut stmt = conn.prepare(
                r#"
                SELECT u.agent_id, a.relative_path
                FROM work_artifacts a
                JOIN work_units u ON u.id = a.unit_id
                JOIN work_orders o ON o.id = u.order_id
                WHERE u.agent_id != ''
                  AND (u.workspace_id = ?1 OR o.root_workspace_id = ?1)
                  AND (o.status = 'delivered' OR u.status IN ('completed', 'delivered'))
                ORDER BY u.updated_at DESC, a.id DESC
                LIMIT ?2
                "#,
            )?;
            let rows = stmt.query_map(params![ws, cap], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows.flatten() {
                if !row.1.trim().is_empty() {
                    out.entry(row.0).or_default().push(row.1);
                }
            }
        }
        Ok(out)
    }
}
