use super::*;
use crate::infra::providers::StreamProgress;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use tempfile::tempdir;

#[test]
fn node_hub_registers_persists_routes_streams_and_handles_disconnect() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("hub.sqlite3")).unwrap();
        let bus = Arc::new(BroadcastEventBus::new());
        let hub = NodeHub::new(db, "node_hub_a".into(), "Hub Mac".into(), bus);

        // Simulate a live connected Edge Node over an in-memory outbound channel.
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let device = AuthenticatedDevice {
            device_id: "dev_edge_b".into(),
            user_id: "owner".into(),
            device_name: "GPU PC".into(),
        };
        let mut reg_id = None;
        hub.handle_edge_message(
            EdgeToHubMessage::Register {
                node_id: "node_gpu_b".into(),
                node_name: "GPU PC".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                version: "0.1.3".into(),
                providers: vec!["claude".into(), "codex".into()],
                default_cwd: "/work/gpu".into(),
            },
            &tx,
            1,
            &device,
            &mut reg_id,
        );
        assert_eq!(reg_id.as_deref(), Some("node_gpu_b"));

        // Registered ack arrived on outbound wire.
        let ack_raw = rx.recv().await.expect("registered ack");
        assert!(ack_raw.contains("\"type\":\"registered\""));

        // Cluster listing reports both local Hub and online Edge Node.
        let nodes = hub.list_nodes(vec!["claude".into()]);
        assert_eq!(nodes.len(), 2);
        let edge = nodes.iter().find(|n| n.node_id == "node_gpu_b").unwrap();
        assert!(edge.online);
        assert!(!edge.is_local);
        assert_eq!(edge.providers, vec!["claude", "codex"]);

        // Dispatch a remote turn, capture live streaming progress, and return final result.
        let streamed = Arc::new(Mutex::new(Vec::<String>::new()));
        let streamed_cb = streamed.clone();
        let on_stream: StreamCallback = Arc::new(move |p: StreamProgress| {
            streamed_cb.lock().unwrap().push(p.text);
        });

        let agent = Agent {
            id: "ag_remote".into(),
            name: "GPU Codex".into(),
            title: "execution".into(),
            personality: String::new(),
            avatar_emoji: "⚡".into(),
            avatar_color: "#1456f0".into(),
            provider: "codex".into(),
            model: "gpt-5.3-codex".into(),
            reasoning_effort: "medium".into(),
            role_prompt: String::new(),
            default_cwd: "/work/gpu".into(),
            sandbox_mode: "safe".into(),
            enabled_skills: vec![],
            node_id: "node_gpu_b".into(),
            ephemeral_order_id: String::new(),
            max_parallel_tasks: None,
            created_at: 0.0,
            updated_at: 0.0,
        };
        let room = Room {
            id: "rm_1".into(),
            name: "Multi-Machine Test".into(),
            kind: "group".into(),
            chat_mode: "group".to_string(),
            cwd: "/work/hub".into(),
            space_id: String::new(),
            auto_relay: false,
            max_hops: 2,
            blackboard: String::new(),
            active_goal: String::new(),
            active_goal_since_msg_id: 0,
            user_nickname: "LT".into(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            avatar_url: String::new(),
            admin_enabled: false,
            admin_agent_id: String::new(),
            admin_agent: None,
            admin_provider: String::new(),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: String::new(),
            source_session_id: String::new(),
            workspace_id: String::new(),
            pinned: false,
            paused: false,
            last_read_msg_id: 0,
            unread_count: 0,
            dissolved_at: None,
            parent_room_id: String::new(),
            parent_msg_id: None,
            huddle_role_key: String::new(),
            huddle_lead_agent_id: String::new(),
            huddle_status: String::new(),
            huddle_context_scope: Default::default(),
            created_at: 0.0,
            updated_at: 0.0,
            members: vec![],
            message_count: 0,
            last_message: None,
        };

        let dispatch_fut = hub.dispatch_remote_turn(
            "node_gpu_b".into(),
            "codex".into(),
            agent.clone(),
            room.clone(),
            "Build release on GPU box".into(),
            "".into(),
            "".into(),
            vec![],
            30,
            Some(on_stream),
        );

        let hub_responder = hub.clone();
        let responder_task = tokio::spawn(async move {
            let wire = rx.recv().await.expect("run_turn wire frame");
            let parsed: HubToEdgeMessage = serde_json::from_str(&wire).unwrap();
            let HubToEdgeMessage::RunTurn { payload } = parsed else {
                panic!("expected RunTurn");
            };
            let jid = payload.job_id.clone();
            let mut rid = Some("node_gpu_b".to_string());
            let (dummy_tx, _) = mpsc::unbounded_channel();
            hub_responder.handle_edge_message(
                EdgeToHubMessage::TurnStream {
                    job_id: jid.clone(),
                    progress: StreamProgress {
                        text: "Compiling on GPU PC...".into(),
                        ..Default::default()
                    },
                },
                &dummy_tx,
                1,
                &device,
                &mut rid,
            );
            hub_responder.handle_edge_message(
                EdgeToHubMessage::TurnResult {
                    job_id: jid,
                    result: ProviderTurnResult {
                        text: "Done on GPU PC!".into(),
                        session_id: "edge_sess_42".into(),
                        returncode: 0,
                        ..Default::default()
                    },
                },
                &dummy_tx,
                1,
                &device,
                &mut rid,
            );
        });

        let result = dispatch_fut.await;
        responder_task.await.unwrap();
        assert_eq!(result.returncode, 0);
        assert_eq!(result.text, "Done on GPU PC!");
        assert_eq!(result.session_id, "edge_sess_42");
        assert_eq!(*streamed.lock().unwrap(), vec!["Compiling on GPU PC..."]);

        // Disconnecting edge node transitions it offline & fails subsequent dispatches immediately.
        hub.disconnect_node("node_gpu_b", 1);
        let after = hub.list_nodes(vec![]);
        let edge_after = after.iter().find(|n| n.node_id == "node_gpu_b").unwrap();
        assert!(!edge_after.online);

        let offline_res = hub
            .dispatch_remote_turn(
                "node_gpu_b".into(),
                "codex".into(),
                agent,
                room,
                "Hello?".into(),
                "".into(),
                "".into(),
                vec![],
                10,
                None,
            )
            .await;
        assert_eq!(offline_res.error_code, "remote.node_offline");
    });
}
