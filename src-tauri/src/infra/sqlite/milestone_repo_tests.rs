use super::*;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

#[test]
fn milestone_repo_crud_and_access_reinforcement_work() {
    let dir = std::env::temp_dir().join(format!("one-ms-repo-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let ms_repo = MilestoneRepo::new(db);

    let room = room_repo
        .create(&NewRoomRecord {
            name: "MS Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();

    let m1 = ms_repo
        .create_closed(
            &room.id,
            "阶段一",
            1,
            25,
            "完成核心架构",
            &["Doc #1".to_string()],
        )
        .unwrap();
    assert_eq!(m1.seq, 1);
    assert_eq!(m1.deliverables, vec!["Doc #1".to_string()]);

    let m2 = ms_repo
        .create_closed(&room.id, "阶段二", 26, 60, "交付测试", &[])
        .unwrap();
    assert_eq!(m2.seq, 2);

    ms_repo.increment_access_for_range(&room.id, 10, 15).unwrap();
    let reloaded = ms_repo.get(&m1.id).unwrap().unwrap();
    assert_eq!(reloaded.access_count, 1);

    let updated = ms_repo
        .update(
            &m1.id,
            &UpdateMilestoneInput {
                title: Some("阶段一（已定稿）".to_string()),
                summary: Some("更新后的结项摘要".to_string()),
                deliverables: None,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(updated.title, "阶段一（已定稿）");
    assert_eq!(updated.summary, "更新后的结项摘要");

    let list = ms_repo.list_by_room(&room.id).unwrap();
    assert_eq!(list.len(), 2);

    assert_eq!(ms_repo.delete(&m2.id).unwrap(), Some(room.id.clone()));
    assert_eq!(ms_repo.list_by_room(&room.id).unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}
