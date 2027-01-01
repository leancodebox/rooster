//! Isolated real-process harness shared by Cargo integration tests and benchmarks.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    net::SocketAddr,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use ureq::{Agent, http::Request};

pub const BINARY: &str = env!("CARGO_BIN_EXE_rooster");

pub fn command(binary: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("ROOSTER_LISTEN", "127.0.0.1:0")
        .env("ROOSTER_DATA_DIR", root)
        .env("ROOSTER_NO_BROWSER", "1")
        .stdin(Stdio::null());
    cmd
}

#[track_caller]
pub fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "condition not met within 8 seconds"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

pub struct Service {
    child: Child,
    crashed: bool,
    interrupted: bool,
    pub addr: SocketAddr,
    client: Agent,
}

impl Service {
    pub fn start(root: &Path) -> Self {
        Self::launch(command(Path::new(BINARY), root))
    }

    pub fn launch(mut cmd: Command) -> Self {
        let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        let stderr = child.stderr.take().unwrap();
        let mut service = Self {
            child,
            crashed: false,
            interrupted: false,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            client: Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
                .into(),
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut lines = BufReader::new(stderr).lines();
            let _ = tx.send(lines.next().transpose());
            for line in lines.map_while(Result::ok) {
                eprintln!("{line}");
            }
        });
        let line = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("startup timeout")
            .unwrap()
            .expect("server exited before announcing its address");
        // Never send a request to a guessed port or follow a redirect.
        service.addr = line
            .strip_prefix("rooster ready http://")
            .or_else(|| {
                line.split_once("rooster ready url=http://")?
                    .1
                    .split_whitespace()
                    .next()
            })
            .unwrap_or_else(|| panic!("unexpected startup: {line}"))
            .parse()
            .unwrap();
        assert_eq!(service.addr.ip(), std::net::Ipv4Addr::LOCALHOST);
        assert_ne!(service.addr.port(), 0);
        assert!(service.child.try_wait().unwrap().is_none());
        assert_eq!(service.get("/api/health"), json!({"status":"ok"}));
        service
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn interrupt(&mut self) {
        // The child is still ours and has not been reaped.
        assert_eq!(unsafe { libc::kill(self.pid() as i32, libc::SIGINT) }, 0);
        self.interrupted = true;
    }

    pub fn crash(mut self) {
        self.child.kill().unwrap();
        self.crashed = true;
        assert_eq!(self.child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (u16, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .header("connection", "close")
            .uri(format!("http://{}{path}", self.addr));
        for &(key, value) in headers {
            req = req.header(key, value);
        }
        let response = match body {
            Some(v) => self.client.run(
                req.header("content-type", "application/json")
                    .body(v.to_string())
                    .unwrap(),
            ),
            None => self.client.run(req.body(()).unwrap()),
        }
        .unwrap_or_else(|err| panic!("{method} {path}: {err}"));
        (
            response.status().as_u16(),
            response.into_body().read_to_vec().unwrap(),
        )
    }

    #[track_caller]
    pub fn bytes(&self, path: &str) -> Vec<u8> {
        let (status, bytes) = self.request("GET", path, None, &[]);
        assert_eq!(status, 200, "{path}");
        bytes
    }

    #[track_caller]
    pub fn json(&self, method: &str, path: &str, body: Option<Value>, expected: u16) -> Value {
        let (status, bytes) = self.request(method, path, body, &[]);
        assert_eq!(
            status,
            expected,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        if status == 204 {
            assert!(bytes.is_empty());
            return Value::Null;
        }
        serde_json::from_slice(&bytes).unwrap()
    }

    #[track_caller]
    pub fn get(&self, path: &str) -> Value {
        self.json("GET", path, None, 200)
    }
    #[track_caller]
    pub fn post(&self, path: &str, status: u16) -> Value {
        self.json("POST", path, None, status)
    }
    pub fn create(&self, task: Value) -> String {
        let task = self.json("POST", "/api/tasks", Some(task), 201);
        format!("/api/tasks/{}", task["id"].as_str().unwrap())
    }
    pub fn run(&self, path: &str) -> Value {
        self.post(&format!("{path}/executions"), 202)
    }
    pub fn history(&self, path: &str) -> Vec<Value> {
        serde_json::from_value(
            self.get(&format!("{path}/executions?limit=200"))["executions"].take(),
        )
        .unwrap()
    }
    pub fn state(&self, path: &str) -> Value {
        self.get("/api/tasks")["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == path.rsplit('/').next().unwrap())
            .unwrap()
            .clone()
    }
}

pub fn execution(run: &Value) -> String {
    format!("/api/executions/{}", run["id"].as_str().unwrap())
}

impl Drop for Service {
    fn drop(&mut self) {
        if !self.interrupted && self.child.try_wait().unwrap().is_some() {
            assert!(
                self.crashed || thread::panicking(),
                "daemon exited unexpectedly"
            );
            return;
        }
        // The child is still ours and has not been reaped.
        if !self.interrupted {
            unsafe {
                libc::kill(self.pid() as i32, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if self.child.try_wait().unwrap().is_none() {
            let _ = self.child.kill();
        }
        let exit = self.child.wait().unwrap();
        if !thread::panicking() {
            assert!(exit.success(), "daemon exited with {exit}");
        }
    }
}
