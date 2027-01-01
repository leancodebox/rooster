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
#[serde(default, rename_all = "camelCase")]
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
        let mut t: Self = serde_json::from_slice(body)?;
        if t.command.trim().is_empty()
            || t.name.trim().is_empty()
            || !matches!(t.kind.as_str(), "resident" | "scheduled")
        {
            return Err("invalid task name, command or kind".into());
        }
        if !t.link.is_empty() && !(t.link.starts_with("http://") || t.link.starts_with("https://"))
        {
            return Err("invalid link".into());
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
    record: Value,
    start: Instant,
    stop: Option<Instant>,
}
impl Run {
    fn signal(&self, sig: i32) {
        // Each child leads its own process group.
        unsafe {
            libc::killpg(self.child.id() as i32, sig);
        }
    }
    fn stop(&mut self) {
        if self.stop.is_none() {
            self.stop = Some(Instant::now());
            self.signal(libc::SIGTERM);
            self.record["status"] = json!("stopping");
        }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.signal(libc::SIGKILL);
            let _ = self.child.wait();
        }
    }
}
pub struct Engine {
    pub db: Connection,
    pub tasks: BTreeMap<String, Task>,
    runs: BTreeMap<String, Run>,
    retry: BTreeMap<String, (u32, Instant)>,
    next: BTreeMap<String, i64>,
    // A completed supervisor stays idle until explicitly enabled or relaunched.
    idle: BTreeSet<String>,
    pub dir: PathBuf,
    _lock: File,
    vars: environment::Snapshot,
    limits: Limits,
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
        let mut db = Connection::open(dir.join("rooster.db"))?;
        store::initialize(&mut db)?;
        let tasks = store::tasks(&db)?;
        store::interrupted(&db)?;
        Ok(Self {
            db,
            tasks,
            runs: BTreeMap::new(),
            retry: BTreeMap::new(),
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
        self.retry.remove(key);
        self.idle.remove(key);
        self.next.remove(key);
        Ok(())
    }
    fn active(&self, key: &str) -> bool {
        self.runs.values().any(|r| r.record["taskId"] == key)
    }
    pub fn view(&self, t: &Task) -> Result<Value> {
        let mut v = json!(t);
        v["runtime"] = if let Some(r) = self.runs.values().find(|r| r.record["taskId"] == t.id) {
            json!({"state":r.record["status"],"executionId":r.record["id"],"pid":r.child.id()})
        } else if let Some((count, at)) = self.retry.get(&t.id) {
            let next = Utc::now() + at.saturating_duration_since(Instant::now());
            json!({"state":"backoff","retryCount":count,"nextRetryAt":next.to_rfc3339()})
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
        if t.overlap_policy == "skip" && self.active(key) {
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
        let mut rec = json!({"id":uid,"taskId":key,"status":"running","trigger":trigger,"createdAt":stamp,"startedAt":stamp,"logPath":path});
        let child = self
            .log_path(key, &uid)
            .and_then(|safe_path| Ok(logs::spawn(t.command(&self.vars), safe_path)?));
        match child {
            Ok(child) => {
                rec["pid"] = json!(child.id());
                let run = Run {
                    child,
                    record: rec.clone(),
                    start: Instant::now(),
                    stop: None,
                };
                store::record(&self.db, &rec)?;
                self.runs.insert(uid, run);
            }
            Err(e) => {
                rec["status"] = json!("failed");
                rec["error"] = json!(e.to_string());
                rec["finishedAt"] = json!(now());
                store::record(&self.db, &rec)?;
                if trigger == "supervisor" {
                    self.finished(key, true)?
                } else {
                    t.notify("启动失败")
                }
            }
        }
        Ok(rec)
    }
    fn finished(&mut self, key: &str, failed: bool) -> Result<()> {
        let mut t = self.tasks[key].clone();
        if !t.enabled {
            return Ok(());
        }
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
        } else if n >= t.max_retries {
            t.enabled = false;
            self.save(t)?;
            if failed {
                self.tasks[key].notify("自动运行已停止")
            }
        } else {
            self.retry.insert(
                key.into(),
                (n, Instant::now() + Duration::from_secs(1 << n.min(4))),
            );
        }
        Ok(())
    }
    pub fn enable(&mut self, key: &str, on: bool) -> Result<()> {
        let mut t = self.tasks.get(key).ok_or("unknown task")?.clone();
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
        if self.tasks[&key].kind == "resident" {
            self.enable(&key, false)?
        }
        self.runs.get_mut(uid).unwrap().stop();
        Ok(())
    }
    pub fn tick(&mut self, shutdown: bool) -> Result<bool> {
        let mut done = vec![];
        for (uid, r) in &mut self.runs {
            // A command can finish between polls, before its deadline.
            let exit = r.child.try_wait()?;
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
                if r.stop.is_some() {
                    r.signal(libc::SIGKILL)
                }
                let rec = &mut r.record;
                rec["finishedAt"] = json!(now());
                rec["exitCode"] = json!(exit.code());
                rec["status"] = json!(if rec["error"].is_string() {
                    "failed"
                } else if r.stop.is_some() {
                    "canceled"
                } else if exit.success() {
                    "succeeded"
                } else {
                    "failed"
                });
                store::record(&self.db, rec)?;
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
                self.finished(
                    key,
                    !ok || r.start.elapsed().as_secs() < self.tasks[key].min_run_seconds,
                )?;
            }
        }
        if shutdown {
            return Ok(self.runs.is_empty());
        }
        let mut due = vec![];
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
                if next.is_some_and(|ts| ts > Utc::now().timestamp()) {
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
            if !self.full(&key) {
                self.start(&key, trigger)?;
            }
        }
        Ok(false)
    }
}
