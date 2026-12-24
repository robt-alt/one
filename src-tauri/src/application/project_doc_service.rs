use std::sync::Arc;

use crate::domain::project_doc::{CreateProjectDocInput, ProjectDoc, UpdateProjectDocInput};
use crate::infra::sqlite::{
    project_doc_repo::ProjectDocRepo, workspace_repo::WorkspaceRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct ProjectDocService {
    doc_repo: ProjectDocRepo,
    ws_repo: WorkspaceRepo,
    events: Arc<dyn EventBus>,
}

impl ProjectDocService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            doc_repo: ProjectDocRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db),
            events,
        }
    }

    pub fn list_all(&self) -> AppResult<Vec<ProjectDoc>> {
        self.doc_repo.list_all()
    }

    pub fn list_by_workspace(&self, workspace_id: &str) -> AppResult<Vec<ProjectDoc>> {
        let root_id = match self.ws_repo.resolve_root_workspace(workspace_id)? {
            Some((rid, _)) => rid,
            None => workspace_id.trim().to_string(),
        };
        if root_id.is_empty() {
            return self.doc_repo.list_all();
        }
        self.doc_repo.list_by_root(&root_id, 200)
    }

    pub fn create(&self, input: &CreateProjectDocInput) -> AppResult<ProjectDoc> {
        if input.title.trim().is_empty() {
            return Err(AppError::invalid("project_doc.title_required"));
        }

        let target_ws_id = input.workspace_id.trim();
        let (root_id, source_ws_id, source_ws_name) = if !target_ws_id.is_empty() {
            if let Some(ws) = self.ws_repo.get(target_ws_id)? {
                let root = self
                    .ws_repo
                    .resolve_root_workspace(&ws.id)?
                    .map(|(rid, _)| rid)
                    .unwrap_or_else(|| ws.id.clone());
                (root, ws.id, ws.name)
            } else {
                let def = self.ws_repo.ensure_default(&default_workspace_dir())?;
                (def.id.clone(), def.id, def.name)
            }
        } else {
            let def = self.ws_repo.ensure_default(&default_workspace_dir())?;
            (def.id.clone(), def.id, def.name)
        };

        let created = self
            .doc_repo
            .create(&root_id, &source_ws_id, &source_ws_name, input)?;
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(created)
    }

    pub fn update(&self, doc_id: i64, patch: &UpdateProjectDocInput) -> AppResult<ProjectDoc> {
        let Some(_existing) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        if let Some(ref t) = patch.title {
            if t.trim().is_empty() {
                return Err(AppError::invalid("project_doc.title_required"));
            }
        }
        let Some(updated) = self.doc_repo.update(doc_id, patch)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(updated)
    }

    pub fn delete(&self, doc_id: i64) -> AppResult<bool> {
        let deleted = self.doc_repo.delete(doc_id)?;
        if !deleted {
            return Err(AppError::not_found("project_doc.not_found"));
        }
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::events::DomainEvent;

    struct NoopBus;
    impl EventBus for NoopBus {
        fn emit(&self, _event: DomainEvent) {}
    }

    #[test]
    fn instant_empty_doc_create_and_silent_autosave_preserve_version() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
        let svc = ProjectDocService::new(db, Arc::new(NoopBus));

        let created = svc
            .create(&CreateProjectDocInput {
                workspace_id: String::new(),
                parent_id: None,
                node_type: "doc".to_string(),
                title: "未命名文档".to_string(),
                category: "design".to_string(),
                summary: String::new(),
                content: String::new(),
                source_room_id: String::new(),
                source_room_name: String::new(),
                source_msg_id: None,
                author_name: "我".to_string(),
            })
            .unwrap();
        assert_eq!(created.version, 1);
        assert_eq!(created.content, "");

        let autosaved = svc
            .update(
                created.id,
                &UpdateProjectDocInput {
                    title: Some("DevOps 发布规范".to_string()),
                    content: Some("## 第一节\n自动保存正文".to_string()),
                    bump_version: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(autosaved.title, "DevOps 发布规范");
        assert_eq!(autosaved.content, "## 第一节\n自动保存正文");
        assert_eq!(autosaved.version, 1);

        let finalized = svc
            .update(
                created.id,
                &UpdateProjectDocInput {
                    content: Some("## 第一节\n自动保存正文".to_string()),
                    bump_version: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(finalized.version, 2);
    }
}
