//! Lightweight per-provider foreground activity tracker & real-time background cancellation hub.
//!
//! Ensures background Stage Report generation strictly yields to foreground chat & Workbench turns:
//! - Tracks active foreground turn counts per CLI provider (`codex`, `claude_code`, etc.).
//! - Cancels an in-flight background Stage Report **mid-flight** via `tokio::sync::Notify` (causing
//!   `tokio::select!` to drop the turn future and immediately kill the child CLI process via
//!   `kill_on_drop(true)`) whenever foreground work or a manual refresh targets `(room_id, agent_id)`.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::sync::Notify;

/// Cooperative + immediate async cancellation handle backed by `AtomicBool` + `tokio::sync::Notify`.
#[derive(Clone, Default)]
pub struct BackgroundCancelToken {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl BackgroundCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Resolves immediately if already cancelled, or as soon as `cancel()` is called.
    /// Avoids missed-notification races by registering the waiter BEFORE re-checking `flag`.
    pub async fn cancelled(&self) {
        loop {
            if self.is_cancelled() {
                return;
            }
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.flag, &other.flag)
    }
}

#[derive(Default)]
struct ActivityInner {
    foreground_by_provider: HashMap<String, usize>,
    bg_cancel_by_member: HashMap<(String, String), BackgroundCancelToken>,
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
    /// and immediately signaling mid-flight cancellation to any background Stage Report for `(room_id, agent_id)`.
    pub fn acquire_foreground(
        &self,
        provider: &str,
        room_id: &str,
        agent_id: &str,
    ) -> ForegroundActivityGuard {
        let key = provider.trim().to_ascii_lowercase();
        let token_to_cancel = if let Ok(mut guard) = self.inner.lock() {
            if !key.is_empty() {
                *guard.foreground_by_provider.entry(key.clone()).or_insert(0) += 1;
            }
            if !room_id.is_empty() && !agent_id.is_empty() {
                guard
                    .bg_cancel_by_member
                    .get(&(room_id.to_string(), agent_id.to_string()))
                    .cloned()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(tok) = token_to_cancel {
            tok.cancel();
        }
        ForegroundActivityGuard {
            hub: self.clone(),
            provider_key: key,
        }
    }

    /// Explicitly cancel any in-flight background Stage Report for `(room_id, agent_id)`
    /// (used when a user manually triggers Stage Report generation or resets a session).
    pub fn cancel_background_job(&self, room_id: &str, agent_id: &str) {
        let token = self.inner.lock().ok().and_then(|g| {
            g.bg_cancel_by_member
                .get(&(room_id.to_string(), agent_id.to_string()))
                .cloned()
        });
        if let Some(tok) = token {
            tok.cancel();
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
    /// traffic targeting the same member can abort its CLI subprocess immediately.
    pub fn register_background_job(&self, room_id: &str, agent_id: &str) -> BackgroundJobGuard {
        let token = BackgroundCancelToken::new();
        let member_key = (room_id.to_string(), agent_id.to_string());
        let replaced = if let Ok(mut guard) = self.inner.lock() {
            guard.bg_cancel_by_member.insert(member_key.clone(), token.clone())
        } else {
            None
        };
        if let Some(prev) = replaced {
            prev.cancel();
        }
        BackgroundJobGuard {
            hub: self.clone(),
            member_key,
            token,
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
    token: BackgroundCancelToken,
}

impl BackgroundJobGuard {
    pub fn cancel_token(&self) -> BackgroundCancelToken {
        self.token.clone()
    }
}

impl Drop for BackgroundJobGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.hub.inner.lock() {
            if let Some(existing) = guard.bg_cancel_by_member.get(&self.member_key) {
                if existing.ptr_eq(&self.token) {
                    guard.bg_cancel_by_member.remove(&self.member_key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn foreground_guard_tracks_provider_load_and_wakes_background_cancel_immediately() {
        let hub = ProviderActivityHub::new();
        assert!(!hub.is_provider_busy("codex"));

        let bg = hub.register_background_job("r1", "dev_1");
        let tok = bg.cancel_token();
        assert!(!tok.is_cancelled());

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let hub_clone = hub.clone();
            let tok_wait = tok.clone();
            let waiter = tokio::spawn(async move {
                tokio::time::timeout(Duration::from_secs(2), tok_wait.cancelled())
                    .await
                    .is_ok()
            });
            tokio::task::yield_now().await;

            {
                let _fg = hub_clone.acquire_foreground("codex", "r1", "dev_1");
                assert!(hub_clone.is_provider_busy("codex"));
                assert!(!hub_clone.is_provider_busy("claude_code"));
                assert!(tok.is_cancelled(), "foreground targeting same member must cancel bg job");
                assert!(waiter.await.unwrap(), "Notify waiter must wake immediately on cancel");
            }
            assert!(!hub_clone.is_provider_busy("codex"));
        });
    }
}
