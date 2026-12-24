use std::collections::{HashMap, HashSet};

use crate::application::references::resolver::{ReferenceResolver, ResolveContext};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::project_doc::{doc_category_label_en, doc_category_label_zh, ProjectDoc};
use crate::domain::reference::{MessageReference, ResolvedReferenceBlock};
use crate::infra::sqlite::project_doc_repo::ProjectDocRepo;
use crate::shared::error::AppResult;

/// Resolves `@doc_folder` references strictly within the current room's Root Project Space,
/// producing a scoped directory index so the agent knows which `[READ_DOC: #id]` docs live inside.
pub struct ProjectFolderResolver;

impl ReferenceResolver for ProjectFolderResolver {
    fn kind(&self) -> &'static str {
        "doc_folder"
    }

    fn resolve(
        &self,
        ctx: &ResolveContext<'_>,
        reference: &MessageReference,
    ) -> AppResult<Option<ResolvedReferenceBlock>> {
        if ctx.root_workspace_id.trim().is_empty() {
            return Ok(None);
        }
        let Ok(folder_id) = reference.id.trim().parse::<i64>() else {
            return Ok(None);
        };
        let repo = ProjectDocRepo::new(ctx.db.clone());
        let Some(folder) = repo.get_published_in_root(ctx.root_workspace_id, folder_id)? else {
            return Ok(None);
        };
        if !folder.is_folder() {
            return Ok(None);
        }

        let all_docs = repo
            .list_published_by_root(ctx.root_workspace_id, 200)
            .unwrap_or_default();
        let mut children_map: HashMap<Option<i64>, Vec<&ProjectDoc>> = HashMap::new();
        for d in &all_docs {
            children_map.entry(d.parent_id).or_default().push(d);
        }
        for kids in children_map.values_mut() {
            kids.sort_by_key(|d| (d.sort_order, d.id));
        }

        fn collect_lines(
            parent_id: i64,
            depth: usize,
            children_map: &HashMap<Option<i64>, Vec<&ProjectDoc>>,
            locale: PromptLocale,
            visited: &mut HashSet<i64>,
            out: &mut Vec<String>,
        ) {
            let Some(kids) = children_map.get(&Some(parent_id)) else {
                return;
            };
            let indent = "  ".repeat(depth.min(5));
            for item in kids {
                if !visited.insert(item.id) {
                    continue;
                }
                if item.is_folder() {
                    out.push(format!("{indent}- 📁 {}", item.title));
                } else {
                    let cat = match locale {
                        PromptLocale::ZhCn => doc_category_label_zh(&item.category),
                        PromptLocale::EnUs => doc_category_label_en(&item.category),
                    };
                    let sum = if item.summary.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", item.summary.trim())
                    };
                    let line = match locale {
                        PromptLocale::ZhCn => format!(
                            "{indent}- [文档 #{}｜{}｜v{}] {}{}",
                            item.id, cat, item.version, item.title, sum
                        ),
                        PromptLocale::EnUs => format!(
                            "{indent}- [Doc #{} | {} | v{}] {}{}",
                            item.id, cat, item.version, item.title, sum
                        ),
                    };
                    out.push(line);
                }
                collect_lines(item.id, depth + 1, children_map, locale, visited, out);
            }
        }

        let mut lines = Vec::new();
        if !folder.summary.trim().is_empty() {
            match ctx.locale {
                PromptLocale::ZhCn => lines.push(format!("分组说明：{}", folder.summary.trim())),
                PromptLocale::EnUs => lines.push(format!("Group Description: {}", folder.summary.trim())),
            }
        }
        let mut visited = HashSet::from([folder.id]);
        let mut tree_lines = Vec::new();
        collect_lines(folder.id, 0, &children_map, ctx.locale, &mut visited, &mut tree_lines);

        if tree_lines.is_empty() {
            lines.push(match ctx.locale {
                PromptLocale::ZhCn => "（该目录下暂无文档）".to_string(),
                PromptLocale::EnUs => "(No documents in this group yet)".to_string(),
            });
        } else {
            lines.extend(tree_lines);
            lines.push(match ctx.locale {
                PromptLocale::ZhCn => "如需查看上述任一文档正文，请输出 `[READ_DOC: #编号]`。".to_string(),
                PromptLocale::EnUs => "Output `[READ_DOC: #ID]` if you need the full text of any doc above.".to_string(),
            });
        }

        let section_tag = match ctx.locale {
            PromptLocale::ZhCn => "项目空间目录分组".to_string(),
            PromptLocale::EnUs => "Project Space Group".to_string(),
        };

        Ok(Some(ResolvedReferenceBlock {
            kind: self.kind().to_string(),
            id: folder.id.to_string(),
            label: folder.title,
            section_tag,
            body: lines.join("\n"),
        }))
    }
}
