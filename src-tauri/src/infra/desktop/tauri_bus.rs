use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use crate::infra::desktop::badge::sync_unread_badge;
use crate::infra::sqlite::room_repo::RoomRepo;
use crate::infra::sqlite::Database;
use crate::shared::events::{DomainEvent, EventBus};

/// Thin-shell Tauri `EventBus` emitting desktop-local events (such as updater progress) directly
/// to the WebView without opening or referencing SQLite (`D86` desktop thin shell).
pub struct TauriDirectEventBus {
    app: AppHandle,
}

impl TauriDirectEventBus {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl EventBus for TauriDirectEventBus {
    fn emit(&self, event: DomainEvent) {
        let _ = self.app.emit("domain-event", &event);
    }
}

/// Tauri implementation of `EventBus`: emits typed events to WebView & keeps OS Dock/Taskbar badge
/// synced asynchronously (coalesced so rapid room/message events never block UI or DB callers).
pub struct TauriEventBus {
    app: AppHandle,
    db: Database,
    badge_sync_pending: Arc<AtomicBool>,
}

impl TauriEventBus {
    pub fn new(app: AppHandle, db: Database) -> Self {
        Self {
            app,
            db,
            badge_sync_pending: Arc::new(AtomicBool::new(false)),
        }
    }

    fn schedule_badge_sync(&self) {
        if self.badge_sync_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = self.app.clone();
        let db = self.db.clone();
        let pending = self.badge_sync_pending.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            pending.store(false, Ordering::SeqCst);
            let total_opt = tokio::task::spawn_blocking(move || {
                RoomRepo::new(db).total_unread().ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(total) = total_opt {
                sync_unread_badge(&app, total);
            }
        });
    }
}

impl EventBus for TauriEventBus {
    fn emit(&self, event: DomainEvent) {
        let should_sync_badge = matches!(
            event,
            DomainEvent::MessageCreated { .. }
                | DomainEvent::RoomRead { .. }
                | DomainEvent::RoomsChanged { .. }
                | DomainEvent::RoomUpdated { .. }
        );
        let _ = self.app.emit("domain-event", &event);
        if should_sync_badge {
            self.schedule_badge_sync();
        }
    }
}
