use rusqlite::{params, OptionalExtension};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

use crate::infra::sqlite::Database;
use crate::shared::events::{DomainEvent, EventBus};

const BROADCAST_CAPACITY: usize = 1024;
const SPACE_CACHE_MAX_ENTRIES: usize = 4096;

/// Serialized event envelope carrying optional `space_id` metadata so each WebSocket client
/// receives ONLY events for its subscribed space plus global events (D91).
#[derive(Debug, Clone)]
pub struct BroadcastEnvelope {
    pub space_id: Option<String>,
    pub json: String,
}

/// Headless broadcast event bus that serializes each `DomainEvent` once to JSON and tags it with
/// its owning `space_id` (when space-scoped) for isolated fan-out across connected WS clients.
#[derive(Clone)]
pub struct BroadcastEventBus {
    tx: broadcast::Sender<Arc<BroadcastEnvelope>>,
    db: Option<Database>,
    entity_space_cache: Arc<Mutex<HashMap<String, String>>>,
}

impl BroadcastEventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            tx,
            db: None,
            entity_space_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_db(db: Database) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            tx,
            db: Some(db),
            entity_space_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<BroadcastEnvelope>> {
        self.tx.subscribe()
    }

    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }

    fn resolve_event_space_id(&self, event: &DomainEvent) -> Option<String> {
        if let Some(direct) = event.direct_space_id() {
            return Some(direct.to_string());
        }
        let (kind, id) = event.entity_space_lookup_key()?;
        let cache_key = format!("{kind}:{id}");
        if let Ok(cache) = self.entity_space_cache.lock() {
            if let Some(hit) = cache.get(&cache_key) {
                return Some(hit.clone());
            }
        }
        let db = self.db.as_ref()?;
        let sql = match kind {
            "room" => "SELECT space_id FROM rooms WHERE id = ?1",
            "order" => "SELECT space_id FROM work_orders WHERE id = ?1",
            _ => return None,
        };
        let resolved: Option<String> = db
            .read_snapshot(|conn| {
                conn.query_row(sql, params![id], |r| r.get::<_, String>(0))
                    .optional()
                    .map_err(Into::into)
            })
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(ref sid) = resolved {
            if let Ok(mut cache) = self.entity_space_cache.lock() {
                if cache.len() >= SPACE_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
                cache.insert(cache_key, sid.clone());
            }
        }
        resolved
    }
}

impl Default for BroadcastEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus for BroadcastEventBus {
    fn emit(&self, event: DomainEvent) {
        if self.tx.receiver_count() == 0 {
            return;
        }
        let space_id = self.resolve_event_space_id(&event);
        if let Ok(json) = serde_json::to_string(&event) {
            let _ = self.tx.send(Arc::new(BroadcastEnvelope { space_id, json }));
        }
    }
}

/// Composite fan-out `EventBus` delivering every `DomainEvent` to both the native desktop WebView
/// (`TauriEventBus`) and remote WebSocket clients (`BroadcastEventBus`) simultaneously.
pub struct CompositeEventBus {
    buses: Vec<Arc<dyn EventBus>>,
}

impl CompositeEventBus {
    pub fn new(buses: Vec<Arc<dyn EventBus>>) -> Self {
        Self { buses }
    }
}

impl EventBus for CompositeEventBus {
    fn emit(&self, event: DomainEvent) {
        if self.buses.is_empty() {
            return;
        }
        for bus in &self.buses[..self.buses.len() - 1] {
            bus.emit(event.clone());
        }
        if let Some(last) = self.buses.last() {
            last.emit(event);
        }
    }
}
