use crate::common::*;
use serde_json::json;
use std::{fs, net::TcpListener, os::unix::fs::PermissionsExt, path::Path};
use tempfile::tempdir;

#[test]
fn loopback_boundary_port_fallback_and_instance_lock() {
    let dir = tempdir().unwrap();
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap();
    let mut cmd = command(Path::new(BINARY), dir.path());
    cmd.env("ROOSTER_LISTEN", addr.to_string());
    let server = Service::launch(cmd);
    assert!(server.addr.port() > addr.port());
    assert_eq!(
        fs::metadata(dir.path().join("rooster.db"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    for header in [
        ("origin", "https://example.org"),
        ("host", "example.org"),
        ("sec-fetch-site", "cross-site"),
    ] {
        assert_eq!(server.request("GET", "/api/tasks", None, &[header]).0, 403);
    }
    assert!(crate::rejected(command(Path::new(BINARY), dir.path())).contains("in use"));
}

#[test]
fn embedded_assets_and_agent_documents() {
    fn verify(server: &Service, root: &Path, dir: &Path) {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let path = item.path();
            if item.file_type().unwrap().is_dir() {
                verify(server, root, &path);
            } else if item.file_type().unwrap().is_file() {
                let key = path.strip_prefix(root).unwrap().to_str().unwrap();
                assert!(
                    server.bytes(&format!("/{key}")) == fs::read(&path).unwrap(),
                    "{key}"
                );
            }
        }
    }
    let dir = tempdir().unwrap();
    let server = Service::start(dir.path());
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("webdist");
    verify(&server, &web, &web);
    let html = String::from_utf8(server.bytes("/")).unwrap();
    assert!(html.contains("/assets/"));
    for url in html.split('"').filter(|s| s.starts_with('/')) {
        assert!(!server.bytes(url).is_empty());
    }
    assert_eq!(
        server.bytes("/api/docs"),
        include_bytes!("../../docs/agent/references/api.md")
    );
    assert_eq!(
        server.bytes("/api/skill"),
        include_bytes!("../../docs/agent/SKILL.md")
    );
}

#[test]
fn go_request_contract_and_launch_errors() {
    let dir = tempdir().unwrap();
    check_contract(&Service::start(dir.path()));
}

fn check_contract(s: &Service) {
    for (extra, code) in [
        (json!({"typo":1}), 422),
        (json!({"link":"http://"}), 422),
        (json!({"link":"  https://example.org  "}), 201),
        (json!({"environment":null,"arguments":null}), 201),
        (json!({"description":"x".repeat(70_000)}), 201),
        (
            json!({"kind":"scheduled","schedule":"TZ=Asia/Shanghai 0 9 * * MON-FRI"}),
            201,
        ),
        (json!({"kind":"scheduled","schedule":"0 0 * * 7"}), 422),
    ] {
        let mut task = json!({"name":"甲","kind":"resident","command":"true"});
        task.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        s.json("POST", "/api/tasks", Some(task), code);
    }
    let mut task = s.json(
        "POST",
        "/api/tasks",
        Some(json!({
            "name":"missing","kind":"resident","commandMode":"exec","command":"./no-such-command"
        })),
        201,
    );
    assert_eq!(task["maxRetries"], 3);
    assert_eq!(task["minRunSeconds"], 10);
    assert_eq!(task["overlapPolicy"], "skip");
    assert_eq!(task["restartPolicy"], "on_failure");
    let path = format!("/api/tasks/{}", task["id"].as_str().unwrap());
    s.post(&format!("{path}/executions"), 422);
    let row = &s.history(&path)[0];
    assert_eq!(row["status"], "failed");
    let mut keys = row
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "createdAt",
            "error",
            "finishedAt",
            "id",
            "logPath",
            "status",
            "taskId",
            "trigger"
        ]
    );
    task["runtime"] = json!({});
    task["nextRuns"] = json!([]);
    s.json("PUT", &path, Some(task), 200);
    s.json("DELETE", &path, None, 204);
}

#[test]
fn edit_restart_and_delete_with_logs() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    let path = s.create(json!({
        "name": "probe",
        "kind": "resident",
        "command": "echo \"$MESSAGE\"",
        "environment": {"MESSAGE": "hello"}
    }));
    let run = s.run(&path);
    wait_until(|| s.history(&path)[0]["status"] == "succeeded");
    assert_eq!(s.bytes(&format!("{}/logs", execution(&run))), b"hello\n");
    let mut task = s.state(&path);
    task["name"] = json!("edited");
    s.json("PUT", &path, Some(task), 200);
    let cron = s.create(
        json!({"name":"cron","kind":"scheduled","command":"true","schedule":"0 9 * * MON-FRI"}),
    );
    assert_eq!(s.state(&cron)["nextRuns"].as_array().unwrap().len(), 5);
    s.json("DELETE", &cron, None, 204);
    drop(s);
    let s = Service::start(dir.path());
    assert_eq!(s.state(&path)["name"], "edited");
    assert_eq!(s.history(&path)[0]["exitCode"], 0);
    s.json("DELETE", &path, None, 204);
    assert_eq!(s.get("/api/tasks")["tasks"], json!([]));
    assert!(!Path::new(run["logPath"].as_str().unwrap()).exists());
}

#[test]
#[ignore = "requires ROOSTER_GO_BINARY built from 96c86ae"]
fn live_go_round_trip() {
    let go = std::path::PathBuf::from(std::env::var_os("ROOSTER_GO_BINARY").unwrap())
        .canonicalize()
        .unwrap();
    let dir = tempdir().unwrap();
    let root = dir.path();
    let legacy = Service::launch(command(&go, root));
    assert!(crate::rejected(command(Path::new(BINARY), root)).contains("in use"));
    let mut task = legacy.json(
        "POST",
        "/api/tasks",
        Some(json!({"kind":"resident","name":"历史","command":"printf legacy"})),
        201,
    );
    let path = format!("/api/tasks/{}", task["id"].as_str().unwrap());
    let run = legacy.run(&path);
    wait_until(|| legacy.history(&path)[0]["status"] == "succeeded");
    fs::write(root.join("snapshot.db"), legacy.bytes("/api/backup")).unwrap();
    drop(legacy);
    assert!(
        crate::run_cli(crate::storage::restore(root))
            .status
            .success()
    );
    let restored = Service::start(&root.join("restored"));
    assert_eq!(restored.get("/api/export")["tasks"], json!([task]));
    assert_eq!(restored.history(&path)[0]["id"], run["id"]);
    drop(restored);
    let rust = Service::start(root);
    assert!(crate::rejected(command(&go, root)).contains("in use"));
    assert_eq!(rust.get("/api/export")["tasks"], json!([task]));
    assert_eq!(rust.bytes(&format!("{}/logs", execution(&run))), b"legacy");
    task["name"] = json!("回退");
    rust.json("PUT", &path, Some(task), 200);
    drop(rust);
    let legacy = Service::launch(command(&go, root));
    assert_eq!(legacy.state(&path)["name"], "回退");
    check_contract(&legacy);
}

#[test]
fn http_limits_fallback_and_response_headers() {
    let dir = tempdir().unwrap();
    let s = Service::start(dir.path());
    assert_eq!(s.get("/api/health/?probe"), json!({"status":"ok"}));
    assert_eq!(
        s.json("POST", "/api/health", None, 404),
        json!({"error":"unsupported endpoint"})
    );
    let body = |size: usize| Some(json!("x".repeat(size - 2)));
    s.json("POST", "/api/missing", body(1 << 20), 404);
    assert_eq!(
        s.json("POST", "/api/missing", body((1 << 20) + 1), 422),
        json!({"error":"body exceeds 1 MiB"})
    );

    let client: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .build()
        .into();
    for (path, status) in [
        ("/", 200),
        ("/missing", 404),
        ("/api/missing", 404),
        ("/api/export", 200),
    ] {
        let response = client
            .get(format!("http://{}{path}", s.addr))
            .call()
            .unwrap();
        assert_eq!(response.status(), status);
        let headers = response.headers();
        assert_eq!(headers["x-frame-options"], "DENY");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        if path.starts_with("/api/") {
            assert_eq!(headers["cache-control"], "no-store");
            assert_eq!(headers["content-type"], "application/json");
        } else {
            assert!(!headers.contains_key("cache-control"));
        }
        if path == "/api/export" {
            assert_eq!(
                headers["content-disposition"],
                "attachment; filename=rooster-tasks.json"
            );
        }
    }
}
