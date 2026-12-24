use std::sync::Arc;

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
    fn draft_isolation_autosave_publish_and_discard_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
        let svc = ProjectDocService::new(db.clone(), Arc::new(NoopBus));
        let repo = ProjectDocRepo::new(db);

        // 1. Create instant draft doc -> invisible to formal published readers.
        let draft = svc
            .create_draft(&CreateProjectDocInput {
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
        assert_eq!(draft.status, "draft");
        assert_eq!(draft.version, 0);
        assert!(draft.has_draft);
        assert!(draft.is_draft_only());
        assert!(!draft.is_published());
        assert!(repo
            .list_published_by_root(&draft.root_workspace_id, 50)
            .unwrap()
            .is_empty());
        assert!(repo
            .get_published_in_root(&draft.root_workspace_id, draft.id)
            .unwrap()
            .is_none());

        // 2. Auto-save draft -> persists to shadow columns; still invisible to formal readers.
        let saved = svc
            .save_draft(
                draft.id,
                &UpdateProjectDocInput {
                    title: Some("DevOps 发布规范".to_string()),
                    content: Some("## 第一节\n草稿正文".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(saved.status, "draft");
        assert_eq!(saved.version, 0);
        assert_eq!(saved.draft_title, "DevOps 发布规范");
        assert_eq!(saved.draft_content, "## 第一节\n草稿正文");
        assert_eq!(saved.content, "");
        assert!(repo
            .get_published_in_root(&draft.root_workspace_id, draft.id)
            .unwrap()
            .is_none());

        // 3. Explicit publish -> promotes to formal v1, now visible to formal readers.
        let pub_v1 = svc
            .publish(draft.id, &UpdateProjectDocInput::default())
            .unwrap();
        assert_eq!(pub_v1.status, "published");
        assert_eq!(pub_v1.version, 1);
        assert!(!pub_v1.has_draft);
        assert_eq!(pub_v1.title, "DevOps 发布规范");
        assert_eq!(pub_v1.content, "## 第一节\n草稿正文");
        let formal = repo
            .get_published_in_root(&draft.root_workspace_id, draft.id)
            .unwrap()
            .unwrap();
        assert_eq!(formal.content, "## 第一节\n草稿正文");

        // 4. Editing published v1 auto-saves into shadow draft; formal v1 stays untouched.
        let editing = svc
            .save_draft(
                draft.id,
                &UpdateProjectDocInput {
                    content: Some("## 第一节\n未确认修改".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(editing.has_draft);
        assert_eq!(editing.version, 1);
        assert_eq!(editing.content, "## 第一节\n草稿正文");
        assert_eq!(editing.draft_content, "## 第一节\n未确认修改");
        let formal_during_edit = repo
            .get_published_in_root(&draft.root_workspace_id, draft.id)
            .unwrap()
            .unwrap();
        assert_eq!(formal_during_edit.content, "## 第一节\n草稿正文");
        assert_eq!(formal_during_edit.version, 1);

        // 4b. Reverting draft edits back to match formal v1 automatically clears `has_draft`.
        let reverted = svc
            .save_draft(
                draft.id,
                &UpdateProjectDocInput {
                    title: Some(pub_v1.title.clone()),
                    category: Some(pub_v1.category.clone()),
                    summary: Some(pub_v1.summary.clone()),
                    content: Some(pub_v1.content.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!reverted.has_draft);
        assert_eq!(reverted.draft_content, "");

        // 5. Re-edit and discard draft on a published doc keeps formal v1 clean.
        let _ = svc
            .save_draft(
                draft.id,
                &UpdateProjectDocInput {
                    content: Some("## 第一节\n临时草稿".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        let discarded = svc.discard_draft(draft.id).unwrap().unwrap();
        assert!(!discarded.has_draft);
        assert_eq!(discarded.draft_content, "");
        assert_eq!(discarded.content, "## 第一节\n草稿正文");
        assert_eq!(discarded.version, 1);

        // 6. Edit again and confirm publish -> bumps to v2 and clears draft.
        let _ = svc
            .save_draft(
                draft.id,
                &UpdateProjectDocInput {
                    content: Some("## 第二版\n正式生效".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        let pub_v2 = svc
            .publish(draft.id, &UpdateProjectDocInput::default())
            .unwrap();
        assert_eq!(pub_v2.version, 2);
        assert!(!pub_v2.has_draft);
        assert_eq!(pub_v2.content, "## 第二版\n正式生效");
    }
}
