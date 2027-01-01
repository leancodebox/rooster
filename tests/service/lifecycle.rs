use crate::common::*;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    thread,
    time::Duration,
};
use tempfile::tempdir;

pub(super) fn gone(pid: &Value) -> bool {
    let pid = i32::try_from(pid.as_u64().unwrap()).unwrap();
    assert!(pid > 1);
    // Signal zero only checks for existence.
    unsafe {
        libc::kill(pid, 0) < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

#[test]
fn login_environment_exec_arguments_and_working_directory() {
    let root = tempfile::Builder::new()
        .prefix("rooster 空 格 ")
        .tempdir()
        .unwrap();
    let login = root.path().join("login");
    fs::write(
        &login,
        "#!/bin/sh\nexport FROM_LOGIN=loaded\nexec /bin/sh \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&login, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = command(Path::new(BINARY), root.path());
    cmd.env("SHELL", login);
    let s = Service::launch(cmd);
    let task=s.create(json!({"name":"exec","kind":"resident","commandMode":"exec","command":"sh",
        "arguments":["-c",r#"printf "%s:%s:%s" "$FROM_LOGIN" "$CUSTOM" "$1"; touch marker"#, "sh","空 格;$*"],
        "workingDir":root.path(),"environment":{"CUSTOM":"a=b"}}));
    let run = s.run(&task);
    wait_until(|| s.history(&task)[0]["status"] == "succeeded");
    assert!(root.path().join("marker").exists());
    assert_eq!(
        s.bytes(&format!("{}/logs", execution(&run))),
        "loaded:a=b:空 格;$*".as_bytes()
    );
}

#[test]
fn parallel_requests_respect_overlap_and_per_task_capacity() {
    let dir = tempdir().unwrap();
    let mut cmd = command(Path::new(BINARY), dir.path());
    cmd.env("ROOSTER_MAX_PER_TASK", "2");
    let s = Service::launch(cmd);
    for (overlap, expected) in [("skip", 1), ("parallel", 2)] {
        let path = s.create(
            json!({"name":"busy","kind":"resident","command":"sleep 20","overlapPolicy":overlap}),
        );
        let url = format!("{path}/executions");
        let barrier = std::sync::Barrier::new(12);
        thread::scope(|scope| {
            let clients: Vec<_> = (0..12)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        [
                            s.request("POST", &url, None, &[]).0,
                            s.request("POST", &url, None, &[]).0,
                        ]
                    })
                })
                .collect();
            let codes: Vec<_> = clients
                .into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect();
            assert_eq!(codes.iter().filter(|&&c| c == 202).count(), expected);
            assert_eq!(codes.iter().filter(|&&c| c == 409).count(), 24 - expected);
        });
        let rows = s.history(&path);
        assert_eq!(rows.len(), expected);
        for r in rows {
            s.post(&format!("{}/stop", execution(&r)), 202);
        }
        wait_until(|| s.history(&path).iter().all(|r| r["status"] == "canceled"));
    }
}

#[test]
fn timeout_releases_global_slot() {
    let dir = tempdir().unwrap();
    let mut cmd = command(Path::new(BINARY), dir.path());
    cmd.env("ROOSTER_MAX_CONCURRENT", "1")
        .env("ROOSTER_EXECUTION_TIMEOUT", "2s");
    let s = Service::launch(cmd);
    let slow = s.create(json!({
        "name": "slow",
        "kind": "resident",
        "command": "exec sleep 30",
        "overlapPolicy": "parallel"
    }));
    let fast = s.create(json!({"name":"fast","kind":"resident","command":"true"}));
    let run = s.run(&slow);
    s.post(&format!("{fast}/executions"), 409);
    wait_until(|| s.history(&slow)[0]["status"] == "failed");
    assert_eq!(s.history(&slow)[0]["error"], "context deadline exceeded");
    assert!(gone(&run["pid"]));
    s.run(&fast);
    wait_until(|| s.history(&fast)[0]["status"] == "succeeded");
}

#[test]
fn process_group_reaped_on_stop_and_leader_failure() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    for (suffix, status) in [("wait", "canceled"), ("exit 3", "failed")] {
        let path = s.create(json!({
            "name": "tree",
            "kind": "resident",
            "command": format!("sleep 15 & echo $!; {suffix}")
        }));
        let run = s.run(&path);
        let base = execution(&run);
        let logs = format!("{base}/logs");
        wait_until(|| !s.bytes(&logs).is_empty());
        let child: Value = serde_json::from_slice(&s.bytes(&format!("{logs}?download=1"))).unwrap();
        if suffix == "wait" {
            s.post(&format!("{base}/stop"), 202);
        }
        wait_until(|| s.history(&path)[0]["status"] == status);
        if status == "failed" {
            let row = &s.history(&path)[0];
            assert_eq!(row["exitCode"], 3);
            assert!(row["error"].is_string());
        }
        wait_until(|| gone(&child) && gone(&run["pid"]));
    }
}

#[test]
fn shutdown_escalates_and_persists_cancellation() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let path = s.create(json!({
        "name": "ignores TERM",
        "kind": "resident",
        "command": "trap '' TERM; echo ready; exec sleep 20"
    }));
    let run = s.run(&path);
    wait_until(|| !s.bytes(&format!("{}/logs", execution(&run))).is_empty());
    drop(s);
    assert!(gone(&run["pid"]));
    let db = rusqlite::Connection::open(dir.path().join("rooster.db")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert!(
        !db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert_eq!(
        db.query_row(
            "SELECT status FROM executions WHERE id=?",
            [run["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "canceled"
    );
}

#[test]
fn rapid_toggles_and_unsafe_log_directory() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let path = s.create(
        json!({"name":"worker","kind":"resident","command":"exec sleep 30","enabled":true}),
    );
    for _ in 0..8 {
        wait_until(|| s.state(&path)["runtime"]["state"] == "running");
        let prev = s.state(&path)["runtime"]["pid"].take();
        s.post(&format!("{path}/disable"), 200);
        s.post(&format!("{path}/enable"), 200);
        wait_until(|| gone(&prev));
    }
    wait_until(|| s.state(&path)["runtime"]["state"] == "running");
    assert_eq!(
        s.history(&path)
            .iter()
            .filter(|r| r["status"] == "running")
            .count(),
        1
    );
    let pid = s.state(&path)["runtime"]["pid"].take();
    let broken =
        s.create(json!({"name":"broken","kind":"resident","command":"true","maxRetries":1}));
    symlink(
        dir.path(),
        dir.path()
            .join("logs")
            .join(broken.rsplit('/').next().unwrap()),
    )
    .unwrap();
    s.post(&format!("{broken}/enable"), 200);
    wait_until(|| s.state(&broken)["enabled"] == false);
    assert_eq!(s.state(&path)["runtime"]["pid"], pid);
    assert!(!gone(&pid));
    s.post(&format!("{path}/disable"), 200);
    wait_until(|| gone(&pid));
}

#[test]
fn repeated_enable_does_not_reset_backoff() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let path = s.create(
        json!({"name":"retry","kind":"resident","command":"exit 7","enabled":true,"maxRetries":2}),
    );
    wait_until(|| s.state(&path)["runtime"]["state"] == "backoff");
    for _ in 0..5 {
        s.post(&format!("{path}/enable"), 200);
    }
    thread::sleep(Duration::from_millis(300));
    assert_eq!(s.history(&path).len(), 1);
    wait_until(|| s.state(&path)["runtime"]["state"] == "failed");
    let task = s.state(&path);
    assert_eq!(task["enabled"], false);
    assert_eq!(task["runtime"]["retryCount"], 2);
    assert!(task["runtime"]["error"].is_string());
    let rows = s.history(&path);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["status"] == "failed"));
}

#[test]
fn never_restarts_only_after_explicit_enable_or_relaunch() {
    let dir = tempdir().unwrap();
    let mut cmd = command(Path::new(BINARY), dir.path());
    cmd.env("ROOSTER_EXECUTION_TIMEOUT", "100ms");
    let s = Service::launch(cmd);
    let path = s.create(
        json!({"name":"fast","kind":"resident","enabled":true,"commandMode":"exec",
        "command":"true","restartPolicy":"never"}),
    );
    wait_until(|| {
        s.history(&path)
            .first()
            .is_some_and(|r| r["status"] == "succeeded")
    });
    thread::sleep(Duration::from_millis(500));
    assert_eq!(s.history(&path).len(), 1);
    assert_eq!(s.state(&path)["enabled"], true);
    s.post(&format!("{path}/enable"), 200);
    wait_until(|| s.history(&path).len() == 2);
    drop(s);
    let s = Service::start(dir.path());
    wait_until(|| s.history(&path).len() == 3);
}

#[test]
fn scheduled_execution_stops_triggering_when_disabled() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let path = s.create(json!({
        "name": "cron",
        "kind": "scheduled",
        "command": "true",
        "enabled": true,
        "schedule": "@every 1s"
    }));
    wait_until(|| s.history(&path).len() >= 2);
    s.post(&format!("{path}/disable"), 200);
    let rows = s.history(&path);
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(s.history(&path).len(), rows.len());
    assert!(rows.iter().all(|r| r["trigger"] == "schedule"));
}

#[test]
fn crash_guard_survives_two_restarts() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let manual = s.create(json!({"name":"manual","kind":"resident","command":"exec sleep 2"}));
    let run = s.run(&manual);
    let supervised = s.create(json!({
        "name": "supervisor",
        "kind": "resident",
        "command": "exec sleep 3",
        "enabled": true,
        "restartPolicy": "never"
    }));
    wait_until(|| s.history(&supervised).len() == 1);
    s.crash();
    let s = Service::start(dir.path());
    let row = &s.history(&manual)[0];
    assert_eq!(row["status"], "failed");
    assert!(row["finishedAt"].is_string());
    assert_eq!(s.history(&supervised).len(), 1);
    assert_eq!(s.history(&supervised)[0]["status"], "stopping");
    drop(s);
    let s = Service::start(dir.path());
    assert_eq!(s.history(&supervised).len(), 1);
    wait_until(|| gone(&run["pid"]));
    wait_until(|| s.history(&supervised).len() == 2);
    assert_eq!(s.history(&supervised)[1]["status"], "failed");
}

#[test]
fn stopping_supervised_executions_disables_their_tasks() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let paths = ["first", "second"].map(|name| {
        s.create(json!({
            "name":name,"kind":"resident","commandMode":"exec","command":"/bin/sleep",
            "arguments":["30"],"enabled":true
        }))
    });
    wait_until(|| {
        paths
            .iter()
            .all(|p| s.state(p)["runtime"]["state"] == "running")
    });
    for path in &paths {
        let run = &s.history(path)[0];
        s.post(&format!("{}/stop", execution(run)), 202);
    }
    wait_until(|| {
        paths.iter().all(|p| {
            let task = s.state(p);
            task["enabled"] == false && task["runtime"]["state"] == "idle"
        })
    });
}

#[test]
fn interrupt_rejects_writes_while_scheduler_waits_for_sqlite() {
    let dir = tempdir().unwrap();
    let mut s = Service::start(dir.path());
    let path = s.create(json!({
        "name":"blocked", "kind":"resident",
        "command":"while [ ! -f finish ]; do sleep 0.05; done"
    }));
    let run = s.run(&path);
    let db = rusqlite::Connection::open(dir.path().join("rooster.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    fs::write(dir.path().join("finish"), "").unwrap();
    wait_until(|| gone(&run["pid"]));

    // The scheduler cannot persist the exit until this transaction ends.
    s.interrupt();
    wait_until(|| s.request("GET", "/api/health", None, &[]).0 == 422);
    assert_eq!(
        s.json("DELETE", &path, None, 422),
        json!({"error":"shutting down"})
    );
    db.execute_batch("ROLLBACK").unwrap();
    drop(s);
    assert!(Service::start(dir.path()).state(&path).is_object());
}
