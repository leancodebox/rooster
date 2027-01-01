use crate::common::*;
use serde_json::json;
use std::{
    env,
    mem::{size_of_val, zeroed},
    path::Path,
    ptr::from_mut,
    thread,
    time::{Duration, Instant},
};

struct Sample {
    usage: libc::rusage_info_v0,
    task: libc::proc_taskinfo,
    fds: usize,
}

fn sample(pid: u32) -> Sample {
    let pid = i32::try_from(pid).unwrap();
    // SAFETY: zero is valid for these C structs of integers. Each libproc
    // flavor is paired with its corresponding output layout and buffer size.
    unsafe {
        let mut usage: libc::rusage_info_v0 = zeroed();
        assert_eq!(
            libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, from_mut(&mut usage).cast()),
            0
        );
        let mut task: libc::proc_taskinfo = zeroed();
        let size = size_of_val(&task) as i32;
        assert_eq!(
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                from_mut(&mut task).cast(),
                size
            ),
            size
        );
        let mut buf = [0_u64; 8192];
        let max = size_of_val(&buf) as i32;
        let bytes = libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, buf.as_mut_ptr().cast(), max);
        assert!(bytes > 0 && bytes < max, "invalid or truncated fd list");
        Sample {
            usage,
            task,
            fds: bytes as usize / size_of::<libc::proc_fdinfo>(),
        }
    }
}

fn report<T>(s: &Service, label: &str, action: impl FnOnce() -> T) -> T {
    let before = sample(s.pid());
    let start = Instant::now();
    let result = action();
    let after = sample(s.pid());
    let elapsed = start.elapsed().as_secs_f64();
    let (a, b) = (before.usage, after.usage);
    let mut clock = mach2::mach_time::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: clock points to a writable mach_timebase_info.
    assert_eq!(
        unsafe { mach2::mach_time::mach_timebase_info(&mut clock) },
        0
    );
    let ticks = (b.ri_user_time - a.ri_user_time) + (b.ri_system_time - a.ri_system_time);
    let cpu = ticks as f64 * f64::from(clock.numer) / f64::from(clock.denom) / 1e7 / elapsed;
    println!(
        "{label} {} {} {} {} {} {} {} {cpu:.3} {elapsed:.3}",
        b.ri_resident_size / 1024,
        b.ri_phys_footprint / 1024,
        after.task.pti_threadnum,
        after.fds,
        b.ri_pkg_idle_wkups - a.ri_pkg_idle_wkups,
        b.ri_interrupt_wkups - a.ri_interrupt_wkups,
        after.task.pti_csw - before.task.pti_csw
    );
    result
}

fn idle(s: &Service, label: &str, seconds: u64) {
    report(s, label, || thread::sleep(Duration::from_secs(seconds)));
}

fn workers(s: &Service) {
    let task = s.create(json!({
        "name": "worker",
        "kind": "resident",
        "commandMode": "exec",
        "command": "/bin/sleep",
        "arguments": ["30"],
        "overlapPolicy": "parallel"
    }));
    let runs: Vec<_> = (0..10).map(|_| s.run(&task)).collect();
    idle(s, "workers", 5);
    let rss: u64 = runs
        .iter()
        .map(|r| {
            sample(r["pid"].as_u64().unwrap().try_into().unwrap())
                .usage
                .ri_resident_size
        })
        .sum();
    println!("child RSS KiB {}", rss / 1024);
    for run in runs {
        s.post(&format!("{}/stop", execution(&run)), 202);
    }
    wait_until(|| s.history(&task).iter().all(|r| r["status"] == "canceled"));
    idle(s, "stopped", 4);
}

fn stress(s: &Service) {
    let fast = s.create(json!({
        "name": "fast",
        "kind": "resident",
        "commandMode": "exec",
        "command": "/usr/bin/true",
        "overlapPolicy": "parallel"
    }));
    for i in 0..3 {
        report(s, &format!("fast{i}"), || {
            for _ in 0..50 {
                s.run(&fast);
            }
            wait_until(|| {
                let rows = s.history(&fast);
                rows.len() == (i + 1) * 50 && rows.iter().all(|r| r["status"] == "succeeded")
            });
        });
    }
    let log = s.create(json!({
        "name": "output",
        "kind": "resident",
        "commandMode": "exec",
        "command": "/usr/bin/head",
        "arguments": ["-c","90000000","/dev/zero"]
    }));
    let base = report(s, "output", || {
        let run = s.run(&log);
        wait_until(|| s.history(&log)[0]["status"] == "succeeded");
        execution(&run)
    });
    thread::sleep(Duration::from_millis(500));
    let files = s.get(&format!("{base}/logfiles"));
    let files = files["archives"].as_array().unwrap();
    assert!(!files.is_empty());
    println!("archives {}", files.len());
    report(s, "tails", || {
        for file in files {
            let name = file["name"].as_str().unwrap();
            assert_eq!(s.bytes(&format!("{base}/logs?archive={name}")).len(), 65536);
        }
    });
    idle(s, "recovered", 4);
}

fn http(s: &Service) {
    for (path, expected) in [
        ("health", r#"{"status":"ok"}"#),
        ("tasks", r#"{"tasks":[]}"#),
    ] {
        let url = format!("http://{}/api/{path}", s.addr);
        for clients in [1, 8] {
            let start = Instant::now();
            report(s, &format!("{path}-{clients}"), || {
                thread::scope(|scope| {
                    for _ in 0..clients {
                        scope.spawn(|| {
                            let agent: ureq::Agent = ureq::Agent::config_builder()
                                .proxy(None)
                                .timeout_global(Some(Duration::from_secs(5)))
                                .build()
                                .into();
                            for _ in 0..20000 / clients {
                                let mut response = agent.get(&url).call().unwrap();
                                assert_eq!(response.status(), 200);
                                assert_eq!(
                                    response.body_mut().read_to_vec().unwrap(),
                                    expected.as_bytes()
                                );
                            }
                        });
                    }
                })
            });
            println!("requests/s {:.0}", 20000. / start.elapsed().as_secs_f64());
        }
    }
}

pub fn measure() {
    let root = tempfile::tempdir().unwrap();
    let tray = env::var_os("TRAY").is_some();
    let binary = if tray {
        Path::new("target/Rooster.app/Contents/MacOS/rooster")
    } else {
        Path::new(BINARY)
    }
    .canonicalize()
    .unwrap();
    let start = Instant::now();
    let s = Service::launch(command(&binary, root.path()));
    println!(
        "ready ms {:.2} bytes {}",
        start.elapsed().as_secs_f64() * 1000.,
        binary.metadata().unwrap().len()
    );
    if env::var_os("START_ONLY").is_some() {
        return;
    }
    println!("stage rssKiB footprintKiB threads fd pkg interrupt ctx cpu% seconds");
    thread::sleep(Duration::from_secs(1));
    idle(
        &s,
        "idle",
        env::var("IDLE_SECONDS").map_or(6, |v| v.parse().unwrap()),
    );
    if env::var_os("HTTP_BENCH").is_some() {
        return http(&s);
    }
    if tray {
        return;
    }
    if env::var_os("WORKERS").is_some() {
        return workers(&s);
    }
    let mut count = 0;
    if env::var_os("CLEAN_TASKS").is_none() {
        stress(&s);
        count = 2;
    }
    for target in [10, 100, 1000] {
        while count < target {
            s.create(json!({
                "name": format!("calendar{count}"),
                "kind": "scheduled",
                "enabled": true,
                "schedule": "0 0 1 1 *",
                "command": "true"
            }));
            count += 1;
        }
        report(&s, &format!("list{target}"), || {
            assert_eq!(
                s.get("/api/tasks")["tasks"].as_array().unwrap().len(),
                target
            )
        });
        idle(&s, &format!("idle{target}"), 5);
    }
    let rounds = env::var("SOAK")
        .map(|s| {
            s.parse::<usize>()
                .expect("SOAK must be a count of 10-second intervals")
        })
        .unwrap_or(0);
    for i in 0..rounds {
        idle(&s, &format!("soak{i}"), 10);
    }
}
