use super::*;
use crate::infra::sqlite::room_repo::RoomRepo;
use crate::infra::sqlite::vault_repo::VaultRepo;

#[test]
fn seed_defaults_creates_only_workspace_and_admin() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::open(&tmp.path().join("fresh.sqlite3")).unwrap();

    seed_defaults_if_empty(&db, "/tmp/ws").unwrap();
    // Idempotent on second invocation.
    seed_defaults_if_empty(&db, "/tmp/ws").unwrap();

    let agents = AgentRepo::new(db.clone()).list().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].name, "群管理员");

    let settings = SettingsRepo::new(db.clone()).get("/tmp/ws").unwrap();
    assert_eq!(settings.default_admin_agent_id, agents[0].id);

    assert!(RoomRepo::new(db.clone()).list().unwrap().is_empty());
    assert!(VaultRepo::new(db.clone()).list_skills(false).unwrap().is_empty());
    assert_eq!(WorkspaceRepo::new(db.clone()).list().unwrap().len(), 1);
}
