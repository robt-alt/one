use std::sync::Arc;

use crate::domain::project_doc::{
    normalize_doc_node_type, CreateProjectDocInput, ProjectDoc, UpdateProjectDocInput,
};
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
        let is_folder = normalize_doc_node_type(&input.node_type) == "folder";
        if !is_folder && input.content.trim().is_empty() {
            return Err(AppError::invalid("project_doc.content_required"));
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
        let Some(existing) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        if let Some(ref t) = patch.title {
            if t.trim().is_empty() {
                return Err(AppError::invalid("project_doc.title_required"));
            }
        }
        if !existing.is_folder() {
            if let Some(ref c) = patch.content {
                if c.trim().is_empty() {
                    return Err(AppError::invalid("project_doc.content_required"));
                }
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
