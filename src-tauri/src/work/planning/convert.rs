use std::collections::{BTreeMap, BTreeSet};

use crate::domain::work::models::{WorkOrder, WorkStageKind};
use crate::domain::work::planner::WorkPlanDraft;
use crate::execution::plan::{validate, Capabilities};
use crate::execution::ports::PlanIssue;
use crate::execution::wire::{
    AgentSpec, Assignment, ExecutionNode, ExecutionPlan, InputRef, NodeSpec, OutputSpec,
    Requirement, V1,
};

/// Result of converting a task draft or existing `WorkOrder` into a universal v1 `ExecutionPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanCandidate {
    pub plan: ExecutionPlan,
    pub bindings: BTreeMap<String, BindingIntent>,
    pub missing: Vec<MissingFact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingIntent {
    Unit {
        stage_id: String,
        existing_unit_id: Option<String>,
    },
    OwnedTask {
        assignment_key: String,
        child_order_id: Option<String>,
    },
    ReferencedTask {
        order_id: String,
    },
    Gate {
        decision_key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFact {
    pub node_id: String,
    pub field: String,
    pub reason: String,
}

/// Pure conversion from a validated `WorkPlanDraft` (Chief planning output) into a universal v1
/// `ExecutionPlan` + `BindingIntent` map without touching SQLite or spawning ephemeral agents.
pub fn convert_draft_to_plan(
    draft: &WorkPlanDraft,
    default_stage_id: &str,
) -> Result<PlanCandidate, Vec<PlanIssue>> {
    if draft.units.is_empty() {
        return Err(vec![PlanIssue {
            node_id: None,
            code: "planning.empty_draft".to_string(),
            path: "units".to_string(),
            related_ids: Vec::new(),
        }]);
    }

    let mut nodes = Vec::with_capacity(draft.units.len());
    let mut bindings = BTreeMap::new();
    let mut missing = Vec::new();
    let mut depended_on = BTreeSet::new();

    for unit in &draft.units {
        for &dep_idx in &unit.depends_on_indices {
            depended_on.insert(dep_idx);
        }
    }

    for (idx, unit) in draft.units.iter().enumerate() {
        let node_id = format!("n_draft_{}", idx + 1);
        let assignment = if let Some(ref spawn) = unit.spawn_spec {
            Assignment::Dynamic {
                role_key: if spawn.role_key.trim().is_empty() {
                    unit.role_key.clone()
                } else {
                    spawn.role_key.clone()
                },
                name: spawn.name.clone(),
                specialty: spawn.specialty.clone(),
                template_id: (!spawn.template_id.trim().is_empty())
                    .then(|| spawn.template_id.clone()),
                extra_prompt: (!spawn.extra_prompt.trim().is_empty())
                    .then(|| spawn.extra_prompt.clone()),
                skills: spawn.skills.clone(),
            }
        } else {
            if unit.assignee_id.trim().is_empty() {
                missing.push(MissingFact {
                    node_id: node_id.clone(),
                    field: "assignee_id".to_string(),
                    reason: "missing_agent_assignment".to_string(),
                });
            }
            Assignment::Existing {
                agent_id: unit.assignee_id.clone(),
            }
        };

        let mut prerequisites = Vec::new();
        let mut inputs = BTreeMap::new();
        for &dep_idx in &unit.depends_on_indices {
            if dep_idx >= draft.units.len() {
                return Err(vec![PlanIssue {
                    node_id: Some(node_id),
                    code: "planning.invalid_dep_index".to_string(),
                    path: format!("units[{idx}].depends_on_indices"),
                    related_ids: vec![dep_idx.to_string()],
                }]);
            }
            let dep_node_id = format!("n_draft_{}", dep_idx + 1);
            prerequisites.push(Requirement::Succeeded {
                node_id: dep_node_id.clone(),
            });
            inputs.insert(
                format!("upstream_{}", dep_idx + 1),
                InputRef::Upstream {
                    node_id: dep_node_id,
                    output: "result".to_string(),
                },
            );
        }

        let brief = if unit.brief.trim().is_empty() {
            unit.title.clone()
        } else {
            unit.brief.clone()
        };
        let material_scope = if unit.target_subdir.trim().is_empty() {
            Vec::new()
        } else {
            vec![unit.target_subdir.clone()]
        };

        nodes.push(ExecutionNode {
            node_id: node_id.clone(),
            title: unit.title.clone(),
            prerequisites,
            inputs,
            outputs: vec![OutputSpec {
                name: "result".to_string(),
                value_type: "artifact".to_string(),
            }],
            spec: NodeSpec::Agent(AgentSpec {
                assignment,
                responsibility: if unit.role_key.trim().is_empty() {
                    "produce".to_string()
                } else {
                    unit.role_key.clone()
                },
                brief,
                material_scope,
                capabilities: Vec::new(),
            }),
        });

        bindings.insert(
            node_id,
            BindingIntent::Unit {
                stage_id: default_stage_id.to_string(),
                existing_unit_id: None,
            },
        );
    }

    // Leaf nodes (not depended upon by any downstream unit) supply the run's required outputs.
    let mut required_outputs = BTreeMap::new();
    for idx in 0..draft.units.len() {
        if !depended_on.contains(&idx) {
            let node_id = format!("n_draft_{}", idx + 1);
            required_outputs.insert(
                format!("output_{}", idx + 1),
                InputRef::Upstream {
                    node_id,
                    output: "result".to_string(),
                },
            );
        }
    }

    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes,
        required_outputs,
        completion_requirements: Vec::new(),
    };
    validate(&plan, &Capabilities::all_v1())?;

    Ok(PlanCandidate {
        plan,
        bindings,
        missing,
    })
}

/// Pure conversion from an existing staged `WorkOrder` (legacy produce/review stages + units)
/// into a universal v1 `ExecutionPlan` preserving unit IDs as stable node IDs (`unit:<id>`).
pub fn convert_order_to_plan(order: &WorkOrder) -> Result<PlanCandidate, Vec<PlanIssue>> {
    let mut nodes = Vec::new();
    let mut bindings = BTreeMap::new();
    let mut missing = Vec::new();
    let mut prev_stage_node_ids: Vec<String> = Vec::new();

    for stage in &order.stages {
        let mut current_stage_node_ids = Vec::new();
        for unit in &stage.units {
            let node_id = format!("unit:{}", unit.id);
            let mut prerequisites = Vec::new();
            let mut inputs = BTreeMap::new();
            for (dep_i, prev_id) in prev_stage_node_ids.iter().enumerate() {
                prerequisites.push(Requirement::Succeeded {
                    node_id: prev_id.clone(),
                });
                inputs.insert(
                    format!("stage_in_{}", dep_i + 1),
                    InputRef::Upstream {
                        node_id: prev_id.clone(),
                        output: "result".to_string(),
                    },
                );
            }

            if unit.agent_id.trim().is_empty() {
                missing.push(MissingFact {
                    node_id: node_id.clone(),
                    field: "agent_id".to_string(),
                    reason: "unit_missing_agent".to_string(),
                });
            }

            let brief = if !unit.brief_override.trim().is_empty() {
                unit.brief_override.clone()
            } else if !order.brief.trim().is_empty() {
                order.brief.clone()
            } else {
                unit.title.clone()
            };

            let responsibility = match stage.stage_kind {
                WorkStageKind::Review => "review".to_string(),
                WorkStageKind::Produce => {
                    if stage.role_key.trim().is_empty() {
                        "produce".to_string()
                    } else {
                        stage.role_key.clone()
                    }
                }
            };

            nodes.push(ExecutionNode {
                node_id: node_id.clone(),
                title: unit.title.clone(),
                prerequisites,
                inputs,
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: if stage.stage_kind == WorkStageKind::Review {
                        "verdict".to_string()
                    } else {
                        "artifact".to_string()
                    },
                }],
                spec: NodeSpec::Agent(AgentSpec {
                    assignment: Assignment::Existing {
                        agent_id: unit.agent_id.clone(),
                    },
                    responsibility,
                    brief,
                    material_scope: Vec::new(),
                    capabilities: Vec::new(),
                }),
            });

            bindings.insert(
                node_id.clone(),
                BindingIntent::Unit {
                    stage_id: stage.id.clone(),
                    existing_unit_id: Some(unit.id.clone()),
                },
            );
            current_stage_node_ids.push(node_id);
        }

        if !current_stage_node_ids.is_empty() {
            prev_stage_node_ids = current_stage_node_ids;
        }
    }

    let mut required_outputs = BTreeMap::new();
    for (idx, leaf_id) in prev_stage_node_ids.iter().enumerate() {
        required_outputs.insert(
            format!("final_{}", idx + 1),
            InputRef::Upstream {
                node_id: leaf_id.clone(),
                output: "result".to_string(),
            },
        );
    }

    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes,
        required_outputs,
        completion_requirements: Vec::new(),
    };
    validate(&plan, &Capabilities::all_v1())?;

    Ok(PlanCandidate {
        plan,
        bindings,
        missing,
    })
}

/// Convert ONLY the pending/unfinished slice of `order` starting from `order.current_stage_index`
/// into a universal v1 `ExecutionPlan`:
/// - In `current_stage_index`, skips units that are already `Completed` or `Delivered` (preserving
///   unaffected sibling work during targeted rework or breakpoint resume!);
/// - In downstream stages (`> current_stage_index`), includes all non-delivered units chained after
///   the previous stage's nodes.
pub fn convert_pending_order_slice_to_plan(order: &WorkOrder) -> Result<PlanCandidate, Vec<PlanIssue>> {
    use crate::domain::work::models::WorkUnitStatus;

    let start_idx = order.current_stage_index.max(0) as usize;
    let mut nodes = Vec::new();
    let mut bindings = BTreeMap::new();
    let mut missing = Vec::new();
    let mut prev_stage_node_ids: Vec<String> = Vec::new();

    for (idx, stage) in order.stages.iter().enumerate().skip(start_idx) {
        let mut current_stage_node_ids = Vec::new();
        for unit in &stage.units {
            let needs_run = if idx == start_idx {
                matches!(
                    unit.status,
                    WorkUnitStatus::Pending
                        | WorkUnitStatus::ChangesRequested
                        | WorkUnitStatus::Failed
                )
            } else {
                !matches!(unit.status, WorkUnitStatus::Delivered)
            };
            if !needs_run {
                continue;
            }

            let node_id = format!("unit:{}", unit.id);
            let mut prerequisites = Vec::new();
            let mut inputs = BTreeMap::new();
            for (dep_i, prev_id) in prev_stage_node_ids.iter().enumerate() {
                prerequisites.push(Requirement::Succeeded {
                    node_id: prev_id.clone(),
                });
                inputs.insert(
                    format!("stage_in_{}", dep_i + 1),
                    InputRef::Upstream {
                        node_id: prev_id.clone(),
                        output: "result".to_string(),
                    },
                );
            }

            if unit.agent_id.trim().is_empty() {
                missing.push(MissingFact {
                    node_id: node_id.clone(),
                    field: "agent_id".to_string(),
                    reason: "unit_missing_agent".to_string(),
                });
            }

            let brief = if !unit.brief_override.trim().is_empty() {
                unit.brief_override.clone()
            } else if !order.brief.trim().is_empty() {
                order.brief.clone()
            } else {
                unit.title.clone()
            };

            let responsibility = match stage.stage_kind {
                WorkStageKind::Review => "review".to_string(),
                WorkStageKind::Produce => {
                    if stage.role_key.trim().is_empty() {
                        "produce".to_string()
                    } else {
                        stage.role_key.clone()
                    }
                }
            };

            nodes.push(ExecutionNode {
                node_id: node_id.clone(),
                title: unit.title.clone(),
                prerequisites,
                inputs,
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: if stage.stage_kind == WorkStageKind::Review {
                        "verdict".to_string()
                    } else {
                        "artifact".to_string()
                    },
                }],
                spec: NodeSpec::Agent(AgentSpec {
                    assignment: Assignment::Existing {
                        agent_id: unit.agent_id.clone(),
                    },
                    responsibility,
                    brief,
                    material_scope: Vec::new(),
                    capabilities: Vec::new(),
                }),
            });

            bindings.insert(
                node_id.clone(),
                BindingIntent::Unit {
                    stage_id: stage.id.clone(),
                    existing_unit_id: Some(unit.id.clone()),
                },
            );
            current_stage_node_ids.push(node_id);
        }

        if !current_stage_node_ids.is_empty() {
            prev_stage_node_ids = current_stage_node_ids;
        }
    }

    if nodes.is_empty() {
        return Err(vec![PlanIssue {
            node_id: None,
            code: "planning.no_pending_units".to_string(),
            path: "stages".to_string(),
            related_ids: Vec::new(),
        }]);
    }

    let mut required_outputs = BTreeMap::new();
    for (idx, leaf_id) in prev_stage_node_ids.iter().enumerate() {
        required_outputs.insert(
            format!("final_{}", idx + 1),
            InputRef::Upstream {
                node_id: leaf_id.clone(),
                output: "result".to_string(),
            },
        );
    }

    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes,
        required_outputs,
        completion_requirements: Vec::new(),
    };
    validate(&plan, &Capabilities::all_v1())?;

    Ok(PlanCandidate {
        plan,
        bindings,
        missing,
    })
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
