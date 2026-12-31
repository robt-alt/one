//! Skill Evolution Closed Loop (`D62` / `D63` / `N-P1-05` / `A178` / `A179` / `A182` / `A183` / `A187`).
//!
//! Single-responsibility service governing how verified cross-Harness experiences evolve into
//! reusable One-hosted Skills:
//! - Proposes `create_skill` or `upgrade_skill` drafts ONLY when verified evidence meets policy
//!   thresholds and no existing enabled Skill already covers the method (`A182`).
//! - Respects `auto_distill_experience_mode`: `"off"` triggers `0` background drafts/LLM calls
//!   while explicit user save still succeeds once (`A183`).
//! - Enforces `N-P1-05` rate/cooldown bounds (24h per method/target + per-space open draft cap)
//!   and permanent suppression after user dismissal (subsequent re-verifications only accumulate
//!   evidence without re-opening a nagging draft, even past 24h — `A183`).
//! - Strictly side-effect-free draft generation & diff preview (never mutates `memories.status`,
//!   `skills.enabled`, or `agent.enabled_skills` prior to explicit user adoption — `A182`).
//! - Diff preview surfaces unified line-by-line diff, live revision conflict flag, and affected
//!   Agents & Workflows (`A187`).
//! - Atomic idempotent adoption checks optimistic `expected_revision` / `base_revision` against
//!   live `skills.revision` inside one SQLite write transaction so concurrent manual Skill edits
//!   are never overwritten (`A187`), and retries append strictly once (`A179`).

use std::collections::HashSet;
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::domain::orchestration::text_similarity::{
    extract_similarity_tokens, token_set_dice, token_set_overlap,
};
use crate::domain::settings::normalize_auto_distill_experience_mode;
use crate::domain::vault::{
    append_memory_entry_to_skill, format_memory_skill_entry, Skill, ACTIVE_DEDUP_THRESHOLD,
};
use crate::infra::sqlite::{
    agent_repo::AgentRepo, settings_repo::SettingsRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::id::uid;
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};

const STEP_P1_SKILL_EVOLUTION: &str = "p1_skill_evolution_v1";

/// 24-hour cooldown window per `(space_id, method_fingerprint, target_skill_id)` (`N-P1-05`).
pub const SKILL_DRAFT_COOLDOWN_SECS: f64 = 86_400.0;

/// Bounded maximum active (`status = 'draft'`) suggestions per space (`N-P1-05`).
pub const MAX_OPEN_SKILL_DRAFTS_PER_SPACE: usize = 10;

/// Minimum token overlap against an enabled Skill's instructions to treat the method as
/// already covered (`A182`: emit 0 new drafts).
const SKILL_ALREADY_COVERED_OVERLAP: f64 = 0.80;

/// Maximum evidence items stored per draft to keep JSON payloads bounded.
const MAX_DRAFT_EVIDENCE_REFS: usize = 32;

/// Apply idempotent P1 Skill Evolution tables (`one_skill_evolution_drafts`, `one_skill_evolution_ops`).
pub fn apply_p1_skill_evolution_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P1_SKILL_EVOLUTION],
        |row| row.get(0),
    )?;
    if done > 0 {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_skill_evolution_drafts (
            draft_id TEXT PRIMARY KEY NOT NULL,
            space_id TEXT NOT NULL,
            root_workspace_id TEXT NOT NULL DEFAULT '',
            method_fingerprint TEXT NOT NULL,
            draft_kind TEXT NOT NULL CHECK(draft_kind IN ('create_skill', 'upgrade_skill')),
            target_skill_id TEXT NOT NULL DEFAULT '',
            base_revision INTEGER NOT NULL DEFAULT 0,
            proposed_name TEXT NOT NULL,
            proposed_description TEXT NOT NULL DEFAULT '',
            proposed_rule_markdown TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft', 'adopted', 'dismissed')),
            evidence_count INTEGER NOT NULL DEFAULT 1,
            evidence_refs_json TEXT NOT NULL DEFAULT '[]',
            source_harnesses_json TEXT NOT NULL DEFAULT '[]',
            source_memory_ids_json TEXT NOT NULL DEFAULT '[]',
            cooldown_until REAL NOT NULL DEFAULT 0,
            adopted_skill_id TEXT NOT NULL DEFAULT '',
            adopted_revision INTEGER NOT NULL DEFAULT 0,
            operation_key TEXT NOT NULL DEFAULT '',
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_one_skill_evo_space_status
            ON one_skill_evolution_drafts(space_id, status, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_one_skill_evo_fp
            ON one_skill_evolution_drafts(space_id, method_fingerprint, target_skill_id);

        CREATE TABLE IF NOT EXISTS one_skill_evolution_ops (
            operation_key TEXT PRIMARY KEY NOT NULL,
            draft_id TEXT NOT NULL DEFAULT '',
            result_json TEXT NOT NULL,
            created_at REAL NOT NULL
        );
        "#,
    )?;

    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![
            STEP_P1_SKILL_EVOLUTION,
            now_epoch(),
            r#"{"v":1,"tables":["one_skill_evolution_drafts","one_skill_evolution_ops"]}"#
        ],
    )?;
    Ok(())
}

/// Verified cross-Harness task/report method input used to mine reusable Skill drafts (`A182`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedMethodReport {
    pub report_id: String,
    pub space_id: String,
    #[serde(default)]
    pub root_workspace_id: String,
    /// Harness identifier that produced this verified delivery (e.g. `"claude_code"`, `"codex"`).
    pub harness_id: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub work_order_id: Option<String>,
    pub title: String,
    pub method_body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_memory_id: Option<String>,
    #[serde(default)]
    pub recorded_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftEvidenceRef {
    pub report_id: String,
    pub harness_id: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub snippet: String,
    pub recorded_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillEvolutionDraft {
    pub draft_id: String,
    pub space_id: String,
    pub root_workspace_id: String,
    pub method_fingerprint: String,
    /// `"create_skill"` | `"upgrade_skill"`
    pub draft_kind: String,
    pub target_skill_id: String,
    pub base_revision: i64,
    pub proposed_name: String,
    pub proposed_description: String,
    pub proposed_rule_markdown: String,
    /// `"draft"` | `"adopted"` | `"dismissed"`
    pub status: String,
    pub evidence_count: i64,
    pub evidence_refs: Vec<DraftEvidenceRef>,
    pub source_harnesses: Vec<String>,
    pub source_memory_ids: Vec<String>,
    pub cooldown_until: f64,
    pub adopted_skill_id: String,
    pub adopted_revision: i64,
    pub operation_key: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDiffLine {
    /// `"context"` | `"removed"` | `"added"`
    pub kind: String,
    pub line_before: Option<usize>,
    pub line_after: Option<usize>,
    pub text: String,
}

/// Strictly read-only diff & consumer impact preview shown to the user before adopting (`A182` / `A187`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDraftDiffPreview {
    pub draft: SkillEvolutionDraft,
    pub target_skill_name: String,
    pub before_instructions: String,
    pub after_instructions: String,
    pub diff_lines: Vec<SkillDiffLine>,
    pub base_revision: i64,
    pub current_revision: i64,
    pub has_version_conflict: bool,
    pub affected_agent_ids: Vec<String>,
    pub affected_workflow_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SkillDraftProposalOutcome {
    DisabledByPolicy,
    InsufficientEvidence,
    AlreadyCovered {
        skill_id: String,
        skill_name: String,
    },
    SuppressedByDismissed {
        draft_id: String,
        evidence_count: i64,
    },
    CooldownAccumulated {
        draft_id: String,
        evidence_count: i64,
    },
    OpenDraftCapReached {
        open_count: usize,
    },
    DraftCreated {
        draft: SkillEvolutionDraft,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct AdoptSkillDraftInput {
    pub draft_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub edited_name: Option<String>,
    #[serde(default)]
    pub edited_description: Option<String>,
    #[serde(default)]
    pub edited_rule_markdown: Option<String>,
    /// Optimistic revision check (`A187`). Defaults to `draft.base_revision` for `upgrade_skill`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub bind_agent_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdoptSkillDraftResult {
    pub draft: SkillEvolutionDraft,
    pub skill: Skill,
    pub idempotent_replay: bool,
    pub linked_memory_count: usize,
    pub updated_agent_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExplicitSkillSaveInput {
    #[serde(default)]
    pub operation_key: Option<String>,
    #[serde(default)]
    pub target_skill_id: Option<String>,
    #[serde(default)]
    pub expected_revision: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub rule_markdown: String,
    #[serde(default)]
    pub source_memory_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplicitSkillSaveResult {
    pub skill: Skill,
    pub created_new: bool,
    pub idempotent_replay: bool,
}

#[derive(Clone)]
pub struct SkillEvolutionService {
    db: Database,
    events: Arc<dyn EventBus>,
}

impl SkillEvolutionService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self { db, events }
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    /// Read current background distillation mode (`"off" | "review" | "auto_save"`).
    pub fn auto_distill_mode(&self) -> &'static str {
        let raw = SettingsRepo::new(self.db.clone())
            .get(&default_workspace_dir())
            .map(|s| s.auto_distill_experience_mode)
            .unwrap_or_else(|_| "off".to_string());
        normalize_auto_distill_experience_mode(&raw)
    }

    /// Propose a new or upgrade Skill evolution draft from verified cross-Harness reports (`A182` / `A183` / `N-P1-05`).
    ///
    /// Guarantees:
    /// - When `auto_distill_experience_mode == "off"`, returns `DisabledByPolicy` with 0 DB writes.
    /// - When an enabled Skill already covers the method, returns `AlreadyCovered` with 0 drafts.
    /// - When the user previously dismissed the same `(method, target_skill_id, base_revision)`,
    ///   ONLY accumulates deduplicated evidence on the dismissed record (never re-opens a draft,
    ///   even after the 24h cooldown expires — `A183`).
    /// - Strictly NEVER mutates `memories.status`, `skills.enabled`, or `agent.enabled_skills` (`A182`).
    pub fn propose_from_verified_reports(
        &self,
        reports: &[VerifiedMethodReport],
        explicit_target_skill_id: Option<&str>,
        min_evidence_reports: usize,
        now_override: Option<f64>,
    ) -> AppResult<SkillDraftProposalOutcome> {
        if self.auto_distill_mode() == "off" {
            return Ok(SkillDraftProposalOutcome::DisabledByPolicy);
        }

        let clean_reports: Vec<&VerifiedMethodReport> = reports
            .iter()
            .filter(|r| {
                r.title.trim().chars().count() >= 4 && r.method_body.trim().chars().count() >= 10
            })
            .collect();
        let required_min = min_evidence_reports.max(1);
        if clean_reports.len() < required_min {
            return Ok(SkillDraftProposalOutcome::InsufficientEvidence);
        }

        let primary = clean_reports[0];
        let space_id = if primary.space_id.trim().is_empty() {
            self.resolve_space_id(None)?
        } else {
            primary.space_id.trim().to_string()
        };
        let root_ws_id = primary.root_workspace_id.trim().to_string();
        let now = now_override.unwrap_or_else(now_epoch);

        let proposed_name = take_chars(primary.title.trim(), 72);
        let proposed_description = take_chars(primary.method_body.trim(), 140);
        let proposed_rule_markdown =
            format_memory_skill_entry(primary.title.trim(), primary.method_body.trim(), None);
        let method_fp = compute_method_fingerprint(&proposed_name, &proposed_rule_markdown);

        let mut incoming_refs = Vec::new();
        let mut incoming_harnesses = Vec::new();
        let mut incoming_mem_ids = Vec::new();
        for r in &clean_reports {
            let rid = r.report_id.trim();
            if !rid.is_empty()
                && !incoming_refs
                    .iter()
                    .any(|e: &DraftEvidenceRef| e.report_id == rid)
            {
                incoming_refs.push(DraftEvidenceRef {
                    report_id: rid.to_string(),
                    harness_id: r.harness_id.trim().to_string(),
                    room_id: r.room_id.trim().to_string(),
                    work_order_id: r.work_order_id.clone(),
                    snippet: take_chars(r.method_body.trim(), 160),
                    recorded_at: if r.recorded_at > 0.0 {
                        r.recorded_at
                    } else {
                        now
                    },
                });
            }
            let hid = r.harness_id.trim();
            if !hid.is_empty() && !incoming_harnesses.iter().any(|h| h == hid) {
                incoming_harnesses.push(hid.to_string());
            }
            if let Some(mid) = r
                .source_memory_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !incoming_mem_ids.iter().any(|m| m == mid) {
                    incoming_mem_ids.push(mid.to_string());
                }
            }
        }

        self.db.write_tx(|tx| {
            let enabled_skills = list_enabled_skills_in_tx(tx)?;

            // 1. Coverage check (`A182`): if an existing enabled Skill already covers this method,
            //    produce 0 new drafts.
            if let Some(covering) =
                find_covering_skill(&enabled_skills, &proposed_name, &proposed_rule_markdown)
            {
                return Ok(SkillDraftProposalOutcome::AlreadyCovered {
                    skill_id: covering.id.clone(),
                    skill_name: covering.name.clone(),
                });
            }

            // 2. Resolve target Skill (`upgrade_skill` vs `create_skill`)
            let explicit_tid = explicit_target_skill_id
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let target_skill: Option<Skill> = if let Some(tid) = explicit_tid {
                Some(
                    get_skill_in_tx(tx, tid)?
                        .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?,
                )
            } else {
                find_upgrade_target_skill(&enabled_skills, &proposed_name, &proposed_description)
                    .cloned()
            };

            let (draft_kind, target_skill_id, base_revision) = match &target_skill {
                Some(sk) => ("upgrade_skill", sk.id.clone(), sk.revision),
                None => ("create_skill", String::new(), 0i64),
            };

            // 3. Check existing drafts in this space (dismissed suppression & active dedup/cooldown)
            let existing_drafts = list_drafts_in_tx(tx, &space_id, None)?;
            for existing in &existing_drafts {
                if existing.target_skill_id != target_skill_id {
                    continue;
                }
                let same_method = existing.method_fingerprint == method_fp
                    || method_similarity_score(
                        &proposed_name,
                        &proposed_rule_markdown,
                        &existing.proposed_name,
                        &existing.proposed_rule_markdown,
                    ) >= ACTIVE_DEDUP_THRESHOLD;
                if !same_method {
                    continue;
                }

                // 3a. Dismissed suppression (`A183`): suppress re-suggestion for the same
                //     `(method, target_skill_id, base_revision)` even after 24h cooldown; only
                //     accumulate new evidence references silently.
                if existing.status == "dismissed" && existing.base_revision == base_revision {
                    let updated_count = accumulate_draft_evidence_in_tx(
                        tx,
                        existing,
                        &incoming_refs,
                        &incoming_harnesses,
                        &incoming_mem_ids,
                        now,
                    )?;
                    return Ok(SkillDraftProposalOutcome::SuppressedByDismissed {
                        draft_id: existing.draft_id.clone(),
                        evidence_count: updated_count,
                    });
                }

                // 3b. Existing open draft (or within 24h cooldown window): accumulate evidence in place.
                if existing.status == "draft"
                    || (existing.status == "adopted" && now < existing.cooldown_until)
                {
                    let updated_count = accumulate_draft_evidence_in_tx(
                        tx,
                        existing,
                        &incoming_refs,
                        &incoming_harnesses,
                        &incoming_mem_ids,
                        now,
                    )?;
                    return Ok(SkillDraftProposalOutcome::CooldownAccumulated {
                        draft_id: existing.draft_id.clone(),
                        evidence_count: updated_count,
                    });
                }
            }

            // 4. Per-space bounded open draft cap (`N-P1-05`)
            let open_count = existing_drafts
                .iter()
                .filter(|d| d.status == "draft")
                .count();
            if open_count >= MAX_OPEN_SKILL_DRAFTS_PER_SPACE {
                return Ok(SkillDraftProposalOutcome::OpenDraftCapReached { open_count });
            }

            // 5. Insert new draft strictly in `status = 'draft'` (0 mutations to skills/memories/agents!)
            let draft_id = uid("skd");
            let cooldown_until = now + SKILL_DRAFT_COOLDOWN_SECS;
            let evidence_count = incoming_refs.len().max(1) as i64;
            let refs_json = serde_json::to_string(&incoming_refs)?;
            let harnesses_json = serde_json::to_string(&incoming_harnesses)?;
            let mem_ids_json = serde_json::to_string(&incoming_mem_ids)?;
            let op_key = format!("draft:{space_id}:{target_skill_id}:{method_fp}");

            tx.execute(
                "INSERT INTO one_skill_evolution_drafts (
                    draft_id, space_id, root_workspace_id, method_fingerprint,
                    draft_kind, target_skill_id, base_revision,
                    proposed_name, proposed_description, proposed_rule_markdown,
                    status, evidence_count, evidence_refs_json, source_harnesses_json,
                    source_memory_ids_json, cooldown_until, adopted_skill_id, adopted_revision,
                    operation_key, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                    'draft', ?11, ?12, ?13, ?14, ?15, '', 0, ?16, ?17, ?17
                 )",
                params![
                    draft_id,
                    space_id,
                    root_ws_id,
                    method_fp,
                    draft_kind,
                    target_skill_id,
                    base_revision,
                    proposed_name,
                    proposed_description,
                    proposed_rule_markdown,
                    evidence_count,
                    refs_json,
                    harnesses_json,
                    mem_ids_json,
                    cooldown_until,
                    op_key,
                    now,
                ],
            )?;

            let draft = get_draft_in_tx(tx, &draft_id)?
                .ok_or_else(|| AppError::internal("Inserted skill evolution draft disappeared"))?;
            Ok(SkillDraftProposalOutcome::DraftCreated { draft })
        })
    }

    /// List skill evolution drafts in `space_id`, optionally filtered by status (`draft|adopted|dismissed`).
    pub fn list_drafts(
        &self,
        space_id: Option<&str>,
        status: Option<&str>,
    ) -> AppResult<Vec<SkillEvolutionDraft>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let clean_status = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.db
            .read_snapshot(|conn| list_drafts_in_tx(conn, &resolved_space, clean_status.as_deref()))
    }

    /// Strictly READ-ONLY diff & consumer impact preview (`A182` / `A187`).
    /// Never modifies `memories`, `skills`, `agents`, or drafts.
    pub fn preview_draft(&self, draft_id: &str) -> AppResult<SkillDraftDiffPreview> {
        let clean_id = draft_id.trim();
        let (draft, target_skill, workflows) = self.db.read_snapshot(|conn| {
            let draft = get_draft_in_tx(conn, clean_id)?
                .ok_or_else(|| AppError::not_found("skill_evolution.draft_not_found"))?;
            let target_skill = if !draft.target_skill_id.trim().is_empty() {
                get_skill_in_tx(conn, &draft.target_skill_id)?
            } else {
                None
            };
            let workflows = list_space_workflows_in_tx(conn, &draft.space_id)?;
            Ok((draft, target_skill, workflows))
        })?;

        let (target_skill_name, before_instructions, current_revision) = match &target_skill {
            Some(sk) => (sk.name.clone(), sk.instructions.clone(), sk.revision),
            None => (draft.proposed_name.clone(), String::new(), 0i64),
        };
        let after_instructions =
            append_memory_entry_to_skill(&before_instructions, &draft.proposed_rule_markdown);
        let diff_lines = compute_unified_diff(&before_instructions, &after_instructions);
        let has_version_conflict =
            draft.draft_kind == "upgrade_skill" && current_revision != draft.base_revision;

        // Compute affected Agents (`enabled_skills == []` inherits all enabled skills, or explicit match)
        let agents = AgentRepo::new(self.db.clone()).list().unwrap_or_default();
        let affected_agent_ids: Vec<String> = agents
            .into_iter()
            .filter(|ag| {
                if draft.target_skill_id.is_empty() {
                    ag.enabled_skills.is_empty()
                } else {
                    ag.enabled_skills.is_empty()
                        || ag
                            .enabled_skills
                            .iter()
                            .any(|sid| sid == &draft.target_skill_id)
                }
            })
            .map(|ag| ag.id)
            .collect();

        // Compute affected Workflows whose steps attach this Skill by ID or name
        let affected_workflow_ids: Vec<String> = workflows
            .into_iter()
            .filter(|wf| {
                workflow_references_skill(&wf.steps, &draft.target_skill_id, &target_skill_name)
            })
            .map(|wf| wf.id)
            .collect();

        Ok(SkillDraftDiffPreview {
            base_revision: draft.base_revision,
            draft,
            target_skill_name,
            before_instructions,
            after_instructions,
            diff_lines,
            current_revision,
            has_version_conflict,
            affected_agent_ids,
            affected_workflow_ids,
        })
    }

    /// Atomically adopt a Skill evolution draft with optimistic version guard (`A187`) and
    /// idempotent retry protection (`A179`).
    pub fn adopt_draft(&self, input: &AdoptSkillDraftInput) -> AppResult<AdoptSkillDraftResult> {
        let draft_id = input.draft_id.trim();
        if draft_id.is_empty() {
            return Err(AppError::validation("draft_id cannot be empty"));
        }
        let now = now_epoch();
        let req_key = input
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let result = self.db.write_tx(|tx| {
            // 1. Idempotent request replay (`A179`)
            if let Some(ref key) = req_key {
                if let Some(cached_raw) = tx
                    .query_row(
                        "SELECT result_json FROM one_skill_evolution_ops WHERE operation_key = ?1",
                        params![key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    if let Ok(mut cached) =
                        serde_json::from_str::<AdoptSkillDraftResult>(&cached_raw)
                    {
                        cached.idempotent_replay = true;
                        return Ok(cached);
                    }
                }
            }

            let draft = get_draft_in_tx(tx, draft_id)?
                .ok_or_else(|| AppError::not_found("skill_evolution.draft_not_found"))?;

            // If already adopted (e.g. retried without matching request_id), return idempotently
            // without appending a duplicate block!
            if draft.status == "adopted" && !draft.adopted_skill_id.is_empty() {
                if let Some(existing_skill) = get_skill_in_tx(tx, &draft.adopted_skill_id)? {
                    return Ok(AdoptSkillDraftResult {
                        draft,
                        skill: existing_skill,
                        idempotent_replay: true,
                        linked_memory_count: 0,
                        updated_agent_ids: Vec::new(),
                    });
                }
            }

            let rule_md = input
                .edited_rule_markdown
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(draft.proposed_rule_markdown.trim());
            if rule_md.is_empty() {
                return Err(AppError::validation("proposed_rule_markdown cannot be empty"));
            }

            let skill = if draft.draft_kind == "upgrade_skill" && !draft.target_skill_id.is_empty()
            {
                let live_skill = get_skill_in_tx(tx, &draft.target_skill_id)?
                    .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?;
                let expected_rev = input.expected_revision.unwrap_or(draft.base_revision);
                if live_skill.revision != expected_rev {
                    return Err(AppError::conflict("skill_evolution.version_conflict")
                        .with_param("skill_id", live_skill.id)
                        .with_param("base_revision", expected_rev.to_string())
                        .with_param("current_revision", live_skill.revision.to_string()));
                }

                let next_name = input
                    .edited_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&live_skill.name);
                let next_desc = input
                    .edited_description
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or(&live_skill.description);
                let next_instructions =
                    append_memory_entry_to_skill(&live_skill.instructions, rule_md);

                let changed = tx.execute(
                    "UPDATE skills
                     SET name = ?1, description = ?2, instructions = ?3, enabled = 1,
                         revision = revision + 1, updated_at = ?4
                     WHERE id = ?5 AND revision = ?6",
                    params![
                        next_name,
                        next_desc,
                        next_instructions,
                        now,
                        live_skill.id,
                        live_skill.revision
                    ],
                )?;
                if changed == 0 {
                    return Err(AppError::conflict("skill_evolution.version_conflict"));
                }
                if next_name != live_skill.name {
                    let _ = tx.execute(
                        "UPDATE memories SET linked_skill_name = ?1 WHERE linked_skill_id = ?2",
                        params![next_name, live_skill.id],
                    );
                }
                get_skill_in_tx(tx, &live_skill.id)?
                    .ok_or_else(|| AppError::internal("Updated skill disappeared"))?
            } else {
                let name = input
                    .edited_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(draft.proposed_name.trim());
                if name.is_empty() {
                    return Err(AppError::invalid("vault.skill_name_required"));
                }
                let desc = input
                    .edited_description
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or(draft.proposed_description.trim());
                let new_id = uid("sk");
                tx.execute(
                    "INSERT INTO skills (id, name, description, instructions, enabled, revision, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, 1, 1, ?5, ?5)",
                    params![new_id, name, desc, rule_md, now],
                )?;
                get_skill_in_tx(tx, &new_id)?
                    .ok_or_else(|| AppError::internal("Inserted skill disappeared"))?
            };

            // Mark draft adopted & link source memories
            tx.execute(
                "UPDATE one_skill_evolution_drafts
                 SET status = 'adopted',
                     adopted_skill_id = ?1,
                     adopted_revision = ?2,
                     updated_at = ?3
                 WHERE draft_id = ?4",
                params![skill.id, skill.revision, now, draft_id],
            )?;

            let mut linked_memory_count = 0usize;
            for mem_id in &draft.source_memory_ids {
                let changed = tx.execute(
                    "UPDATE memories
                     SET linked_skill_id = ?1, linked_skill_name = ?2, updated_at = ?3
                     WHERE id = ?4",
                    params![skill.id, skill.name, now, mem_id],
                )?;
                if changed > 0 {
                    linked_memory_count += 1;
                }
            }

            // Optionally bind to explicitly listed Agents that use an explicit `enabled_skills` allowlist
            let mut updated_agent_ids = Vec::new();
            for aid in &input.bind_agent_ids {
                let clean_aid = aid.trim();
                if clean_aid.is_empty() {
                    continue;
                }
                if let Some(raw_skills) = tx
                    .query_row(
                        "SELECT enabled_skills_json FROM agents WHERE id = ?1",
                        params![clean_aid],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    let mut list: Vec<String> = serde_json::from_str(&raw_skills).unwrap_or_default();
                    if !list.is_empty() && !list.iter().any(|s| s == &skill.id) {
                        list.push(skill.id.clone());
                        let next_json = serde_json::to_string(&list)?;
                        tx.execute(
                            "UPDATE agents SET enabled_skills_json = ?1, updated_at = ?2 WHERE id = ?3",
                            params![next_json, now, clean_aid],
                        )?;
                        updated_agent_ids.push(clean_aid.to_string());
                    }
                }
            }

            let updated_draft = get_draft_in_tx(tx, draft_id)?
                .ok_or_else(|| AppError::internal("Adopted skill draft disappeared"))?;

            let out = AdoptSkillDraftResult {
                draft: updated_draft,
                skill,
                idempotent_replay: false,
                linked_memory_count,
                updated_agent_ids,
            };

            if let Some(ref key) = req_key {
                let json_out = serde_json::to_string(&out)?;
                tx.execute(
                    "INSERT OR REPLACE INTO one_skill_evolution_ops (operation_key, draft_id, result_json, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![key, draft_id, json_out, now],
                )?;
            }

            Ok(out)
        })?;

        if !result.idempotent_replay {
            self.events.emit(DomainEvent::SkillsChanged {});
            self.events.emit(DomainEvent::MemoriesChanged {});
        }
        Ok(result)
    }

    /// Dismiss a Skill evolution draft (`A183`): marks `status = 'dismissed'`, records 24h
    /// cooldown, suppresses future auto-suggestions for the same `(method, target_skill_id, base_revision)`,
    /// and strictly preserves all underlying `memories` untouched!
    pub fn dismiss_draft(&self, draft_id: &str) -> AppResult<SkillEvolutionDraft> {
        let clean_id = draft_id.trim();
        if clean_id.is_empty() {
            return Err(AppError::validation("draft_id cannot be empty"));
        }
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let existing = get_draft_in_tx(tx, clean_id)?
                .ok_or_else(|| AppError::not_found("skill_evolution.draft_not_found"))?;
            let cooldown_until = now + SKILL_DRAFT_COOLDOWN_SECS;
            tx.execute(
                "UPDATE one_skill_evolution_drafts
                 SET status = 'dismissed', cooldown_until = ?1, updated_at = ?2
                 WHERE draft_id = ?3",
                params![cooldown_until, now, existing.draft_id],
            )?;
            get_draft_in_tx(tx, &existing.draft_id)?
                .ok_or_else(|| AppError::internal("Dismissed draft disappeared"))
        })
    }

    /// Explicit user-requested Skill save (`A183`): succeeds strictly ONCE even when background
    /// `auto_distill_experience_mode == "off"`. Enforces optimistic `expected_revision` on append
    /// and `operation_key` idempotency on replay.
    pub fn save_explicit_skill_method(
        &self,
        input: &ExplicitSkillSaveInput,
    ) -> AppResult<ExplicitSkillSaveResult> {
        let rule_md = input.rule_markdown.trim();
        if rule_md.is_empty() {
            return Err(AppError::validation("rule_markdown cannot be empty"));
        }
        let now = now_epoch();
        let op_key = input
            .operation_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let result = self.db.write_tx(|tx| {
            if let Some(ref key) = op_key {
                if let Some(cached_raw) = tx
                    .query_row(
                        "SELECT result_json FROM one_skill_evolution_ops WHERE operation_key = ?1",
                        params![key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    if let Ok(mut cached) =
                        serde_json::from_str::<ExplicitSkillSaveResult>(&cached_raw)
                    {
                        cached.idempotent_replay = true;
                        return Ok(cached);
                    }
                }
            }

            let target_id = input
                .target_skill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let (skill, created_new) = if let Some(tid) = target_id {
                let live = get_skill_in_tx(tx, tid)?
                    .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?;
                if let Some(exp) = input.expected_revision {
                    if live.revision != exp {
                        return Err(AppError::conflict("skill_evolution.version_conflict")
                            .with_param("skill_id", live.id)
                            .with_param("base_revision", exp.to_string())
                            .with_param("current_revision", live.revision.to_string()));
                    }
                }
                let next_instructions = append_memory_entry_to_skill(&live.instructions, rule_md);
                if next_instructions == live.instructions.trim() && live.enabled {
                    (live, false)
                } else {
                    let changed = tx.execute(
                        "UPDATE skills
                         SET instructions = ?1, enabled = 1, revision = revision + 1, updated_at = ?2
                         WHERE id = ?3 AND revision = ?4",
                        params![next_instructions, now, live.id, live.revision],
                    )?;
                    if changed == 0 {
                        return Err(AppError::conflict("skill_evolution.version_conflict"));
                    }
                    let updated = get_skill_in_tx(tx, &live.id)?
                        .ok_or_else(|| AppError::internal("Updated skill disappeared"))?;
                    (updated, false)
                }
            } else {
                let clean_name = input.name.trim();
                if clean_name.is_empty() {
                    return Err(AppError::invalid("vault.skill_name_required"));
                }
                // Idempotent check by exact name
                let existing = tx
                    .query_row(
                        "SELECT * FROM skills WHERE name = ?1",
                        params![clean_name],
                        Database::decode_skill,
                    )
                    .optional()?;
                if let Some(live) = existing {
                    let next_instructions =
                        append_memory_entry_to_skill(&live.instructions, rule_md);
                    if next_instructions == live.instructions.trim() && live.enabled {
                        (live, false)
                    } else {
                        tx.execute(
                            "UPDATE skills
                             SET instructions = ?1, enabled = 1, revision = revision + 1, updated_at = ?2
                             WHERE id = ?3 AND revision = ?4",
                            params![next_instructions, now, live.id, live.revision],
                        )?;
                        let updated = get_skill_in_tx(tx, &live.id)?
                            .ok_or_else(|| AppError::internal("Updated skill disappeared"))?;
                        (updated, false)
                    }
                } else {
                    let new_id = uid("sk");
                    tx.execute(
                        "INSERT INTO skills (id, name, description, instructions, enabled, revision, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 1, 1, ?5, ?5)",
                        params![new_id, clean_name, input.description.trim(), rule_md, now],
                    )?;
                    let created = get_skill_in_tx(tx, &new_id)?
                        .ok_or_else(|| AppError::internal("Inserted skill disappeared"))?;
                    (created, true)
                }
            };

            for mem_id in &input.source_memory_ids {
                let _ = tx.execute(
                    "UPDATE memories SET linked_skill_id = ?1, linked_skill_name = ?2, updated_at = ?3 WHERE id = ?4",
                    params![skill.id, skill.name, now, mem_id.trim()],
                );
            }

            let out = ExplicitSkillSaveResult {
                skill,
                created_new,
                idempotent_replay: false,
            };
            if let Some(ref key) = op_key {
                let json_out = serde_json::to_string(&out)?;
                tx.execute(
                    "INSERT OR REPLACE INTO one_skill_evolution_ops (operation_key, draft_id, result_json, created_at)
                     VALUES (?1, '', ?2, ?3)",
                    params![key, json_out, now],
                )?;
            }
            Ok(out)
        })?;

        if !result.idempotent_replay {
            self.events.emit(DomainEvent::SkillsChanged {});
            self.events.emit(DomainEvent::MemoriesChanged {});
        }
        Ok(result)
    }
}

/// Deterministic method fingerprint computed from sorted similarity tokens (FNV-1a 64-bit hex).
pub fn compute_method_fingerprint(title: &str, rule_markdown: &str) -> String {
    let mut toks: Vec<String> =
        extract_similarity_tokens(&format!("{} {}", title.trim(), rule_markdown.trim()))
            .into_iter()
            .collect();
    toks.sort();
    let canonical = if toks.is_empty() {
        format!(
            "{}:{}",
            title.trim().to_ascii_lowercase(),
            rule_markdown.trim().to_ascii_lowercase()
        )
    } else {
        toks.join("|")
    };
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in canonical.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fp_{hash:016x}")
}

fn method_similarity_score(title_a: &str, body_a: &str, title_b: &str, body_b: &str) -> f64 {
    let toks_a = extract_similarity_tokens(&format!("{} {}", title_a.trim(), body_a.trim()));
    let toks_b = extract_similarity_tokens(&format!("{} {}", title_b.trim(), body_b.trim()));
    if toks_a.len() < 2 || toks_b.len() < 2 {
        let a = title_a.trim().to_ascii_lowercase();
        let b = title_b.trim().to_ascii_lowercase();
        return if !a.is_empty() && a == b { 1.0 } else { 0.0 };
    }
    let dice = token_set_dice(&toks_a, &toks_b);
    let overlap = token_set_overlap(&toks_a, &toks_b);
    dice.max(0.85 * overlap).clamp(0.0, 1.0)
}

fn find_covering_skill<'a>(
    enabled_skills: &'a [Skill],
    proposed_name: &str,
    proposed_rule_md: &str,
) -> Option<&'a Skill> {
    let norm_body: String = proposed_rule_md
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cand_toks = extract_similarity_tokens(&format!("{proposed_name} {proposed_rule_md}"));

    for sk in enabled_skills {
        let norm_inst: String = sk.instructions.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm_body.chars().count() >= 12 && norm_inst.contains(&norm_body) {
            return Some(sk);
        }
        if cand_toks.len() >= 4 {
            let sk_toks =
                extract_similarity_tokens(&format!("{} {} {}", sk.name, sk.description, sk.instructions));
            if !sk_toks.is_empty()
                && token_set_overlap(&cand_toks, &sk_toks) >= SKILL_ALREADY_COVERED_OVERLAP
            {
                return Some(sk);
            }
        }
    }
    None
}

fn find_upgrade_target_skill<'a>(
    enabled_skills: &'a [Skill],
    proposed_name: &str,
    proposed_description: &str,
) -> Option<&'a Skill> {
    let cand_toks = extract_similarity_tokens(&format!("{proposed_name} {proposed_description}"));
    if cand_toks.len() < 2 {
        return None;
    }
    let mut best: Option<(&'a Skill, f64)> = None;
    for sk in enabled_skills {
        let sk_head_toks = extract_similarity_tokens(&format!("{} {}", sk.name, sk.description));
        if sk_head_toks.len() < 2 {
            continue;
        }
        let score = token_set_dice(&cand_toks, &sk_head_toks)
            .max(0.80 * token_set_overlap(&cand_toks, &sk_head_toks));
        if score >= 0.45 && best.as_ref().is_none_or(|(_, b)| score > *b) {
            best = Some((sk, score));
        }
    }
    best.map(|(sk, _)| sk)
}

/// Deterministic LCS line-by-line diff preview (`context` / `removed` / `added`).
pub fn compute_unified_diff(before: &str, after: &str) -> Vec<SkillDiffLine> {
    let a: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let b: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };

    let m = a.len();
    let n = b.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if a[i] == b[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if a[i] == b[j] {
            out.push(SkillDiffLine {
                kind: "context".to_string(),
                line_before: Some(i + 1),
                line_after: Some(j + 1),
                text: a[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(SkillDiffLine {
                kind: "removed".to_string(),
                line_before: Some(i + 1),
                line_after: None,
                text: a[i].to_string(),
            });
            i += 1;
        } else {
            out.push(SkillDiffLine {
                kind: "added".to_string(),
                line_before: None,
                line_after: Some(j + 1),
                text: b[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(SkillDiffLine {
            kind: "removed".to_string(),
            line_before: Some(i + 1),
            line_after: None,
            text: a[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(SkillDiffLine {
            kind: "added".to_string(),
            line_before: None,
            line_after: Some(j + 1),
            text: b[j].to_string(),
        });
        j += 1;
    }
    out
}

fn workflow_references_skill(steps: &[WorkflowStep], skill_id: &str, skill_name: &str) -> bool {
    let want_id = skill_id.trim();
    let want_name = skill_name.trim();
    for step in steps {
        if let Some(ref attached) = step.attached_skills {
            if attached.iter().any(|s| {
                let st = s.trim();
                (!want_id.is_empty() && st == want_id)
                    || (!want_name.is_empty() && st.eq_ignore_ascii_case(want_name))
            }) {
                return true;
            }
        }
        if let Some(ref routes) = step.routes {
            if routes
                .iter()
                .any(|r| workflow_references_skill(&r.steps, want_id, want_name))
            {
                return true;
            }
        }
        if let Some(ref branches) = step.parallel_branches {
            if branches
                .iter()
                .any(|b| workflow_references_skill(&b.steps, want_id, want_name))
            {
                return true;
            }
        }
    }
    false
}

fn get_skill_in_tx(tx: &Connection, skill_id: &str) -> AppResult<Option<Skill>> {
    tx.query_row(
        "SELECT * FROM skills WHERE id = ?1",
        params![skill_id],
        Database::decode_skill,
    )
    .optional()
    .map_err(Into::into)
}

fn list_enabled_skills_in_tx(tx: &Connection) -> AppResult<Vec<Skill>> {
    let mut stmt = tx.prepare("SELECT * FROM skills WHERE enabled = 1 ORDER BY updated_at DESC")?;
    let rows = stmt
        .query_map([], Database::decode_skill)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn list_space_workflows_in_tx(tx: &Connection, space_id: &str) -> AppResult<Vec<WorkflowDefinition>> {
    let mut stmt = match tx
        .prepare("SELECT definition_json FROM one_workflows WHERE space_id = ?1")
    {
        Ok(s) => s,
        Err(_) => return Ok(Vec::new()),
    };
    let rows = stmt.query_map(params![space_id], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for raw in rows {
        if let Ok(json_str) = raw {
            if let Ok(def) = serde_json::from_str::<WorkflowDefinition>(&json_str) {
                out.push(def);
            }
        }
    }
    Ok(out)
}

fn get_draft_in_tx(tx: &Connection, draft_id: &str) -> AppResult<Option<SkillEvolutionDraft>> {
    tx.query_row(
        "SELECT draft_id, space_id, root_workspace_id, method_fingerprint,
                draft_kind, target_skill_id, base_revision,
                proposed_name, proposed_description, proposed_rule_markdown,
                status, evidence_count, evidence_refs_json, source_harnesses_json,
                source_memory_ids_json, cooldown_until, adopted_skill_id, adopted_revision,
                operation_key, created_at, updated_at
         FROM one_skill_evolution_drafts
         WHERE draft_id = ?1",
        params![draft_id],
        decode_draft_row,
    )
    .optional()
    .map_err(Into::into)
}

fn list_drafts_in_tx(
    tx: &Connection,
    space_id: &str,
    status: Option<&str>,
) -> AppResult<Vec<SkillEvolutionDraft>> {
    let mut out = Vec::new();
    if let Some(st) = status {
        let mut stmt = tx.prepare(
            "SELECT draft_id, space_id, root_workspace_id, method_fingerprint,
                    draft_kind, target_skill_id, base_revision,
                    proposed_name, proposed_description, proposed_rule_markdown,
                    status, evidence_count, evidence_refs_json, source_harnesses_json,
                    source_memory_ids_json, cooldown_until, adopted_skill_id, adopted_revision,
                    operation_key, created_at, updated_at
             FROM one_skill_evolution_drafts
             WHERE space_id = ?1 AND status = ?2
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id, st], decode_draft_row)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        let mut stmt = tx.prepare(
            "SELECT draft_id, space_id, root_workspace_id, method_fingerprint,
                    draft_kind, target_skill_id, base_revision,
                    proposed_name, proposed_description, proposed_rule_markdown,
                    status, evidence_count, evidence_refs_json, source_harnesses_json,
                    source_memory_ids_json, cooldown_until, adopted_skill_id, adopted_revision,
                    operation_key, created_at, updated_at
             FROM one_skill_evolution_drafts
             WHERE space_id = ?1
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id], decode_draft_row)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn accumulate_draft_evidence_in_tx(
    tx: &Connection,
    existing: &SkillEvolutionDraft,
    incoming_refs: &[DraftEvidenceRef],
    incoming_harnesses: &[String],
    incoming_mem_ids: &[String],
    now: f64,
) -> AppResult<i64> {
    let mut refs = existing.evidence_refs.clone();
    let mut known_ids: HashSet<String> = refs.iter().map(|r| r.report_id.clone()).collect();
    let mut added = 0i64;
    for r in incoming_refs {
        if known_ids.insert(r.report_id.clone()) {
            refs.push(r.clone());
            added += 1;
        }
    }
    if refs.len() > MAX_DRAFT_EVIDENCE_REFS {
        let drain = refs.len() - MAX_DRAFT_EVIDENCE_REFS;
        refs.drain(0..drain);
    }

    let mut harnesses = existing.source_harnesses.clone();
    for h in incoming_harnesses {
        if !harnesses.iter().any(|x| x == h) {
            harnesses.push(h.clone());
        }
    }
    let mut mem_ids = existing.source_memory_ids.clone();
    for m in incoming_mem_ids {
        if !mem_ids.iter().any(|x| x == m) {
            mem_ids.push(m.clone());
        }
    }

    let next_count = existing.evidence_count + added;
    if added > 0
        || harnesses.len() != existing.source_harnesses.len()
        || mem_ids.len() != existing.source_memory_ids.len()
    {
        tx.execute(
            "UPDATE one_skill_evolution_drafts
             SET evidence_count = ?1,
                 evidence_refs_json = ?2,
                 source_harnesses_json = ?3,
                 source_memory_ids_json = ?4,
                 updated_at = ?5
             WHERE draft_id = ?6",
            params![
                next_count,
                serde_json::to_string(&refs)?,
                serde_json::to_string(&harnesses)?,
                serde_json::to_string(&mem_ids)?,
                now,
                existing.draft_id
            ],
        )?;
    }
    Ok(next_count)
}

fn decode_draft_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillEvolutionDraft> {
    let refs_raw: String = row.get(12)?;
    let harnesses_raw: String = row.get(13)?;
    let mems_raw: String = row.get(14)?;
    Ok(SkillEvolutionDraft {
        draft_id: row.get(0)?,
        space_id: row.get(1)?,
        root_workspace_id: row.get(2)?,
        method_fingerprint: row.get(3)?,
        draft_kind: row.get(4)?,
        target_skill_id: row.get(5)?,
        base_revision: row.get(6)?,
        proposed_name: row.get(7)?,
        proposed_description: row.get(8)?,
        proposed_rule_markdown: row.get(9)?,
        status: row.get(10)?,
        evidence_count: row.get(11)?,
        evidence_refs: serde_json::from_str(&refs_raw).unwrap_or_default(),
        source_harnesses: serde_json::from_str(&harnesses_raw).unwrap_or_default(),
        source_memory_ids: serde_json::from_str(&mems_raw).unwrap_or_default(),
        cooldown_until: row.get(15)?,
        adopted_skill_id: row.get(16)?,
        adopted_revision: row.get(17)?,
        operation_key: row.get(18)?,
        created_at: row.get(19)?,
        updated_at: row.get(20)?,
    })
}

#[cfg(test)]
#[path = "skill_evolution_tests.rs"]
mod tests;
