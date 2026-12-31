use super::*;
use crate::infra::sqlite::Database;
use crate::shared::paths::AppPaths;
use rusqlite::params;
use std::net::{IpAddr, Ipv4Addr};
use tempfile::TempDir;

struct TestGateway {
    _tmp: TempDir,
    state: Arc<GatewayState>,
}

fn build_test_gateway() -> TestGateway {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let paths = AppPaths::from_data_dir(data_dir);
    paths.ensure_dirs().expect("ensure dirs");
    let db = Database::open(&paths.db_path).expect("open db");
    let ws_bus = BroadcastEventBus::with_db(db.clone());
    let event_bus: Arc<dyn crate::shared::events::EventBus> = Arc::new(ws_bus.clone());
    let services = AppServices::new(paths.clone(), db.clone(), event_bus.clone());
    let auth = Arc::new(RemoteAuthManager::new(
        db.clone(),
        "node_test".to_string(),
        "Test Host".to_string(),
    ));
    let tunnel = ManagedTunnelManager::new(db.clone(), paths.runtime_dir.clone(), event_bus.clone());
    let node_hub = NodeHub::new(
        db,
        "node_test".to_string(),
        "Test Host".to_string(),
        event_bus.clone(),
    );
    let edge_worker = ManagedEdgeWorker::new(services.clone(), event_bus);

    let state = Arc::new(GatewayState {
        services,
        auth,
        ws_bus,
        tunnel,
        node_hub,
        edge_worker,
        dist_dir: None,
        port: 18765,
        allowed_origins: vec!["https://trusted.one.example".to_string()],
    });

    TestGateway { _tmp: tmp, state }
}

async fn dispatch_in_process(
    state: &Arc<GatewayState>,
    peer: SocketAddr,
    method: &str,
    target: &str,
    raw_headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let mut headers = HashMap::new();
    headers.insert("host".to_string(), format!("127.0.0.1:{}", state.port));
    for (k, v) in raw_headers {
        headers.insert(k.to_ascii_lowercase(), (*v).to_string());
    }
    let req = ParsedHttpRequest {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body: body.as_bytes().to_vec(),
        keep_alive: false,
    };
    let (path, query) = split_target(&req.target);
    let origin_decision = evaluate_origin(
        req.headers.get("origin").map(String::as_str),
        req.headers.get("host").map(String::as_str),
        req.headers.get("x-forwarded-proto").map(String::as_str),
        state.tunnel.active_public_url().as_deref(),
        &state.allowed_origins,
        state.port,
    );
    let resp = route_http_request(&req, peer, path, query, &origin_decision, state).await;
    let head = format_http_response_head(&resp, false, &origin_decision);
    let body_str = String::from_utf8_lossy(&resp.body).into_owned();
    (resp.status.as_u16(), head, body_str)
}

fn loopback_peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 51234)
}

fn remote_peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), 51234)
}

fn pair_ordinary_device(auth: &RemoteAuthManager, name: &str) -> (String, String) {
    let offer = auth.create_pairing_offer("http://127.0.0.1:18765");
    let paired = auth
        .exchange_pairing_code(&offer.pairing_code, name)
        .expect("pair device");
    (paired.device_id, paired.device_token)
}

#[tokio::test]
async fn uploads_require_auth_enforce_space_scope_and_reject_symlinks() {
    let gw = build_test_gateway();

    // Seed space A, space B, and a room in space A referencing secret_a.txt
    {
        let conn = gw.state.services.db.lock();
        conn.execute(
            "INSERT OR IGNORE INTO spaces (id, name, description, color, sort_order, created_at, updated_at)
             VALUES ('sp_a', 'Space A', '', '#000', 1, 1.0, 1.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO spaces (id, name, description, color, sort_order, created_at, updated_at)
             VALUES ('sp_b', 'Space B', '', '#000', 2, 1.0, 1.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO rooms (id, name, space_id, created_at, updated_at)
             VALUES ('room_a', 'Room A', 'sp_a', 1.0, 1.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (room_id, sender_type, sender_id, sender_name, content, attachments_json, created_at)
             VALUES ('room_a', 'user', 'owner', 'Owner', 'see file', ?1, 1.0)",
            params![r#"[{"url":"/api/uploads/secret_a.txt","name":"secret_a.txt"}]"#],
        )
        .unwrap();
    }
    let file_path = gw.state.services.paths.uploads_dir.join("secret_a.txt");
    std::fs::write(&file_path, "confidential-a").expect("write upload");

    // 1. Unauthenticated request -> 401
    let (st, _, _) =
        dispatch_in_process(&gw.state, remote_peer(), "GET", "/api/uploads/secret_a.txt", &[], "")
            .await;
    assert_eq!(st, 401, "unauthenticated upload access must return 401");

    // 2. Paired device with Bearer header in authorized space A -> 200 + private, no-store
    let (dev_id, token) = pair_ordinary_device(&gw.state.auth, "Phone");
    let auth_hdr = format!("Bearer {token}");
    let (st, head, body) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/uploads/secret_a.txt",
        &[("Authorization", &auth_hdr), ("X-One-Space-Id", "sp_a")],
        "",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(body, "confidential-a");
    assert!(head.contains("Cache-Control: private, no-store"));

    // 3. Cross-space request for space B -> 403
    let (st, _, body) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/uploads/secret_a.txt",
        &[("Authorization", &auth_hdr), ("X-One-Space-Id", "sp_b")],
        "",
    )
    .await;
    assert_eq!(st, 403, "cross-space upload access must be denied");
    assert!(body.contains("remote.upload_scope_denied"));

    // 4. Path traversal -> 400
    let (st, _, _) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/uploads/..%2Fsecret.txt",
        &[("Authorization", &auth_hdr)],
        "",
    )
    .await;
    assert_eq!(st, 400, "path traversal must be rejected");

    // 5. Symlink inside uploads_dir pointing outside -> 403
    #[cfg(unix)]
    {
        let outside = gw._tmp.path().join("outside_secret.txt");
        std::fs::write(&outside, "outside-data").unwrap();
        let link = gw.state.services.paths.uploads_dir.join("escape_link.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let (st, _, _) = dispatch_in_process(
            &gw.state,
            remote_peer(),
            "GET",
            "/api/uploads/escape_link.txt",
            &[("Authorization", &auth_hdr)],
            "",
        )
        .await;
        assert_eq!(st, 403, "symlink inside uploads_dir must be rejected");
    }

    // 6. Deleted space ownership -> 403
    {
        let conn = gw.state.services.db.lock();
        conn.execute("DELETE FROM spaces WHERE id = 'sp_a'", [])
            .unwrap();
    }
    let (st, _, body) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/uploads/secret_a.txt",
        &[("Authorization", &auth_hdr), ("X-One-Space-Id", "sp_a")],
        "",
    )
    .await;
    assert_eq!(st, 403, "deleted space upload must be denied");
    assert!(body.contains("remote.upload_scope_denied"));

    // 7. Revoked device -> 401
    assert!(gw.state.auth.revoke_device(&dev_id).unwrap());
    let (st, _, _) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/uploads/secret_a.txt",
        &[("Authorization", &auth_hdr)],
        "",
    )
    .await;
    assert_eq!(st, 401, "revoked device must be rejected with 401");
}

#[tokio::test]
async fn remote_rpc_blocks_host_file_read_path_upload_and_os_launchers() {
    let gw = build_test_gateway();
    let (_dev_id, token) = pair_ordinary_device(&gw.state.auth, "RemoteWeb");
    let auth_hdr = format!("Bearer {token}");

    for (cmd, payload) in [
        ("cmd_read_local_file_preview", r#"{"href":"/etc/passwd"}"#),
        ("cmd_upload_file_path", r#"{"sourcePath":"/etc/passwd"}"#),
        ("cmd_open_link", r#"{"href":"https://example.com"}"#),
        ("cmd_open_work_externally", r#"{"orderId":"o1","unitId":"u1"}"#),
        ("cmd_launch_provider_login", r#"{"providerId":"codex"}"#),
        ("cmd_open_provider_docs", r#"{"providerId":"codex"}"#),
    ] {
        let (st, _, body) = dispatch_in_process(
            &gw.state,
            remote_peer(),
            "POST",
            &format!("/api/rpc/{cmd}"),
            &[("Authorization", &auth_hdr), ("Content-Type", "application/json")],
            payload,
        )
        .await;
        assert_eq!(
            st, 403,
            "{cmd} must be blocked over remote RPC with 403, got {body}"
        );
        assert!(
            body.contains("remote.local_only_command"),
            "unexpected body for {cmd}: {body}"
        );
    }
}

#[tokio::test]
async fn management_endpoints_reject_ordinary_paired_devices_and_non_loopback_and_allow_local_admin() {
    let gw = build_test_gateway();
    let (_dev_id, dev_token) = pair_ordinary_device(&gw.state.auth, "PairedPhone");
    let dev_auth = format!("Bearer {dev_token}");
    let admin_auth = format!("Bearer {}", gw.state.auth.local_admin_token());

    for (method, path, body) in [
        ("GET", "/api/tunnel/status", ""),
        ("POST", "/api/auth/pairing-offer", "{}"),
        ("GET", "/api/auth/devices", ""),
        ("GET", "/api/nodes", ""),
        ("GET", "/api/edge/status", ""),
    ] {
        // Unauthenticated -> 401
        let (st_unauth, _, _) =
            dispatch_in_process(&gw.state, remote_peer(), method, path, &[], body).await;
        assert_eq!(st_unauth, 401, "{method} {path} without auth must return 401");

        // Ordinary paired device -> 403 remote.admin_only
        let (st_dev, _, resp_body) = dispatch_in_process(
            &gw.state,
            remote_peer(),
            method,
            path,
            &[("Authorization", &dev_auth)],
            body,
        )
        .await;
        assert_eq!(
            st_dev, 403,
            "{method} {path} with ordinary device token must return 403, got {resp_body}"
        );
        assert!(resp_body.contains("remote.admin_only"));

        // Non-loopback peer even with local admin token -> rejected (401)
        let (st_non_loopback, _, _) = dispatch_in_process(
            &gw.state,
            remote_peer(),
            method,
            path,
            &[("Authorization", &admin_auth)],
            body,
        )
        .await;
        assert_eq!(
            st_non_loopback, 401,
            "{method} {path} from non-loopback must be rejected"
        );

        // Local loopback admin -> 200
        let (st_adm, _, _) = dispatch_in_process(
            &gw.state,
            loopback_peer(),
            method,
            path,
            &[("Authorization", &admin_auth)],
            body,
        )
        .await;
        assert_eq!(st_adm, 200, "{method} {path} with local loopback admin must succeed");
    }
}

#[tokio::test]
async fn cors_rejects_untrusted_browser_origins_and_echoes_allowed_origin_with_vary() {
    let gw = build_test_gateway();
    let (_dev_id, dev_token) = pair_ordinary_device(&gw.state.auth, "Web");
    let dev_auth = format!("Bearer {dev_token}");

    // 1. Untrusted Origin on OPTIONS preflight -> 403, Vary: Origin, NO Allow-Origin
    let (st, head, _) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "OPTIONS",
        "/api/rpc/cmd_list_spaces",
        &[("Origin", "https://evil.example")],
        "",
    )
    .await;
    assert_eq!(st, 403);
    assert!(head.contains("Vary: Origin"));
    assert!(!head.contains("Access-Control-Allow-Origin"));

    // 2. Untrusted Origin on actual API POST -> 403
    let (st, head, body) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "POST",
        "/api/rpc/cmd_list_spaces",
        &[
            ("Origin", "https://evil.example"),
            ("Authorization", &dev_auth),
            ("Content-Type", "application/json"),
        ],
        "{}",
    )
    .await;
    assert_eq!(st, 403);
    assert!(body.contains("remote.origin_forbidden"));
    assert!(!head.contains("Access-Control-Allow-Origin"));

    // 3. Untrusted Origin evaluation for WebSocket upgrade -> Denied
    assert_eq!(
        evaluate_origin(
            Some("https://evil.example"),
            Some("127.0.0.1:18765"),
            None,
            None,
            &gw.state.allowed_origins,
            gw.state.port,
        ),
        OriginDecision::Denied
    );

    // 4. Allowed configured origin -> 204 with exact Origin echo + Vary: Origin (never `*`)
    let (st, head, _) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "OPTIONS",
        "/api/health",
        &[("Origin", "https://trusted.one.example")],
        "",
    )
    .await;
    assert_eq!(st, 204);
    assert!(head.contains("Access-Control-Allow-Origin: https://trusted.one.example"));
    assert!(head.contains("Vary: Origin"));
    assert!(!head.contains("Access-Control-Allow-Origin: *"));
}

#[tokio::test]
async fn d91_multi_client_space_isolation_ws_filter_and_space_delete_cascade() {
    use crate::domain::room::CreateRoomInput;
    use crate::domain::space::{CreateSpaceInput, DEFAULT_SPACE_ID};
    use crate::domain::workspace::CreateWorkspaceInput;
    use crate::infra::sqlite::space_repo::SpaceRepo;
    use crate::infra::sqlite::workspace_repo::WorkspaceRepo;
    use crate::shared::events::{DomainEvent, EventBus};

    let gw = build_test_gateway();
    let (_dev_id, dev_token) = pair_ordinary_device(&gw.state.auth, "RemoteLaptop");
    let dev_auth = format!("Bearer {dev_token}");

    // Create a second space B while host global active_space_id remains DEFAULT_SPACE_ID.
    let space_b = gw
        .state
        .services
        .spaces
        .create(&CreateSpaceInput {
            name: "Space B".into(),
            description: "Isolated workspace".into(),
            color: "#10b981".into(),
            icon: "B".into(),
            default_cwd: String::new(),
        })
        .expect("create space B");

    let ws_repo = WorkspaceRepo::new(gw.state.services.db.clone());
    let ws_a = ws_repo
        .create_in_space(
            DEFAULT_SPACE_ID,
            &CreateWorkspaceInput {
                name: "Workspace-A".into(),
                cwd: gw._tmp.path().join("ws_a").to_string_lossy().into_owned(),
                ..Default::default()
            },
            "",
        )
        .expect("ws_a");
    let ws_b = ws_repo
        .create_in_space(
            &space_b.id,
            &CreateWorkspaceInput {
                name: "Workspace-B".into(),
                cwd: gw._tmp.path().join("ws_b").to_string_lossy().into_owned(),
                ..Default::default()
            },
            "",
        )
        .expect("ws_b");

    // 1. Remote client switches to Space B -> returns Space B snapshot WITHOUT mutating host global active_space_id.
    let (st_sw, _, body_sw) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "POST",
        "/api/rpc/cmd_switch_space",
        &[
            ("Authorization", &dev_auth),
            ("Content-Type", "application/json"),
        ],
        &serde_json::json!({ "spaceId": space_b.id }).to_string(),
    )
    .await;
    assert_eq!(st_sw, 200, "remote switch space must succeed: {body_sw}");
    let sw_json: serde_json::Value = serde_json::from_str(&body_sw).expect("json");
    assert_eq!(sw_json["active_space_id"], space_b.id);
    assert_eq!(
        gw.state.services.db.active_space_id(),
        DEFAULT_SPACE_ID,
        "D91: remote switch_space must NOT mutate global active_space_id"
    );

    // 2. Client A (X-One-Space-Id: space_default) and Client B (X-One-Space-Id: space_b) see strictly isolated workspaces.
    let (st_a, _, body_a) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "POST",
        "/api/rpc/cmd_list_workspaces",
        &[
            ("Authorization", &dev_auth),
            ("Content-Type", "application/json"),
            ("X-One-Space-Id", DEFAULT_SPACE_ID),
        ],
        "{}",
    )
    .await;
    assert_eq!(st_a, 200);
    assert!(body_a.contains(&ws_a.id), "Client A must see ws_a: {body_a}");
    assert!(!body_a.contains(&ws_b.id), "Client A must NOT see ws_b: {body_a}");

    let (st_b, _, body_b) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "POST",
        "/api/rpc/cmd_list_workspaces",
        &[
            ("Authorization", &dev_auth),
            ("Content-Type", "application/json"),
            ("X-One-Space-Id", &space_b.id),
        ],
        "{}",
    )
    .await;
    assert_eq!(st_b, 200);
    assert!(body_b.contains(&ws_b.id), "Client B must see ws_b: {body_b}");
    assert!(!body_b.contains(&ws_a.id), "Client B must NOT see ws_a: {body_b}");

    // 3. BroadcastEventBus::with_db tags space-scoped events with exact space_id.
    let mut rx = gw.state.ws_bus.subscribe();
    let room_b = gw
        .state
        .services
        .rooms
        .create_in_space(
            &space_b.id,
            &CreateRoomInput {
                name: "Room-B".into(),
                cwd: ws_b.cwd.clone(),
                workspace_id: ws_b.id.clone(),
                ..Default::default()
            },
        )
        .expect("create room B");
    // Drain room creation event, then emit a room-id-only event to verify DB-backed room->space lookup.
    while rx.try_recv().is_ok() {}
    gw.state.ws_bus.emit(DomainEvent::RoomMemoryChanged {
        room_id: room_b.id.clone(),
    });
    let env = rx.try_recv().expect("room_memory_changed envelope");
    assert_eq!(
        env.space_id.as_deref(),
        Some(space_b.id.as_str()),
        "BroadcastEventBus::with_db must tag RoomMemoryChanged with room's space_id"
    );

    // 4. A271: SpaceRepo::delete_cascade purges space-scoped execution & P0/P1 tables without touching space_default.
    {
        let conn = gw.state.services.db.lock();
        conn.execute(
            "INSERT OR REPLACE INTO one_space_revisions (space_id, revision) VALUES (?1, 7)",
            params![space_b.id],
        )
        .expect("insert space_b revision");
        conn.execute(
            "INSERT OR REPLACE INTO one_space_revisions (space_id, revision) VALUES (?1, 3)",
            params![DEFAULT_SPACE_ID],
        )
        .expect("insert default revision");
        conn.execute(
            "INSERT INTO one_command_receipts \
             (space_id, source, request_id, actor_id, command, payload_key, result_json, committed_at, owner_kind, owner_id) \
             VALUES (?1, 'remote', 'req_b', 'dev_1', 'test', 'k', '{}', 100.0, 'space', ?1)",
            params![space_b.id],
        )
        .expect("insert receipt b");
    }
    let space_repo = SpaceRepo::new(gw.state.services.db.clone());
    space_repo.delete_cascade(&space_b.id).expect("delete_cascade space_b");
    {
        let conn = gw.state.services.db.lock();
        let rem_b: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM one_space_revisions WHERE space_id = ?1",
                params![space_b.id],
                |r| r.get(0),
            )
            .unwrap();
        let rem_def: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM one_space_revisions WHERE space_id = ?1",
                params![DEFAULT_SPACE_ID],
                |r| r.get(0),
            )
            .unwrap();
        let rem_rec: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM one_command_receipts WHERE space_id = ?1",
                params![space_b.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rem_b, 0, "A271: deleted space revisions must be purged");
        assert_eq!(rem_def, 1, "A271: other space revisions must stay intact");
        assert_eq!(rem_rec, 0, "A271: deleted space command receipts must be purged");
    }
}

#[tokio::test]
async fn local_channel_session_token_grants_loopback_admin_and_revokes_cleanly() {
    let gw = build_test_gateway();
    let (_dev_id, dev_token) = pair_ordinary_device(&gw.state.auth, "RemotePhone");
    let dev_auth = format!("Bearer {dev_token}");

    let (loc_token, ttl) = gw
        .state
        .auth
        .issue_local_session_token("boot_test_9", "One Desktop");
    assert!(loc_token.starts_with("one_loc_"));
    assert!(ttl >= 60);
    let loc_auth = format!("Bearer {loc_token}");

    // 1. Loopback local session token passes management routes & WS ticket issuance.
    let (st_adm, _, _) = dispatch_in_process(
        &gw.state,
        loopback_peer(),
        "GET",
        "/api/tunnel/status",
        &[("Authorization", &loc_auth)],
        "",
    )
    .await;
    assert_eq!(st_adm, 200);

    let (st_ws, _, body_ws) = dispatch_in_process(
        &gw.state,
        loopback_peer(),
        "POST",
        "/api/auth/ws-ticket",
        &[("Authorization", &loc_auth)],
        "{}",
    )
    .await;
    assert_eq!(st_ws, 200, "local session token must be able to mint WS ticket: {body_ws}");
    assert!(body_ws.contains("wst_"));

    // 2. Same one_loc_* token from non-loopback peer MUST be rejected (401).
    let (st_remote_loc, _, _) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "GET",
        "/api/tunnel/status",
        &[("Authorization", &loc_auth)],
        "",
    )
    .await;
    assert_eq!(st_remote_loc, 401);

    // 3. Paired remote device stays strictly 403 on cmd_import_legacy_data.
    let (st_import, _, body_import) = dispatch_in_process(
        &gw.state,
        remote_peer(),
        "POST",
        "/api/rpc/cmd_import_legacy_data",
        &[("Authorization", &dev_auth), ("Content-Type", "application/json")],
        r#"{"sourceDir":"/tmp/nonexistent"}"#,
    )
    .await;
    assert_eq!(st_import, 403);
    assert!(body_import.contains("remote.local_only_command"));

    // 4. Revoking all local session tokens immediately invalidates one_loc_* (401).
    gw.state.auth.revoke_all_local_session_tokens();
    let (st_after, _, _) = dispatch_in_process(
        &gw.state,
        loopback_peer(),
        "POST",
        "/api/rpc/cmd_list_spaces",
        &[("Authorization", &loc_auth), ("Content-Type", "application/json")],
        "{}",
    )
    .await;
    assert_eq!(st_after, 401);
}
