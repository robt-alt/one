use super::*;

#[test]
fn resolve_app_data_dir_with_override_expands_tilde_and_falls_back_cleanly() {
    let def = PathBuf::from("/tmp/default-one");
    assert_eq!(resolve_app_data_dir_with(def.clone(), None), (def.clone(), false));
    assert_eq!(resolve_app_data_dir_with(def.clone(), Some("   ")), (def.clone(), false));
    let (custom, is_custom) = resolve_app_data_dir_with(def, Some("~/.one-dev"));
    assert!(is_custom);
    assert_eq!(custom, home_dir().join(".one-dev"));
}
