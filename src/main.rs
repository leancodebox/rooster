#[cfg(feature = "desktop")]
mod desktop;
mod engine;
mod environment;
mod limits;
mod logs;
mod schedule;
mod store;
use engine::{Engine, Result, Task};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tiny_http::{Header, Request, Response, Server};

type Reply = tiny_http::ResponseBox;
fn bytes(code: u16, mime: &str, data: Vec<u8>) -> Reply {
    Response::from_data(data)
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", mime).unwrap())
        .boxed()
}
fn reply(code: u16, data: Value) -> Reply {
    bytes(code, "application/json", data.to_string().into_bytes())
}
include!(concat!(env!("OUT_DIR"), "/assets.rs"));
fn asset(url: &str) -> Result<Reply> {
    let key = if url == "/" {
        "index.html"
    } else {
        url.trim_start_matches('/')
    };
    let Some(data) = embedded(key) else {
        return Ok(bytes(404, "text/plain", vec![]));
    };
    let path = std::path::Path::new(key);
    let mime = match path.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("woff2") => "font/woff2",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => return Err("unsupported asset".into()),
    };
    if cfg!(feature = "sandbox") && key == "index.html" {
        let html=std::str::from_utf8(data)?.replace("<title>Rooster</title>","<title>Rooster · 测试空间</title>").replace("<body>","<body><div style='background:#fef3c7;color:#78350f;text-align:center;font:13px/24px system-ui'>测试空间 · 127.0.0.1:19191 · 独立数据库</div>");
        return Ok(bytes(200, mime, html.into_bytes()));
    }
    Ok(bytes(200, mime, data.to_vec()))
}
fn attachment(r: Reply, name: &str) -> Reply {
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    r.with_header(
        Header::from_bytes(
            "Content-Disposition",
            format!("attachment; filename={name}"),
        )
        .unwrap(),
    )
}
fn api(
    mut e: MutexGuard<'_, Engine>,
    method: &str,
    path: &str,
    query: &str,
    body: &[u8],
) -> Result<Reply> {
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        ("GET", ["api", "health"]) => Ok(reply(200, json!({"status":"ok"}))),
        ("GET", ["api", "tasks"]) => {
            // Serialize one view at a time instead of cloning the entire JSON tree.
            let mut data = br#"{"tasks":["#.to_vec();
            for (i, task) in e.ordered_tasks().into_iter().enumerate() {
                if i != 0 {
                    data.push(b',');
                }
                serde_json::to_writer(&mut data, &e.view(task)?)?;
            }
            data.extend_from_slice(b"]}");
            Ok(bytes(200, "application/json", data))
        }
        ("POST", ["api", "tasks"]) | ("PUT", ["api", "tasks", _]) => {
            let old = if parts.len() == 3 {
                Some(e.editable(parts[2])?)
            } else {
                None
            };
            let t = Task::parse(body, old)?;
            let code = if old.is_some() { 200 } else { 201 };
            let key = t.id.clone();
            e.save(t)?;
            Ok(reply(code, json!(e.tasks[&key])))
        }
        ("DELETE", ["api", "tasks", key]) => {
            e.delete(key)?;
            Ok(bytes(204, "text/plain", vec![]))
        }
        ("POST", ["api", "tasks", key, op @ ("enable" | "disable")]) => {
            let enabled = *op == "enable";
            e.enable(key, enabled)?;
            Ok(reply(200, json!({"enabled":enabled})))
        }
        ("POST", ["api", "tasks", key, "executions"]) => Ok(reply(202, e.start(key, "manual")?)),
        ("GET", ["api", "tasks", key, "executions"]) => {
            let n = query
                .split('&')
                .find_map(|v| v.strip_prefix("limit="))
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|v| (1..=200).contains(v))
                .unwrap_or(50);
            let rows = store::history(&e.db, key, n)?;
            Ok(reply(200, json!({"executions":rows})))
        }
        ("POST", ["api", "executions", uid, "stop"]) => {
            e.stop(uid)?;
            Ok(reply(202, json!({"status":"stopping"})))
        }
        ("GET", ["api", "executions", uid, "logfiles"]) => {
            Ok(reply(200, json!({"archives":e.log_files(uid)?})))
        }
        ("GET", ["api", "executions", uid, "logs"]) => {
            let archive = query
                .split('&')
                .find_map(|v| v.strip_prefix("archive="))
                .filter(|v| !v.is_empty());
            let file = e.log(uid, archive)?;
            drop(e); // Inflate outside the scheduler lock.
            if query.split('&').any(|v| v == "download=1") {
                return Ok(attachment(
                    Response::from_file(file)
                        .with_header(
                            Header::from_bytes(
                                "Content-Type",
                                if archive.is_some() {
                                    "application/octet-stream"
                                } else {
                                    "text/plain; charset=utf-8"
                                },
                            )
                            .unwrap(),
                        )
                        .boxed(),
                    &archive.map_or_else(|| format!("{uid}.log"), str::to_owned),
                ));
            }
            Ok(bytes(
                200,
                "text/plain; charset=utf-8",
                logs::tail(file, archive.is_some_and(|name| name.ends_with(".gz")))?,
            ))
        }
        ("GET", ["api", "skill"]) => Ok(bytes(
            200,
            "text/markdown; charset=utf-8",
            include_bytes!("../docs/agent/SKILL.md").to_vec(),
        )),
        ("GET", ["api", "docs"]) => Ok(bytes(
            200,
            "text/markdown; charset=utf-8",
            include_bytes!("../docs/agent/references/api.md").to_vec(),
        )),
        ("POST", ["api", "maintenance", "retention"]) => Ok(reply(200, e.retain(body)?)),
        ("GET", ["api", "export"]) => Ok(attachment(
            reply(
                200,
                json!({"version":1,"exportedAt":chrono::Utc::now().to_rfc3339(),"tasks":e.ordered_tasks()}),
            ),
            "rooster-tasks.json",
        )),
        ("GET", ["api", "backup"]) => {
            let dir = e.dir.clone();
            drop(e);
            // A dedicated read connection includes committed WAL transactions
            // without holding the scheduling lock during the snapshot.
            let db = rusqlite::Connection::open_with_flags(
                dir.join("rooster.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let temp = dir.join(format!(".backup-{}", engine::id()));
            std::fs::create_dir(&temp)?;
            let path = temp.join("rooster.db");
            let file = (|| -> Result<File> {
                db.execute("VACUUM INTO ?", [path.to_str().ok_or("invalid path")?])?;
                Ok(File::open(&path)?)
            })();
            let _ = std::fs::remove_file(path);
            std::fs::remove_dir(temp)?;
            Ok(attachment(
                Response::from_file(file?)
                    .with_header(
                        Header::from_bytes("Content-Type", "application/octet-stream").unwrap(),
                    )
                    .boxed(),
                "rooster.db",
            ))
        }
        _ => Ok(reply(404, json!({"error":"unsupported endpoint"}))),
    }
}
fn handle(
    req: &mut Request,
    addr: &str,
    engine: &Mutex<Engine>,
    stop: &AtomicBool,
) -> Result<Reply> {
    let header = |name: &'static str| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str())
    };
    if header("Host") != Some(addr)
        || header("Origin").is_some_and(|v| v != format!("http://{addr}"))
        || header("Sec-Fetch-Site") == Some("cross-site")
    {
        return Ok(reply(403, json!({"error":"local requests only"})));
    }
    let method = req.method().as_str().to_owned();
    let url = req.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    if method == "GET" && !path.starts_with("/api/") {
        return asset(path);
    }
    let mut body = vec![];
    const MAX_BODY: usize = 1 << 20;
    req.as_reader()
        .take((MAX_BODY + 1) as u64)
        .read_to_end(&mut body)?;
    if body.len() > MAX_BODY {
        return Err("body exceeds 1 MiB".into());
    }
    let e = engine.lock().unwrap();
    if stop.load(Ordering::Relaxed) {
        return Err("shutting down".into());
    }
    api(e, &method, path, query, &body)
}
fn main() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    let args: Vec<_> = env::args_os().skip(1).collect();
    if !args.is_empty() {
        if args.len() == 3 && args[0] == "restore" {
            return store::restore(args[1].as_ref(), args[2].as_ref());
        }
        return Err("usage: rooster [restore BACKUP NEW_DIRECTORY]".into());
    }
    #[cfg(feature = "sandbox")]
    let dir = env::current_exe()?
        .ancestors()
        .nth(4)
        .ok_or("missing sandbox root")?
        .join("data");
    #[cfg(not(feature = "sandbox"))]
    let dir = if let Some(d) = env::var_os("ROOSTER_DATA_DIR").filter(|d| !d.is_empty()) {
        std::path::PathBuf::from(d)
    } else {
        let home = std::path::PathBuf::from(env::var("HOME")?);
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Rooster")
        } else {
            env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or(home.join(".config"))
                .join("Rooster")
        }
    };
    #[cfg(feature = "sandbox")]
    let listen = "127.0.0.1:19191";
    #[cfg(not(feature = "sandbox"))]
    let listen = env::var("ROOSTER_LISTEN").unwrap_or_else(|_| "127.0.0.1:9090".into());
    let port = listen
        .strip_prefix("127.0.0.1:")
        .ok_or("only 127.0.0.1 is supported")?
        .parse::<u16>()?;
    let last = if cfg!(feature = "sandbox") {
        port
    } else {
        port.saturating_add(100)
    };
    let server = (port..=last)
        .find_map(|p| Server::http(("127.0.0.1", p)).ok())
        .ok_or("cannot bind loopback port")?;
    let addr = server.server_addr().to_string();
    let engine = Arc::new(Mutex::new(Engine::open(dir)?));
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [libc::SIGINT, libc::SIGTERM] {
        signal_hook::flag::register(sig, stop.clone())?;
    }
    eprintln!("rooster ready http://{addr}");
    #[cfg(feature = "desktop")]
    {
        let port = server.server_addr().to_ip().unwrap().port();
        desktop::run(port, move || {
            serve(server, addr, engine, stop).map_err(|err| err.to_string())
        })?;
        Ok(())
    }
    #[cfg(not(feature = "desktop"))]
    serve(server, addr, engine, stop)
}
fn serve(
    server: Server,
    addr: String,
    engine: Arc<Mutex<Engine>>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let (mut reader, wake) = UnixStream::pair()?;
    wake.set_nonblocking(true)?;
    for sig in [libc::SIGCHLD, libc::SIGTERM, libc::SIGINT] {
        signal_hook::low_level::pipe::register(sig, wake.try_clone()?)?;
    }
    let server = Arc::new(server);
    let mut workers = Vec::new();
    for _ in 0..2 {
        let server = server.clone();
        let addr = addr.clone();
        let mut notify = wake.try_clone()?;
        let shared = engine.clone();
        let flag = stop.clone();
        let http = thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let res = handle(&mut req, &addr, &shared, &flag).unwrap_or_else(|e| {
                    let msg = e.to_string();
                    let status = match msg.as_str() {
                        "already running" | "execution limit reached" => 409,
                        "cannot change kind" | "unknown task" | "inactive execution"
                        | "unknown archive" => 404,
                        _ if e
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                            || matches!(
                                e.downcast_ref::<rusqlite::Error>(),
                                Some(rusqlite::Error::QueryReturnedNoRows)
                            ) =>
                        {
                            404
                        }
                        _ => 422,
                    };
                    reply(status, json!({"error":msg}))
                });
                if req.method().as_str() != "GET" {
                    // A full socket already has a pending wakeup.
                    let _ = notify.write(&[1]);
                }
                let res = res
                    .with_header(Header::from_bytes("X-Frame-Options", "DENY").unwrap())
                    .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
                let res = if req.url().starts_with("/api/") {
                    res.with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
                } else {
                    res
                };
                let _ = req.respond(res);
            }
        });
        workers.push(http);
    }
    loop {
        let shutdown =
            stop.load(Ordering::Relaxed) || workers.iter().any(thread::JoinHandle::is_finished);
        let delay = {
            let mut e = engine.lock().unwrap();
            if shutdown {
                stop.store(true, Ordering::Relaxed);
            }
            if e.tick(shutdown)? {
                break;
            }
            e.delay()
        };
        reader.set_read_timeout(Some(delay))?;
        if let Err(err) = reader.read(&mut [0; 4096])
            && !matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::Interrupted
            )
        {
            return Err(err.into());
        }
    }
    Ok(())
}
