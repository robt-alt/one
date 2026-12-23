use std::collections::HashSet;

use crate::application::references::resolver::{ReferenceResolver, ResolveContext};
use crate::application::references::resolvers::{
    project_doc::ProjectDocResolver,
    project_folder::ProjectFolderResolver,
    skill::SkillResolver,
};
use crate::domain::reference::{MessageReference, ResolvedReferenceBlock};
use crate::shared::text::truncate_chars;

/// Total character budget across all explicitly `@`-referenced blocks in one turn.
const TOTAL_REFS_CHAR_BUDGET: usize = 28_000;

/// Single registration point for all `@` reference resolvers.
///
/// Adding a new `@` capability (e.g., MCP server/tool, local file, memory, external ticket)
/// only requires implementing `ReferenceResolver` and adding one entry here.
static RESOLVERS: &[&'static dyn ReferenceResolver] = &[
    &ProjectDocResolver,
    &ProjectFolderResolver,
    &SkillResolver,
];

pub fn find_resolver(kind: &str) -> Option<&'static dyn ReferenceResolver> {
    let needle = kind.trim().to_ascii_lowercase();
    RESOLVERS
        .iter()
        .copied()
        .find(|resolver| resolver.kind() == needle)
}

pub fn registered_reference_kinds() -> Vec<&'static str> {
    RESOLVERS.iter().map(|r| r.kind()).collect()
}

/// Resolve all user-attached `@` references in order, deduplicating `(kind, id)` pairs
/// and enforcing a safe total prompt budget. Unknown or out-of-scope references are safely skipped.
pub fn resolve_references(
    ctx: &ResolveContext<'_>,
    refs: &[MessageReference],
) -> Vec<ResolvedReferenceBlock> {
    if refs.is_empty() {
        return Vec::new();
    }

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut resolved: Vec<ResolvedReferenceBlock> = Vec::new();
    let mut used_chars = 0usize;

    for raw in refs {
        let Some(reference) = raw.clone().normalized() else {
            continue;
        };
        if !seen.insert((reference.kind.clone(), reference.id.clone())) {
            continue;
        }
        let Some(resolver) = find_resolver(&reference.kind) else {
            continue;
        };
        let Ok(Some(mut block)) = resolver.resolve(ctx, &reference) else {
            continue;
        };
        let remaining = TOTAL_REFS_CHAR_BUDGET.saturating_sub(used_chars);
        if remaining < 120 {
            break;
        }
        let body_len = block.body.chars().count();
        if body_len > remaining {
            block.body = truncate_chars(&block.body, remaining);
        }
        used_chars += block.body.chars().count();
        resolved.push(block);
    }

    resolved
}
