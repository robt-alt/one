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
