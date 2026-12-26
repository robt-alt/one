use super::*;

#[test]
fn parses_owned_and_legacy_pid_records_and_filenames() {
    assert_eq!(parse_sidecar_pid_record("12345:67890"), Some((12345, Some(67890))));
    assert_eq!(parse_sidecar_pid_record("12345\n"), Some((12345, None)));
    assert_eq!(parse_sidecar_pid_record("  "), None);
    assert_eq!(parse_sidecar_pid_record("not-a-pid"), None);

    assert_eq!(parse_owner_pid_from_filename("llama-server.86393.pid"), Some(86393));
    assert_eq!(parse_owner_pid_from_filename("llama-server.pid"), None);
    assert_eq!(parse_owner_pid_from_filename("llama-server.0.pid"), None);
    assert_eq!(parse_owner_pid_from_filename("llama-server.abc.pid"), None);
    assert_eq!(parse_owner_pid_from_filename("other.123.pid"), None);
}

#[cfg(unix)]
#[test]
fn per_owner_pid_files_reap_dead_owners_while_preserving_live_siblings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime_dir = tmp.path();

    // 1. Live sibling One instance (real short-lived child process)
    let mut live_sibling = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .expect("spawn live sibling");
    let live_owner_pid = live_sibling.id();
    assert_ne!(live_owner_pid, std::process::id());
    assert!(is_process_alive(live_owner_pid));

    // 2. Dead sibling One instance (spawn and reap immediately so PID is guaranteed dead)
    let mut dead_sibling = std::process::Command::new("true")
        .spawn()
        .expect("spawn dead sibling");
    let dead_owner_pid = dead_sibling.id();
    let _ = dead_sibling.wait();
    assert!(!is_process_alive(dead_owner_pid));

    // Both sibling instances record independent per-owner pidfiles without clobbering each other
    write_own_pid_file(runtime_dir, 999_991, live_owner_pid);
    write_own_pid_file(runtime_dir, 999_992, dead_owner_pid);
    let legacy_path = runtime_dir.join(LEGACY_PID_FILE);
    std::fs::write(&legacy_path, format!("999993:{live_owner_pid}")).unwrap();

    let live_pid_path = own_pid_file_path(runtime_dir, live_owner_pid);
    let dead_pid_path = own_pid_file_path(runtime_dir, dead_owner_pid);
    assert!(live_pid_path.exists());
    assert!(dead_pid_path.exists());

    // Current instance also writes its own pidfile independently
    let my_pid = std::process::id();
    write_own_pid_file(runtime_dir, 999_994, my_pid);
    let my_pid_path = own_pid_file_path(runtime_dir, my_pid);
    assert!(my_pid_path.exists());

    // Sweeping stale pidfiles removes ONLY dead owner's pidfile (+ current owner's stale record
    // before spawning a fresh child), while strictly preserving live sibling's per-owner & legacy files.
    reap_stale_sidecar_pids(runtime_dir);
    assert!(
        live_pid_path.exists(),
        "per-owner pidfile of a live sibling must be preserved"
    );
    assert!(
        legacy_path.exists(),
        "legacy pidfile owned by a live sibling must be preserved"
    );
    assert!(
        !dead_pid_path.exists(),
        "per-owner pidfile of a dead owner must be reaped and deleted"
    );

    // Removing our own pidfile on shutdown never touches live sibling's files
    write_own_pid_file(runtime_dir, 999_995, my_pid);
    remove_own_pid_file(runtime_dir, my_pid);
    assert!(!my_pid_path.exists());
    assert!(live_pid_path.exists());
    assert!(legacy_path.exists());

    let _ = live_sibling.kill();
    let _ = live_sibling.wait();
}
