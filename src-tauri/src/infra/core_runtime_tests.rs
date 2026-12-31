use super::*;
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};
use crate::infra::maintenance::rules::stale_work_sandboxes::StaleWorkSandboxesRule;
use crate::infra::remote::core_discovery::read_core_discovery;
use crate::infra::remote::local_channel;
use rusqlite::params;
use tempfile::TempDir;

fn test_config(data_dir: PathBuf) -> CoreRuntimeConfig {
    CoreRuntimeConfig {
        data_dir,
        allow_legacy_migration: false,
        bind_host: "127.0.0.1".to_string(),
        preferred_port: 0,
        fallback_ephemeral: true,
        dist_dir: None,
        node_name_override: Some("CoreTestHost".to_string()),
        start_background_daemons: true,
        enable_local_warmup: false,
        open_self_memo_on_boot: false,
    }
}

#[tokio::test]
async fn core_runtime_breaks_all_arc_cycles_closes_sqlite_cleanly_and_supports_exclusive_backup() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("core_data");

    // Round 1: Boot full CoreRuntime with background daemons, verify discovery + handshake +
    // duplicate lock rejection + deterministic shutdown + zero Arc cycles + Database::try_close().
    let rt1 = CoreRuntimeBuilder::start(test_config(data_dir.clone()))
        .await
        .expect("round 1 start");

    let rec = read_core_discovery(&rt1.paths.runtime_dir).expect("core.json present");
    assert!(rec.admin_token.is_empty(), "core.json must never persist raw admin secrets");
    assert_eq!(rec.local_endpoint, rt1.local_endpoint);

    // Concurrent second CoreRuntime on the same data_dir MUST fail cleanly with core.lock_held
    // BEFORE touching SQLite or binding ports (A01 / A216).
    let dup_err = match CoreRuntimeBuilder::start(test_config(data_dir.clone())).await {
        Ok(_) => panic!("second CoreRuntime on same data_dir must be rejected"),
        Err(e) => e,
    };
    assert_eq!(dup_err.code, "core.lock_held");

    // Protected Local Channel handshake succeeds and mints a working one_loc_* token.
    let hs = local_channel::handshake(&rt1.local_endpoint, Some(&data_dir), "TestDesktop")
        .await
        .expect("local handshake");
    assert_eq!(hs.boot_instance, rt1.boot_instance);
    assert!(hs.session_token.starts_with("one_loc_"));

    let probes1 = rt1.drop_probes();
    let db_path = rt1.paths.db_path.clone();
    let runtime_dir = rt1.paths.runtime_dir.clone();

    rt1.shutdown()
        .await
        .expect("round 1 shutdown must deterministically drain tasks & try_close SQLite");
    assert!(
        probes1.all_dropped(),
        "N-P1-01: all Weak probes (platform_mcp, handoff_sink, work_bridge, execution, remote_dispatcher, auth) must be dropped"
    );
    assert!(
        read_core_discovery(&runtime_dir).is_none(),
        "core.json must be removed on clean shutdown"
    );

    // Exclusive maintenance backup succeeds immediately after shutdown (T-P0-05 / A280).
    let backup_dst = tmp.path().join("backups").join("one_maintenance.sqlite3");
    run_exclusive_maintenance_backup(&db_path, &backup_dst)
        .expect("exclusive maintenance backup must succeed");
    assert!(backup_dst.is_file());

    // Round 2: Re-acquire DirectoryLock & boot cleanly again on the exact same data_dir!
    let rt2 = CoreRuntimeBuilder::start(test_config(data_dir.clone()))
        .await
        .expect("round 2 start after clean shutdown");
    assert_ne!(rt2.boot_instance, hs.boot_instance);
    let probes2 = rt2.drop_probes();
    rt2.shutdown()
        .await
        .expect("round 2 shutdown must also try_close SQLite cleanly");
    assert!(probes2.all_dropped(), "round 2 must also leave zero leaked Arc cycles");
}

#[tokio::test]
async fn stale_work_sandboxes_protects_dissolved_room_orders_and_inflight_operations() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("sandbox_guard");
    let paths = AppPaths::from_data_dir(data_dir);
    paths.ensure_dirs().expect("ensure dirs");
    let db = Database::open(&paths.db_path).expect("open db");

    // Seed:
    // 1. A DISSOLVED room whose work order is still `running` (unit_dissolved_active) -> MUST BE PROTECTED!
    // 2. A DELIVERED work order whose `execution_operations` row is still `pending` (unit_inflight_op) -> MUST BE PROTECTED!
    // 3. A genuinely stale DELIVERED work order with no active attempts or operations (unit_stale_safe) -> SHOULD BE RECLAIMED!
    {
        let conn = db.lock();
        conn.execute(
            "INSERT INTO rooms (id, name, space_id, dissolved_at, created_at, updated_at)
             VALUES ('room_dissolved', 'Dissolved Room', 'space_default', 50.0, 1.0, 50.0)",
            [],
        )
        .unwrap();
        for (oid, room_id, status) in [
            ("order_dissolved", "room_dissolved", "running"),
            ("order_inflight_op", "", "delivered"),
            ("order_stale", "", "delivered"),
        ] {
            conn.execute(
                "INSERT INTO work_orders (id, space_id, title, brief, status, source_room_id, created_at, updated_at)
                 VALUES (?1, 'space_default', ?1, 'brief', ?2, ?3, 1.0, 1.0)",
                params![oid, status, room_id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO work_stages (id, order_id, stage_index, title, stage_kind, status, created_at, updated_at)
                 VALUES (?1, ?2, 0, 'S0', 'produce', 'running', 1.0, 1.0)",
                params![format!("stage_{oid}"), oid],
            )
            .unwrap();
        }
        for (uid, oid) in [
            ("unit_dissolved_active", "order_dissolved"),
            ("unit_inflight_op", "order_inflight_op"),
            ("unit_stale_safe", "order_stale"),
        ] {
            conn.execute(
                "INSERT INTO work_units (id, order_id, stage_id, agent_id, title, brief_override, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'agent_1', ?1, 'do', 'running', 1.0, 1.0)",
                params![uid, oid, format!("stage_{oid}")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO execution_operations
             (operation_id, space_id, owner_kind, owner_id, operation_key, handler, target_kind, target_id, input_json, status, revision, created_at, updated_at)
             VALUES ('op_deliver_1', 'space_default', 'work_order', 'order_inflight_op', 'k1', 'work.deliver', 'work_unit', 'unit_inflight_op', '{}', 'pending', 1, 1.0, 1.0)",
            [],
        )
        .unwrap();
    }

    let proj = paths.sandboxes_dir.join("proj_x");
    let dir_dissolved = proj.join("unit_dissolved_active");
    let dir_inflight = proj.join("unit_inflight_op");
    let dir_stale = proj.join("unit_stale_safe");
    for d in [&dir_dissolved, &dir_inflight, &dir_stale] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("artifact.txt"), "data").unwrap();
    }

    let protected = crate::infra::sqlite::work_repo::WorkRepo::new(db.clone())
        .active_unit_ids_checked()
        .expect("active_unit_ids_checked must execute cleanly against real P0 schema");
    assert!(protected.contains("unit_dissolved_active"));
    assert!(protected.contains("unit_inflight_op"));
    assert!(!protected.contains("unit_stale_safe"));

    let ctx = MaintenanceContext {
        paths: &paths,
        db: &db,
        log_retention_days: 7,
        orphan_grace_secs: 0,
        temp_grace_secs: 0,
        user_avatar_url: "",
        active_transfers: false,
        sandbox_unit_footprints: None,
    };
    let rule = StaleWorkSandboxesRule;
    let outcome = rule.clean(&ctx);
    assert_eq!(outcome.removed_count, 1, "only unit_stale_safe should be reclaimed");
    assert!(
        dir_dissolved.exists(),
        "P1-3: dissolved room's active work unit sandbox must NOT be deleted"
    );
    assert!(
        dir_inflight.exists(),
        "P1-3: unit with pending execution_operation must NOT be deleted"
    );
    assert!(
        !dir_stale.exists(),
        "genuinely stale delivered sandbox should be reclaimed"
    );
}
