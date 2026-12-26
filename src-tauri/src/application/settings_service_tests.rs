use super::*;
use crate::application::room_service::RoomService;
use crate::domain::room::CreateRoomInput;

struct TestEventBus;
impl EventBus for TestEventBus {
    fn emit(&self, _event: DomainEvent) {}
}

fn create_test_room(room_svc: &RoomService, name: &str, user_nickname: &str) -> crate::domain::room::Room {
    let input: CreateRoomInput = serde_json::from_value(serde_json::json!({
        "name": name,
        "kind": "group",
        "user_nickname": user_nickname,
        "admin_enabled": false,
    }))
    .expect("valid CreateRoomInput");
    room_svc.create(&input).expect("create test room")
}

#[test]
fn set_default_user_nickname_syncs_only_non_custom_active_rooms() {
    let dir = std::env::temp_dir().join(format!(
        "one-settings-nick-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(TestEventBus);
    let room_repo = RoomRepo::new(db.clone());
    let room_svc = RoomService::new(db.clone(), bus.clone());
    let svc = SettingsService::new(db, bus);

    let empty_room = create_test_room(&room_svc, "Empty Nick Room", "");
    let custom_room = create_test_room(&room_svc, "Custom Nick Room", "架构师");
    let dissolved_room = create_test_room(&room_svc, "Dissolved Room", "");
    room_repo.dissolve(&dissolved_room.id).unwrap();

    // 1) First time setting global default: updates only empty active room; preserves custom & dissolved.
    let r1 = svc.set_default_user_nickname("  老大  ").unwrap();
    assert_eq!(r1.nickname, "老大");
    assert_eq!(r1.synced_rooms, 1);
    assert_eq!(room_repo.get(&empty_room.id).unwrap().unwrap().user_nickname, "老大");
    assert_eq!(room_repo.get(&custom_room.id).unwrap().unwrap().user_nickname, "架构师");
    assert_eq!(room_repo.get(&dissolved_room.id).unwrap().unwrap().user_nickname, "");

    // 2) Updating global default again: updates rooms still inheriting previous global ("老大") + any new room
    //    with empty nickname; still leaves custom room untouched.
    let later_empty = create_test_room(&room_svc, "Later Empty", "");
    assert_eq!(later_empty.user_nickname, "老大");
    let r2 = svc.set_default_user_nickname("阿汤").unwrap();
    assert_eq!(r2.nickname, "阿汤");
    assert_eq!(r2.synced_rooms, 2);
    assert_eq!(room_repo.get(&empty_room.id).unwrap().unwrap().user_nickname, "阿汤");
    assert_eq!(room_repo.get(&later_empty.id).unwrap().unwrap().user_nickname, "阿汤");
    assert_eq!(room_repo.get(&custom_room.id).unwrap().unwrap().user_nickname, "架构师");

    // 3) Clearing global default: clears inherited rooms back to "", preserves custom room.
    let r3 = svc.set_default_user_nickname("").unwrap();
    assert_eq!(r3.nickname, "");
    assert_eq!(r3.synced_rooms, 2);
    assert_eq!(room_repo.get(&empty_room.id).unwrap().unwrap().user_nickname, "");
    assert_eq!(room_repo.get(&later_empty.id).unwrap().unwrap().user_nickname, "");
    assert_eq!(room_repo.get(&custom_room.id).unwrap().unwrap().user_nickname, "架构师");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_rooms_inherit_global_default_user_nickname() {
    let dir = std::env::temp_dir().join(format!(
        "one-room-nick-inherit-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let bus: Arc<dyn EventBus> = Arc::new(TestEventBus);
    let settings_svc = SettingsService::new(db.clone(), bus.clone());
    let room_svc = RoomService::new(db, bus);

    settings_svc.set_default_user_nickname("老大").unwrap();

    let memo = room_svc.open_or_create_self_memo().unwrap();
    assert_eq!(memo.user_nickname, "老大");

    let group = create_test_room(&room_svc, "新协作群", "");
    assert_eq!(group.user_nickname, "老大");

    let custom_group = create_test_room(&room_svc, "专属称呼群", "产品负责人");
    assert_eq!(custom_group.user_nickname, "产品负责人");

    let _ = std::fs::remove_dir_all(&dir);
}
