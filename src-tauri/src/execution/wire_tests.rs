use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn rejects_duplicate_keys_at_root_and_in_nested_maps() {
    let dup_root = r#"{"v":1,"v":1,"source_version":1,"target_version":2,"counts":{}}"#;
    assert!(decode_strict_str::<StepDetails>(dup_root).is_err());

    let dup_nested = r#"{"v":1,"source_version":1,"target_version":2,"counts":{"orders":1,"orders":2}}"#;
    assert!(
        decode_strict_str::<StepDetails>(dup_nested).is_err(),
        "nested BTreeMap duplicate keys must be rejected by decode_strict"
    );

    let ok = r#"{"v":1,"source_version":1,"target_version":2,"counts":{"orders":2}}"#;
    let parsed: StepDetails = decode_strict_str(ok).expect("valid StepDetails");
    assert_eq!(parsed.counts.get("orders"), Some(&2));
}

#[test]
fn empty_struct_internally_tagged_variants_reject_unknown_fields() {
    // Regression for serde 1.0.230 unit-variant deny_unknown_fields bypass (T-P0-07)
    let bad_effective = r#"{"kind":"effective","version":"v9","route_id":"follow"}"#;
    assert!(
        decode_strict_str::<VersionChoice>(bad_effective).is_err(),
        "Effective {{}} must reject unknown fields"
    );
    let ok_effective: VersionChoice =
        decode_strict_str(r#"{"kind":"effective"}"#).expect("valid effective");
    assert_eq!(ok_effective, VersionChoice::Effective {});

    let bad_absent = r#"{"kind":"absent","version":"stale","extra":true}"#;
    assert!(
        decode_strict_str::<Baseline>(bad_absent).is_err(),
        "Baseline::Absent {{}} must reject unknown fields"
    );
    let bad_na = r#"{"kind":"not_applicable","extra":1}"#;
    assert!(
        decode_strict_str::<Baseline>(bad_na).is_err(),
        "Baseline::NotApplicable {{}} must reject unknown fields"
    );
    assert_eq!(
        decode_strict_str::<Baseline>(r#"{"kind":"absent"}"#).unwrap(),
        Baseline::Absent {}
    );
    assert_eq!(
        decode_strict_str::<Baseline>(r#"{"kind":"not_applicable"}"#).unwrap(),
        Baseline::NotApplicable {}
    );
}

#[test]
fn rejects_unsupported_format_version_and_mixed_input_ref() {
    let v1_plan = r#"{"format_version":1,"nodes":[],"required_outputs":{}}"#;
    let decoded_v1: ExecutionPlan = decode_strict_str(v1_plan).expect("v1 plan must decode");
    assert_eq!(decoded_v1.format_version, PlanFormatVersion::V1);

    let v2_plan = r#"{"format_version":2,"nodes":[],"required_outputs":{}}"#;
    let decoded_v2: ExecutionPlan = decode_strict_str(v2_plan).expect("v2 plan must decode");
    assert_eq!(decoded_v2.format_version, PlanFormatVersion::V2);

    let v0_plan = r#"{"format_version":0,"nodes":[],"required_outputs":{}}"#;
    assert!(decode_strict_str::<ExecutionPlan>(v0_plan).is_err());

    let v3_plan = r#"{"format_version":3,"nodes":[],"required_outputs":{}}"#;
    assert!(decode_strict_str::<ExecutionPlan>(v3_plan).is_err());

    let mixed_ref = r#"{"input_key":"k","node_id":"n1","output":"doc"}"#;
    assert!(decode_strict_str::<InputRef>(mixed_ref).is_err());

    let ok_init: InputRef = decode_strict_str(r#"{"input_key":"brief"}"#).unwrap();
    assert_eq!(
        ok_init,
        InputRef::Initial {
            input_key: "brief".to_string()
        }
    );
    let ok_up: InputRef = decode_strict_str(r#"{"node_id":"n1","output":"doc"}"#).unwrap();
    assert_eq!(
        ok_up,
        InputRef::Upstream {
            node_id: "n1".to_string(),
            output: "doc".to_string()
        }
    );
}

#[test]
fn sql_provider_turn_json_object_and_sync_contracts_roundtrip() {
    // Matches the exact json_object(...) emitted by 02#resume-cas SQL
    let sql_json = r#"{"v":1,"kind":"provider_turn","agent_id":"ag_1","session_id":"s_1","ref_rev":3,"mode":"Resume","fence":7,"task_key":"work/ord_1","fork_source_id":null}"#;
    let op: OperationInput = decode_strict_str(sql_json).expect("SQL ProviderTurn must decode");
    match op {
        OperationInput::ProviderTurn {
            agent_id,
            session_id,
            mode,
            fence,
            ..
        } => {
            assert_eq!(agent_id, "ag_1");
            assert_eq!(session_id, "s_1");
            assert_eq!(mode, Mode::Resume);
            assert_eq!(fence, 7);
        }
        _ => panic!("expected ProviderTurn"),
    }

    // PauseSummary supports both Order and Workflow Run targets (T-P0-07)
    let run_pause = PauseSummary {
        pause_id: "p_1".to_string(),
        target: PauseTarget::Run {
            run_id: "run_wf_1".to_string(),
        },
        mode: PauseMode::Graceful,
    };
    let encoded = encode_strict(&run_pause).unwrap();
    let decoded: PauseSummary = decode_strict_str(&encoded).unwrap();
    assert_eq!(decoded, run_pause);

    // CommandResult Proposal / Rejected & DeliveryProof::Files roundtrip
    let proposal = CommandResult::Proposal {
        v: V1,
        proposal_id: "prop_1".to_string(),
        room_id: "room_1".to_string(),
        source_msg_id: 42,
        topic_key: "weekly-report".to_string(),
        proposal_ref: "msg:42".to_string(),
        proposed_at: 1700000000.0,
    };
    assert_eq!(
        decode_strict_str::<CommandResult>(&encode_strict(&proposal).unwrap()).unwrap(),
        proposal
    );

    let mut applied = BTreeMap::new();
    applied.insert("a.txt".to_string(), "sha256:111".to_string());
    let proof = DeliveryProof::Files {
        applied,
        outstanding: vec!["b.txt".to_string(), "c.txt".to_string()],
    };
    assert_eq!(
        decode_strict_str::<DeliveryProof>(&encode_strict(&proof).unwrap()).unwrap(),
        proof
    );

    // ReviewAction unit/tuple/struct variants roundtrip
    for action in [
        ReviewAction::Collect,
        ReviewAction::HistoryOnly,
        ReviewAction::Advance(StageAdvance::AdvanceToStage(1)),
        ReviewAction::Advance(StageAdvance::PauseForStageGate(2)),
        ReviewAction::Advance(StageAdvance::ReadyToDeliver),
        ReviewAction::Advance(StageAdvance::AutoDeliver),
        ReviewAction::BlockedUpstream {
            role: "design".to_string(),
        },
        ReviewAction::AwaitHandoff,
        ReviewAction::RequireDecision {
            reason: "ambiguous_targets".to_string(),
        },
        ReviewAction::Rework,
    ] {
        let s = encode_strict(&action).unwrap();
        assert_eq!(decode_strict_str::<ReviewAction>(&s).unwrap(), action);
    }

    // RunConfig with max_total_reopens & max_repairs_per_run
    let cfg = RunConfig {
        v: V1,
        recovery: Recovery {
            source: ConfigSource::Global,
            mode: RecoveryMode::SmartAuto,
        },
        workflow: None,
        max_total_reopens: Some(6),
        max_repairs_per_run: Some(3),
    };
    assert_eq!(
        decode_strict_str::<RunConfig>(&encode_strict(&cfg).unwrap()).unwrap(),
        cfg
    );

    // WaitScope::MissingExecutor & Approval with material_set_id
    let mut mats = BTreeMap::new();
    mats.insert(
        "report".to_string(),
        MaterialVersion {
            resource_kind: "checkpoint".to_string(),
            resource_id: "cp_1".to_string(),
            version: "v1".to_string(),
            unit_id: Some("u_1".to_string()),
            origin: None,
            verification_ids: vec![],
        },
    );
    let wait = WaitScope::Approval {
        v: V1,
        purpose: Purpose::Acceptance,
        actor_ids: vec!["owner".to_string()],
        actions: vec!["approve".to_string(), "reject".to_string()],
        node_ids: vec!["n_review".to_string()],
        materials: mats,
        round_id: Some("rnd_1".to_string()),
        material_set_id: Some("mset_1".to_string()),
    };
    assert_eq!(
        decode_strict_str::<WaitScope>(&encode_strict(&wait).unwrap()).unwrap(),
        wait
    );

    let missing = WaitScope::MissingExecutor {
        v: V1,
        node_id: "n_tool".to_string(),
        executor_kind: "tool".to_string(),
        format_version: 1,
    };
    assert_eq!(
        decode_strict_str::<WaitScope>(&encode_strict(&missing).unwrap()).unwrap(),
        missing
    );
    let _ = BTreeSet::<String>::new();
}
