use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::reference::{MessageReference, ResolvedReferenceBlock};
use crate::domain::room::Room;
use crate::infra::sqlite::Database;
use crate::shared::error::AppResult;

/// Shared read-only context supplied to every `ReferenceResolver`.
pub struct ResolveContext<'a> {
    pub db: &'a Database,
    pub room: &'a Room,
    pub root_workspace_id: &'a str,
    pub root_workspace_name: &'a str,
    pub locale: PromptLocale,
}

/// Strategy / Plugin trait for resolving an `@`-attached `MessageReference` into prompt context.
///
/// To add a new `@` reference type (e.g. MCP tool, local file, memory, external ticket):
/// 1. Implement `ReferenceResolver` in a new file under `application/references/resolvers/`.
/// 2. Register one entry in `application/references/registry.rs`.
/// Core orchestrator, message persistence, and prompt builder require zero edits.
pub trait ReferenceResolver: Send + Sync {
    /// Unique `MessageReference.kind` key owned by this resolver (e.g. `"doc"`, `"skill"`, `"mcp"`).
    fn kind(&self) -> &'static str;

    /// Resolve the reference into an authoritative prompt context block.
    /// Return `Ok(None)` when the item no longer exists or is outside the room's security boundary.
    fn resolve(
        &self,
        ctx: &ResolveContext<'_>,
        reference: &MessageReference,
    ) -> AppResult<Option<ResolvedReferenceBlock>>;
}
