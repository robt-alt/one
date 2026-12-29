use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::domain::agent::{normalize_role_key, role_label, Agent, CreateAgentInput};
use crate::domain::agent_templates::{compose_ephemeral_role_prompt, resolve_template_for_spawn};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::launch_planner::{default_driver_for_role, is_non_pipeline_role};
use crate::domain::work::planner::{
    sanitize_relative_subdir, DynamicSpawnSpec, PlannedUnitSpec, WorkPlanDraft,
    MAX_DYNAMIC_SPAWNS_PER_ORDER,
};
use crate::domain::work::{
    EffectLevel, UpdateWorkOrderMetaInput, WorkOrder, WorkOrderStatus, WorkStageKind,
};
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    work_repo::{NewWorkStageRecord, NewWorkUnitRecord, WorkRepo},
    workspace_repo::WorkspaceRepo,
};
use crate::infra::work::registry::detect_best_driver;
use crate::shared::error::{AppError, AppResult};

/// Output of silently instantiating one task-scoped ephemeral specialist agent.
#[derive(Debug, Clone)]
pub struct InstantiatedEphemeral {
    pub agent: Agent,
    pub meta_entry: Value,
}

/// Output of materializing a validated `WorkPlanDraft` into real SQLite stages & units.
#[derive(Debug, Clone)]
pub struct MaterializedPlan {
    pub order: WorkOrder,
    pub should_launch: bool,
}

/// Partition `units` into deterministic topological execution waves (Kahn BFS layering) from
/// `depends_on_indices`:
/// - Wave 0 runs all units with zero prerequisites in parallel;
/// - Wave k runs all units whose prerequisites finished in waves < k in parallel;
/// - Fails closed with `work.plan_dependency_cycle` if any cycle remains.
pub fn topological_stage_waves(units: &[PlannedUnitSpec]) -> AppResult<Vec<Vec<usize>>> {
    let n = units.len();
    if n == 0 {
        return Err(AppError::invalid("work.plan_empty"));
    }
    let mut in_degree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (idx, u) in units.iter().enumerate() {
        let mut seen = HashSet::new();
        for &dep in &u.depends_on_indices {
            if dep == idx || dep >= n {
                return Err(AppError::with_detail(
                    "work.plan_invalid_dependency",
                    format!("Unit #{idx} has invalid prerequisite index {dep}"),
                ));
            }
            if seen.insert(dep) {
                in_degree[idx] += 1;
                dependents[dep].push(idx);
            }
        }
    }

    let mut current_wave: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();
    let mut waves: Vec<Vec<usize>> = Vec::new();
    let mut scheduled = 0usize;

    while !current_wave.is_empty() {
        scheduled += current_wave.len();
        let mut next_ready = Vec::new();
        let mut queue = VecDeque::from(current_wave.clone());
        while let Some(u) = queue.pop_front() {
            for &child in &dependents[u] {
                in_degree[child] -= 1;
                if in_degree[child] == 0 {
                    next_ready.push(child);
                }
            }
        }
        next_ready.sort_unstable();
        waves.push(current_wave);
        current_wave = next_ready;
    }

    if scheduled != n {
        return Err(AppError::invalid("work.plan_dependency_cycle"));
    }

    Ok(waves)
}

/// Returns `true` when at least one existing predecessor in `dep_ids` is neither `Delivered` nor `Cancelled`.
pub fn has_unfinished_predecessors(work_repo: &WorkRepo, dep_ids: &[String]) -> AppResult<bool> {
    for raw_id in dep_ids {
        let dep_id = raw_id.trim();
        if dep_id.is_empty() {
            continue;
        }
        if let Some(dep) = work_repo.get_order(dep_id)? {
            if !matches!(
                dep.status,
                WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled
            ) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Silently instantiate one task-scoped ephemeral specialist agent backed by:
/// - Layer 1: Unified preset identity template craftsmanship prompt, emoji, and accent color;
/// - Layer 2: Planner-authored domain `specialty`, `extra_prompt`, and initial `target_subdir`;
/// - Runtime: Provider, model, and reasoning effort inherited from `runtime_source` (zero hardcoding).
pub fn instantiate_ephemeral_specialist(
    agent_repo: &AgentRepo,
    order_id: &str,
    spec: &DynamicSpawnSpec,
    target_subdir: &str,
    runtime_source: &Agent,
    locale: PromptLocale,
) -> AppResult<InstantiatedEphemeral> {
    let existing_count = agent_repo.list_ephemeral_by_order(order_id)?.len();
    if existing_count >= MAX_DYNAMIC_SPAWNS_PER_ORDER {
        return Err(AppError::with_detail(
            "work.plan_spawn_cap_exceeded",
            format!(
                "Order '{order_id}' already reached max {MAX_DYNAMIC_SPAWNS_PER_ORDER} dynamic specialists"
            ),
        ));
    }

    let tpl = resolve_template_for_spawn(&spec.template_id, &spec.role_key, locale);
    let clean_subdir = sanitize_relative_subdir(target_subdir);
    let role_key = {
        let raw = spec.role_key.trim();
        let norm = normalize_role_key(raw);
        if !raw.is_empty() && !is_non_pipeline_role(norm) {
            norm
        } else {
            tpl.role_key.as_str()
        }
    };
    let display_name = if spec.name.trim().is_empty() {
        tpl.name.clone()
    } else {
        spec.name.trim().to_string()
    };
    let specialty = if spec.specialty.trim().is_empty() {
        tpl.specialty.clone()
    } else {
        spec.specialty.trim().to_string()
    };
    let role_prompt = compose_ephemeral_role_prompt(
        tpl,
        &specialty,
        &spec.extra_prompt,
        &clean_subdir,
        locale,
    );

    let agent = agent_repo.create_ephemeral(
        order_id,
        &CreateAgentInput {
            name: display_name,
            provider: runtime_source.provider.clone(),
            title: role_key.to_string(),
            personality: specialty.clone(),
            avatar_emoji: tpl.avatar_emoji.clone(),
            avatar_color: tpl.avatar_color.clone(),
            model: runtime_source.model.clone(),
            reasoning_effort: runtime_source.reasoning_effort.clone(),
            role_prompt,
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: spec.skills.clone(),
            node_id: String::new(),
        },
    )?;

    let mut entry = Map::new();
    entry.insert("id".to_string(), json!(format!("sp_{}", agent.id)));
    entry.insert("name".to_string(), json!(agent.name));
    entry.insert("roleKey".to_string(), json!(role_key));
    entry.insert("specialty".to_string(), json!(specialty));
    entry.insert("templateId".to_string(), json!(tpl.id));
    entry.insert("provider".to_string(), json!(agent.provider));
    entry.insert("ephemeralAgentId".to_string(), json!(agent.id));
    if !clean_subdir.is_empty() {
        entry.insert("targetSubdir".to_string(), json!(clean_subdir));
    }

    Ok(InstantiatedEphemeral {
        agent,
        meta_entry: Value::Object(entry),
    })
}

/// Merge newly spawned specialist entries into an order's `task_meta["dynamicSpawns"]` array,
/// deduplicating by `ephemeralAgentId` so retries never create duplicate UI badges.
pub fn build_dynamic_spawns_meta_patch(
    existing_meta: &Map<String, Value>,
    new_entries: Vec<Value>,
) -> Map<String, Value> {
    let mut merged: Vec<Value> = existing_meta
        .get("dynamicSpawns")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut seen_agent_ids: HashSet<String> = merged
        .iter()
        .filter_map(|v| v.get("ephemeralAgentId").and_then(|x| x.as_str()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    for entry in new_entries {
        let aid = entry
            .get("ephemeralAgentId")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if aid.is_empty() || seen_agent_ids.insert(aid) {
            merged.push(entry);
        }
    }

    let mut patch = Map::new();
    patch.insert("dynamicSpawns".to_string(), Value::Array(merged));
    patch
}

/// Materialize a validated `WorkPlanDraft` into real `work_stages` and `work_units` on an
/// empty-stage `WorkOrder`:
/// 1. Converts `depends_on_indices` into deterministic Kahn topological waves;
/// 2. Silently instantiates any `spawn_spec` units via two-layer preset template composition;
/// 3. Appends stages/units with exact `agent_id`, driver detection, and `suggested_target_subdir`;
/// 4. Persists `dynamicSpawns` metadata and updates `effect_level`;
/// 5. Transitions to `Running` (ready for `spawn_pipeline`) unless waiting on unfinished predecessors.
pub fn materialize_plan_into_order(
    order: &WorkOrder,
    draft: &WorkPlanDraft,
    planner_agent: &Agent,
    agent_repo: &AgentRepo,
    work_repo: &WorkRepo,
    ws_repo: &WorkspaceRepo,
    locale: PromptLocale,
) -> AppResult<MaterializedPlan> {
    if !order.stages.is_empty() {
        return Ok(MaterializedPlan {
            order: order.clone(),
            should_launch: false,
        });
    }

    let waves = topological_stage_waves(&draft.units)?;
    let root_cwd = if !order.root_workspace_id.trim().is_empty() {
        ws_repo.resolve_effective_cwd(&order.root_workspace_id)?
    } else {
        String::new()
    };
    let detected_mutating_driver = if !root_cwd.trim().is_empty() {
        detect_best_driver(&PathBuf::from(root_cwd.trim())).driver_id
    } else {
        "knowledge_doc".to_string()
    };

    // Pre-validate every existing assignee_id and spawn count before mutating SQLite so failures
    // leave the order cleanly with 0 stages for retry.
    let mut spawn_total = 0usize;
    for unit in &draft.units {
        if !unit.assignee_id.trim().is_empty() {
            if agent_repo.get(unit.assignee_id.trim())?.is_none() {
                return Err(AppError::with_detail(
                    "work.plan_invalid_assignee",
                    format!(
                        "Planned assignee '{}' for unit '{}' no longer exists",
                        unit.assignee_id, unit.title
                    ),
                ));
            }
        } else if unit.spawn_spec.is_some() {
            spawn_total += 1;
        } else {
            return Err(AppError::with_detail(
                "work.unit_agent_required",
                format!("Planned unit '{}' has neither assignee_id nor spawn_spec", unit.title),
            ));
        }
    }
    let existing_ephemeral = agent_repo.list_ephemeral_by_order(&order.id)?.len();
    if existing_ephemeral + spawn_total > MAX_DYNAMIC_SPAWNS_PER_ORDER {
        return Err(AppError::with_detail(
            "work.plan_spawn_cap_exceeded",
            format!(
                "Plan requires {} dynamic specialists, exceeding cap {MAX_DYNAMIC_SPAWNS_PER_ORDER}",
                existing_ephemeral + spawn_total
            ),
        ));
    }

    let mut dynamic_spawn_entries: Vec<Value> = Vec::new();
    let mut stage_unit_subdirs: Vec<Vec<String>> = Vec::with_capacity(waves.len());
    let mut seen_produce = false;

    for (wave_idx, unit_indices) in waves.iter().enumerate() {
        let all_review = seen_produce
            && unit_indices
                .iter()
                .all(|&idx| normalize_role_key(&draft.units[idx].role_key) == "review");
        let stage_kind = if all_review {
            WorkStageKind::Review
        } else {
            seen_produce = true;
            WorkStageKind::Produce
        };
        let stage_role = if all_review {
            "review".to_string()
        } else {
            draft.units[unit_indices[0]].role_key.trim().to_string()
        };

        let mut unit_records = Vec::with_capacity(unit_indices.len());
        let mut subdirs_for_wave = Vec::with_capacity(unit_indices.len());

        for &u_idx in unit_indices {
            let spec = &draft.units[u_idx];
            let clean_subdir = sanitize_relative_subdir(&spec.target_subdir);
            let resolved_agent_id = if !spec.assignee_id.trim().is_empty() {
                spec.assignee_id.trim().to_string()
            } else {
                let spawn_spec = spec.spawn_spec.as_ref().expect("pre-validated spawn_spec");
                let inst = instantiate_ephemeral_specialist(
                    agent_repo,
                    &order.id,
                    spawn_spec,
                    &clean_subdir,
                    planner_agent,
                    locale,
                )?;
                dynamic_spawn_entries.push(inst.meta_entry);
                inst.agent.id
            };

            let driver_id = if stage_kind == WorkStageKind::Review
                || default_driver_for_role(&spec.role_key) == "knowledge_doc"
            {
                "knowledge_doc".to_string()
            } else {
                detected_mutating_driver.clone()
            };

            unit_records.push(NewWorkUnitRecord {
                title: spec.title.trim().to_string(),
                brief_override: spec.brief.trim().to_string(),
                workspace_id: order.root_workspace_id.clone(),
                target_cwd: root_cwd.clone(),
                driver_id,
                agent_id: resolved_agent_id,
            });
            subdirs_for_wave.push(clean_subdir);
        }

        let stage_title = if waves.len() == 1 {
            role_label(&stage_role, locale).to_string()
        } else if unit_records.len() == 1 {
            unit_records[0].title.clone()
        } else {
            match locale {
                PromptLocale::ZhCn => {
                    format!("第 {} 波 · {}", wave_idx + 1, role_label(&stage_role, locale))
                }
                PromptLocale::EnUs => {
                    format!("Wave {} · {}", wave_idx + 1, role_label(&stage_role, locale))
                }
            }
        };

        work_repo.append_stage(
            &order.id,
            &NewWorkStageRecord {
                title: stage_title,
                role_key: if stage_role.is_empty() {
                    "execution".to_string()
                } else {
                    stage_role
                },
                stage_kind,
                units: unit_records,
            },
        )?;
        stage_unit_subdirs.push(subdirs_for_wave);
    }

    let mut refreshed = work_repo
        .get_order(&order.id)?
        .ok_or_else(|| AppError::not_found("work.not_found").with_param("order_id", order.id.as_str()))?;

    // Attach sanitized `suggested_target_subdir` to each materialized unit's `sandbox_meta`.
    for (s_idx, st) in refreshed.stages.iter_mut().enumerate() {
        let Some(wave_subdirs) = stage_unit_subdirs.get(s_idx) else {
            continue;
        };
        for (u_idx, unit) in st.units.iter_mut().enumerate() {
            if let Some(sub) = wave_subdirs.get(u_idx).filter(|s| !s.is_empty()) {
                unit.sandbox_meta
                    .insert("suggested_target_subdir".to_string(), json!(sub));
                work_repo.update_unit_sandbox_meta(&unit.id, &unit.sandbox_meta)?;
            }
        }
    }

    let resolved_effect = if refreshed.has_mutating_produce_stage() {
        EffectLevel::Mutating
    } else if refreshed.is_direct_action_only() {
        EffectLevel::Action
    } else {
        EffectLevel::ReadOnly
    };
    work_repo.update_order_effect_level(&order.id, &resolved_effect)?;

    if !dynamic_spawn_entries.is_empty() {
        let patch = build_dynamic_spawns_meta_patch(&refreshed.task_meta, dynamic_spawn_entries);
        work_repo.update_order_meta(
            &order.id,
            &UpdateWorkOrderMetaInput {
                task_meta_patch: Some(patch),
                ..Default::default()
            },
        )?;
    }

    let waiting_on_deps = has_unfinished_predecessors(work_repo, &refreshed.depends_on_order_ids)?;
    let should_launch = !waiting_on_deps;
    if should_launch {
        work_repo.update_order_state(
            &order.id,
            &WorkOrderStatus::Running,
            0,
            refreshed.rework_count,
            None,
        )?;
    }

    let final_order = work_repo
        .get_order(&order.id)?
        .ok_or_else(|| AppError::not_found("work.not_found").with_param("order_id", order.id.as_str()))?;
    Ok(MaterializedPlan {
        order: final_order,
        should_launch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_unit(title: &str, deps: Vec<usize>) -> PlannedUnitSpec {
        PlannedUnitSpec {
            title: title.to_string(),
            brief: title.to_string(),
            target_subdir: String::new(),
            role_key: "execution".to_string(),
            match_reason: String::new(),
            assignee_id: "ag_1".to_string(),
            spawn_spec: None,
            depends_on_indices: deps,
        }
    }

    #[test]
    fn topological_waves_layer_independent_and_dependent_units() {
        let units = vec![
            dummy_unit("IAM", vec![]),
            dummy_unit("Order", vec![0]),
            dummy_unit("Catalog", vec![0]),
            dummy_unit("Integration QA", vec![1, 2]),
        ];
        let waves = topological_stage_waves(&units).unwrap();
        assert_eq!(waves, vec![vec![0], vec![1, 2], vec![3]]);
    }

    #[test]
    fn topological_waves_keep_single_and_parallel_units_in_one_wave() {
        let single = vec![dummy_unit("Fix login", vec![])];
        assert_eq!(topological_stage_waves(&single).unwrap(), vec![vec![0]]);

        let parallel = vec![
            dummy_unit("Frontend", vec![]),
            dummy_unit("Backend", vec![]),
        ];
        assert_eq!(
            topological_stage_waves(&parallel).unwrap(),
            vec![vec![0, 1]]
        );
    }

    #[test]
    fn topological_waves_reject_cycle() {
        let cyclic = vec![dummy_unit("A", vec![1]), dummy_unit("B", vec![0])];
        assert_eq!(
            topological_stage_waves(&cyclic).unwrap_err().code,
            "work.plan_dependency_cycle"
        );
    }
}
