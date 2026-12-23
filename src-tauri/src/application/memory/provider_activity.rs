//! Lightweight per-provider foreground activity tracker & background cancellation coordinator.
//!
//! Ensures background Stage Report generation strictly yields to foreground chat & Workbench turns:
//! - Tracks active foreground turn counts per CLI provider (`codex`, `claude_code`, etc.).
//! - Cancels an in-flight background Stage Report immediately if foreground work arrives for that
//!   exact `(room_id, agent_id)`.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Default)]
struct ActivityInner {
    foreground_by_provider: HashMap<String, usize>,
    bg_cancel_by_member: HashMap<(String, String), Arc<AtomicBool>>,
}

#[derive(Clone, Default)]
pub struct ProviderActivityHub {
    inner: Arc<Mutex<ActivityInner>>,
}

impl ProviderActivityHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire an RAII guard marking `provider` busy in the foreground (chat reply or Workbench unit),
    /// and immediately signaling cancellation to any in-flight background Stage Report for `(room_id, agent_id)`.
    pub fn acquire_foreground(
        &self,
        provider: &str,
        room_id: &str,
        agent_id: &str,
    ) -> ForegroundActivityGuard {
        let key = provider.trim().to_ascii_lowercase();
        if let Ok(mut guard) = self.inner.lock() {
            if !key.is_empty() {
                *guard.foreground_by_provider.entry(key.clone()).or_insert(0) += 1;
            }
            if !room_id.is_empty() && !agent_id.is_empty() {
                if let Some(flag) = guard
                    .bg_cancel_by_member
                    .get(&(room_id.to_string(), agent_id.to_string()))
                {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        }
        ForegroundActivityGuard {
            hub: self.clone(),
            provider_key: key,
        }
    }

    /// Returns `true` if `provider` currently has at least one active foreground chat or Workbench turn.
    pub fn is_provider_busy(&self, provider: &str) -> bool {
        let key = provider.trim().to_ascii_lowercase();
        if key.is_empty() {
            return false;
        }
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.foreground_by_provider.get(&key).copied())
            .unwrap_or(0)
            > 0
    }

    /// Register an in-flight background Stage Report job for `(room_id, agent_id)` so foreground
    /// traffic targeting the same member can abort it cleanly.
    pub fn register_background_job(&self, room_id: &str, agent_id: &str) -> BackgroundJobGuard {
        let flag = Arc::new(AtomicBool::new(false));
        let member_key = (room_id.to_string(), agent_id.to_string());
        if let Ok(mut guard) = self.inner.lock() {
            guard.bg_cancel_by_member.insert(member_key.clone(), flag.clone());
        }
        BackgroundJobGuard {
            hub: self.clone(),
            member_key,
            cancelled: flag,
        }
    }
}

pub struct ForegroundActivityGuard {
    hub: ProviderActivityHub,
    provider_key: String,
}

impl Drop for ForegroundActivityGuard {
    fn drop(&mut self) {
        if self.provider_key.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.hub.inner.lock() {
            if let Some(cnt) = guard.foreground_by_provider.get_mut(&self.provider_key) {
                if *cnt <= 1 {
                    guard.foreground_by_provider.remove(&self.provider_key);
                } else {
                    *cnt -= 1;
                }
            }
        }
    }
}

pub struct BackgroundJobGuard {
    hub: ProviderActivityHub,
    member_key: (String, String),
    cancelled: Arc<AtomicBool>,
}

impl BackgroundJobGuard {
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }
}

impl Drop for BackgroundJobGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.hub.inner.lock() {
            if let Some(existing) = guard.bg_cancel_by_member.get(&self.member_key) {
                if Arc::ptr_eq(existing, &self.cancelled) {
                    guard.bg_cancel_by_member.remove(&self.member_key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_guard_tracks_provider_load_and_cancels_matching_background_job() {
        let hub = ProviderActivityHub::new();
        assert!(!hub.is_provider_busy("codex"));

        let bg = hub.register_background_job("r1", "dev_1");
        let flag = bg.cancel_flag();
        assert!(!flag.load(Ordering::SeqCst));

        {
            let _fg = hub.acquire_foreground("codex", "r1", "dev_1");
            assert!(hub.is_provider_busy("codex"));
            assert!(!hub.is_provider_busy("claude_code"));
            assert!(flag.load(Ordering::SeqCst), "foreground targeting same member must cancel bg job");
        }
        assert!(!hub.is_provider_busy("codex"));
    }
}
