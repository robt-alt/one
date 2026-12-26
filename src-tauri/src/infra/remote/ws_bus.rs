use std::sync::Arc;
use tokio::sync::broadcast;

use crate::shared::events::{DomainEvent, EventBus};

const BROADCAST_CAPACITY: usize = 1024;

/// Headless broadcast event bus that serializes each `DomainEvent` once to JSON and fans it out
/// to every connected remote WebSocket client (mobile PWA / remote browser / secondary PC).
#[derive(Clone)]
pub struct BroadcastEventBus {
    tx: broadcast::Sender<String>,
}

impl BroadcastEventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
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
        if let Ok(json) = serde_json::to_string(&event) {
            let _ = self.tx.send(json);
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
