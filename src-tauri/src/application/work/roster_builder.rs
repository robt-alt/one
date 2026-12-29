use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::work::launch_planner::is_non_pipeline_role;
use crate::domain::work::{RosterMemberEntry, WorkRosterSnapshot};
use crate::infra::sqlite::{
    agent_repo::AgentRepo, work_repo::WorkRepo, workspace_repo::WorkspaceRepo,
};
use crate::shared::error::AppResult;

const MAX_SUBDIRS_PER_AGENT: usize = 6;
const MAX_WORKSPACE_TOP_DIRS: usize = 32;
const RECENT_ARTIFACT_SCAN_LIMIT: usize = 800;

const IGNORED_TOP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "vendor",
    "__pycache__",
    "coverage",
    "tmp",
];

/// Extract concise 1-to-2-segment directory footprints from an agent's delivered artifact paths,
/// ordered by frequency (ties broken by recency in `paths`).
pub fn extract_top_subdirs(paths: &[String], max_subdirs: usize) -> Vec<String> {
    if paths.is_empty() || max_subdirs == 0 {
        return Vec::new();
    }
    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    for (recency_idx, raw) in paths.iter().enumerate() {
        let norm = raw.trim().replace('\\', "/");
        let trimmed = norm.trim_matches('/');
        let parts: Vec<&str> = trimmed
            .split('/')
            .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
            .collect();
        // Need at least one parent directory before the filename.
        if parts.len() < 2 {
            continue;
        }
        let dir_parts = &parts[..parts.len() - 1];
        let depth = dir_parts.len().min(2);
        let key = dir_parts[..depth].join("/");
        counts
            .entry(key)
            .and_modify(|entry| entry.0 += 1)
            .or_insert((1, recency_idx));
    }

    let mut ranked: Vec<(String, usize, usize)> = counts
        .into_iter()
        .map(|(dir, (freq, first_seen))| (dir, freq, first_seen))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    ranked
        .into_iter()
        .take(max_subdirs)
        .map(|(dir, _, _)| dir)
        .collect()
}

/// Scan real first-level subdirectories under `workspace_path` so the Chief planner has concrete
/// directory anchors when proposing `target_subdir`.
pub fn scan_workspace_top_dirs(workspace_path: &str, max_dirs: usize) -> Vec<String> {
    let trimmed = workspace_path.trim();
    if trimmed.is_empty() || max_dirs == 0 {
        return Vec::new();
    }
    let root = Path::new(trimmed);
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().trim().to_string();
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        if IGNORED_TOP_DIRS
            .iter()
            .any(|ignored| name.eq_ignore_ascii_case(ignored))
        {
            continue;
        }
        dirs.push(name);
    }
    dirs.sort();
    dirs.truncate(max_dirs);
    dirs
}

fn format_full_specialty(agent: &Agent) -> String {
    let rp = agent.role_prompt.trim();
    let pers = agent.personality.trim();
    match (rp.is_empty(), pers.is_empty()) {
        (false, false) => format!("{rp}\n{pers}"),
        (false, true) => rp.to_string(),
        (true, false) => pers.to_string(),
        (true, true) => String::new(),
    }
}

/// Build a real, untruncated candidate roster snapshot from SQLite (`agents` + historical
/// `work_artifacts` + `workspaces`) for Roster-Aware Chief planning.
pub fn build_work_roster(
    agent_repo: &AgentRepo,
    work_repo: &WorkRepo,
    ws_repo: &WorkspaceRepo,
    workspace_id: &str,
    squad_agent_ids: Option<&[String]>,
) -> AppResult<WorkRosterSnapshot> {
    let ws_id = workspace_id.trim();
    let workspace_path = if !ws_id.is_empty() {
        ws_repo
            .get(ws_id)?
            .map(|w| w.cwd)
            .unwrap_or_default()
    } else {
        String::new()
    };

    let clean_squad_ids: Vec<String> = squad_agent_ids
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let (scope, candidates): (&str, Vec<Agent>) = if !clean_squad_ids.is_empty() {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in &clean_squad_ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(agent) = agent_repo.get(id)? {
                if !is_non_pipeline_role(normalize_role_key(&agent.title)) {
                    out.push(agent);
                }
            }
        }
        ("squad", out)
    } else {
        let all = agent_repo
            .list()?
            .into_iter()
            .filter(|a| !is_non_pipeline_role(normalize_role_key(&a.title)))
            .collect();
        ("global", all)
    };

    let delivered_paths =
        work_repo.list_agent_recent_delivered_paths(ws_id, RECENT_ARTIFACT_SCAN_LIMIT)?;

    let members: Vec<RosterMemberEntry> = candidates
        .into_iter()
        .map(|ag| {
            let recent_subdirs = delivered_paths
                .get(&ag.id)
                .map(|paths| extract_top_subdirs(paths, MAX_SUBDIRS_PER_AGENT))
                .unwrap_or_default();
            RosterMemberEntry {
                agent_id: ag.id.clone(),
                name: ag.name.clone(),
                role_key: normalize_role_key(&ag.title).to_string(),
                specialty: format_full_specialty(&ag),
                skills: ag.enabled_skills.clone(),
                node_id: ag.node_id.clone(),
                recent_subdirs,
            }
        })
        .collect();

    let workspace_top_dirs = scan_workspace_top_dirs(&workspace_path, MAX_WORKSPACE_TOP_DIRS);

    Ok(WorkRosterSnapshot {
        workspace_id: ws_id.to_string(),
        workspace_path,
        scope: scope.to_string(),
        workspace_top_dirs,
        members,
    })
}
