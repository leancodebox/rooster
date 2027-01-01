#[cfg(feature = "desktop")]
mod desktop;
mod engine;
mod environment;
mod limits;
mod logs;
mod schedule;
mod store;
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Request, State},
    handler::Handler,
    http::{StatusCode as Status, header},
    response::{IntoResponse, Response},
};
use engine::{Engine, Result, Task};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    net::TcpListener,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
    io::AsyncReadExt,
    signal::unix::{Signal, SignalKind, signal},
    sync::{Notify, Semaphore},
    task::spawn_blocking,
};
use tokio_util::io::ReaderStream;

fn bytes(code: Status, mime: &'static str, data: impl Into<Body>) -> Response {
    (code, [(header::CONTENT_TYPE, mime)], data.into()).into_response()
}
fn reply(code: Status, data: Value) -> Response {
    (code, Json(data)).into_response()
}
include!(concat!(env!("OUT_DIR"), "/assets.rs"));
fn asset(url: &str) -> Result<Response> {
    let key = if url == "/" {
        "index.html"
    } else {
        url.trim_start_matches('/')
    };
    let Some(data) = embedded(key) else {
        return Ok(bytes(Status::NOT_FOUND, "text/plain", vec![]));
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
        return Ok(bytes(Status::OK, mime, html));
    }
    Ok(bytes(Status::OK, mime, data))
}
fn attachment(r: Response, name: &str) -> Response {
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    let disposition = format!("attachment; filename={name}");
    ([(header::CONTENT_DISPOSITION, disposition)], r).into_response()
}
const TEXT: &str = "text/plain; charset=utf-8";
const BINARY: &str = "application/octet-stream";
fn download(file: File, mime: &'static str, name: &str) -> Result<Response> {
    // Snapshot the length even when a running task keeps appending.
    let len = file.metadata()?.len();
    let stream = ReaderStream::new(tokio::fs::File::from_std(file).take(len));
    let headers = [(header::CONTENT_LENGTH, len.to_string())];
    let body = bytes(Status::OK, mime, Body::from_stream(stream));
    Ok(attachment((headers, body).into_response(), name))
}
fn api(
    mut e: MutexGuard<'_, Engine>,
    req: &axum::http::request::Parts,
    body: &[u8],
) -> Result<Response> {
    let query = req.uri.query().unwrap_or_default();
    let parts: Vec<_> = req.uri.path().trim_matches('/').split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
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
            Ok(bytes(Status::OK, "application/json", data))
        }
        ("POST", ["api", "tasks"]) | ("PUT", ["api", "tasks", _]) => {
            let old = if parts.len() == 3 {
                Some(e.editable(parts[2])?)
            } else {
                None
            };
            let t = Task::parse(body, old)?;
            let code = if old.is_some() {
                Status::OK
            } else {
                Status::CREATED
            };
            let key = t.id.clone();
            e.save(t)?;
            Ok(reply(code, json!(e.tasks[&key])))
        }
        ("DELETE", ["api", "tasks", key]) => {
            e.delete(key)?;
            Ok(bytes(Status::NO_CONTENT, "text/plain", vec![]))
        }
        ("POST", ["api", "tasks", key, op @ ("enable" | "disable")]) => {
            let enabled = *op == "enable";
            e.enable(key, enabled)?;
            Ok(reply(Status::OK, json!({"enabled":enabled})))
        }
        ("POST", ["api", "tasks", key, "executions"]) => {
            Ok(reply(Status::ACCEPTED, e.start(key, "manual")?))
        }
        ("GET", ["api", "tasks", key, "executions"]) => {
            let n = query
                .split('&')
                .find_map(|v| v.strip_prefix("limit="))
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|v| (1..=200).contains(v))
                .unwrap_or(50);
            let rows = store::history(&e.db, key, n)?;
            Ok(reply(Status::OK, json!({"executions":rows})))
        }
        ("POST", ["api", "executions", uid, "stop"]) => {
            e.stop(uid)?;
            Ok(reply(Status::ACCEPTED, json!({"status":"stopping"})))
        }
        ("GET", ["api", "executions", uid, "logfiles"]) => {
            Ok(reply(Status::OK, json!({"archives":e.log_files(uid)?})))
        }
        ("GET", ["api", "executions", uid, "logs"]) => {
            let archive = query
                .split('&')
                .find_map(|v| v.strip_prefix("archive="))
                .filter(|v| !v.is_empty());
            let file = e.log(uid, archive)?;
            drop(e); // Inflate outside the scheduler lock.
            if query.split('&').any(|v| v == "download=1") {
                return download(
                    file,
                    if archive.is_some() { BINARY } else { TEXT },
                    archive.unwrap_or(&format!("{uid}.log")),
                );
            }
            Ok(bytes(
                Status::OK,
                TEXT,
                logs::tail(file, archive.is_some_and(|name| name.ends_with(".gz")))?,
            ))
        }
        ("GET", ["api", "skill"]) => Ok(bytes(
            Status::OK,
            "text/markdown; charset=utf-8",
            include_bytes!("../docs/agent/SKILL.md").as_slice(),
        )),
        ("GET", ["api", "docs"]) => Ok(bytes(
            Status::OK,
            "text/markdown; charset=utf-8",
            include_bytes!("../docs/agent/references/api.md").as_slice(),
        )),
        ("POST", ["api", "maintenance", "retention"]) => Ok(reply(Status::OK, e.retain(body)?)),
        ("GET", ["api", "export"]) => Ok(attachment(
            reply(
                Status::OK,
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
            download(file?, BINARY, "rooster.db")
        }
        _ => Ok(reply(
            Status::NOT_FOUND,
            json!({"error":"unsupported endpoint"}),
        )),
    }
}
fn error(e: Box<dyn std::error::Error>) -> Response {
    let msg = e.to_string();
    let status = match msg.as_str() {
        "already running" | "execution limit reached" => Status::CONFLICT,
        "cannot change kind" | "unknown task" | "inactive execution" | "unknown archive" => {
            Status::NOT_FOUND
        }
        _ if e
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            || matches!(
                e.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::QueryReturnedNoRows)
            ) =>
        {
            Status::NOT_FOUND
        }
        _ => Status::UNPROCESSABLE_ENTITY,
    };
    reply(status, json!({"error":msg}))
}

struct App {
    addr: String,
    engine: Mutex<Engine>,
    wake: Notify,
    requests: Arc<Semaphore>,
}

async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    let api_path = req.uri().path().starts_with("/api/");
    let res = dispatch(app, req).await;
    let security = [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    if api_path {
        (security, [(header::CACHE_CONTROL, "no-store")], res).into_response()
    } else {
        (security, res).into_response()
    }
}

async fn dispatch(app: Arc<App>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let h = &parts.headers;
    if h.get(header::HOST).is_none_or(|v| v != &app.addr)
        || h.get(header::ORIGIN)
            .is_some_and(|v| v != &format!("http://{}", app.addr))
        || h.get("sec-fetch-site").is_some_and(|v| v == "cross-site")
    {
        return reply(Status::FORBIDDEN, json!({"error":"local requests only"}));
    }
    let path = parts.uri.path();
    if parts.method == "GET" && !path.starts_with("/api/") {
        return asset(path).unwrap_or_else(error);
    }
    // Limit buffered bodies and leave a blocking thread available for tick().
    let Ok(permit) = app.requests.clone().acquire_owned().await else {
        return error("shutting down".into());
    };
    let Ok(body) = to_bytes(body, 1 << 20).await else {
        return error("body exceeds 1 MiB".into());
    };
    if parts.method == "GET"
        && path.trim_end_matches('/') == "/api/health"
        && !app.requests.is_closed()
    {
        return reply(Status::OK, json!({"status":"ok"}));
    }
    spawn_blocking(move || {
        let _permit = permit;
        let engine = app.engine.lock().unwrap();
        if app.requests.is_closed() {
            return error("shutting down".into());
        }
        let res = api(engine, &parts, &body);
        if parts.method != "GET" {
            app.wake.notify_one();
        }
        res.unwrap_or_else(error)
    })
    .await
    .unwrap()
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
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok())
        .ok_or("cannot bind loopback port")?;
    server.set_nonblocking(true)?;
    let addr = server.local_addr()?;
    let app = Arc::new(App {
        addr: addr.to_string(),
        engine: Mutex::new(Engine::open(dir)?),
        wake: Notify::new(),
        requests: Arc::new(Semaphore::new(2)),
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(3)
        // Keep the scheduler worker across the longest idle tick (30 seconds).
        .thread_keep_alive(std::time::Duration::from_secs(60))
        .build()?;
    let guard = runtime.enter();
    let listener = tokio::net::TcpListener::from_std(server)?;
    let child = signal(SignalKind::child())?;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    drop(guard);
    // Stop admitting API work even while tick() is waiting on SQLite.
    let shutdown = app.clone();
    runtime.spawn(async move {
        tokio::select! {
            _ = term.recv() => (),
            _ = interrupt.recv() => (),
        }
        shutdown.requests.close();
        shutdown.wake.notify_one();
    });
    eprintln!("rooster ready http://{addr}");
    let serve = move || -> Result<()> {
        runtime.block_on(async move {
            let handler = handle.with_state(app.clone()).into_make_service();
            tokio::select! {
                result = axum::serve(listener, handler) => Ok(result?),
                result = schedule(app, child) => result,
            }
        })
    };
    #[cfg(feature = "desktop")]
    {
        desktop::run(addr.port(), move || serve().map_err(|e| e.to_string()))?;
        Ok(())
    }
    #[cfg(not(feature = "desktop"))]
    serve()
}

async fn schedule(app: Arc<App>, mut child: Signal) -> Result<()> {
    loop {
        let shared = app.clone();
        let delay = spawn_blocking(move || {
            let mut engine = shared.engine.lock().unwrap();
            engine
                .tick(shared.requests.is_closed())
                .map(|done| (!done).then(|| engine.delay()))
                .map_err(|e| e.to_string())
        })
        .await??;
        let Some(delay) = delay else { return Ok(()) };
        tokio::select! {
            _ = child.recv() => (),
            _ = app.wake.notified() => (),
            _ = tokio::time::sleep(delay) => (),
        }
    }
}
