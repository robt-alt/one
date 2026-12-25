use std::sync::Arc;

use crate::application::project_doc_service::ProjectDocService;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::NewRoomRecord;

    struct NoopBus;
    impl EventBus for NoopBus {
        fn emit(&self, _event: DomainEvent) {}
    }

    #[test]
    fn room_doc_stays_isolated_until_explicit_promote_and_sync() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
        let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
        let project_docs = ProjectDocService::new(db.clone(), bus.clone());
        let room_docs = RoomDocService::new(db.clone(), project_docs.clone(), bus);

        let room = RoomRepo::new(db.clone())
            .create(&NewRoomRecord {
                name: "方案讨论群".to_string(),
                kind: "group".to_string(),
                cwd: "/tmp".to_string(),
                workspace_id: String::new(),
                member_ids: vec![],
                auto_relay: true,
                admin_enabled: false,
                ..Default::default()
            })
            .unwrap();

        // 1. Create room doc -> invisible in Project Space.
        let rdoc = room_docs
            .create(
                &room.id,
                &CreateRoomDocInput {
                    title: "接口安全加解密方案".to_string(),
                    category: "design".to_string(),
                    summary: "独立拦截层实现 SM4-GCM 双向加解密".to_string(),
                    content: "## 架构\n采用独立 HTTP 拦截层。".to_string(),
                    author_agent_id: "ag_arch".to_string(),
                    author_name: "方案专家".to_string(),
                    source_msg_id: Some(12),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rdoc.version, 1);
        assert!(rdoc.promoted_project_doc_id.is_none());
        assert!(project_docs.list_all().unwrap().is_empty());

        // 2. Revise in-place inside room -> v2, still invisible in Project Space.
        let rdoc_v2 = room_docs
            .update(
                &room.id,
                rdoc.id,
                &UpdateRoomDocInput {
                    content: Some("## 架构\n采用独立 HTTP 拦截层 + 5分钟防重放窗口。".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rdoc_v2.version, 2);
        assert!(project_docs.list_all().unwrap().is_empty());

        // 3. Explicit promote -> published in Project Space as v1, linked back to room doc.
        let promoted = room_docs
            .promote_to_project_space(&room.id, rdoc.id, &PromoteRoomDocInput::default())
            .unwrap();
        assert_eq!(promoted.project_doc.status, "published");
        assert_eq!(promoted.project_doc.version, 1);
        assert_eq!(
            promoted.room_doc.promoted_project_doc_id,
            Some(promoted.project_doc.id)
        );
        assert_eq!(promoted.room_doc.promoted_version, 2);
        assert!(!promoted.room_doc.has_unpromoted_updates());
        assert_eq!(project_docs.list_all().unwrap().len(), 1);

        // 4. Subsequent edit in room -> marks unpromoted update, then syncs to Project Space v2.
        let rdoc_v3 = room_docs
            .update(
                &room.id,
                rdoc.id,
                &UpdateRoomDocInput {
                    content: Some("## 架构\n新增密钥平滑轮换机制。".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rdoc_v3.version, 3);
        assert!(rdoc_v3.has_unpromoted_updates());

        let synced = room_docs
            .promote_to_project_space(
                &room.id,
                rdoc.id,
                &PromoteRoomDocInput {
                    target_project_doc_id: Some(promoted.project_doc.id),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(synced.project_doc.id, promoted.project_doc.id);
        assert_eq!(synced.project_doc.version, 2);
        assert_eq!(synced.room_doc.promoted_version, 3);
        assert!(!synced.room_doc.has_unpromoted_updates());
    }

    #[test]
    fn room_doc_lineage_enforces_room_isolation_cycle_guard_and_safe_unlink_on_delete() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
        let bus: Arc<dyn EventBus> = Arc::new(NoopBus);
        let project_docs = ProjectDocService::new(db.clone(), bus.clone());
        let room_docs = RoomDocService::new(db.clone(), project_docs, bus);
        let room_repo = RoomRepo::new(db);

        let r1 = room_repo
            .create(&NewRoomRecord {
                name: "Room 1".to_string(),
                kind: "group".to_string(),
                ..Default::default()
            })
            .unwrap();
        let r2 = room_repo
            .create(&NewRoomRecord {
                name: "Room 2".to_string(),
                kind: "group".to_string(),
                ..Default::default()
            })
            .unwrap();

        let plan = room_docs
            .create(
                &r1.id,
                &CreateRoomDocInput {
                    title: "实施方案".to_string(),
                    category: "design".to_string(),
                    content: "# 方案".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let review = room_docs
            .create(
                &r1.id,
                &CreateRoomDocInput {
                    title: "评审报告".to_string(),
                    category: "note".to_string(),
                    content: "# 评审".to_string(),
                    parent_doc_id: Some(plan.id),
                    relation: "review".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(review.parent_doc_id, Some(plan.id));
        assert_eq!(review.relation, "review");

        // Linking metadata alone must NOT bump content version.
        let relinked = room_docs
            .update(
                &r1.id,
                review.id,
                &UpdateRoomDocInput {
                    parent_doc_id: Some(Some(plan.id)),
                    relation: Some("derived".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(relinked.version, 1);
        assert_eq!(relinked.relation, "derived");

        // Self-link & cycle must be rejected.
        assert!(room_docs
            .update(
                &r1.id,
                plan.id,
                &UpdateRoomDocInput {
                    parent_doc_id: Some(Some(plan.id)),
                    ..Default::default()
                },
            )
            .is_err());
        assert!(room_docs
            .update(
                &r1.id,
                plan.id,
                &UpdateRoomDocInput {
                    parent_doc_id: Some(Some(review.id)),
                    ..Default::default()
                },
            )
            .is_err());

        // Cross-room parent must be ignored on create and rejected on update.
        let other = room_docs
            .create(
                &r2.id,
                &CreateRoomDocInput {
                    title: "跨群文档".to_string(),
                    content: "body".to_string(),
                    parent_doc_id: Some(plan.id),
                    relation: "derived".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(other.parent_doc_id.is_none());
        assert!(other.relation.is_empty());

        // Deleting parent safely detaches child without deleting child.
        room_docs.delete(&r1.id, plan.id).unwrap();
        let child_after = room_docs.get(&r1.id, review.id).unwrap().expect("child still exists");
        assert!(child_after.parent_doc_id.is_none());
        assert!(child_after.relation.is_empty());
    }

    #[test]
    fn legacy_room_docs_table_without_lineage_columns_migrates_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.sqlite3");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE room_docs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    room_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    category TEXT NOT NULL DEFAULT 'design',
                    summary TEXT NOT NULL DEFAULT '',
                    content TEXT NOT NULL DEFAULT '',
                    author_agent_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    source_msg_id INTEGER,
                    version INTEGER NOT NULL DEFAULT 1,
                    promoted_project_doc_id INTEGER,
                    promoted_version INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL,
                    updated_at REAL NOT NULL
                );
                INSERT INTO room_docs (room_id, title, content, created_at, updated_at)
                VALUES ('rm_1', '旧群文档', '# 正文', 1.0, 1.0);
                "#,
            )
            .unwrap();
        }

        // Opening via `Database::open` must migrate columns BEFORE creating `idx_room_docs_parent`.
        let db = Database::open(&db_path).unwrap();
        let repo = RoomDocRepo::new(db);
        let docs = repo.list_by_room("rm_1", 10).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].title, "旧群文档");
        assert!(docs[0].parent_doc_id.is_none());
        assert!(docs[0].relation.is_empty());
    }
}
