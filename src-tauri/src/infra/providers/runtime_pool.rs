use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::ChildStderr;

/// Default idle TTL before an unused persistent CLI/ACP subprocess is gracefully reaped.
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(300);

/// Default maximum number of simultaneously warm persistent CLI/ACP subprocesses across all rooms.
pub const DEFAULT_MAX_ENTRIES: usize = 12;

/// Maximum rolling stderr buffer retained per persistent subprocess (16 KiB tail).
pub const MAX_STDERR_RING_BYTES: usize = 16 * 1024;

/// Background idle-reaper cadence.
const REAPER_INTERVAL: Duration = Duration::from_secs(30);

/// Prefix identifying persistent slot-bound MCP & runtime keys (as opposed to ephemeral `turn_*` keys).
pub const PERSISTENT_SLOT_PREFIX: &str = "slot:";

/// Build the canonical persistent runtime & MCP slot key for a chat room member.
pub fn chat_slot_key(room_id: &str, agent_id: &str) -> String {
    format!("slot:chat:{room_id}:{agent_id}")
}

/// Whether `key` identifies a persistent slot that should stay dormant between turns.
pub fn is_persistent_slot_key(key: &str) -> bool {
    key.starts_with(PERSISTENT_SLOT_PREFIX)
}

/// Extract `(room_id, agent_id)` from a canonical `slot:chat:{room_id}:{agent_id}` key.
pub fn parse_chat_slot_key(slot_key: &str) -> Option<(String, String)> {
    let rest = slot_key.strip_prefix("slot:chat:")?;
    let (room_id, agent_id) = rest.split_once(':')?;
    if room_id.is_empty() || agent_id.is_empty() {
        return None;
    }
    Some((room_id.to_string(), agent_id.to_string()))
}

/// Deterministic 128-bit double FNV-1a fingerprint over length-prefixed slices.
/// Used to detect binary, CLI arg, cwd, env, or MCP allowlist changes without external hash crates.
pub fn compute_fingerprint(parts: &[&str]) -> String {
    const FNV_OFFSET_1: u64 = 0xcbf29ce484222325;
    const FNV_OFFSET_2: u64 = 0x84222325cbf29ce4;
    const FNV_PRIME: u64 = 0x100000001b3;

    let mut h1 = FNV_OFFSET_1;
    let mut h2 = FNV_OFFSET_2;
    for part in parts {
        let len_bytes = (part.len() as u64).to_le_bytes();
        for b in len_bytes {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(FNV_PRIME);
            h2 ^= b as u64;
            h2 = h2.wrapping_mul(FNV_PRIME);
        }
        for b in part.as_bytes() {
            h1 ^= *b as u64;
            h1 = h1.wrapping_mul(FNV_PRIME);
            h2 ^= (*b as u64).wrapping_add(0x9e);
            h2 = h2.wrapping_mul(FNV_PRIME);
        }
        h1 ^= 0xff;
        h1 = h1.wrapping_mul(FNV_PRIME);
        h2 ^= 0x55;
        h2 = h2.wrapping_mul(FNV_PRIME);
    }
    format!("{h1:016x}{h2:016x}")
}

/// Non-blocking bounded rolling stderr collector for long-lived child processes.
///
/// Unlike one-shot `tokio::spawn(read_to_end)` handles—which would deadlock if awaited while
/// a persistent child stays alive—`StderrRing` drains stderr continuously in the background
/// and lets callers snapshot or clear the tail without blocking. On ephemeral/failed teardown,
/// [`flush_after_exit`] awaits the reader briefly after the child exits so error logs are complete.
#[derive(Default)]
pub struct StderrRing {
    buf: Arc<StdMutex<String>>,
    reader_task: Option<tokio::task::JoinHandle<()>>,
}

impl StderrRing {
    /// Spawn a background reader draining `stderr` into a bounded [`MAX_STDERR_RING_BYTES`] tail.
    pub fn spawn(mut stderr: ChildStderr) -> Self {
        let buf = Arc::new(StdMutex::new(String::new()));
        let buf_clone = buf.clone();
        let handle = tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&chunk[..n]);
                        if let Ok(mut guard) = buf_clone.lock() {
                            guard.push_str(&text);
                            if guard.len() > MAX_STDERR_RING_BYTES {
                                let overflow = guard.len() - MAX_STDERR_RING_BYTES;
                                let mut cut = overflow;
                                while cut < guard.len() && !guard.is_char_boundary(cut) {
                                    cut += 1;
                                }
                                guard.drain(..cut);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            buf,
            reader_task: Some(handle),
        }
    }

    /// Snapshot the buffered stderr tail without blocking on EOF.
    pub fn snapshot(&self) -> String {
        self.buf
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Clear accumulated stderr before starting a fresh warm turn so prior-turn warnings do not leak.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.buf.lock() {
            guard.clear();
        }
    }

    /// Await reader completion briefly *after* the child process has exited or been killed,
    /// then return the captured stderr snapshot.
    pub async fn flush_after_exit(&mut self, timeout: Duration) -> String {
        if let Some(handle) = self.reader_task.take() {
            let _ = tokio::time::timeout(timeout, handle).await;
        }
        self.snapshot()
    }
}

/// Metadata tagging a pooled runtime slot for targeted room/agent/provider eviction.
#[derive(Debug, Clone, Default)]
pub struct RuntimeSlotMeta {
    pub slot_key: String,
    pub room_id: String,
    pub agent_id: String,
    pub provider_id: String,
}

impl RuntimeSlotMeta {
    pub fn from_slot(slot_key: &str, provider_id: &str) -> Self {
        let (room_id, agent_id) = parse_chat_slot_key(slot_key).unwrap_or_default();
        Self {
            slot_key: slot_key.to_string(),
            room_id,
            agent_id,
            provider_id: provider_id.to_ascii_lowercase(),
        }
    }
}

/// Transport-agnostic contract implemented by every persistent bidirectional CLI/ACP runtime
/// (`acp_client`, `codex_app_server`, `claude_control`).
pub trait PooledRuntime: Any + Send + 'static {
    /// Move into `Box<dyn Any + Send>` so [`PersistentRuntimePool::checkout`] can downcast cleanly.
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;

    /// Transport family label for diagnostics (`"acp"`, `"codex_app_server"`, `"claude_control"`).
    fn runtime_kind(&self) -> &'static str;

    /// Provider ID (`"agy"`, `"qodercli"`, `"codex"`, `"claude_code"`, etc.).
    fn provider_id(&self) -> &str;

    /// Configuration fingerprint (binary, args, cwd, env, MCP URL + allowlist, etc.).
    fn fingerprint(&self) -> &str;

    /// Provider-native session/thread ID currently bound inside this warm subprocess.
    fn session_id(&self) -> &str;

    /// Non-blocking liveness probe (`child.try_wait()` is `Ok(None)`).
    fn is_alive(&mut self) -> bool;

    /// Graceful async teardown executed when a runtime is evicted, expired, or shut down.
    /// Transports that need an explicit protocol goodbye (e.g. Codex `thread/unsubscribe`)
    /// override this; the default drops the runtime so `kill_on_drop(true)` terminates the child.
    fn shutdown_graceful(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            drop(self);
        })
    }
}

struct PoolEntry {
    meta: RuntimeSlotMeta,
    runtime: Box<dyn PooledRuntime>,
    last_used: Instant,
}

/// Callback invoked whenever a slot is genuinely evicted from the pool (TTL, LRU, room/agent/provider
/// eviction, or shutdown) — e.g. to drop a dormant slot entry from `OnePlatformMcpServer`.
pub type SlotEvictHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Unified persistent subprocess pool shared across ACP (`agy`/`qodercli`/`acp`), Codex `app-server`,
/// and Claude `stream-json` control transports.
///
/// Design invariants:
/// 1. **Ownership checkout**: `checkout()` moves the runtime *out* of the pool map for the duration of
///    a turn. No mutex is ever held across I/O, and if a turn is aborted mid-flight the owned runtime
///    is dropped immediately (`kill_on_drop(true)`) so corrupted/unread stdio frames never re-enter.
/// 2. **Clean checkin only**: callers call `checkin()` strictly after a healthy completed turn.
/// 3. **Bounded resources**: LRU cap (`max_entries`) + periodic idle TTL reaper (`idle_ttl`).
pub struct PersistentRuntimePool {
    entries: StdMutex<HashMap<String, PoolEntry>>,
    idle_ttl: Duration,
    max_entries: usize,
    on_slot_evict: OnceLock<SlotEvictHook>,
    runtime_handle: OnceLock<tokio::runtime::Handle>,
    reaper_started: AtomicBool,
}

impl Default for PersistentRuntimePool {
    fn default() -> Self {
        Self::new()
    }
}

impl PersistentRuntimePool {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_IDLE_TTL, DEFAULT_MAX_ENTRIES)
    }

    pub fn with_limits(idle_ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: StdMutex::new(HashMap::new()),
            idle_ttl,
            max_entries: max_entries.max(1),
            on_slot_evict: OnceLock::new(),
            runtime_handle: OnceLock::new(),
            reaper_started: AtomicBool::new(false),
        }
    }

    pub fn set_slot_evict_hook(&self, hook: SlotEvictHook) {
        let _ = self.on_slot_evict.set(hook);
    }

    fn capture_tokio_handle(&self) {
        if self.runtime_handle.get().is_none() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let _ = self.runtime_handle.set(handle);
            }
        }
    }

    /// Start the periodic idle-TTL reaper once. Safe to call multiple times or before a Tokio runtime
    /// exists (it binds lazily when called from an async context or via [`start_reaper_on`]).
    pub fn start_reaper(self: &Arc<Self>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            self.start_reaper_on(handle);
        }
    }

    /// Start the periodic idle-TTL reaper on an explicit Tokio runtime handle.
    pub fn start_reaper_on(self: &Arc<Self>, handle: tokio::runtime::Handle) {
        let _ = self.runtime_handle.set(handle.clone());
        if self
            .reaper_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            let mut ticker = tokio::time::interval(REAPER_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await; // skip immediate tick
            loop {
                ticker.tick().await;
                let Some(pool) = weak.upgrade() else {
                    break;
                };
                let reaped = pool.evict_idle_expired();
                if reaped > 0 {
                    tracing::info!(
                        "[runtime_pool] reaped {} idle runtime(s) (remaining={})",
                        reaped,
                        pool.len()
                    );
                }
            }
        });
    }

    pub fn len(&self) -> usize {
        self.entries.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains_slot(&self, slot_key: &str) -> bool {
        self.entries
            .lock()
            .map(|m| m.contains_key(slot_key))
            .unwrap_or(false)
    }

    /// Attempt to check out a warm runtime matching `(slot_key, expected_fingerprint, expected_session_id)`.
    ///
    /// Moves ownership out of the pool on hit. If an entry exists at `slot_key` but is dead,
    /// expired, mismatched in fingerprint/session/type, or caller requested a fresh session
    /// (`expected_session_id` is empty), the stale runtime is evicted and torn down asynchronously
    /// without invoking the MCP slot-evict hook (because the caller holds the slot's active turn).
    pub fn checkout<T: PooledRuntime>(
        &self,
        slot_key: &str,
        expected_fingerprint: &str,
        expected_session_id: &str,
    ) -> Option<Box<T>> {
        self.capture_tokio_handle();
        let mut entry = {
            let mut map = self.entries.lock().ok()?;
            map.remove(slot_key)?
        };

        let expected_sid = expected_session_id.trim();
        let reason: Option<&'static str> = if expected_sid.is_empty() {
            Some("fresh_session_requested")
        } else if entry.last_used.elapsed() > self.idle_ttl {
            Some("idle_ttl_expired")
        } else if !entry.runtime.is_alive() {
            Some("process_exited")
        } else if entry.runtime.fingerprint() != expected_fingerprint {
            Some("fingerprint_changed")
        } else if entry.runtime.session_id().trim() != expected_sid {
            Some("session_id_changed")
        } else {
            None
        };

        if let Some(why) = reason {
            tracing::info!(
                "[runtime_pool] MISS slot={} kind={} provider={} reason={}",
                slot_key,
                entry.runtime.runtime_kind(),
                entry.runtime.provider_id(),
                why
            );
            self.spawn_teardown(entry.runtime);
            return None;
        }

        let kind = entry.runtime.runtime_kind();
        let prov = entry.runtime.provider_id().to_string();
        match entry.runtime.into_any().downcast::<T>() {
            Ok(typed) => {
                tracing::info!(
                    "[runtime_pool] HIT slot={} kind={} provider={} session={}",
                    slot_key,
                    kind,
                    prov,
                    expected_sid
                );
                Some(typed)
            }
            Err(_) => {
                tracing::info!(
                    "[runtime_pool] MISS slot={} kind={} provider={} reason=transport_type_changed",
                    slot_key,
                    kind,
                    prov
                );
                None
            }
        }
    }

    /// Return a healthy runtime to the pool after a cleanly completed turn.
    /// Enforces LRU eviction if the pool exceeds `max_entries`.
    pub fn checkin<T: PooledRuntime>(&self, mut meta: RuntimeSlotMeta, mut runtime: Box<T>) {
        self.capture_tokio_handle();
        let slot_key = meta.slot_key.trim().to_string();
        if slot_key.is_empty() || runtime.session_id().trim().is_empty() || !runtime.is_alive() {
            self.spawn_teardown(runtime);
            return;
        }
        if meta.room_id.is_empty() || meta.agent_id.is_empty() {
            if let Some((rid, aid)) = parse_chat_slot_key(&slot_key) {
                if meta.room_id.is_empty() {
                    meta.room_id = rid;
                }
                if meta.agent_id.is_empty() {
                    meta.agent_id = aid;
                }
            }
        }
        if meta.provider_id.is_empty() {
            meta.provider_id = runtime.provider_id().to_ascii_lowercase();
        } else {
            meta.provider_id = meta.provider_id.to_ascii_lowercase();
        }
        meta.slot_key = slot_key.clone();

        let kind = runtime.runtime_kind();
        let prov = runtime.provider_id().to_string();
        let sid = runtime.session_id().to_string();

        let mut replaced: Option<Box<dyn PooledRuntime>> = None;
        let mut lru_evicted: Vec<(String, Box<dyn PooledRuntime>)> = Vec::new();
        if let Ok(mut map) = self.entries.lock() {
            if let Some(old) = map.insert(
                slot_key.clone(),
                PoolEntry {
                    meta,
                    runtime,
                    last_used: Instant::now(),
                },
            ) {
                replaced = Some(old.runtime);
            }
            while map.len() > self.max_entries {
                let oldest_key = map
                    .iter()
                    .filter(|(k, _)| k.as_str() != slot_key.as_str())
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone());
                let Some(evict_key) = oldest_key else {
                    break;
                };
                if let Some(evicted) = map.remove(&evict_key) {
                    lru_evicted.push((evict_key, evicted.runtime));
                }
            }
        }

        if let Some(old_rt) = replaced {
            self.spawn_teardown(old_rt);
        }
        for (evicted_key, evicted_rt) in lru_evicted {
            tracing::info!(
                "[runtime_pool] LRU evict slot={} kind={} provider={}",
                evicted_key,
                evicted_rt.runtime_kind(),
                evicted_rt.provider_id()
            );
            self.notify_slot_evicted(&evicted_key);
            self.spawn_teardown(evicted_rt);
        }

        tracing::info!(
            "[runtime_pool] CHECKIN slot={} kind={} provider={} session={} pool_size={}",
            slot_key,
            kind,
            prov,
            sid,
            self.len()
        );
    }

    /// Evict a single runtime slot (e.g. session reset, member removed, rollover).
    pub fn evict_slot(&self, slot_key: &str) -> usize {
        let removed = self
            .entries
            .lock()
            .ok()
            .and_then(|mut map| map.remove(slot_key));
        self.notify_slot_evicted(slot_key);
        if let Some(entry) = removed {
            tracing::info!(
                "[runtime_pool] evict_slot slot={} kind={} provider={}",
                slot_key,
                entry.runtime.runtime_kind(),
                entry.runtime.provider_id()
            );
            self.spawn_teardown(entry.runtime);
            1
        } else {
            0
        }
    }

    /// Evict all pooled runtimes belonging to `room_id` (room update/cwd change, delete, dissolve).
    pub fn evict_room(&self, room_id: &str) -> usize {
        self.evict_matching("evict_room", |e| e.meta.room_id == room_id)
    }

    /// Evict all pooled runtimes belonging to `agent_id` (agent config/model/provider edit or delete).
    pub fn evict_agent(&self, agent_id: &str) -> usize {
        self.evict_matching("evict_agent", |e| e.meta.agent_id == agent_id)
    }

    /// Evict all pooled runtimes belonging to `provider_id` (provider binary/env config saved).
    pub fn evict_provider(&self, provider_id: &str) -> usize {
        let target = provider_id.to_ascii_lowercase();
        self.evict_matching("evict_provider", |e| {
            e.meta.provider_id.eq_ignore_ascii_case(&target)
                || e.runtime.provider_id().eq_ignore_ascii_case(&target)
        })
    }

    /// Evict any entry that has exceeded `idle_ttl` or whose underlying subprocess has already exited.
    pub fn evict_idle_expired(&self) -> usize {
        let ttl = self.idle_ttl;
        let mut evicted: Vec<(String, Box<dyn PooledRuntime>)> = Vec::new();
        if let Ok(mut map) = self.entries.lock() {
            let stale_keys: Vec<String> = map
                .iter_mut()
                .filter_map(|(k, entry)| {
                    if entry.last_used.elapsed() >= ttl || !entry.runtime.is_alive() {
                        Some(k.clone())
                    } else {
                        None
                    }
                })
                .collect();
            for key in stale_keys {
                if let Some(entry) = map.remove(&key) {
                    evicted.push((key, entry.runtime));
                }
            }
        }
        let count = evicted.len();
        for (key, rt) in evicted {
            self.notify_slot_evicted(&key);
            self.spawn_teardown(rt);
        }
        count
    }

    /// Gracefully tear down all pooled runtimes asynchronously.
    pub async fn shutdown_all(&self) {
        let drained = self.drain_all();
        if drained.is_empty() {
            return;
        }
        tracing::info!("[runtime_pool] shutting down {} pooled runtime(s)", drained.len());
        let mut joins = Vec::with_capacity(drained.len());
        for (key, rt) in drained {
            self.notify_slot_evicted(&key);
            joins.push(tokio::spawn(async move {
                rt.shutdown_graceful().await;
            }));
        }
        for j in joins {
            let _ = j.await;
        }
    }

    /// Blocking teardown invoked on `tauri::RunEvent::Exit` (main thread) with a bounded deadline.
    pub fn shutdown_all_blocking(&self) {
        let drained = self.drain_all();
        if drained.is_empty() {
            return;
        }
        tracing::info!(
            "[runtime_pool] shutdown_all_blocking draining {} pooled runtime(s)",
            drained.len()
        );
        for (key, _) in &drained {
            self.notify_slot_evicted(key);
        }
        if tokio::runtime::Handle::try_current().is_err() {
            if let Some(handle) = self.runtime_handle.get() {
                let _ = handle.block_on(async move {
                    let _ = tokio::time::timeout(Duration::from_millis(1200), async move {
                        let mut joins = Vec::with_capacity(drained.len());
                        for (_, rt) in drained {
                            joins.push(tokio::spawn(async move {
                                rt.shutdown_graceful().await;
                            }));
                        }
                        for j in joins {
                            let _ = j.await;
                        }
                    })
                    .await;
                });
                return;
            }
        }
        // Fallback (already inside a Tokio thread or no handle captured): drop directly so
        // `kill_on_drop(true)` terminates all child processes immediately without deadlocking.
        drop(drained);
    }

    fn drain_all(&self) -> Vec<(String, Box<dyn PooledRuntime>)> {
        let Ok(mut map) = self.entries.lock() else {
            return Vec::new();
        };
        map.drain().map(|(k, e)| (k, e.runtime)).collect()
    }

    fn evict_matching<F>(&self, op: &str, pred: F) -> usize
    where
        F: Fn(&PoolEntry) -> bool,
    {
        let mut evicted: Vec<(String, Box<dyn PooledRuntime>)> = Vec::new();
        if let Ok(mut map) = self.entries.lock() {
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| pred(e))
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                if let Some(entry) = map.remove(&key) {
                    evicted.push((key, entry.runtime));
                }
            }
        }
        let count = evicted.len();
        for (key, rt) in evicted {
            tracing::info!(
                "[runtime_pool] {} slot={} kind={} provider={}",
                op,
                key,
                rt.runtime_kind(),
                rt.provider_id()
            );
            self.notify_slot_evicted(&key);
            self.spawn_teardown(rt);
        }
        count
    }

    fn notify_slot_evicted(&self, slot_key: &str) {
        if let Some(hook) = self.on_slot_evict.get() {
            hook(slot_key);
        }
    }

    fn spawn_teardown(&self, rt: Box<dyn PooledRuntime>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                rt.shutdown_graceful().await;
            });
        } else if let Some(handle) = self.runtime_handle.get() {
            handle.spawn(async move {
                rt.shutdown_graceful().await;
            });
        } else {
            drop(rt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeRuntime {
        provider: String,
        fp: String,
        sid: String,
        alive: Arc<AtomicBool>,
        shutdowns: Arc<AtomicUsize>,
    }

    impl PooledRuntime for FakeRuntime {
        fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
            self
        }

        fn runtime_kind(&self) -> &'static str {
            "fake"
        }

        fn provider_id(&self) -> &str {
            &self.provider
        }

        fn fingerprint(&self) -> &str {
            &self.fp
        }

        fn session_id(&self) -> &str {
            &self.sid
        }

        fn is_alive(&mut self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }

        fn shutdown_graceful(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            let counter = self.shutdowns.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
            })
        }
    }

    fn make_fake(
        provider: &str,
        fp: &str,
        sid: &str,
        alive: Arc<AtomicBool>,
        shutdowns: Arc<AtomicUsize>,
    ) -> Box<FakeRuntime> {
        Box::new(FakeRuntime {
            provider: provider.to_string(),
            fp: fp.to_string(),
            sid: sid.to_string(),
            alive,
            shutdowns,
        })
    }

    #[test]
    fn fingerprint_distinguishes_boundaries() {
        assert_ne!(
            compute_fingerprint(&["ab", "c"]),
            compute_fingerprint(&["a", "bc"])
        );
        assert_eq!(
            compute_fingerprint(&["agy", "--stdio", "/tmp"]),
            compute_fingerprint(&["agy", "--stdio", "/tmp"])
        );
    }

    #[test]
    fn parse_chat_slot_key_round_trips() {
        let key = chat_slot_key("rm_123", "ag_456");
        assert!(is_persistent_slot_key(&key));
        assert_eq!(
            parse_chat_slot_key(&key),
            Some(("rm_123".to_string(), "ag_456".to_string()))
        );
        assert!(!is_persistent_slot_key("turn_abc"));
        assert_eq!(parse_chat_slot_key("turn_abc"), None);
    }

    #[tokio::test]
    async fn pool_checkout_hit_mismatch_dead_and_fresh_session() {
        let pool = PersistentRuntimePool::with_limits(Duration::from_secs(60), 4);
        let alive = Arc::new(AtomicBool::new(true));
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let slot = chat_slot_key("rm_1", "ag_1");

        // Checkin + exact hit
        pool.checkin(
            RuntimeSlotMeta::from_slot(&slot, "agy"),
            make_fake("agy", "fp1", "sess_1", alive.clone(), shutdowns.clone()),
        );
        assert_eq!(pool.len(), 1);
        let hit = pool.checkout::<FakeRuntime>(&slot, "fp1", "sess_1");
        assert!(hit.is_some());
        assert_eq!(pool.len(), 0);

        // Return and verify fingerprint mismatch evicts and tears down
        pool.checkin(RuntimeSlotMeta::from_slot(&slot, "agy"), hit.unwrap());
        assert!(pool.checkout::<FakeRuntime>(&slot, "fp2", "sess_1").is_none());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);

        // Fresh session request (`""`) evicts existing warm runtime
        pool.checkin(
            RuntimeSlotMeta::from_slot(&slot, "agy"),
            make_fake("agy", "fp2", "sess_1", alive.clone(), shutdowns.clone()),
        );
        assert!(pool.checkout::<FakeRuntime>(&slot, "fp2", "").is_none());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(shutdowns.load(Ordering::SeqCst), 2);

        // Dead process rejected on checkout
        pool.checkin(
            RuntimeSlotMeta::from_slot(&slot, "agy"),
            make_fake("agy", "fp2", "sess_2", alive.clone(), shutdowns.clone()),
        );
        alive.store(false, Ordering::SeqCst);
        assert!(pool.checkout::<FakeRuntime>(&slot, "fp2", "sess_2").is_none());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(shutdowns.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn pool_lru_ttl_and_targeted_evictions() {
        let pool = PersistentRuntimePool::with_limits(Duration::from_millis(60), 2);
        let alive = Arc::new(AtomicBool::new(true));
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let evicted_slots = Arc::new(StdMutex::new(Vec::<String>::new()));
        let evicted_clone = evicted_slots.clone();
        pool.set_slot_evict_hook(Arc::new(move |key| {
            evicted_clone.lock().unwrap().push(key.to_string());
        }));

        let s1 = chat_slot_key("rm_1", "ag_1");
        let s2 = chat_slot_key("rm_1", "ag_2");
        let s3 = chat_slot_key("rm_2", "ag_1");

        pool.checkin(
            RuntimeSlotMeta::from_slot(&s1, "agy"),
            make_fake("agy", "fp", "s1", alive.clone(), shutdowns.clone()),
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
        pool.checkin(
            RuntimeSlotMeta::from_slot(&s2, "codex"),
            make_fake("codex", "fp", "s2", alive.clone(), shutdowns.clone()),
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
        // Third checkin exceeds cap=2 -> evicts oldest (s1)
        pool.checkin(
            RuntimeSlotMeta::from_slot(&s3, "claude_code"),
            make_fake("claude_code", "fp", "s3", alive.clone(), shutdowns.clone()),
        );
        assert_eq!(pool.len(), 2);
        assert!(!pool.contains_slot(&s1));
        assert!(pool.contains_slot(&s2));
        assert!(pool.contains_slot(&s3));
        assert!(evicted_slots.lock().unwrap().contains(&s1));

        // Evict by provider ("codex") removes s2 only
        assert_eq!(pool.evict_provider("codex"), 1);
        assert!(!pool.contains_slot(&s2));
        assert!(pool.contains_slot(&s3));

        // Idle TTL expires s3
        tokio::time::sleep(Duration::from_millis(75)).await;
        assert_eq!(pool.evict_idle_expired(), 1);
        assert!(pool.is_empty());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(shutdowns.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn pool_evict_room_and_agent() {
        let pool = PersistentRuntimePool::with_limits(Duration::from_secs(60), 8);
        let alive = Arc::new(AtomicBool::new(true));
        let shutdowns = Arc::new(AtomicUsize::new(0));

        for (r, a, p) in [
            ("rm_a", "ag_1", "agy"),
            ("rm_a", "ag_2", "codex"),
            ("rm_b", "ag_1", "agy"),
            ("rm_b", "ag_3", "claude_code"),
        ] {
            let slot = chat_slot_key(r, a);
            pool.checkin(
                RuntimeSlotMeta::from_slot(&slot, p),
                make_fake(p, "fp", "sid", alive.clone(), shutdowns.clone()),
            );
        }
        assert_eq!(pool.len(), 4);
        assert_eq!(pool.evict_room("rm_a"), 2);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.evict_agent("ag_1"), 1);
        assert_eq!(pool.len(), 1);
        pool.shutdown_all().await;
        assert!(pool.is_empty());
        assert_eq!(shutdowns.load(Ordering::SeqCst), 4);
    }
}
