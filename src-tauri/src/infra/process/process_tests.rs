use std::time::Duration;
use tokio_util::sync::CancellationToken;

use super::{run_managed_command_to_output, ManagedChild, ManagedOutputOutcome, ProcessStdio, ProcessTreeSpec};

#[tokio::test]
async fn managed_command_respects_pre_cancelled_token_with_zero_spawn() {
    let parent = CancellationToken::new();
    let child_tok = parent.child_token();
    parent.cancel();

    let spec = ProcessTreeSpec::new("sh").args(["-c", "echo should_not_run"]);
    let outcome = run_managed_command_to_output(spec, Some(Duration::from_secs(5)), Some(&child_tok))
        .await
        .expect("pre-cancelled command should return Ok(Cancelled)");
    match outcome {
        ManagedOutputOutcome::Cancelled { stdout, .. } => {
            assert!(stdout.is_empty(), "pre-cancelled command must not produce output");
        }
        other => panic!("expected Cancelled, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unix_process_group_kills_background_grandchild_on_cancel() {
    use nix::sys::signal::kill;
    use nix::unistd::{getpgrp, Pid};

    let tmp = tempfile::tempdir().expect("tempdir");
    let pid_file = tmp.path().join("grandchild.pid");
    let script = format!(
        "sleep 60 </dev/null >/dev/null 2>&1 & echo $! > {:?}; wait",
        pid_file
    );

    let spec = ProcessTreeSpec::new("sh")
        .args(["-c", &script])
        .stdin(ProcessStdio::Null)
        .stdout(ProcessStdio::Piped)
        .stderr(ProcessStdio::Piped);

    let mut child = ManagedChild::spawn(spec).expect("spawn isolated sh");
    assert!(
        child.is_isolated(),
        "Unix ManagedChild must verify its exclusive process group"
    );
    let ident = child.process_identity();
    assert!(ident.pid > 0);
    let pgid = ident.process_group.expect("process_group must be recorded");
    assert_eq!(pgid, i64::from(ident.pid));
    assert_ne!(pgid, i64::from(getpgrp().as_raw()));

    // Wait briefly until the grandchild sleep writes its PID.
    let mut grandchild_pid: Option<i32> = None;
    for _ in 0..40 {
        if let Ok(raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(parsed) = raw.trim().parse::<i32>() {
                if parsed > 0 {
                    grandchild_pid = Some(parsed);
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let gpid = grandchild_pid.expect("grandchild sleep pid should be recorded");
    assert!(
        kill(Pid::from_raw(gpid), None).is_ok(),
        "grandchild sleep {gpid} should be alive before terminate_tree"
    );

    let _ = child
        .terminate_tree(Duration::from_millis(200))
        .await
        .expect("terminate_tree");

    // Verify grandchild died as part of the isolated process group.
    let mut dead = false;
    for _ in 0..20 {
        if kill(Pid::from_raw(gpid), None).is_err() {
            dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(dead, "grandchild pid {gpid} must be terminated with its process group");
}

#[cfg(unix)]
#[tokio::test]
async fn parent_token_cancellation_interrupts_inflight_managed_command() {
    let parent = CancellationToken::new();
    let child_tok = parent.child_token();
    let cancel_trigger = parent.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel_trigger.cancel();
    });

    let started = std::time::Instant::now();
    let spec = ProcessTreeSpec::new("sh").args(["-c", "sleep 30"]);
    let outcome = run_managed_command_to_output(spec, Some(Duration::from_secs(20)), Some(&child_tok))
        .await
        .expect("run_managed_command_to_output");
    assert!(
        matches!(outcome, ManagedOutputOutcome::Cancelled { .. }),
        "expected Cancelled outcome, got {outcome:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancellation must interrupt quickly without waiting for sleep/timeout"
    );
}
