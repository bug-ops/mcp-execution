//! The shared process watchdog must not leave a hung child behind.

#![cfg(all(unix, feature = "test-fixtures"))]

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::Command;
use std::time::Duration;

use common::{assert_gone, run_with_watchdog, wait_for_pid};

#[test]
fn the_watchdog_kills_the_hung_child_before_failing() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "echo $$ > \"$1\"; exec sleep 60", "sh"])
        .arg(&pid_file);

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        run_with_watchdog(&mut cmd, None, Duration::from_secs(5))
    }));

    assert!(outcome.is_err(), "the watchdog did not fail the test");
    let pid = wait_for_pid(&pid_file, Duration::ZERO, "the child never started");
    assert_gone(pid, Duration::from_secs(5), "the hung child");
}

#[test]
#[should_panic(expected = "output still open")]
fn the_watchdog_fails_when_a_grandchild_holds_the_output_pipes() {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 20 &"]);
    run_with_watchdog(&mut cmd, None, Duration::from_secs(2));
}
