use super::*;

#[test]
fn handoff_card_merge_combines_distinct_targets_tasks_provided_and_docs_in_order() {
    let mut card = HandoffCard {
        to_agent_ids: vec!["ag_7".into()],
        to_names: vec!["设计小芳".into()],
        task: "按 #40 §5 启动 v7.1 四屏绘制".into(),
        provided: vec!["#41 审查通过出图不阻塞".into()],
        room_docs: vec![
            HandoffDocRef {
                id: 40,
                title: "v7.1 规格".into(),
                version: 1,
            },
            HandoffDocRef {
                id: 41,
                title: "审查报告".into(),
                version: 1,
            },
        ],
    };

    card.merge(
        HandoffCard {
            to_agent_ids: vec!["ag_2".into()],
            to_names: vec!["方案专家".into()],
            task: "按 #41 将 #36 升版至 v2.1".into(),
            provided: vec![
                "#41 审查通过出图不阻塞".into(),
                "#41 两项 P1 裁定".into(),
            ],
            room_docs: vec![
                HandoffDocRef {
                    id: 41,
                    title: "审查报告".into(),
                    version: 2,
                },
                HandoffDocRef {
                    id: 36,
                    title: "存储契约".into(),
                    version: 2,
                },
            ],
        },
        3,
        6,
        6,
    )
    .expect("merge succeeds within cap");

    assert_eq!(card.to_agent_ids, vec!["ag_7", "ag_2"]);
    assert_eq!(card.to_names, vec!["设计小芳", "方案专家"]);
    assert_eq!(
        card.task,
        "@设计小芳：按 #40 §5 启动 v7.1 四屏绘制；@方案专家：按 #41 将 #36 升版至 v2.1"
    );
    assert_eq!(card.provided.len(), 2);
    assert_eq!(card.room_docs.len(), 3);
    let doc41 = card.room_docs.iter().find(|d| d.id == 41).unwrap();
    assert_eq!(doc41.version, 2);
}

#[test]
fn handoff_card_merge_updates_same_target_and_rejects_overflow_atomically() {
    let mut card = HandoffCard {
        to_agent_ids: vec!["ag_7".into()],
        to_names: vec!["设计小芳".into()],
        task: "初版任务".into(),
        provided: vec![],
        room_docs: vec![],
    };

    // Re-calling for exact same target refines task without duplicating target
    card.merge(
        HandoffCard {
            to_agent_ids: vec!["ag_7".into()],
            to_names: vec!["设计小芳".into()],
            task: "修订后任务".into(),
            provided: vec![],
            room_docs: vec![],
        },
        3,
        6,
        6,
    )
    .unwrap();
    assert_eq!(card.to_agent_ids, vec!["ag_7"]);
    assert_eq!(card.task, "修订后任务");

    // Add 2 more targets to hit cap=3
    card.merge(
        HandoffCard {
            to_agent_ids: vec!["ag_2".into(), "ag_4".into()],
            to_names: vec!["方案专家".into(), "开发专家".into()],
            task: "同步契约".into(),
            provided: vec![],
            room_docs: vec![],
        },
        3,
        6,
        6,
    )
    .unwrap();
    assert_eq!(card.to_agent_ids.len(), 3);

    // 4th target must fail atomically leaving `card` intact
    let before = card.clone();
    let err = card
        .merge(
            HandoffCard {
                to_agent_ids: vec!["ag_3".into()],
                to_names: vec!["审核专家".into()],
                task: "额外审查".into(),
                provided: vec![],
                room_docs: vec![],
            },
            3,
            6,
            6,
        )
        .unwrap_err();
    assert!(err.contains("Cannot exceed 3"), "err={err}");
    assert_eq!(card, before);
}
