use std::sync::Arc;

use crate::application::project_doc_service::ProjectDocService;
use crate::domain::doc_diff::{
    compute_structured_doc_diff, DocRevision, DocRevisionSummary, DocStructuredDiff,
};
use crate::domain::project_doc::{CreateProjectDocInput, UpdateProjectDocInput};
use crate::domain::room_doc::{
    CreateRoomDocInput, PromoteRoomDocInput, PromoteRoomDocResult, RoomDoc, UpdateRoomDocInput,
};
use crate::infra::sqlite::{
    journal_repo::JournalRepo, project_doc_repo::ProjectDocRepo, room_doc_repo::RoomDocRepo,
    room_repo::RoomRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};

#[derive(Clone)]
pub struct RoomDocService {
    doc_repo: RoomDocRepo,
    room_repo: RoomRepo,
    project_doc_repo: ProjectDocRepo,
    journal_repo: JournalRepo,
    project_docs: ProjectDocService,
    events: Arc<dyn EventBus>,
}

impl RoomDocService {
    pub fn new(db: Database, project_docs: ProjectDocService, events: Arc<dyn EventBus>) -> Self {
        Self {
            doc_repo: RoomDocRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            project_doc_repo: ProjectDocRepo::new(db.clone()),
            journal_repo: JournalRepo::new(db),
            project_docs,
            events,
        }
    }

    pub fn list_by_room(&self, room_id: &str) -> AppResult<Vec<RoomDoc>> {
        self.doc_repo.list_by_room(room_id, 100)
    }

    pub fn get(&self, room_id: &str, doc_id: i64) -> AppResult<Option<RoomDoc>> {
        self.doc_repo.get_in_room(room_id, doc_id)
    }

    pub fn list_revisions(
        &self,
        room_id: &str,
        doc_id: i64,
    ) -> AppResult<Vec<DocRevisionSummary>> {
        let Some(doc) = self.doc_repo.get_in_room(room_id, doc_id)? else {
            return Err(AppError::not_found("room_doc.not_found"));
        };
        let mut revisions = self.doc_repo.list_revisions_in_room(room_id, doc_id, 50)?;
        if !revisions.iter().any(|r| r.version == doc.version) {
            revisions.push(room_doc_to_revision(&doc));
        }
        // Defensive fallback for legacy promoted docs whose baseline snapshot pre-dated
        // `room_doc_revisions`: surface the linked Project Space copy at `promoted_version`.
        if let Some(pid) = doc.promoted_project_doc_id {
            if doc.promoted_version > 0
                && doc.promoted_version < doc.version
                && !revisions.iter().any(|r| r.version == doc.promoted_version)
            {
                if let Ok(Some(pdoc)) = self.project_doc_repo.get(pid) {
                    revisions.push(DocRevision {
                        doc_id: doc.id,
                        version: doc.promoted_version,
                        title: pdoc.title,
                        category: pdoc.category,
                        summary: pdoc.summary,
                        content: pdoc.content,
                        author_name: pdoc.author_name,
                        created_at: pdoc.updated_at,
                    });
                }
            }
        }
        revisions.sort_by(|a, b| b.version.cmp(&a.version));
        Ok(revisions.iter().map(DocRevision::to_summary).collect())
    }

    pub fn diff_revisions(
        &self,
        room_id: &str,
        doc_id: i64,
        from_version: i64,
        to_version: i64,
    ) -> AppResult<DocStructuredDiff> {
        let Some(doc) = self.doc_repo.get_in_room(room_id, doc_id)? else {
            return Err(AppError::not_found("room_doc.not_found"));
        };
        let old_rev = self
            .resolve_revision(room_id, &doc, from_version)?
            .ok_or_else(|| AppError::not_found("room_doc.revision_not_found"))?;
        let new_rev = self
            .resolve_revision(room_id, &doc, to_version)?
            .ok_or_else(|| AppError::not_found("room_doc.revision_not_found"))?;
        Ok(compute_structured_doc_diff(&old_rev, &new_rev))
    }

    fn resolve_revision(
        &self,
        room_id: &str,
        doc: &RoomDoc,
        version: i64,
    ) -> AppResult<Option<DocRevision>> {
        if let Some(rev) = self
            .doc_repo
            .get_revision_in_room(room_id, doc.id, version)?
        {
            return Ok(Some(rev));
        }
        if version == doc.version {
            return Ok(Some(room_doc_to_revision(doc)));
        }
        if let Some(pid) = doc.promoted_project_doc_id {
            if version == doc.promoted_version {
                if let Some(pdoc) = self.project_doc_repo.get(pid)? {
                    return Ok(Some(DocRevision {
                        doc_id: doc.id,
                        version,
                        title: pdoc.title,
                        category: pdoc.category,
                        summary: pdoc.summary,
                        content: pdoc.content,
                        author_name: pdoc.author_name,
                        created_at: pdoc.updated_at,
                    }));
                }
            }
        }
        Ok(None)
    }

    pub fn create(&self, room_id: &str, input: &CreateRoomDocInput) -> AppResult<RoomDoc> {
        if input.title.trim().is_empty() {
            return Err(AppError::invalid("room_doc.title_required"));
        }
        let created = self.doc_repo.create(room_id, input)?;
        self.emit_room_docs_changed(room_id)?;
        Ok(created)
    }

    pub fn update(
        &self,
        room_id: &str,
        doc_id: i64,
        patch: &UpdateRoomDocInput,
    ) -> AppResult<RoomDoc> {
        if let Some(ref t) = patch.title {
            if t.trim().is_empty() {
                return Err(AppError::invalid("room_doc.title_required"));
            }
        }
        let Some(updated) = self.doc_repo.update(room_id, doc_id, patch)? else {
            return Err(AppError::not_found("room_doc.not_found"));
        };
        self.emit_room_docs_changed(room_id)?;
        Ok(updated)
    }

    pub fn delete(&self, room_id: &str, doc_id: i64) -> AppResult<bool> {
        let deleted = self.doc_repo.delete(room_id, doc_id)?;
        if !deleted {
            return Err(AppError::not_found("room_doc.not_found"));
        }
        if self.journal_repo.unlink_room_doc(room_id, doc_id).unwrap_or(0) > 0 {
            self.events.emit(DomainEvent::RoomMemoryChanged {
                room_id: room_id.to_string(),
            });
        }
        self.emit_room_docs_changed(room_id)?;
        Ok(true)
    }

    /// Promote a room-scoped document into the formal Project Space (either creating a brand-new
    /// published Project Doc or updating/syncing an existing Project Space doc).
    pub fn promote_to_project_space(
        &self,
        room_id: &str,
        doc_id: i64,
        input: &PromoteRoomDocInput,
    ) -> AppResult<PromoteRoomDocResult> {
        let Some(room_doc) = self.doc_repo.get_in_room(room_id, doc_id)? else {
            return Err(AppError::not_found("room_doc.not_found"));
        };
        let room = self.room_repo.get(room_id)?;
        let room_name = room
            .as_ref()
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let target_ws_id = if !input.workspace_id.trim().is_empty() {
            input.workspace_id.trim().to_string()
        } else {
            room.as_ref()
                .map(|r| r.workspace_id.clone())
                .unwrap_or_default()
        };

        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(room_doc.title.trim())
            .to_string();
        if title.is_empty() {
            return Err(AppError::invalid("project_doc.title_required"));
        }
        let category = input
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(room_doc.category.trim())
            .to_string();
        let summary = input
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or(room_doc.summary.trim())
            .to_string();
        let author_name = input
            .author_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(room_doc.author_name.trim())
            .to_string();

        // If caller explicitly supplied `target_project_doc_id` and it still exists, update/sync it;
        // otherwise create a brand-new formal published document in the chosen Project Space.
        let existing_target = input
            .target_project_doc_id
            .filter(|&pid| pid > 0)
            .and_then(|pid| self.project_doc_repo.get(pid).ok().flatten())
            .filter(|p| !p.is_folder());

        let project_doc = if let Some(target) = existing_target {
            self.project_docs.update(
                target.id,
                &UpdateProjectDocInput {
                    parent_id: input.parent_id.map(Some),
                    title: Some(title),
                    category: Some(category),
                    summary: Some(summary),
                    content: Some(room_doc.content.clone()),
                    source_room_id: Some(room_id.to_string()),
                    source_room_name: Some(room_name),
                    source_msg_id: room_doc.source_msg_id,
                    author_name: Some(author_name),
                    bump_version: None,
                    ..Default::default()
                },
            )?
        } else {
            self.project_docs.create(&CreateProjectDocInput {
                workspace_id: target_ws_id,
                parent_id: input.parent_id,
                node_type: "doc".to_string(),
                title,
                category,
                summary,
                content: room_doc.content.clone(),
                source_room_id: room_id.to_string(),
                source_room_name: room_name,
                source_msg_id: room_doc.source_msg_id,
                author_name,
            })?
        };

        let updated_room_doc = self
            .doc_repo
            .mark_promoted(room_id, doc_id, project_doc.id, room_doc.version)?
            .unwrap_or(room_doc);
        self.emit_room_docs_changed(room_id)?;

        Ok(PromoteRoomDocResult {
            room_doc: updated_room_doc,
            project_doc,
        })
    }

    fn emit_room_docs_changed(&self, room_id: &str) -> AppResult<()> {
        let docs = self.doc_repo.list_by_room(room_id, 100)?;
        self.events.emit(DomainEvent::RoomDocsChanged {
            room_id: room_id.to_string(),
            docs,
        });
        Ok(())
    }
}

fn room_doc_to_revision(doc: &RoomDoc) -> DocRevision {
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
#[path = "room_doc_service_tests.rs"]
mod tests;
