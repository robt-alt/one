//! Per-`(space_id, source_id)` Token-Bucket Rate Limiter (`A68`).
//!
//! Protects the local One desktop/daemon host from external webhook storms before any
//! rule evaluation, LLM inference, or workflow execution occurs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

#[derive(Debug, Clone)]
struct BucketState {
    tokens: f64,
    last_refill_secs: f64,
}

#[derive(Clone, Default)]
pub struct TokenBucketLimiter {
    buckets: Arc<StdMutex<HashMap<(String, String), BucketState>>>,
}

impl TokenBucketLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempt to consume 1 token for `(space_id, source_id)` at `now_secs`.
    /// Returns `true` if allowed, or `false` if rate-limited (`429`).
    pub fn try_acquire(
        &self,
        space_id: &str,
        source_id: &str,
        capacity: u32,
        refill_per_min: f64,
        now_secs: f64,
    ) -> bool {
        let cap = capacity.max(1) as f64;
        let refill_per_sec = refill_per_min.max(0.0) / 60.0;
        let key = (space_id.to_string(), source_id.to_string());

        let Ok(mut guard) = self.buckets.lock() else {
            // Fail closed if mutex poisoned
            return false;
        };
        let state = guard.entry(key).or_insert_with(|| BucketState {
            tokens: cap,
            last_refill_secs: now_secs,
        });
        let elapsed = (now_secs - state.last_refill_secs).max(0.0);
        if elapsed > 0.0 && refill_per_sec > 0.0 {
            state.tokens = (state.tokens + elapsed * refill_per_sec).min(cap);
            state.last_refill_secs = now_secs;
        }
        if state.tokens >= 1.0 {
            state.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
