use std::sync::Arc;

use crate::domain::doc_diff::{
    compute_structured_doc_diff, DocRevision, DocRevisionSummary, DocStructuredDiff,
};
use crate::domain::project_doc::{CreateProjectDocInput, ProjectDoc, UpdateProjectDocInput};
use crate::infra::sqlite::{
    project_doc_repo::ProjectDocRepo, room_doc_repo::RoomDocRepo, workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct ProjectDocService {
    doc_repo: ProjectDocRepo,
    room_doc_repo: RoomDocRepo,
    ws_repo: WorkspaceRepo,
    events: Arc<dyn EventBus>,
}

impl ProjectDocService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            doc_repo: ProjectDocRepo::new(db.clone()),
            room_doc_repo: RoomDocRepo::new(db.clone()),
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
        self.create_inner(input, "published")
    }

    pub fn create_draft(&self, input: &CreateProjectDocInput) -> AppResult<ProjectDoc> {
        self.create_inner(input, "draft")
    }

    fn create_inner(&self, input: &CreateProjectDocInput, status: &str) -> AppResult<ProjectDoc> {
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

        let created = self.doc_repo.create_with_status(
            &root_id,
            &source_ws_id,
            &source_ws_name,
            input,
            status,
        )?;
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

    pub fn save_draft(&self, doc_id: i64, patch: &UpdateProjectDocInput) -> AppResult<ProjectDoc> {
        let Some(updated) = self.doc_repo.save_draft(doc_id, patch)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(updated)
    }

    pub fn publish(&self, doc_id: i64, patch: &UpdateProjectDocInput) -> AppResult<ProjectDoc> {
        let Some(published) = self.doc_repo.publish(doc_id, patch)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(published)
    }

    pub fn discard_draft(&self, doc_id: i64) -> AppResult<Option<ProjectDoc>> {
        let Some(_existing) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let result = self.doc_repo.discard_draft(doc_id)?;
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        Ok(result)
    }

    pub fn delete(&self, doc_id: i64) -> AppResult<bool> {
        let deleted = self.doc_repo.delete(doc_id)?;
        if !deleted {
            return Err(AppError::not_found("project_doc.not_found"));
        }
        let affected_rooms = self
            .room_doc_repo
            .clear_promoted_project_doc(doc_id)
            .unwrap_or_default();
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all()?,
        });
        for rid in affected_rooms {
            if let Ok(rdocs) = self.room_doc_repo.list_by_room(&rid, 100) {
                self.events.emit(DomainEvent::RoomDocsChanged {
                    room_id: rid,
                    docs: rdocs,
                });
            }
        }
        Ok(true)
    }

    pub fn list_revisions(&self, doc_id: i64) -> AppResult<Vec<DocRevisionSummary>> {
        let Some(doc) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let mut revisions = self
            .doc_repo
            .list_revisions_in_root(&doc.root_workspace_id, doc_id, 50)?;
        if !revisions.iter().any(|r| r.version == doc.version) {
            revisions.push(project_doc_to_revision(&doc));
        }
        revisions.sort_by(|a, b| b.version.cmp(&a.version));
        Ok(revisions.iter().map(DocRevision::to_summary).collect())
    }

    pub fn diff_revisions(
        &self,
        doc_id: i64,
        from_version: i64,
        to_version: i64,
    ) -> AppResult<DocStructuredDiff> {
        let Some(doc) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let old_rev = self
            .resolve_revision(&doc, from_version)?
            .ok_or_else(|| AppError::not_found("project_doc.revision_not_found"))?;
        let new_rev = self
            .resolve_revision(&doc, to_version)?
            .ok_or_else(|| AppError::not_found("project_doc.revision_not_found"))?;
        Ok(compute_structured_doc_diff(&old_rev, &new_rev))
    }

    fn resolve_revision(&self, doc: &ProjectDoc, version: i64) -> AppResult<Option<DocRevision>> {
        if let Some(rev) =
            self.doc_repo
                .get_revision_in_root(&doc.root_workspace_id, doc.id, version)?
        {
            return Ok(Some(rev));
        }
        if version == doc.version {
            return Ok(Some(project_doc_to_revision(doc)));
        }
        Ok(None)
    }
}

fn project_doc_to_revision(doc: &ProjectDoc) -> DocRevision {
    DocRevision {
        doc_id: doc.id,
        version: doc.version,
        title: doc.title.clone(),
        category: doc.category.clone(),
        summary: doc.summary.clone(),
        content: doc.content.clone(),
        author_name: doc.author_name.clone(),
        created_at: doc.updated_at,
    }
}

#[cfg(test)]
#[path = "project_doc_service_tests.rs"]
mod tests;
