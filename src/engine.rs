use crate::{environment, limits::Limits, logs, schedule, store};
use chrono::Utc;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn id() -> String {
    Uuid::new_v4().to_string()
}
fn now() -> String {
    Utc::now().to_rfc3339()
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub enabled: bool,
    name: String,
    description: String,
    link: String,
    command_mode: String,
    command: String,
    arguments: Vec<String>,
    working_dir: String,
    shell: String,
    environment: BTreeMap<String, String>,
    schedule: String,
    overlap_policy: String,
    restart_policy: String,
    max_retries: u32,
    min_run_seconds: u64,
    pub created_at: String,
    updated_at: String,
}
impl Task {
    pub fn parse(body: &[u8], old: Option<&Task>) -> Result<Self> {
        let mut input: Value = serde_json::from_slice(body)?;
        let fields = input.as_object_mut().ok_or("expected task object")?;
        if old.is_some() {
            fields.remove("runtime");
            fields.remove("nextRuns");
        }
        for key in ["arguments", "environment"] {
            if fields.get(key).is_some_and(Value::is_null) {
                fields.remove(key);
            }
        }
        let mut t: Self = serde_json::from_value(input)?;
        t.link = t.link.trim().to_owned();
        if t.command.trim().is_empty()
            || t.name.trim().is_empty()
            || !matches!(t.kind.as_str(), "resident" | "scheduled")
        {
            return Err("invalid task name, command or kind".into());
        }
        if !t.link.is_empty() {
            let (scheme, rest) = t.link.split_once("://").ok_or("invalid link")?;
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
                || authority.is_empty()
                || authority.chars().any(char::is_whitespace)
                || t.link.chars().any(char::is_control)
            {
                return Err("invalid link".into());
            }
        }
        if t.environment
            .iter()
            .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
        {
            return Err("invalid environment".into());
        }
        if t.command_mode.is_empty() {
            t.command_mode = "shell".into()
        }
        if t.overlap_policy.is_empty() {
            t.overlap_policy = "skip".into()
        }
        if t.restart_policy.is_empty() {
            t.restart_policy = "on_failure".into()
        }
        if !matches!(t.command_mode.as_str(), "exec" | "shell")
            || !matches!(t.overlap_policy.as_str(), "skip" | "parallel")
            || !matches!(t.restart_policy.as_str(), "never" | "always" | "on_failure")
        {
            return Err("invalid command mode or policy".into());
        }
        if t.max_retries == 0 {
            t.max_retries = 3
        }
        if t.min_run_seconds == 0 {
            t.min_run_seconds = 10
        }
        if t.kind == "scheduled" {
            schedule::upcoming(&t.schedule, 1)?;
        }
        t.updated_at = now();
        if let Some(o) = old {
            if t.kind != o.kind {
                return Err("cannot change kind".into());
            }
            t.id = o.id.clone();
            t.created_at = o.created_at.clone();
        } else {
            t.id = id();
            t.created_at = t.updated_at.clone()
        }
        Ok(t)
    }
    fn notify(&self, reason: &str) {
        #[cfg(feature = "desktop")]
        crate::desktop::failure(&self.id, &self.name, reason);
        #[cfg(not(feature = "desktop"))]
        let _ = reason;
    }
    fn command(&self, vars: &environment::Snapshot) -> Command {
        let mut c = if self.command_mode == "exec" {
            let mut cmd = Command::new(&self.command);
            cmd.args(&self.arguments);
            cmd
        } else {
            let mut cmd = Command::new(if self.shell.is_empty() {
                environment::shell()
            } else {
                self.shell.clone().into()
            });
            cmd.arg("-lc").arg(&self.command);
            cmd
        };
        if !self.working_dir.is_empty() {
            c.current_dir(&self.working_dir);
        }
        c.env_clear()
            .envs(vars)
            .envs(&self.environment)
            .stdin(Stdio::null())
            .process_group(0);
        c
    }
}
struct Run {
    child: Child,
    writer: Option<logs::Writer>,
    exited: Option<(std::process::ExitStatus, Instant)>,
    record: Value,
    start: Instant,
    stop: Option<Instant>,
}
impl Run {
    fn signal(&self, sig: i32) {
        if self.exited.is_some() {
            return;
        }
        // Each child leads its own process group. Never signal a reaped PID.
        unsafe {
            libc::killpg(self.child.id() as i32, sig);
        }
    }
    fn poll_exit(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if self.exited.is_none() {
            // Keep the leader waitable until its whole group has been signalled.
            // Reaping first would allow the kernel to recycle this PGID.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.child.id(),
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    return Ok(None);
                }
                return Err(err);
            }
            if unsafe { info.si_pid() } == 0 {
                return Ok(None);
            }
            self.signal(libc::SIGKILL);
            self.exited = Some((self.child.wait()?, Instant::now()));
            self.record["finishedAt"] = json!(now());
        }
        let (status, at) = self.exited.unwrap();
        if let Some(writer) = &mut self.writer {
            if !writer.is_finished() {
                if at.elapsed() >= Duration::from_secs(2) {
                    writer.cancel();
                }
                return Ok(None);
            }
            let writer = self.writer.take().unwrap();
            let result = writer.finish();
            if let Err(e) = result
                && !self.record["error"].is_string()
            {
                self.record["error"] = json!(format!("log writer: {e}"));
            }
        }
        Ok(Some(status))
    }
    fn stop(&mut self) {
        if self.stop.is_none() && self.exited.is_none() {
            self.stop = Some(Instant::now());
            self.signal(libc::SIGTERM);
            self.record["status"] = json!("stopping");
        }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if self.exited.is_none() {
            self.signal(libc::SIGKILL);
            let _ = self.child.wait();
        }
    }
}
pub struct Engine {
    pub db: Connection,
    pub tasks: BTreeMap<String, Task>,
    runs: BTreeMap<String, Run>,
    // Interrupted supervisors cannot be adopted. Keep the guard durable
    // across repeated restarts until their original group has disappeared.
    recovering: BTreeMap<String, Vec<(String, i32)>>,
    retry: BTreeMap<String, (u32, Instant)>,
    failures: BTreeMap<String, String>,
    next: BTreeMap<String, i64>,
    // A completed supervisor stays idle until explicitly enabled or relaunched.
    idle: BTreeSet<String>,
    pub dir: PathBuf,
    _lock: File,
    vars: environment::Snapshot,
    limits: Limits,
}
fn group_present(pid: i32) -> bool {
    // Signal zero only probes existence. A recycled group may delay startup,
    // but no process identified from the database is ever sent a real signal.
    unsafe {
        libc::killpg(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}
impl Engine {
    pub fn open(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        let dir = dir.canonicalize()?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("rooster.lock"))?;
        lock.try_lock()
            .map_err(|_| "Rooster data directory is in use; refusing to start another instance")?;
        let limits = Limits::load()?;
        let vars = environment::snapshot()?;
        let path = dir.join("rooster.db");
        // Some SQLite builds can initialize a short file as an empty DB.
        // Refuse truncated or redirected files before changing journal mode.
        if path.is_symlink()
            || (path.try_exists()? && (!path.is_file() || path.metadata()?.len() < 100))
        {
            return Err("invalid or truncated rooster.db".into());
        }
        let mut db = Connection::open(path)?;
        store::initialize(&mut db)?;
        let tasks = store::tasks(&db)?;
        let mut recovering = BTreeMap::<String, Vec<(String, i32)>>::new();
        let tx = db.transaction()?;
        {
            let mut stmt = tx.prepare(
                "SELECT task_id,id,pid FROM executions WHERE trigger='supervisor'
                AND status IN ('running','stopping') AND pid BETWEEN 2 AND 2147483647",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let pid = row.get(2)?;
                if group_present(pid) {
                    recovering
                        .entry(row.get(0)?)
                        .or_default()
                        .push((row.get(1)?, pid));
                }
            }
        }
        store::interrupted(&tx)?;
        for (id, _) in recovering.values().flatten() {
            tx.execute("UPDATE executions SET status='stopping',finished_at=NULL,error='interrupted: previous process group still present' WHERE id=?", [id])?;
        }
        tx.commit()?;
        Ok(Self {
            db,
            tasks,
            runs: BTreeMap::new(),
            recovering,
            retry: BTreeMap::new(),
            failures: BTreeMap::new(),
            next: BTreeMap::new(),
            idle: BTreeSet::new(),
            dir,
            _lock: lock,
            vars,
            limits,
        })
    }
    pub fn save(&mut self, mut t: Task) -> Result<()> {
        t.updated_at = now();
        store::save(&self.db, &t)?;
        self.idle.remove(&t.id);
        self.next.remove(&t.id);
        self.retry.remove(&t.id);
        self.failures.remove(&t.id);
        self.tasks.insert(t.id.clone(), t);
        Ok(())
    }
    pub fn editable(&self, key: &str) -> Result<&Task> {
        let t = self.tasks.get(key).ok_or("unknown task")?;
        if t.enabled || self.active(key) {
            return Err("disable and stop first".into());
        }
        Ok(t)
    }
    pub fn delete(&mut self, key: &str) -> Result<()> {
        self.editable(key)?;
        let ids = self
            .db
            .prepare("SELECT id FROM executions WHERE task_id=?")?
            .query_map([key], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            self.cleanup(&id, false)?;
        }
        self.db.execute("DELETE FROM tasks WHERE id=?", [key])?;
        self.tasks.remove(key);
        self.failures.remove(key);
        self.retry.remove(key);
        self.idle.remove(key);
        self.next.remove(key);
        Ok(())
    }
    fn active(&self, key: &str) -> bool {
        self.recovering.contains_key(key) || self.runs.values().any(|r| r.record["taskId"] == key)
    }
    pub fn ordered_tasks(&self) -> Vec<&Task> {
        let mut tasks: Vec<_> = self.tasks.values().collect();
        tasks.sort_by_key(|t| &t.created_at);
        tasks
    }
    pub fn view(&self, t: &Task) -> Result<Value> {
        let mut v = json!(t);
        v["runtime"] = if self.recovering.contains_key(&t.id) {
            json!({"state":"stopping","error":"上次运行的进程组仍存在，等待退出后恢复监督"})
        } else if let Some(r) = self.runs.values().find(|r| r.record["taskId"] == t.id) {
            if r.exited.is_some() {
                // Log drain or a database retry may outlive the actual PID.
                json!({"state":"stopping","executionId":r.record["id"]})
            } else {
                json!({"state":r.record["status"],"executionId":r.record["id"],"pid":r.child.id()})
            }
        } else if let Some((count, at)) = self.retry.get(&t.id) {
            let mut state = json!({"state":"failed","retryCount":count});
            if t.enabled {
                let next = Utc::now() + at.saturating_duration_since(Instant::now());
                state["state"] = json!("backoff");
                state["nextRetryAt"] = json!(next.to_rfc3339());
            }
            if let Some(error) = self.failures.get(&t.id) {
                state["error"] = json!(error);
            }
            state
        } else {
            json!({"state":"idle"})
        };
        if t.kind == "scheduled" {
            v["nextRuns"] = json!(
                schedule::upcoming(&t.schedule, 5)?
                    .into_iter()
                    .map(|d| d.to_rfc3339())
                    .collect::<Vec<_>>()
            )
        }
        Ok(v)
    }
    fn full(&self, key: &str) -> bool {
        (self.limits.total > 0 && self.runs.len() >= self.limits.total)
            || (self.limits.per > 0
                && self
                    .runs
                    .values()
                    .filter(|r| r.record["taskId"] == key)
                    .count()
                    >= self.limits.per)
    }
    pub fn start(&mut self, key: &str, trigger: &str) -> Result<Value> {
        let t = self.tasks.get(key).ok_or("unknown task")?;
        if self.recovering.contains_key(key) || (t.overlap_policy == "skip" && self.active(key)) {
            return Err("already running".into());
        }
        if self.full(key) {
            return Err("execution limit reached".into());
        }
        let uid = id();
        // Record log setup failures like other launch failures. An unsafe log
        // directory must never bring down unrelated running tasks.
        let path = self.dir.join("logs").join(key).join(format!("{uid}.log"));
        let stamp = now();
        let mut rec = json!({"id":uid,"taskId":key,"status":"starting","trigger":trigger,"createdAt":stamp,"logPath":path});
        store::record(&self.db, &rec)?;
        let child = self
            .log_path(key, &uid)
            .and_then(|safe_path| Ok(logs::spawn(t.command(&self.vars), safe_path)?));
        match child {
            Ok((child, writer)) => {
                rec["startedAt"] = json!(now());
                rec["status"] = json!("running");
                rec["pid"] = json!(child.id());
                let mut run = Run {
                    child,
                    writer: Some(writer),
                    exited: None,
                    record: rec.clone(),
                    start: Instant::now(),
                    stop: None,
                };
                if let Err(err) = store::record(&self.db, &rec) {
                    // Keep ownership until tick reaps the group and persists
                    // the failure, including retries if storage is still busy.
                    run.signal(libc::SIGKILL);
                    run.record["status"] = json!("stopping");
                    run.record["error"] = json!(format!("record running execution: {err}"));
                    self.runs.insert(uid, run);
                    return Err(err);
                }
                self.runs.insert(uid, run);
            }
            Err(e) => {
                rec["status"] = json!("failed");
                rec["error"] = json!(e.to_string());
                rec["finishedAt"] = json!(now());
                store::record(&self.db, &rec)?;
                if trigger == "supervisor" {
                    self.finished(key, Some(e.to_string()))?
                } else {
                    t.notify("启动失败");
                    if trigger == "manual" {
                        return Err(e.to_string().into());
                    }
                }
            }
        }
        Ok(rec)
    }
    fn finished(&mut self, key: &str, error: Option<String>) -> Result<()> {
        let failed = error.is_some();
        let t = &self.tasks[key];
        if !t.enabled {
            return Ok(());
        }
        self.failures.remove(key);
        let n = if failed {
            self.retry.get(key).map_or(1, |(n, _)| n.saturating_add(1))
        } else {
            0
        };
        if t.restart_policy == "never" || (!failed && t.restart_policy == "on_failure") {
            self.retry.remove(key);
            self.idle.insert(key.into());
            if failed {
                t.notify("自动运行已停止");
            }
        } else if t.max_retries > 0 && n >= t.max_retries {
            let mut disabled = t.clone();
            disabled.enabled = false;
            if let Err(err) = self.save(disabled) {
                // Do not restart a failed supervisor or terminate unrelated
                // children if the retry limit cannot be persisted.
                self.idle.insert(key.into());
                self.retry.remove(key);
                eprintln!("cannot disable {key}: {err}");
                return Ok(());
            }
            self.retry.insert(key.into(), (n, Instant::now()));
            if let Some(error) = error {
                self.failures.insert(key.into(), error);
            }
            if failed {
                self.tasks[key].notify("自动运行已停止")
            }
        } else {
            if let Some(error) = error {
                self.failures.insert(key.into(), error);
            }
            self.retry.insert(
                key.into(),
                (n, Instant::now() + Duration::from_secs(1 << n.min(4))),
            );
        }
        Ok(())
    }
    pub fn enable(&mut self, key: &str, on: bool) -> Result<()> {
        let t = self.tasks.get(key).ok_or("unknown task")?;
        if on && t.enabled && !self.idle.contains(key) {
            return Ok(());
        }
        let mut t = t.clone();
        t.enabled = on;
        self.save(t)?;
        if !on {
            for r in self
                .runs
                .values_mut()
                .filter(|r| r.record["taskId"] == key && r.record["trigger"] == "supervisor")
            {
                r.stop()
            }
        }
        Ok(())
    }
    pub fn stop(&mut self, uid: &str) -> Result<()> {
        let r = self.runs.get(uid).ok_or("inactive execution")?;
        let key = r.record["taskId"].as_str().unwrap().to_owned();
        if r.exited.is_some() {
            return Err("inactive execution".into());
        }
        if self.tasks[&key].kind == "resident" && self.tasks[&key].enabled {
            self.enable(&key, false)?
        }
        let run = self.runs.get_mut(uid).unwrap();
        run.stop();
        store::record(&self.db, &run.record)?;
        Ok(())
    }
    // Signals and mutations wake the scheduler. Recheck wall clock after
    // sleep or clock changes, even when the next calendar event is far away.
    pub fn delay(&self) -> Duration {
        let mut delay = Duration::from_secs(if self.recovering.is_empty() { 30 } else { 2 });
        for r in self.runs.values() {
            if r.exited.is_some() {
                delay = delay.min(Duration::from_millis(if r.writer.is_some() {
                    10
                } else {
                    1000
                }));
            } else if let Some(stop) = r.stop {
                delay = delay.min(
                    Duration::from_secs(2)
                        .saturating_sub(stop.elapsed())
                        .max(Duration::from_millis(10)),
                );
            } else if !self.limits.timeout.is_zero() {
                delay = delay.min(self.limits.timeout.saturating_sub(r.start.elapsed()));
            }
        }
        for (key, (_, at)) in &self.retry {
            if self.tasks[key].enabled
                && !self.idle.contains(key)
                && !self.active(key)
                && !self.full(key)
            {
                delay = delay.min(at.saturating_duration_since(Instant::now()));
            }
        }
        if let Some(&ts) = self.next.values().min() {
            let millis = ts
                .saturating_mul(1000)
                .saturating_sub(Utc::now().timestamp_millis());
            delay = delay.min(Duration::from_millis(millis.max(0) as u64));
        }
        delay.max(Duration::from_millis(1))
    }
    pub fn tick(&mut self, shutdown: bool) -> Result<bool> {
        let mut done = vec![];
        for (uid, r) in &mut self.runs {
            // A command can finish between polls, before its deadline.
            let exit = r.poll_exit()?;
            if exit.is_none() && r.exited.is_some() {
                continue;
            }
            if exit.is_none()
                && !shutdown
                && r.stop.is_none()
                && !self.limits.timeout.is_zero()
                && r.start.elapsed() >= self.limits.timeout
            {
                r.stop();
                r.record["error"] = json!("context deadline exceeded");
            }
            if exit.is_none() && shutdown {
                r.stop()
            }
            if exit.is_none()
                && r.stop
                    .is_some_and(|s| s.elapsed() >= Duration::from_secs(2))
            {
                r.signal(libc::SIGKILL)
            }
            if let Some(exit) = exit {
                let rec = &mut r.record;
                rec["exitCode"] = json!(exit.code().unwrap_or(-1));
                if !exit.success() && r.stop.is_none() && !rec["error"].is_string() {
                    rec["error"] = json!(exit.to_string());
                }
                rec["status"] = json!(if rec["error"].is_string() {
                    "failed"
                } else if r.stop.is_some() {
                    "canceled"
                } else if exit.success() {
                    "succeeded"
                } else {
                    "failed"
                });
                if let Err(err) = store::record(&self.db, rec) {
                    eprintln!("save execution {uid}: {err}");
                    if !shutdown {
                        continue;
                    }
                }
                done.push((uid.clone(), exit.success() && !rec["error"].is_string()));
            }
        }
        for (uid, ok) in done {
            let r = self.runs.remove(&uid).unwrap();
            if shutdown || (r.stop.is_some() && !r.record["error"].is_string()) {
                continue;
            }
            if r.record["trigger"] != "supervisor" {
                if !ok {
                    self.tasks[r.record["taskId"].as_str().unwrap()].notify("执行失败")
                }
            } else {
                let key = r.record["taskId"].as_str().unwrap();
                let error = if !ok {
                    Some(
                        r.record["error"]
                            .as_str()
                            .unwrap_or("execution failed")
                            .to_owned(),
                    )
                } else if r.exited.unwrap().1.duration_since(r.start).as_secs()
                    < self.tasks[key].min_run_seconds
                {
                    Some("exited before minRunSeconds".to_owned())
                } else {
                    None
                };
                self.finished(key, error)?;
            }
        }
        if shutdown {
            return Ok(self.runs.is_empty());
        }
        self.recovering.retain(|_, groups| {
            groups.retain(|(id, pid)| {
                if group_present(*pid) { return true; }
                if let Err(err) = self.db.execute("UPDATE executions SET status='failed',finished_at=?,error='interrupted' WHERE id=?", [now(),id.clone()]) {
                    eprintln!("recover {id}: {err}");
                    return true;
                }
                false
            });
            !groups.is_empty()
        });
        let mut due = vec![];
        let now = Utc::now().timestamp();
        for (key, t) in self.tasks.iter().filter(|(_, t)| t.enabled) {
            if t.kind == "resident" {
                if !self.idle.contains(key)
                    && !self.active(key)
                    && self
                        .retry
                        .get(key)
                        .is_none_or(|(_, at)| Instant::now() >= *at)
                {
                    due.push((key.clone(), "supervisor"))
                }
            } else {
                let next = self.next.get(key).copied();
                if next.is_some_and(|ts| ts > now) {
                    continue;
                }
                let ts = schedule::upcoming(&t.schedule, 1)?
                    .into_iter()
                    .next()
                    .map_or(i64::MAX, |d| d.timestamp());
                self.next.insert(key.clone(), ts);
                if next.is_some() && (t.overlap_policy == "parallel" || !self.active(key)) {
                    due.push((key.clone(), "schedule"))
                }
            }
        }
        for (key, trigger) in due {
            if !self.full(&key)
                && let Err(err) = self.start(&key, trigger)
            {
                eprintln!("start {key}: {err}");
                if trigger == "supervisor" {
                    self.retry.entry(key).or_insert((0, Instant::now())).1 =
                        Instant::now() + Duration::from_secs(2);
                }
            }
        }
        Ok(false)
    }
}
