use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::agent::normalize_role_key;
use crate::domain::agent_templates::{find_agent_template, list_agent_templates};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_rules::extract_json_object;
use crate::domain::project_doc::ProjectDoc;
use crate::domain::work::launch_planner::is_non_pipeline_role;
use crate::shared::error::{AppError, AppResult};
use crate::shared::text::take_chars;

pub const MAX_DYNAMIC_SPAWNS_PER_ORDER: usize = 3;
pub const MAX_PLANNED_UNITS_PER_ORDER: usize = 12;

/// Structured profile of a candidate execution agent fed to the Roster-Aware Chief planner.
/// Built from real SQLite data with full specialty text and delivered directory footprint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterMemberEntry {
    pub agent_id: String,
    pub name: String,
    pub role_key: String,
    pub specialty: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub recent_subdirs: Vec<String>,
}

/// Complete candidate roster and workspace directory snapshot supplied to Chief planning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkRosterSnapshot {
    pub workspace_id: String,
    pub workspace_path: String,
    /// `"squad"` when narrowed to an explicit squad/member set; `"global"` otherwise.
    pub scope: String,
    #[serde(default)]
    pub workspace_top_dirs: Vec<String>,
    #[serde(default)]
    pub members: Vec<RosterMemberEntry>,
}

/// Specification for an on-demand ephemeral specialist agent when no existing roster member fits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DynamicSpawnSpec {
    pub name: String,
    pub role_key: String,
    pub specialty: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub template_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub extra_prompt: String,
    #[serde(default)]
    pub skills: Vec<String>,
}

/// One planned execution unit produced by Roster-Aware Chief planning after guardrail validation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedUnitSpec {
    pub title: String,
    pub brief: String,
    #[serde(default)]
    pub target_subdir: String,
    pub role_key: String,
    #[serde(default)]
    pub match_reason: String,
    #[serde(default)]
    pub assignee_id: String,
    #[serde(default)]
    pub spawn_spec: Option<DynamicSpawnSpec>,
    #[serde(default)]
    pub depends_on_indices: Vec<usize>,
}

/// Wire-level tagged union enforced by JSON Schema so invalid states (e.g. spawn without spec or
/// both assignee + spawn) are structurally unrepresentable in constrained decoding.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RawUnitAssignment {
    Existing {
        agent_id: String,
    },
    Spawn {
        name: String,
        role_key: String,
        specialty: String,
        #[serde(default)]
        template_id: String,
        #[serde(default)]
        extra_prompt: String,
        #[serde(default)]
        skills: Vec<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
struct RawPlannedUnit {
    title: String,
    #[serde(default)]
    brief: String,
    #[serde(default)]
    target_subdir: String,
    #[serde(default)]
    role_key: String,
    #[serde(default)]
    match_reason: String,
    assignment: RawUnitAssignment,
    #[serde(default)]
    depends_on_indices: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawWorkPlanDraft {
    #[serde(default)]
    goal_summary: String,
    #[serde(default)]
    units: Vec<RawPlannedUnit>,
}

/// Validated output of one Roster-Aware Chief planning pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkPlanDraft {
    pub goal_summary: String,
    /// `"single"` or `"multi"`.
    pub complexity: String,
    #[serde(default)]
    pub units: Vec<PlannedUnitSpec>,
}

/// Durable planning state stored inside `work_orders.task_meta_json["planDraft"]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPlanState {
    /// `"planning"` | `"ready"` | `"failed"`.
    pub status: String,
    pub planner_agent_id: String,
    pub planner_provider: String,
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub roster_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<WorkPlanDraft>,
}

/// Result of deterministic guardrail validation over a raw model plan draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWorkPlan {
    pub draft: WorkPlanDraft,
    pub warnings: Vec<String>,
}

fn format_planner_context_docs(docs: &[ProjectDoc], locale: PromptLocale) -> String {
    const MAX_DOCS: usize = 5;
    const MAX_CHARS_EACH: usize = 1_600;
    const MAX_TOTAL_CHARS: usize = 6_000;

    let visible: Vec<&ProjectDoc> = docs
        .iter()
        .filter(|d| !d.is_folder() && d.is_published() && !d.is_excluded_from_agent())
        .take(MAX_DOCS)
        .collect();
    if visible.is_empty() {
        return String::new();
    }

    let mut used = 0usize;
    let mut blocks = Vec::new();
    for doc in visible {
        let remaining = MAX_TOTAL_CHARS.saturating_sub(used);
        if remaining < 120 {
            break;
        }
        let body = if !doc.content.trim().is_empty() {
            doc.content.trim()
        } else {
            doc.summary.trim()
        };
        if body.is_empty() {
            continue;
        }
        let excerpt = take_chars(body, MAX_CHARS_EACH.min(remaining));
        used += excerpt.chars().count();
        let tag = match (locale, doc.is_core_context()) {
            (PromptLocale::ZhCn, true) => "核心上下文",
            (PromptLocale::ZhCn, false) => "引用文档",
            (PromptLocale::EnUs, true) => "Core Context",
            (PromptLocale::EnUs, false) => "Cited Doc",
        };
        blocks.push(format!(
            "### [#{id} | {tag} | v{ver}] {title}\n{excerpt}",
            id = doc.id,
            ver = doc.version,
            title = doc.title.trim(),
        ));
    }
    if blocks.is_empty() {
        return String::new();
    }
    match locale {
        PromptLocale::ZhCn => format!("\n\n项目引用与核心上下文文档：\n{}", blocks.join("\n\n")),
        PromptLocale::EnUs => format!("\n\nCited & Core Project Context Docs:\n{}", blocks.join("\n\n")),
    }
}

/// Build role-neutral `(system_prompt, user_prompt)` for a strong-model Roster-Aware planning pass.
/// Local small models stay strictly limited to group-chat roll-call/stop and never run this prompt.
pub fn build_roster_aware_plan_prompts(
    task_title: &str,
    task_input: &str,
    roster: &WorkRosterSnapshot,
    context_docs: &[ProjectDoc],
    locale: PromptLocale,
) -> (String, String) {
    let system_prompt = match locale {
        PromptLocale::ZhCn => format!(
            concat!(
                "你是负责任务规划与方案拆解的编排专家。你的职责是在执行前对照真实候选智能体名册与工作区目录，产出一份可落地、零幻觉的 JSON 分配方案。\n",
                "规则：\n",
                "1. 先提炼任务核心目标；仅当不同部分需要不同执行人、不同角色阶段或不同目录时才拆多单元，同一执行人在同一目录内的连续工作合并为 1 个单元。\n",
                "2. 每个单元先写清 title、brief、target_subdir（从工作区根目录起的相对路径，优先以工作区一级目录开头，无特定子目录时为空字符串 \"\"）、role_key，并在 match_reason 中对照候选人的 specialty、skills、recent_subdirs 判断是否真实覆盖该单元的业务域与技术栈。\n",
                "3. 若现有候选人真实覆盖该单元，assignment 填 {{\"kind\":\"existing\",\"agent_id\":\"精确ID\"}}；若现有成员均不覆盖（禁止强行凑数绑定不相关成员），assignment 填 {{\"kind\":\"spawn\",\"name\":\"专职名称\",\"role_key\":\"...\",\"template_id\":\"预置身份模板ID\",\"specialty\":\"...\",\"extra_prompt\":\"针对本领域的补充执行规范\",\"skills\":[...]}}（单次规划最多 {max_spawns} 个）。\n",
                "4. depends_on_indices 为 0 起始前置单元索引数组，无依赖为 []。严格只输出一个合法 JSON 对象，不要输出任何额外说明或工具调用。"
            ),
            max_spawns = MAX_DYNAMIC_SPAWNS_PER_ORDER,
        ),
        PromptLocale::EnUs => format!(
            concat!(
                "You are the orchestration planner. Your responsibility is to inspect the real candidate agent roster and workspace directories before execution and output one grounded JSON assignment plan.\n",
                "Rules:\n",
                "1. Summarize the core goal first. Split into multiple units ONLY when parts require different assignees, role stages, or directory boundaries; merge consecutive work by the same assignee in the same directory.\n",
                "2. For each unit, write title, brief, target_subdir (relative path from workspace root starting from a top-level directory when applicable, or \"\" if repo-wide), role_key, and a factual match_reason comparing the unit's domain/stack against every candidate's specialty, skills, and recent_subdirs.\n",
                "3. If a candidate genuinely covers the unit, set assignment to {{\"kind\":\"existing\",\"agent_id\":\"<exact_id>\"}}; if no candidate covers that domain/stack (never force-bind an unrelated member), set assignment to {{\"kind\":\"spawn\",\"name\":\"...\",\"role_key\":\"...\",\"template_id\":\"<preset_template_id>\",\"specialty\":\"...\",\"extra_prompt\":\"<domain-specific execution guidance>\",\"skills\":[...]}} (max {max_spawns}).\n",
                "4. depends_on_indices is a 0-based prerequisite index array ([] if none). Output strictly one valid JSON object with no surrounding prose or tool calls."
            ),
            max_spawns = MAX_DYNAMIC_SPAWNS_PER_ORDER,
        ),
    };

    let roster_json = serde_json::to_string_pretty(&roster.members).unwrap_or_else(|_| "[]".into());
    let dirs_json =
        serde_json::to_string(&roster.workspace_top_dirs).unwrap_or_else(|_| "[]".into());
    let template_catalog: Vec<Value> = list_agent_templates(locale)
        .iter()
        .map(|tpl| {
            json!({
                "id": tpl.id,
                "role_key": tpl.role_key,
                "name": tpl.name,
                "specialty": tpl.specialty,
            })
        })
        .collect();
    let templates_json =
        serde_json::to_string_pretty(&template_catalog).unwrap_or_else(|_| "[]".into());

    let example_shape = json!({
        "goal_summary": "",
        "complexity": "single | multi",
        "units": [{
            "title": "",
            "brief": "",
            "target_subdir": "",
            "role_key": "research | planning | creative | execution | general | review",
            "match_reason": "",
            "assignment": {
                "kind": "existing (with agent_id) | spawn (with name, role_key, template_id, specialty, extra_prompt, skills)",
                "agent_id": ""
            },
            "depends_on_indices": []
        }]
    });
    let contract = serde_json::to_string_pretty(&example_shape).unwrap_or_default();

    let docs_block = format_planner_context_docs(context_docs, locale);
    let user_prompt = match locale {
        PromptLocale::ZhCn => format!(
            "任务标题：{title}\n任务原话与要求：\n{body}{docs_block}\n\n工作区一级目录：{dirs}\n名册范围：{scope}\n候选智能体名册（JSON）：\n{roster}\n\n可用动态专职底板模板（仅在 assignment.kind == \"spawn\" 时选用 template_id）：\n{templates}\n\nJSON 输出契约：\n{contract}",
            title = task_title.trim(),
            body = task_input.trim(),
            docs_block = docs_block,
            dirs = dirs_json,
            scope = roster.scope,
            roster = roster_json,
            templates = templates_json,
            contract = contract,
        ),
        PromptLocale::EnUs => format!(
            "Task Title: {title}\nTask Requirement:\n{body}{docs_block}\n\nWorkspace Top-Level Directories: {dirs}\nRoster Scope: {scope}\nCandidate Agent Roster (JSON):\n{roster}\n\nAvailable Identity Templates (pick `template_id` ONLY when `assignment.kind == \"spawn\"`):\n{templates}\n\nJSON Output Contract:\n{contract}",
            title = task_title.trim(),
            body = task_input.trim(),
            docs_block = docs_block,
            dirs = dirs_json,
            scope = roster.scope,
            roster = roster_json,
            templates = templates_json,
            contract = contract,
        ),
    };

    (system_prompt, user_prompt)
}

pub fn sanitize_relative_subdir(raw: &str) -> String {
    let normalized = raw.trim().replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return String::new();
    }
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    if parts.is_empty() || parts.iter().any(|seg| *seg == "..") {
        return String::new();
    }
    parts.join("/")
}

fn sanitize_pipeline_role(raw: &str, fallback_role: &str) -> String {
    let norm = normalize_role_key(raw);
    if !raw.trim().is_empty() && !is_non_pipeline_role(norm) {
        return norm.to_string();
    }
    let fb = normalize_role_key(fallback_role);
    if !fallback_role.trim().is_empty() && !is_non_pipeline_role(fb) {
        return fb.to_string();
    }
    "general".to_string()
}

fn has_dependency_cycle(units: &[PlannedUnitSpec]) -> bool {
    let n = units.len();
    // 0 = unvisited, 1 = visiting, 2 = visited
    let mut state = vec![0u8; n];
    fn dfs(idx: usize, units: &[PlannedUnitSpec], state: &mut [u8]) -> bool {
        state[idx] = 1;
        for &dep in &units[idx].depends_on_indices {
            if dep >= units.len() {
                continue;
            }
            if state[dep] == 1 {
                return true;
            }
            if state[dep] == 0 && dfs(dep, units, state) {
                return true;
            }
        }
        state[idx] = 2;
        false
    }
    for i in 0..n {
        if state[i] == 0 && dfs(i, units, &mut state) {
            return true;
        }
    }
    false
}

fn is_ancestor(target: usize, node: usize, units: &[PlannedUnitSpec]) -> bool {
    let mut stack = vec![node];
    let mut visited = HashSet::new();
    while let Some(cur) = stack.pop() {
        for &dep in &units[cur].depends_on_indices {
            if dep == target {
                return true;
            }
            if dep < units.len() && visited.insert(dep) {
                stack.push(dep);
            }
        }
    }
    false
}

/// Deterministically coalesce redundant units assigned to the exact same existing agent, role,
/// and target_subdir when merging preserves the DAG without crossing any other assignee.
fn coalesce_same_scope_units(units: &mut Vec<PlannedUnitSpec>, warnings: &mut Vec<String>) {
    'outer: loop {
        let n = units.len();
        for i in 0..n {
            if units[i].assignee_id.is_empty() {
                continue;
            }
            for j in (i + 1)..n {
                if units[j].assignee_id != units[i].assignee_id
                    || units[j].role_key != units[i].role_key
                    || units[j].target_subdir != units[i].target_subdir
                {
                    continue;
                }
                let deps_contained = units[j]
                    .depends_on_indices
                    .iter()
                    .all(|&d| d == i || units[i].depends_on_indices.contains(&d));
                if !deps_contained || is_ancestor(j, i, units) {
                    continue;
                }
                let merged = units.remove(j);
                let extra = if merged.brief.trim() == merged.title.trim() {
                    merged.title.trim().to_string()
                } else {
                    format!("{}：{}", merged.title.trim(), merged.brief.trim())
                };
                if !extra.is_empty() && !units[i].brief.contains(&extra) {
                    units[i].brief = format!("{}\n{}", units[i].brief.trim(), extra);
                }
                for (u_idx, u) in units.iter_mut().enumerate() {
                    let mut seen = HashSet::new();
                    let mut remapped = Vec::new();
                    for &dep in &u.depends_on_indices {
                        let mapped = if dep == j {
                            i
                        } else if dep > j {
                            dep - 1
                        } else {
                            dep
                        };
                        if mapped != u_idx && seen.insert(mapped) {
                            remapped.push(mapped);
                        }
                    }
                    u.depends_on_indices = remapped;
                }
                warnings.push(format!(
                    "Coalesced same-scope unit '{}' into '{}' for assignee '{}'",
                    merged.title, units[i].title, units[i].assignee_id
                ));
                continue 'outer;
            }
        }
        break;
    }
}

/// Extract JSON object from raw model output and enforce deterministic code guardrails:
/// - `units` must be non-empty (capped at `MAX_PLANNED_UNITS_PER_ORDER`);
/// - Every `assignee_id` must resolve cleanly to a real candidate in `roster.members`;
/// - `assignee_id` and `spawn_spec` are strictly mutually exclusive;
/// - Every unit must be bound to either a valid candidate or a complete `spawn_spec`;
/// - Total dynamic spawns per order cannot exceed `MAX_DYNAMIC_SPAWNS_PER_ORDER`;
/// - `target_subdir` blocks path traversal (`..`);
/// - `depends_on_indices` must be in-bounds, acyclic, and deduplicated.
pub fn parse_and_validate_plan(
    raw_text: &str,
    roster: &WorkRosterSnapshot,
) -> AppResult<ValidatedWorkPlan> {
    let payload = extract_json_object(raw_text).ok_or_else(|| {
        AppError::with_detail("work.plan_invalid_json", "Planner output is not valid JSON")
    })?;
    validate_and_normalize_plan_value(&Value::Object(payload), roster)
}

pub fn validate_and_normalize_plan_value(
    payload: &Value,
    roster: &WorkRosterSnapshot,
) -> AppResult<ValidatedWorkPlan> {
    let raw_draft: RawWorkPlanDraft = serde_json::from_value(payload.clone()).map_err(|e| {
        AppError::with_detail("work.plan_schema_mismatch", format!("Invalid plan schema: {e}"))
    })?;

    if raw_draft.units.is_empty() {
        return Err(AppError::invalid("work.plan_empty"));
    }

    let mut warnings = Vec::new();
    let by_id: HashMap<&str, &RosterMemberEntry> = roster
        .members
        .iter()
        .map(|m| (m.agent_id.as_str(), m))
        .collect();

    // Unique exact-name lookup for deterministic ID normalization when a model emits name instead of ID.
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    let mut by_unique_name: HashMap<&str, &RosterMemberEntry> = HashMap::new();
    for m in &roster.members {
        let count = name_counts.entry(m.name.trim()).or_insert(0);
        *count += 1;
    }
    for m in &roster.members {
        let key = m.name.trim();
        if !key.is_empty() && name_counts.get(key).copied() == Some(1) {
            by_unique_name.insert(key, m);
        }
    }

    let mut raw_units = raw_draft.units;
    if raw_units.len() > MAX_PLANNED_UNITS_PER_ORDER {
        warnings.push(format!(
            "Truncated planned units from {} to {}",
            raw_units.len(),
            MAX_PLANNED_UNITS_PER_ORDER
        ));
        raw_units.truncate(MAX_PLANNED_UNITS_PER_ORDER);
    }

    let unit_count = raw_units.len();
    let mut normalized_units = Vec::with_capacity(unit_count);
    let mut spawn_count = 0usize;

    for (idx, unit) in raw_units.into_iter().enumerate() {
        let title = unit.title.trim().to_string();
        if title.is_empty() {
            return Err(AppError::with_detail(
                "work.plan_unit_title_required",
                format!("Planned unit #{idx} has an empty title"),
            ));
        }

        let brief = if unit.brief.trim().is_empty() {
            title.clone()
        } else {
            unit.brief.trim().to_string()
        };

        let target_subdir = sanitize_relative_subdir(&unit.target_subdir);
        if !unit.target_subdir.trim().is_empty() && target_subdir.is_empty() {
            warnings.push(format!(
                "Dropped unsafe target_subdir '{}' on unit '{title}'",
                unit.target_subdir.trim()
            ));
        }

        let (final_assignee_id, final_spawn_spec, effective_role) = match unit.assignment {
            RawUnitAssignment::Existing { agent_id } => {
                let raw_assignee = agent_id.trim();
                let resolved_member = if raw_assignee.is_empty() {
                    None
                } else if let Some(member) = by_id.get(raw_assignee).copied() {
                    Some(member)
                } else if let Some(member) = by_unique_name.get(raw_assignee).copied() {
                    warnings.push(format!(
                        "Normalized assignee name '{}' to agent_id '{}' on unit '{title}'",
                        raw_assignee, member.agent_id
                    ));
                    Some(member)
                } else {
                    None
                };
                let Some(member) = resolved_member else {
                    return Err(AppError::with_detail(
                        "work.plan_invalid_assignee",
                        format!(
                            "Unit '{title}' references unknown agent_id '{raw_assignee}' not in candidate roster"
                        ),
                    ));
                };
                let role = sanitize_pipeline_role(&unit.role_key, &member.role_key);
                (member.agent_id.clone(), None, role)
            }
            RawUnitAssignment::Spawn {
                name,
                role_key,
                specialty,
                template_id,
                extra_prompt,
                skills,
            } => {
                let spawn_name = name.trim().to_string();
                let spawn_specialty = specialty.trim().to_string();
                if spawn_name.is_empty() || spawn_specialty.is_empty() {
                    return Err(AppError::with_detail(
                        "work.plan_invalid_spawn",
                        format!("Unit '{title}' spawn assignment requires non-empty name and specialty"),
                    ));
                }
                spawn_count += 1;
                if spawn_count > MAX_DYNAMIC_SPAWNS_PER_ORDER {
                    return Err(AppError::with_detail(
                        "work.plan_spawn_cap_exceeded",
                        format!(
                            "Plan requested more than {MAX_DYNAMIC_SPAWNS_PER_ORDER} dynamic specialist agents"
                        ),
                    ));
                }
                let role = sanitize_pipeline_role(&role_key, &unit.role_key);
                let raw_tid = template_id.trim();
                let clean_template_id = if raw_tid.is_empty() {
                    String::new()
                } else if let Some(tpl) = find_agent_template(raw_tid, PromptLocale::ZhCn) {
                    tpl.id.clone()
                } else {
                    warnings.push(format!(
                        "Cleared unknown template_id '{raw_tid}' on unit '{title}'; falling back to role template"
                    ));
                    String::new()
                };
                let clean_skills: Vec<String> = skills
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let clean_spawn = DynamicSpawnSpec {
                    name: spawn_name,
                    role_key: role.clone(),
                    specialty: spawn_specialty,
                    template_id: clean_template_id,
                    extra_prompt: extra_prompt.trim().to_string(),
                    skills: clean_skills,
                };
                (String::new(), Some(clean_spawn), role)
            }
        };

        let mut seen_deps = HashSet::new();
        let mut clean_deps = Vec::new();
        for dep in unit.depends_on_indices {
            if dep == idx || dep >= unit_count {
                warnings.push(format!(
                    "Dropped out-of-range or self dependency {dep} on unit '{title}'"
                ));
                continue;
            }
            if seen_deps.insert(dep) {
                clean_deps.push(dep);
            }
        }

        normalized_units.push(PlannedUnitSpec {
            title,
            brief,
            target_subdir,
            role_key: effective_role,
            match_reason: unit.match_reason.trim().to_string(),
            assignee_id: final_assignee_id,
            spawn_spec: final_spawn_spec,
            depends_on_indices: clean_deps,
        });
    }

    if has_dependency_cycle(&normalized_units) {
        return Err(AppError::invalid("work.plan_dependency_cycle"));
    }

    coalesce_same_scope_units(&mut normalized_units, &mut warnings);

    let complexity = if normalized_units.len() <= 1 {
        "single".to_string()
    } else {
        "multi".to_string()
    };

    let goal_summary = if raw_draft.goal_summary.trim().is_empty() {
        normalized_units[0].title.clone()
    } else {
        raw_draft.goal_summary.trim().to_string()
    };

    Ok(ValidatedWorkPlan {
        draft: WorkPlanDraft {
            goal_summary,
            complexity,
            units: normalized_units,
        },
        warnings,
    })
}

#[cfg(test)]
#[path = "planner_tests.rs"]
mod tests;
