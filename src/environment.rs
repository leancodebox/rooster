use crate::engine::Result;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    io::Read,
    os::unix::{ffi::OsStringExt, process::CommandExt},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
pub type Snapshot = BTreeMap<OsString, OsString>;
pub fn shell() -> OsString {
    env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/bash".into()
            }
        })
}
fn fallback(vars: &mut Snapshot) -> Result<()> {
    let path = vars.entry("PATH".into()).or_default();
    let mut paths: Vec<_> = env::split_paths(path)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    for p in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        if !paths.iter().any(|v| v == std::path::Path::new(p)) {
            paths.push(p.into())
        }
    }
    *path = env::join_paths(paths)?;
    Ok(())
}
fn login() -> Result<Snapshot> {
    let mut vars = env::vars_os().collect();
    fallback(&mut vars)?;
    let mut child = Command::new(shell())
        .args(["-lic", "printf '\\0'; /usr/bin/env -0"])
        .envs(vars)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pipe = child.stdout.take().unwrap();
    let read = thread::spawn(move || {
        let mut buf = vec![];
        const MAX: u64 = 4 * 1024 * 1024;
        pipe.take(MAX + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX {
            return Err(std::io::Error::other("login environment too large"));
        }
        Ok(buf)
    });
    let start = Instant::now();
    loop {
        if read.is_finished()
            && let Some(status) = child.try_wait()?
        {
            if !status.success() {
                return Err("login shell failed".into());
            }
            break;
        }
        if start.elapsed() > Duration::from_secs(15) {
            unsafe {
                libc::killpg(child.id() as i32, libc::SIGKILL);
            }
            let _ = child.wait();
            return Err("login shell timed out".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    let mut loaded = Snapshot::new();
    for pair in read
        .join()
        .map_err(|_| "environment reader failed")??
        .split(|&c| c == 0)
        .skip(1)
    {
        if let Some(i) = pair.iter().position(|&c| c == b'=')
            && i > 0
        {
            loaded.insert(
                OsString::from_vec(pair[..i].to_vec()),
                OsString::from_vec(pair[i + 1..].to_vec()),
            );
        }
    }
    if loaded
        .get(std::ffi::OsStr::new("PATH"))
        .is_none_or(|v| v.is_empty())
    {
        return Err("login shell returned no PATH".into());
    }
    fallback(&mut loaded)?;
    Ok(loaded)
}
pub fn snapshot() -> Result<Snapshot> {
    for _ in 0..2 {
        if let Ok(vars) = login() {
            return Ok(vars);
        }
        thread::sleep(Duration::from_secs(2));
    }
    login()
}
