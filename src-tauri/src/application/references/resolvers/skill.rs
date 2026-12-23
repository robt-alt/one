use crate::application::references::resolver::{ReferenceResolver, ResolveContext};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::reference::{MessageReference, ResolvedReferenceBlock};
use crate::infra::sqlite::vault_repo::VaultRepo;
use crate::shared::error::AppResult;
use crate::shared::text::truncate_chars;

const MAX_SKILL_CHARS: usize = 8_000;

/// Resolves `@skill` references into explicit high-priority skill instructions for this turn.
pub struct SkillResolver;

impl ReferenceResolver for SkillResolver {
    fn kind(&self) -> &'static str {
        "skill"
    }

    fn resolve(
        &self,
        ctx: &ResolveContext<'_>,
        reference: &MessageReference,
    ) -> AppResult<Option<ResolvedReferenceBlock>> {
        let repo = VaultRepo::new(ctx.db.clone());
        let Some(skill) = repo.get_skill(reference.id.trim())? else {
            return Ok(None);
        };

        let mut lines = Vec::new();
        if !skill.description.trim().is_empty() {
            match ctx.locale {
                PromptLocale::ZhCn => lines.push(format!("用途：{}", skill.description.trim())),
                PromptLocale::EnUs => lines.push(format!("Purpose: {}", skill.description.trim())),
            }
        }
        lines.push(truncate_chars(skill.instructions.trim(), MAX_SKILL_CHARS));

        let section_tag = match ctx.locale {
            PromptLocale::ZhCn => "本轮显式启用技能".to_string(),
            PromptLocale::EnUs => "Explicitly Activated Skill".to_string(),
        };

        Ok(Some(ResolvedReferenceBlock {
            kind: self.kind().to_string(),
            id: skill.id,
            label: skill.name,
            section_tag,
            body: lines.join("\n"),
        }))
    }
}
