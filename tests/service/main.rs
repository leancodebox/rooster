// The packaged desktop and fixed-port sandbox are not headless test binaries.
#![cfg(not(feature = "desktop"))]
mod api;
#[path = "../common/mod.rs"]
mod common;
mod lifecycle;
mod storage;

fn run_cli(mut cmd: std::process::Command) -> std::process::Output {
    use std::{
        process::Stdio,
        time::{Duration, Instant},
    };
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("command timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[track_caller]
fn rejected(cmd: std::process::Command) -> String {
    let output = run_cli(cmd);
    let message = String::from_utf8(output.stderr).unwrap();
    // A panic or a signal must not pass a negative test.
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}: {message}",
        output.status
    );
    message
}
