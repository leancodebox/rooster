use crate::{common::*, lifecycle::gone, rejected};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

pub(super) fn restore(root: &Path) -> Command {
    let mut cmd = command(Path::new(BINARY), root);
    cmd.args(["restore", "snapshot.db", "restored"]);
    cmd
}

#[test]
fn go_v2_export_history_archives_and_edit() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = Connection::open(root.join("rooster.db")).unwrap();
    db.execute_batch(include_str!("../fixtures/go-v2.sql"))
        .unwrap();
    db.execute(
        "UPDATE executions SET log_path=replace(log_path,'__ROOT__',?)",
        [root.to_str().unwrap()],
    )
    .unwrap();
    let id: String = db
        .query_row("SELECT id FROM executions", [], |r| r.get(0))
        .unwrap();
    drop(db);
    let mut task: Value = serde_json::from_str(include_str!("../fixtures/go-task.json")).unwrap();
    let key = task["id"].as_str().unwrap();
    let path = format!("/api/tasks/{key}");
    let logs = root.join("logs").join(key);
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join(format!("{id}.log")), "legacy").unwrap();
    fs::write(logs.join(format!("{id}-old.log")), "old").unwrap();
    let s = Service::start(&root);
    assert_eq!(s.get("/api/export")["tasks"], json!([task]));
    assert_eq!(s.history(&path)[0]["status"], "succeeded");
    let url = format!("/api/executions/{id}/logs");
    assert_eq!(s.bytes(&url), b"legacy");
    assert_eq!(s.bytes(&format!("{url}?archive={id}-old.log")), b"old");
    task["name"] = json!("回退");
    s.json("PUT", &path, Some(task), 200);
    drop(s);
    let s = Service::start(&root);
    assert_eq!(s.state(&path)["name"], "回退");
    assert_eq!(s.state(&path)["environment"]["PROBE"], "a=b");
}

#[test]
fn upgrade_v1_preserves_existing_tasks() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("rooster.db");
    // Reverse the sole v2 migration on a populated, frozen Go database.
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../fixtures/go-v2.sql"))
        .unwrap();
    db.execute_batch(
        "ALTER TABLE tasks DROP COLUMN link;
        DELETE FROM schema_migrations WHERE version=2;",
    )
    .unwrap();
    drop(db);
    let s = Service::start(dir.path());
    let original = s.get("/api/export");
    assert_eq!(original["tasks"][0]["name"], "历史");
    assert_eq!(original["tasks"][0]["link"], "");
    let task = s.create(
        json!({"kind":"resident","name":"v1","command":"true","link":"https://example.org"}),
    );
    assert_eq!(s.state(&task)["link"], "https://example.org");
    drop(s);
    let db = Connection::open(path).unwrap();
    assert_eq!(
        db.query_row("SELECT max(version) FROM schema_migrations", [], |r| r
            .get::<_, i32>(0))
            .unwrap(),
        2
    );
}

#[test]
fn reject_corrupt_files_without_overwrite() {
    for data in [b"invalid sqlite".to_vec(), vec![b'X'; 4096]] {
        let bad = tempdir().unwrap();
        let file = bad.path().join("rooster.db");
        fs::write(&file, &data).unwrap();
        rejected(command(Path::new(BINARY), bad.path()));
        assert_eq!(fs::read(file).unwrap(), data);
    }
}

#[test]
fn refuse_busy_invalid_and_future_backups() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("snapshot.db");
    let dest = root.join("restored");
    let wal = root.join("snapshot.db-wal");
    let db = Connection::open(&src).unwrap();
    db.execute_batch(include_str!("../fixtures/go-v2.sql"))
        .unwrap();
    drop(db);
    fs::write(&wal, "pending").unwrap();
    assert!(rejected(restore(root)).contains("source has a WAL"));
    assert!(!dest.exists());
    assert_eq!(fs::read(&wal).unwrap(), b"pending");
    fs::remove_file(wal).unwrap();
    for sql in [
        "UPDATE executions SET id='bad-id'",
        "INSERT INTO schema_migrations VALUES(99,CURRENT_TIMESTAMP)",
    ] {
        let copy = fs::read(&src).unwrap();
        Connection::open(&src).unwrap().execute_batch(sql).unwrap();
        let message = rejected(restore(root));
        if sql.starts_with("INSERT") {
            assert!(message.contains("unsupported backup"), "{message}");
        }
        assert!(!dest.exists());
        fs::write(&src, copy).unwrap();
    }
    assert!(crate::run_cli(restore(root)).status.success());
    assert_eq!(
        Service::start(&dest).get("/api/tasks")["tasks"][0]["name"],
        "历史"
    );
}

#[test]
fn rotation_backup_restore_and_retention() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let s = Service::start(root);
    let path = s.create(json!({
        "name": "logs",
        "kind": "resident",
        "command": "head -c 22000000 /dev/zero"
    }));
    let base = execution(&s.run(&path));
    wait_until(|| s.history(&path)[0]["status"] == "succeeded");
    let files = s.get(&format!("{base}/logfiles"));
    let name = files["archives"][0]["name"].as_str().unwrap();
    let archive = format!("{base}/logs?archive={name}");
    assert_eq!(s.bytes(&archive), vec![0; 65536]);
    assert_eq!(&s.bytes(&format!("{archive}&download=1"))[..2], &[31, 139]);
    let mut task = s.state(&path);
    task["command"] = json!("true");
    s.json("PUT", &path, Some(task), 200);
    for _ in 0..2 {
        s.run(&path);
        wait_until(|| s.history(&path)[0]["status"] == "succeeded");
    }
    let url = "/api/maintenance/retention";
    assert_eq!(s.json("POST", url, Some(json!({})), 200)["dryRun"], true);
    let backup = root.join("snapshot.db");
    fs::write(&backup, s.bytes("/api/backup")).unwrap();
    drop(s);
    Connection::open(backup)
        .unwrap()
        .execute_batch(
            "UPDATE tasks SET enabled=1; UPDATE executions SET finished_at='2000-01-01T00:00:00Z';",
        )
        .unwrap();
    assert!(crate::run_cli(restore(root)).status.success());
    let dest = root.join("restored").canonicalize().unwrap();
    let restored = dest.join("rooster.db");
    let before = fs::read(&restored).unwrap();
    rejected(restore(root));
    assert_eq!(fs::read(restored).unwrap(), before);
    let s = Service::start(&dest);
    assert_eq!(s.state(&path)["enabled"], false);
    assert_eq!(
        s.json("POST", url, Some(json!({"keepPerTask":1})), 200)["candidates"],
        2
    );
    let rows = s.history(&path);
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| Path::new(r["logPath"].as_str().unwrap()).starts_with(dest.join("logs")))
    );
    assert_eq!(
        s.json(
            "POST",
            url,
            Some(json!({"keepPerTask":1,"dryRun":false})),
            200
        )["deleted"],
        2
    );
    assert_eq!(s.history(&path), rows[..1]);
}

#[test]
fn database_write_failures_prevent_launch_or_reap_child() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let db = Connection::open(dir.path().join("rooster.db")).unwrap();
    let path = s.create(json!({
        "name": "write",
        "kind": "resident",
        "workingDir": dir.path(),
        "command": "touch unexpected"
    }));
    db.execute_batch(
        "CREATE TRIGGER simulate_full BEFORE INSERT ON executions
        BEGIN SELECT RAISE(FAIL,'disk full'); END",
    )
    .unwrap();
    s.post(&format!("{path}/executions"), 422);
    db.execute_batch("DROP TRIGGER simulate_full").unwrap();
    assert!(!dir.path().join("unexpected").exists());
    assert!(s.history(&path).is_empty());
    let path = s.create(json!({"name":"reject","kind":"resident","command":"exec sleep 20"}));
    db.execute_batch(
        "CREATE TRIGGER reject_running BEFORE UPDATE ON executions
        WHEN NEW.status='running' BEGIN SELECT RAISE(FAIL,'running rejected'); END",
    )
    .unwrap();
    s.post(&format!("{path}/executions"), 422);
    wait_until(|| s.history(&path)[0]["status"] == "failed");
    let row = &s.history(&path)[0];
    assert!(row["finishedAt"].is_string());
    assert!(row["error"].as_str().unwrap().contains("running rejected"));
    assert!(gone(&row["pid"]));
}
