use super::*;

#[test]
fn parses_owned_and_legacy_pid_records() {
    assert_eq!(parse_sidecar_pid_record("12345:67890"), Some((12345, Some(67890))));
    assert_eq!(parse_sidecar_pid_record("12345\n"), Some((12345, None)));
    assert_eq!(parse_sidecar_pid_record("  "), None);
    assert_eq!(parse_sidecar_pid_record("not-a-pid"), None);
}

#[cfg(unix)]
#[test]
fn reap_preserves_pid_file_owned_by_live_sibling_process() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pid_path = tmp.path().join("llama-server.pid");
    // Spawn a real harmless sleep child to act as a live sibling One owner PID
    // (`kill -0` works reliably even under macOS Seatbelt sandbox on our own child PID).
    let mut sibling = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .expect("spawn live sibling");
    let sibling_pid = sibling.id();
    assert_ne!(sibling_pid, std::process::id());
    assert!(is_process_alive(sibling_pid));

    std::fs::write(&pid_path, format!("999999:{sibling_pid}")).unwrap();
    reap_stale_sidecar_pid(&pid_path);
    assert!(
        pid_path.exists(),
        "pid file owned by a live sibling process must not be reaped or deleted"
    );
    remove_owned_pid_file(&pid_path);
    assert!(
        pid_path.exists(),
        "shutdown of another instance must not erase sibling owner's pid file"
    );

    let _ = sibling.kill();
    let _ = sibling.wait();
}
