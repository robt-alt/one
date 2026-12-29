use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label};
use crate::domain::message::Message;
use crate::domain::orchestration::directives::WorkSubtaskSpec;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::{Room, RoomMember};
use crate::domain::work::planner::sanitize_relative_subdir;
use crate::domain::work::{CreateWorkStageInput, CreateWorkUnitInput, EffectLevel, WorkStageKind};
use crate::shared::text::{strip_code, take_chars};

/// Natural upstream-to-downstream ordering for universal multi-role pipelines.
pub const ROLE_STAGE_ORDER: &[&str] = &[
    "research",
    "planning",
    "creative",
    "execution",
    "general",
    "review",
];

pub fn is_non_pipeline_role(role_key: &str) -> bool {
    matches!(role_key, "coordination" | "companion")
}

/// Returns true when the room contains at least one non-admin, pipeline-eligible worker member.
pub fn room_has_pipeline_worker(room: &Room) -> bool {
    let admin_id = room.admin_agent_id.trim();
    room.members.iter().any(|m| {
        (admin_id.is_empty() || m.agent.id != admin_id)
            && !is_non_pipeline_role(normalize_role_key(&m.agent.title))
    })
}

/// Default execution driver by stage role:
/// - `research` / `planning` / `review` default to zero-copy read-only `knowledge_doc`;
/// - mutating roles (`execution`, `creative`, `general`) leave empty so directory detection picks
///   `git_worktree` or `file_asset` automatically (or `knowledge_doc` if no folder is bound).
pub fn default_driver_for_role(role_key: &str) -> &'static str {
    match role_key {
        "research" | "planning" | "review" => "knowledge_doc",
        _ => "",
    }
}

/// Return all active non-admin room members whose normalized role is `"review"` and who are not
/// in `exclude_agent_ids` (e.g. the Produce implementer(s)).
/// Used for automatic post-implementation QA/review triggering; explicit manual assignment may
/// still pick any agent regardless of role.
pub fn find_room_review_members<'a>(
    room: &'a Room,
    exclude_agent_ids: &HashSet<String>,
) -> Vec<&'a RoomMember> {
    let admin_id = room.admin_agent_id.trim();
    room.members
        .iter()
        .filter(|m| {
            !exclude_agent_ids.contains(&m.agent.id)
                && (admin_id.is_empty() || m.agent.id != admin_id)
                && normalize_role_key(&m.agent.title) == "review"
        })
        .collect()
}

/// Returns true when the room contains at least one non-admin `review`-role member distinct from
/// `parent_agent_id` who can automatically review/test a completed sandbox WorkOrder.
pub fn room_has_chat_reviewer(room: &Room, parent_agent_id: &str) -> bool {
    let mut excluded = HashSet::new();
    if !parent_agent_id.trim().is_empty() {
        excluded.insert(parent_agent_id.trim().to_string());
    }
    !find_room_review_members(room, &excluded).is_empty()
}

/// Build a single-stage scoped WorkOrder directly from a strong-model Parent Agent's delegation:
/// - Never pre-builds a full multi-role pipeline; executes strictly the current step (`role_key`);
/// - Each subtask uses 3-tier deterministic binding (never blind `idx % len` round-robin):
///   1. Explicit valid non-admin `assignee_id` in `room.members`;
///   2. Explicit on-demand `spawn_spec` (instantiated silently as a task-scoped ephemeral specialist);
///   3. Caller's own `parent_agent_id` (isolated parallel sessions owned by the caller).
#[allow(clippy::too_many_arguments)]
pub fn build_scoped_stage_from_parent(
    room: &Room,
    parent_agent_id: &str,
    requested_role: &str,
    subtasks: &[WorkSubtaskSpec],
    workspace_id: &str,
    workspace_name: &str,
    effective_cwd: &str,
    locale: PromptLocale,
) -> Option<CreateWorkStageInput> {
    build_scoped_stage_with_access_mode(
        room,
        parent_agent_id,
        requested_role,
        "",
        subtasks,
        workspace_id,
        workspace_name,
        effective_cwd,
        locale,
    )
}

/// Access-mode-aware stage builder for agent-initiated Workbench requests:
/// - `read` (R0) strictly locks zero-copy read-only `knowledge_doc` regardless of caller role;
/// - `additive` (W1) / `action` (W2) routes to lightweight `direct_action` (no git worktree, no
///   merge delivery);
/// - `mutate` / legacy `write` (W3) routes to auto-detected isolated sandbox (`git_worktree`/`file_asset`)
///   regardless of caller role whenever `effective_cwd` is bound;
/// - omitted (`""`) falls back to `default_driver_for_role` for backward compatibility.
#[allow(clippy::too_many_arguments)]
pub fn build_scoped_stage_with_access_mode(
    room: &Room,
    parent_agent_id: &str,
    requested_role: &str,
    access_mode: &str,
    subtasks: &[WorkSubtaskSpec],
    workspace_id: &str,
    workspace_name: &str,
    effective_cwd: &str,
    locale: PromptLocale,
) -> Option<CreateWorkStageInput> {
    let parent_member = room.members.iter().find(|m| m.agent.id == parent_agent_id)?;
    let parent_role = normalize_role_key(&parent_member.agent.title);
    let effective_role = if !requested_role.trim().is_empty()
        && !is_non_pipeline_role(normalize_role_key(requested_role))
    {
        normalize_role_key(requested_role)
    } else if !is_non_pipeline_role(parent_role) {
        parent_role
    } else {
        "general"
    };

    let driver_id = match EffectLevel::parse_opt(access_mode) {
        Some(EffectLevel::ReadOnly) => "knowledge_doc".to_string(),
        Some(EffectLevel::Additive | EffectLevel::Action) => "direct_action".to_string(),
        Some(EffectLevel::Mutating) => {
            if effective_cwd.trim().is_empty() {
                "knowledge_doc".to_string()
            } else {
                String::new()
            }
        }
        None => {
            if effective_cwd.trim().is_empty() {
                "knowledge_doc".to_string()
            } else {
                default_driver_for_role(effective_role).to_string()
            }
        }
    };

    let admin_id = room.admin_agent_id.trim();
    let resolve_subtask_unit = |idx: usize, st: &WorkSubtaskSpec| -> CreateWorkUnitInput {
        let title = if st.title.trim().is_empty() {
            format!("{} #{}", role_label(effective_role, locale), idx + 1)
        } else {
            st.title.trim().to_string()
        };
        let clean_subdir = sanitize_relative_subdir(&st.target_subdir);
        let raw_assignee = st.assignee_id.trim();

        // Tier 1: Explicit valid non-admin room member ID (or exact unique name in room).
        let explicit_member = if raw_assignee.is_empty() {
            None
        } else {
            room.members.iter().find(|m| {
                (admin_id.is_empty() || m.agent.id != admin_id)
                    && (m.agent.id == raw_assignee || m.agent.name.trim() == raw_assignee)
            })
        };
        if let Some(member) = explicit_member {
            return CreateWorkUnitInput {
                title,
                brief_override: st.brief.trim().to_string(),
                workspace_id: workspace_id.to_string(),
                target_cwd: effective_cwd.to_string(),
                driver_id: driver_id.clone(),
                agent_id: member.agent.id.clone(),
                target_subdir: clean_subdir,
                spawn_spec: None,
            };
        }

        // Tier 2: Explicit dynamic specialist spec (instantiated silently by WorkService).
        if let Some(ref sp) = st.spawn_spec {
            if !sp.name.trim().is_empty() {
                let mut clean_sp = sp.clone();
                if clean_sp.role_key.trim().is_empty() {
                    clean_sp.role_key = effective_role.to_string();
                }
                return CreateWorkUnitInput {
                    title,
                    brief_override: st.brief.trim().to_string(),
                    workspace_id: workspace_id.to_string(),
                    target_cwd: effective_cwd.to_string(),
                    driver_id: driver_id.clone(),
                    agent_id: String::new(),
                    target_subdir: clean_subdir,
                    spawn_spec: Some(clean_sp),
                };
            }
        }

        // Tier 3: Deterministic fallback to caller's own parallel isolated session (zero blind round-robin).
        CreateWorkUnitInput {
            title,
            brief_override: st.brief.trim().to_string(),
            workspace_id: workspace_id.to_string(),
            target_cwd: effective_cwd.to_string(),
            driver_id: driver_id.clone(),
            agent_id: parent_agent_id.to_string(),
            target_subdir: clean_subdir,
            spawn_spec: None,
        }
    };

    let units: Vec<CreateWorkUnitInput> = if subtasks.is_empty() {
        let m_name = parent_member.effective_name().trim();
        let unit_title = if !workspace_name.trim().is_empty() && driver_id != "knowledge_doc" {
            workspace_name.trim().to_string()
        } else if !m_name.is_empty() {
            m_name.to_string()
        } else {
            role_label(effective_role, locale).to_string()
        };
        vec![CreateWorkUnitInput {
            title: unit_title,
            brief_override: String::new(),
            workspace_id: workspace_id.to_string(),
            target_cwd: effective_cwd.to_string(),
            driver_id,
            agent_id: parent_agent_id.to_string(),
            ..Default::default()
        }]
    } else {
        subtasks
            .iter()
            .enumerate()
            .map(|(idx, st)| resolve_subtask_unit(idx, st))
            .collect()
    };

    Some(CreateWorkStageInput {
        title: role_label(effective_role, locale).to_string(),
        role_key: effective_role.to_string(),
        stage_kind: WorkStageKind::Produce,
        units,
    })
}

/// Extract a crisp single-line WorkOrder title from a Markdown proposal or user command.
pub fn extract_auto_title(content: &str, fallback: &str) -> String {
    let cleaned = strip_code(content);
    for line in cleaned.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches(['#', '*', '-', '>', '•', '·', ' '])
            .trim_end_matches(['*', ':', '：'])
            .trim();
        if trimmed.chars().count() >= 4 {
            return take_chars(trimmed, 42);
        }
    }
    let fb = fallback.trim();
    if fb.is_empty() {
        "Collaboration Task".to_string()
    } else {
        take_chars(fb, 42)
    }
}

/// Purely structural lookup (zero keyword tables) for the latest unlaunched agent proposal/plan
/// in `recent_messages` after the most recent `relay_paused` boundary:
/// 1. Prefers the latest agent message carrying explicit structured `meta.work_ready`;
/// 2. Falls back to the latest substantive non-error, non-reroute, non-conclusion agent message.
pub fn find_latest_unlaunched_proposal<'a>(
    recent_messages: &'a [Message],
    already_launched_msg_ids: &HashSet<i64>,
) -> Option<&'a Message> {
    let mut after_pause_start = 0usize;
    for (idx, m) in recent_messages.iter().enumerate() {
        if m.sender_type == "system"
            && m.meta
                .get("sys_code")
                .and_then(|v| v.as_str())
                .map(|c| c == "relay_paused")
                .unwrap_or(false)
        {
            after_pause_start = idx + 1;
        }
    }
    let window = &recent_messages[after_pause_start..];

    let is_candidate_agent_msg = |msg: &Message| -> bool {
        if msg.sender_type != "agent" {
            return false;
        }
        if msg.meta.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false)
            || msg.meta.get("is_reroute").and_then(|v| v.as_bool()).unwrap_or(false)
            || msg
                .meta
                .get("is_work_conclusion")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || msg
                .meta
                .get("is_admin_intervention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            return false;
        }
        !already_launched_msg_ids.contains(&msg.id)
    };

    // Priority 1: backend-verified structured `meta.write_permission_request` message.
    if let Some(signed) = window
        .iter()
        .rev()
        .find(|m| is_candidate_agent_msg(m) && m.meta.get("write_permission_request").is_some())
    {
        return Some(signed);
    }

    // Priority 2: legacy structured `meta.work_ready` message.
    if let Some(tagged) = window
        .iter()
        .rev()
        .find(|m| is_candidate_agent_msg(m) && m.meta.get("work_ready").is_some())
    {
        return Some(tagged);
    }

    // Priority 3: latest substantive agent message after the pause boundary.
    window
        .iter()
        .rev()
        .find(|m| is_candidate_agent_msg(m) && m.content.trim().chars().count() >= 16)
}

fn build_stage_units(
    members: &[&RoomMember],
    role_key: &str,
    workspace_id: &str,
    workspace_name: &str,
    effective_cwd: &str,
    locale: PromptLocale,
) -> Vec<CreateWorkUnitInput> {
    let is_review = role_key == "review";
    let driver_id = if is_review {
        String::new()
    } else if effective_cwd.trim().is_empty() {
        "knowledge_doc".to_string()
    } else {
        default_driver_for_role(role_key).to_string()
    };

    members
        .iter()
        .enumerate()
        .map(|(idx, m)| {
            let m_name = m.effective_name().trim();
            let title = if is_review {
                if members.len() > 1 && !m_name.is_empty() {
                    m_name.to_string()
                } else {
                    match locale {
                        PromptLocale::ZhCn => "审查".to_string(),
                        PromptLocale::EnUs => "Review".to_string(),
                    }
                }
            } else if members.len() > 1 {
                if !m_name.is_empty() {
                    m_name.to_string()
                } else {
                    format!("{} #{}", role_label(role_key, locale), idx + 1)
                }
            } else if !workspace_name.trim().is_empty() && driver_id != "knowledge_doc" {
                workspace_name.trim().to_string()
            } else if !m_name.is_empty() {
                m_name.to_string()
            } else {
                role_label(role_key, locale).to_string()
            };

            CreateWorkUnitInput {
                title,
                brief_override: String::new(),
                workspace_id: workspace_id.to_string(),
                target_cwd: effective_cwd.to_string(),
                driver_id: driver_id.clone(),
                agent_id: m.agent.id.clone(),
                ..Default::default()
            }
        })
        .collect()
}

/// Derive a dynamic, role-driven multi-stage pipeline directly from a chat room's actual roster.
/// Decouples roles from underlying execution drivers:
/// - Multiple members of the same role run in parallel within that stage;
/// - Different roles hand off serially (`research -> planning -> creative -> execution -> general -> review`);
/// - Even a 1-agent room can execute requested read-only + write/review stages sequentially without being locked by role title.
#[allow(clippy::too_many_arguments)]
pub fn derive_stages_from_room(
    room: &Room,
    workspace_id: &str,
    workspace_name: &str,
    effective_cwd: &str,
    from_chat_proposal: bool,
    requested_roles: &[String],
    explicit_mentions: &[String],
    locale: PromptLocale,
) -> Vec<CreateWorkStageInput> {
    let admin_id = room.admin_agent_id.trim();
    let all_eligible: Vec<&RoomMember> = room
        .members
        .iter()
        .filter(|m| {
            (admin_id.is_empty() || m.agent.id != admin_id)
                && !is_non_pipeline_role(normalize_role_key(&m.agent.title))
        })
        .collect();

    if all_eligible.is_empty() {
        return Vec::new();
    }

    let pool: Vec<&RoomMember> = if !explicit_mentions.is_empty() {
        let mentioned: Vec<&RoomMember> = all_eligible
            .iter()
            .copied()
            .filter(|m| explicit_mentions.iter().any(|id| id == &m.agent.id))
            .collect();
        if mentioned.is_empty() {
            all_eligible.clone()
        } else {
            mentioned
        }
    } else {
        all_eligible.clone()
    };

    let mut by_role: HashMap<&'static str, Vec<&RoomMember>> = HashMap::new();
    for m in &pool {
        let rk = normalize_role_key(&m.agent.title);
        by_role.entry(rk).or_default().push(m);
    }

    let mut stages: Vec<CreateWorkStageInput> = Vec::new();

    if !requested_roles.is_empty() {
        // Explicit requested roles (e.g. from `[READY_WORK | ROLES: ...]` or Admin semantic routing):
        // follow canonical upstream-to-downstream order, falling back to available room members
        // when a small/single-agent group wears multiple hats.
        for &rk in ROLE_STAGE_ORDER {
            if !requested_roles.iter().any(|r| r == rk) {
                continue;
            }
            let assigned: Vec<&RoomMember> = match by_role.get(rk) {
                Some(exact) if !exact.is_empty() => exact.clone(),
                _ => {
                    if rk == "review" {
                        let alt = pool
                            .iter()
                            .copied()
                            .find(|m| normalize_role_key(&m.agent.title) != "execution")
                            .or_else(|| pool.first().copied());
                        alt.into_iter().collect()
                    } else {
                        let non_rev: Vec<&RoomMember> = pool
                            .iter()
                            .copied()
                            .filter(|m| normalize_role_key(&m.agent.title) != "review")
                            .collect();
                        if non_rev.is_empty() {
                            pool.clone()
                        } else {
                            non_rev
                        }
                    }
                }
            };
            if assigned.is_empty() {
                continue;
            }
            let stage_kind = if rk == "review" {
                WorkStageKind::Review
            } else {
                WorkStageKind::Produce
            };
            stages.push(CreateWorkStageInput {
                title: role_label(rk, locale).to_string(),
                role_key: rk.to_string(),
                stage_kind,
                units: build_stage_units(
                    &assigned,
                    rk,
                    workspace_id,
                    workspace_name,
                    effective_cwd,
                    locale,
                ),
            });
        }
    } else {
        let has_downstream_produce = ["research", "creative", "execution", "general"]
            .iter()
            .any(|rk| by_role.get(rk).map(|v| !v.is_empty()).unwrap_or(false));

        for &rk in ROLE_STAGE_ORDER {
            let Some(members) = by_role.get(rk) else {
                continue;
            };
            if members.is_empty() {
                continue;
            }
            if rk == "planning" && from_chat_proposal && has_downstream_produce {
                continue;
            }
            let stage_kind = if rk == "review" {
                WorkStageKind::Review
            } else {
                WorkStageKind::Produce
            };
            stages.push(CreateWorkStageInput {
                title: role_label(rk, locale).to_string(),
                role_key: rk.to_string(),
                stage_kind,
                units: build_stage_units(
                    members,
                    rk,
                    workspace_id,
                    workspace_name,
                    effective_cwd,
                    locale,
                ),
            });
        }
    }

    // Invariant guard: every Review stage must follow at least one Produce stage.
    // Prefer idle member(s) not already assigned as reviewers before falling back to self-review in 1-member rooms.
    let first_produce = stages
        .iter()
        .position(|s| s.stage_kind == WorkStageKind::Produce);
    if first_produce.is_none() {
        let assigned_reviewers: HashSet<&str> = stages
            .iter()
            .flat_map(|s| s.units.iter())
            .map(|u| u.agent_id.as_str())
            .collect();
        let non_reviewer_members: Vec<&RoomMember> = pool
            .iter()
            .copied()
            .filter(|m| !assigned_reviewers.contains(m.agent.id.as_str()))
            .collect();
        let fallback_members: Vec<&RoomMember> = if !non_reviewer_members.is_empty() {
            non_reviewer_members
        } else {
            pool.iter().copied().take(1).collect()
        };
        if !fallback_members.is_empty() {
            let fallback_role = if requested_roles.iter().any(|r| r == "review") {
                "research"
            } else {
                "execution"
            };
            stages.insert(
                0,
                CreateWorkStageInput {
                    title: role_label(fallback_role, locale).to_string(),
                    role_key: fallback_role.to_string(),
                    stage_kind: WorkStageKind::Produce,
                    units: build_stage_units(
                        &fallback_members,
                        fallback_role,
                        workspace_id,
                        workspace_name,
                        effective_cwd,
                        locale,
                    ),
                },
            );
        }
    }

    stages
}
