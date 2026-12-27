//! Deterministic static-context fingerprinting (`Delta Injection`) for resumed CLI sessions.
//!
//! Computes lightweight FNV-1a 64-bit hashes for static prompt sections (blackboard, Project Space
//! doc index, shared memories, shared skills) so resumed sessions skip unchanged blocks and only
//! re-inject sections that actually changed since the agent's last turn.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextFingerprints {
    #[serde(default)]
    pub roster: String,
    #[serde(default)]
    pub blackboard: String,
    #[serde(default)]
    pub active_goal: String,
    #[serde(default)]
    pub docs_toc: String,
    #[serde(default)]
    pub room_docs: String,
    #[serde(default)]
    pub memories: String,
    #[serde(default)]
    pub skills: String,
    #[serde(default)]
    pub milestones: String,
    #[serde(default)]
    pub topics: String,
    #[serde(default)]
    pub mcp_tools: String,
    /// Room document versions already surfaced in this agent's current live session TOC
    /// (`doc_id -> version`), enabling true incremental TOC diffs on resumed turns.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub seen_room_doc_versions: HashMap<i64, i64>,
    /// Room document versions actually read or authored by this agent in its current live session
    /// (`doc_id -> version`), surfaced in `list_room_docs` and prompt pointers to prevent redundant reads.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub read_room_doc_versions: HashMap<i64, i64>,
    /// Project Space document versions actually read by this agent in its current live session
    /// (`doc_id -> version`), enabling `read_project_doc` version-based diffs.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub read_project_doc_versions: HashMap<i64, i64>,
}

impl ContextFingerprints {
    pub fn from_json_lossy(raw: &str) -> Self {
        if raw.trim().is_empty() {
            return Self::default();
        }
        serde_json::from_str(raw).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Monotonically record that this session has seen `doc_id` at `version` in its room-doc index.
    pub fn mark_room_doc_seen(&mut self, doc_id: i64, version: i64) {
        if doc_id <= 0 || version <= 0 {
            return;
        }
        self.seen_room_doc_versions
            .entry(doc_id)
            .and_modify(|prev| {
                if version > *prev {
                    *prev = version;
                }
            })
            .or_insert(version);
    }

    /// Monotonically record that this session read or authored `doc_id` at `version`.
    pub fn mark_room_doc_read(&mut self, doc_id: i64, version: i64) {
        if doc_id <= 0 || version <= 0 {
            return;
        }
        self.read_room_doc_versions
            .entry(doc_id)
            .and_modify(|prev| {
                if version > *prev {
                    *prev = version;
                }
            })
            .or_insert(version);
    }

    /// Monotonically record that this session read Project Space document `doc_id` at `version`.
    pub fn mark_project_doc_read(&mut self, doc_id: i64, version: i64) {
        if doc_id <= 0 || version <= 0 {
            return;
        }
        self.read_project_doc_versions
            .entry(doc_id)
            .and_modify(|prev| {
                if version > *prev {
                    *prev = version;
                }
            })
            .or_insert(version);
    }
}

/// Per-section inclusion and "updated" flags consumed by `build_turn_prompt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextDeltaFlags {
    pub include_roster: bool,
    pub updated_roster: bool,
    pub include_blackboard: bool,
    pub updated_blackboard: bool,
    pub include_active_goal: bool,
    pub updated_active_goal: bool,
    pub include_docs_toc: bool,
    pub updated_docs_toc: bool,
    pub include_room_docs: bool,
    pub updated_room_docs: bool,
    pub include_memories: bool,
    pub updated_memories: bool,
    pub include_skills: bool,
    pub updated_skills: bool,
    pub include_milestones: bool,
    pub updated_milestones: bool,
    pub include_topics: bool,
    pub updated_topics: bool,
    pub include_mcp_tools: bool,
}

impl Default for ContextDeltaFlags {
    fn default() -> Self {
        Self::include_all()
    }
}

impl ContextDeltaFlags {
    pub fn include_all() -> Self {
        Self {
            include_roster: true,
            updated_roster: false,
            include_blackboard: true,
            updated_blackboard: false,
            include_active_goal: true,
            updated_active_goal: false,
            include_docs_toc: true,
            updated_docs_toc: false,
            include_room_docs: true,
            updated_room_docs: false,
            include_memories: true,
            updated_memories: false,
            include_skills: true,
            updated_skills: false,
            include_milestones: true,
            updated_milestones: false,
            include_topics: true,
            updated_topics: false,
            include_mcp_tools: true,
        }
    }
}

/// Deterministic 64-bit FNV-1a hex digest for a text payload (empty string -> empty digest).
pub fn fingerprint_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in trimmed.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Compute which static sections should be included in the current turn prompt.
/// - On fresh sessions (`!is_resume`), all non-empty sections are included without `[Updated]` tags.
/// - On resumed sessions (`is_resume`), unchanged sections are skipped; changed non-empty sections
///   are included with `updated_* = true`.
pub fn compute_context_delta(
    prev: &ContextFingerprints,
    curr: &ContextFingerprints,
    is_resume: bool,
) -> ContextDeltaFlags {
    if !is_resume {
        return ContextDeltaFlags {
            include_roster: !curr.roster.is_empty(),
            updated_roster: false,
            include_blackboard: !curr.blackboard.is_empty(),
            updated_blackboard: false,
            include_active_goal: !curr.active_goal.is_empty(),
            updated_active_goal: false,
            include_docs_toc: !curr.docs_toc.is_empty(),
            updated_docs_toc: false,
            include_room_docs: !curr.room_docs.is_empty(),
            updated_room_docs: false,
            include_memories: !curr.memories.is_empty(),
            updated_memories: false,
            include_skills: !curr.skills.is_empty(),
            updated_skills: false,
            include_milestones: !curr.milestones.is_empty(),
            updated_milestones: false,
            include_topics: !curr.topics.is_empty(),
            updated_topics: false,
            include_mcp_tools: true,
        };
    }

    let check = |old: &str, new: &str| -> (bool, bool) {
        if new.is_empty() || old == new {
            (false, false)
        } else {
            (true, !old.is_empty())
        }
    };

    let (include_roster, updated_roster) = check(&prev.roster, &curr.roster);
    let (include_blackboard, updated_blackboard) = check(&prev.blackboard, &curr.blackboard);
    let (include_active_goal, updated_active_goal) = check(&prev.active_goal, &curr.active_goal);
    let (include_docs_toc, updated_docs_toc) = check(&prev.docs_toc, &curr.docs_toc);
    let (include_room_docs, updated_room_docs) = check(&prev.room_docs, &curr.room_docs);
    let (include_memories, updated_memories) = check(&prev.memories, &curr.memories);
    let (include_skills, updated_skills) = check(&prev.skills, &curr.skills);
    // Any brand-new milestone (even transitioning from "" -> M1) counts as a phase switch update.
    let (include_milestones, updated_milestones) = if curr.milestones.is_empty() || prev.milestones == curr.milestones {
        (false, false)
    } else {
        (true, true)
    };
    let (include_topics, updated_topics) = check(&prev.topics, &curr.topics);
    let (include_mcp_tools, _) = check(&prev.mcp_tools, &curr.mcp_tools);

    ContextDeltaFlags {
        include_roster,
        updated_roster,
        include_blackboard,
        updated_blackboard,
        include_active_goal,
        updated_active_goal,
        include_docs_toc,
        updated_docs_toc,
        include_room_docs,
        updated_room_docs,
        include_memories,
        updated_memories,
        include_skills,
        updated_skills,
        include_milestones,
        updated_milestones,
        include_topics,
        updated_topics,
        include_mcp_tools,
    }
}

#[cfg(test)]
#[path = "context_delta_tests.rs"]
mod tests;
