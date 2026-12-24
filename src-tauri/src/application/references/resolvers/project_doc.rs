use std::collections::{HashMap, HashSet};

use crate::application::references::resolver::{ReferenceResolver, ResolveContext};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::project_doc::{doc_category_label_en, doc_category_label_zh, ProjectDoc};
use crate::domain::reference::{MessageReference, ResolvedReferenceBlock};
use crate::infra::sqlite::project_doc_repo::ProjectDocRepo;
use crate::shared::error::AppResult;
use crate::shared::text::truncate_chars;

const MAX_SINGLE_DOC_CHARS: usize = 12_000;

fn build_doc_breadcrumb(all_docs: &[ProjectDoc], target_id: i64) -> String {
    let by_id: HashMap<i64, &ProjectDoc> = all_docs.iter().map(|d| (d.id, d)).collect();
    let mut parts: Vec<String> = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut cursor = Some(target_id);
    while let Some(id) = cursor {
        if !seen.insert(id) {
            break;
        }
        let Some(node) = by_id.get(&id) else {
            break;
        };
        parts.push(node.title.clone());
        cursor = node.parent_id;
    }
    parts.reverse();
    parts.join(" / ")
}

/// Resolves `@doc` references strictly within the current room's Root Project Space.
pub struct ProjectDocResolver;

impl ReferenceResolver for ProjectDocResolver {
    fn kind(&self) -> &'static str {
        "doc"
    }

    fn resolve(
        &self,
        ctx: &ResolveContext<'_>,
        reference: &MessageReference,
    ) -> AppResult<Option<ResolvedReferenceBlock>> {
        if ctx.root_workspace_id.trim().is_empty() {
            return Ok(None);
        }
        let Ok(doc_id) = reference.id.trim().parse::<i64>() else {
            return Ok(None);
        };
        let repo = ProjectDocRepo::new(ctx.db.clone());
        let Some(doc) = repo.get_published_in_root(ctx.root_workspace_id, doc_id)? else {
            return Ok(None);
        };
        if doc.is_folder() {
            return Ok(None);
        }

        let all_root_docs = repo
            .list_published_by_root(ctx.root_workspace_id, 200)
            .unwrap_or_default();
        let breadcrumb = build_doc_breadcrumb(&all_root_docs, doc.id);
        let cat_label = match ctx.locale {
            PromptLocale::ZhCn => doc_category_label_zh(&doc.category),
            PromptLocale::EnUs => doc_category_label_en(&doc.category),
        };
        let body_text = truncate_chars(doc.content.trim(), MAX_SINGLE_DOC_CHARS);
        let section_tag = match ctx.locale {
            PromptLocale::ZhCn => format!("项目文档 #{}｜{}｜v{}", doc.id, cat_label, doc.version),
            PromptLocale::EnUs => format!("Project Doc #{} | {} | v{}", doc.id, cat_label, doc.version),
        };

        let mut lines = Vec::new();
        if !breadcrumb.is_empty() && breadcrumb != doc.title {
            match ctx.locale {
                PromptLocale::ZhCn => lines.push(format!("路径：{breadcrumb}")),
                PromptLocale::EnUs => lines.push(format!("Path: {breadcrumb}")),
            }
        }
        if !doc.summary.trim().is_empty() {
            match ctx.locale {
                PromptLocale::ZhCn => lines.push(format!("摘要：{}", doc.summary.trim())),
                PromptLocale::EnUs => lines.push(format!("Summary: {}", doc.summary.trim())),
            }
        }
        lines.push(body_text);

        Ok(Some(ResolvedReferenceBlock {
            kind: self.kind().to_string(),
            id: doc.id.to_string(),
            label: doc.title,
            section_tag,
            body: lines.join("\n"),
        }))
    }
}
