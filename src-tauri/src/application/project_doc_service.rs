use std::sync::Arc;

use crate::domain::doc_diff::{
    compute_structured_doc_diff, DocRevision, DocRevisionSummary, DocStructuredDiff,
};
use crate::domain::project_doc::{
    AcceptProjectDocProposalResult, CreateProjectDocInput, ProjectDoc, ProjectDocProposal,
    UpdateProjectDocInput,
};
use crate::infra::sqlite::{
    project_doc_repo::ProjectDocRepo, room_doc_repo::RoomDocRepo, workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct ProjectDocService {
    db: Database,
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
            ws_repo: WorkspaceRepo::new(db.clone()),
            db,
            events,
        }
    }

    fn space_id_for_workspace(&self, workspace_id: &str) -> String {
        if !workspace_id.trim().is_empty() {
            if let Ok(Some(ws)) = self.ws_repo.get(workspace_id.trim()) {
                if !ws.space_id.trim().is_empty() {
                    return ws.space_id;
                }
            }
        }
        self.db.active_space_id()
    }

    pub fn list_all(&self) -> AppResult<Vec<ProjectDoc>> {
        let sid = self.db.active_space_id();
        self.list_all_in_space(&sid)
    }

    pub fn list_all_in_space(&self, space_id: &str) -> AppResult<Vec<ProjectDoc>> {
        self.doc_repo.list_all_in_space(space_id)
    }

    pub fn list_by_workspace(&self, workspace_id: &str) -> AppResult<Vec<ProjectDoc>> {
        let root_id = match self.ws_repo.resolve_root_workspace(workspace_id)? {
            Some((rid, _)) => rid,
            None => workspace_id.trim().to_string(),
        };
        if root_id.is_empty() {
            return self.list_all();
        }
        self.doc_repo.list_by_root(&root_id, 200)
    }

    pub fn create(&self, input: &CreateProjectDocInput) -> AppResult<ProjectDoc> {
        let sid = self.db.active_space_id();
        self.create_inner(&sid, input, "published")
    }

    pub fn create_in_space(
        &self,
        space_id: &str,
        input: &CreateProjectDocInput,
    ) -> AppResult<ProjectDoc> {
        self.create_inner(space_id, input, "published")
    }

    pub fn create_draft(&self, input: &CreateProjectDocInput) -> AppResult<ProjectDoc> {
        let sid = self.db.active_space_id();
        self.create_inner(&sid, input, "draft")
    }

    pub fn create_draft_in_space(
        &self,
        space_id: &str,
        input: &CreateProjectDocInput,
    ) -> AppResult<ProjectDoc> {
        self.create_inner(space_id, input, "draft")
    }

    fn create_inner(
        &self,
        fallback_space_id: &str,
        input: &CreateProjectDocInput,
        status: &str,
    ) -> AppResult<ProjectDoc> {
        if input.title.trim().is_empty() {
            return Err(AppError::invalid("project_doc.title_required"));
        }

        let target_ws_id = input.workspace_id.trim();
        let (root_id, source_ws_id, source_ws_name, target_space_id) = if !target_ws_id.is_empty() {
            if let Some(ws) = self.ws_repo.get(target_ws_id)? {
                let root = self
                    .ws_repo
                    .resolve_root_workspace(&ws.id)?
                    .map(|(rid, _)| rid)
                    .unwrap_or_else(|| ws.id.clone());
                (root, ws.id, ws.name, ws.space_id)
            } else {
                let def = self
                    .ws_repo
                    .ensure_default_in_space(fallback_space_id, &default_workspace_dir())?;
                (def.id.clone(), def.id, def.name, def.space_id)
            }
        } else {
            let def = self
                .ws_repo
                .ensure_default_in_space(fallback_space_id, &default_workspace_dir())?;
            (def.id.clone(), def.id, def.name, def.space_id)
        };

        let created = self.doc_repo.create_with_status(
            &root_id,
            &source_ws_id,
            &source_ws_name,
            input,
            status,
        )?;
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&target_space_id)?,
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
        let space_id = self.space_id_for_workspace(&updated.root_workspace_id);
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        Ok(updated)
    }

    pub fn save_draft(&self, doc_id: i64, patch: &UpdateProjectDocInput) -> AppResult<ProjectDoc> {
        let Some(updated) = self.doc_repo.save_draft(doc_id, patch)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let space_id = self.space_id_for_workspace(&updated.root_workspace_id);
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        Ok(updated)
    }

    pub fn publish(&self, doc_id: i64, patch: &UpdateProjectDocInput) -> AppResult<ProjectDoc> {
        let Some(published) = self.doc_repo.publish(doc_id, patch)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let space_id = self.space_id_for_workspace(&published.root_workspace_id);
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        Ok(published)
    }

    pub fn discard_draft(&self, doc_id: i64) -> AppResult<Option<ProjectDoc>> {
        let Some(existing) = self.doc_repo.get(doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let space_id = self.space_id_for_workspace(&existing.root_workspace_id);
        let result = self.doc_repo.discard_draft(doc_id)?;
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        Ok(result)
    }

    pub fn delete(&self, doc_id: i64) -> AppResult<bool> {
        let space_id = self
            .doc_repo
            .get(doc_id)?
            .map(|d| self.space_id_for_workspace(&d.root_workspace_id))
            .unwrap_or_else(|| self.db.active_space_id());
        let deleted = self.doc_repo.delete(doc_id)?;
        if !deleted {
            return Err(AppError::not_found("project_doc.not_found"));
        }
        let affected_rooms = self
            .room_doc_repo
            .clear_promoted_project_doc(doc_id)
            .unwrap_or_default();
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        if let Ok(proposals) = self.doc_repo.list_proposals_in_space(&space_id, None, Some("pending"), 200) {
            self.events
                .emit(DomainEvent::ProjectDocProposalsChanged { proposals });
        }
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

    pub fn list_proposals(
        &self,
        doc_id: Option<i64>,
        status: Option<&str>,
    ) -> AppResult<Vec<ProjectDocProposal>> {
        let sid = self.db.active_space_id();
        self.list_proposals_in_space(&sid, doc_id, status)
    }

    pub fn list_proposals_in_space(
        &self,
        space_id: &str,
        doc_id: Option<i64>,
        status: Option<&str>,
    ) -> AppResult<Vec<ProjectDocProposal>> {
        self.doc_repo.list_proposals_in_space(space_id, doc_id, status, 200)
    }

    pub fn diff_proposal(&self, proposal_id: i64) -> AppResult<DocStructuredDiff> {
        let Some(proposal) = self.doc_repo.get_proposal(proposal_id)? else {
            return Err(AppError::not_found("project_doc.proposal_not_found"));
        };
        let Some(doc) = self.doc_repo.get(proposal.doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        let old_rev = project_doc_to_revision(&doc);
        let proposed_rev = DocRevision {
            doc_id: doc.id,
            version: doc.version.max(1) + 1,
            title: if proposal.proposed_title.trim().is_empty() {
                doc.title.clone()
            } else {
                proposal.proposed_title.clone()
            },
            category: doc.category.clone(),
            summary: if proposal.proposed_summary.trim().is_empty() {
                doc.summary.clone()
            } else {
                proposal.proposed_summary.clone()
            },
            content: proposal.proposed_content.clone(),
            author_name: if proposal.author_name.trim().is_empty() {
                doc.author_name.clone()
            } else {
                proposal.author_name.clone()
            },
            created_at: proposal.created_at,
        };
        Ok(compute_structured_doc_diff(&old_rev, &proposed_rev))
    }

    pub fn accept_proposal(&self, proposal_id: i64) -> AppResult<AcceptProjectDocProposalResult> {
        let res = self.doc_repo.accept_proposal(proposal_id)?;
        let space_id = self.space_id_for_workspace(&res.doc.root_workspace_id);
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&space_id)?,
        });
        self.events.emit(DomainEvent::ProjectDocProposalsChanged {
            proposals: self.doc_repo.list_proposals_in_space(&space_id, None, Some("pending"), 200)?,
        });
        Ok(res)
    }

    pub fn reject_proposal(&self, proposal_id: i64) -> AppResult<ProjectDocProposal> {
        let rejected = self.doc_repo.reject_proposal(proposal_id)?;
        let space_id = self.space_id_for_workspace(&rejected.root_workspace_id);
        self.events.emit(DomainEvent::ProjectDocProposalsChanged {
            proposals: self.doc_repo.list_proposals_in_space(&space_id, None, Some("pending"), 200)?,
        });
        Ok(rejected)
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
