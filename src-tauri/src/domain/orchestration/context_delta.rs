//! Deterministic static-context fingerprinting (`Delta Injection`) for resumed CLI sessions.
//!
//! Computes lightweight FNV-1a 64-bit hashes for static prompt sections (blackboard, Project Space
//! doc index, shared memories, shared skills) so resumed sessions skip unchanged blocks and only
//! re-inject sections that actually changed since the agent's last turn.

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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_skips_unchanged_sections_on_resume_and_reinjects_only_changes() {
        let v1 = ContextFingerprints {
            roster: fingerprint_text("群A|老大|开发|冷静|@方案、@开发"),
            blackboard: fingerprint_text("规则 A"),
            active_goal: fingerprint_text("书库同步脚本"),
            docs_toc: fingerprint_text("Doc #1 v1"),
            room_docs: fingerprint_text("RoomDoc #1 v1"),
            memories: fingerprint_text("经验 1"),
            skills: String::new(),
            milestones: String::new(),
            topics: fingerprint_text("#1|read|4|接口规范"),
        };

        // Fresh turn includes all non-empty sections without "updated" markers
        let fresh = compute_context_delta(&ContextFingerprints::default(), &v1, false);
        assert!(fresh.include_roster && !fresh.updated_roster);
        assert!(fresh.include_blackboard && !fresh.updated_blackboard);
        assert!(fresh.include_active_goal && !fresh.updated_active_goal);
        assert!(fresh.include_docs_toc && !fresh.updated_docs_toc);
        assert!(fresh.include_room_docs && !fresh.updated_room_docs);
        assert!(fresh.include_memories && !fresh.updated_memories);
        assert!(fresh.include_topics && !fresh.updated_topics);
        assert!(!fresh.include_skills);
        assert!(!fresh.include_milestones);

        // Resumed turn with identical content skips every static section including roster & topics
        let same = compute_context_delta(&v1, &v1, true);
        assert!(!same.include_roster);
        assert!(!same.include_blackboard);
        assert!(!same.include_active_goal);
        assert!(!same.include_docs_toc);
        assert!(!same.include_room_docs);
        assert!(!same.include_memories);
        assert!(!same.include_skills);
        assert!(!same.include_milestones);
        assert!(!same.include_topics);

        // Resumed turn where roster + docs_toc + milestones + topics changed includes ONLY those with updated=true
        let v2 = ContextFingerprints {
            roster: fingerprint_text("群A|老大|开发|冷静|@方案、@审核、@开发"),
            active_goal: fingerprint_text("登录页权限控制"),
            docs_toc: fingerprint_text("Doc #1 v2\nDoc #2 v1"),
            room_docs: fingerprint_text("RoomDoc #1 v2"),
            milestones: fingerprint_text("M1:鉴权交付:50"),
            topics: fingerprint_text("#1|read|4|接口规范\n#2|unread|3|缓存设计"),
            ..v1.clone()
        };
        let changed = compute_context_delta(&v1, &v2, true);
        assert!(changed.include_roster && changed.updated_roster);
        assert!(!changed.include_blackboard);
        assert!(changed.include_active_goal && changed.updated_active_goal);
        assert!(changed.include_docs_toc && changed.updated_docs_toc);
        assert!(changed.include_room_docs && changed.updated_room_docs);
        assert!(changed.include_milestones && changed.updated_milestones);
        assert!(changed.include_topics && changed.updated_topics);
        assert!(!changed.include_memories);
    }
}
