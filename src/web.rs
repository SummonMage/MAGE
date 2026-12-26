//! The web UI: mage in a browser, served by mage itself. Off until it's started with
//! `mage serve` or turned on in Settings.
//!
//! Each turn runs as `mage run --format json --permission-prompt stdio` in the
//! project, so it works exactly like a headless run: sessions are the same ones the
//! window lists, and approvals and questions go to the browser. The page is opened
//! with a link that carries a random token; the token becomes a cookie, and every API
//! call needs it. The server listens on this machine only, unless it has a TLS
//! certificate to serve HTTPS with.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const PAGE: &str = include_str!("web.html");
const LOGIN_PAGE: &str = include_str!("web/login.html");
mod auth;
mod tls;

fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub struct Options {
    pub project: PathBuf,
    pub addr: SocketAddr,
    /// A model for new turns (`provider/model`), else the project's default.
    pub model: Option<String>,
    /// Custom PEM certificate and key. Non-loopback listeners otherwise generate their own.
    pub tls: Option<(PathBuf, PathBuf)>,
}

/// A running server: its link, and a handle that stops it.
pub struct Server {
    base: String,
    shared: Arc<Shared>,
    handle: axum_server::Handle<SocketAddr>,
}

#[cfg(feature = "desktop")]
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct DesktopListener {
    web_ui_host: Option<std::net::IpAddr>,
    web_ui_port: Option<u16>,
    web_ui_tls_cert: Option<PathBuf>,
    web_ui_tls_key: Option<PathBuf>,
}

#[cfg(feature = "desktop")]
impl DesktopListener {
    /// Network exposure and TLS are controlled by the user's own config.
    pub(crate) fn load() -> anyhow::Result<Self> {
        match crate::config::global_config_path().map(std::fs::read_to_string) {
            Some(Ok(text)) => Ok(toml::from_str(&text)?),
            Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(Self::default()),
        }
    }

    pub(crate) fn address(&self, workspace_port: Option<u16>) -> SocketAddr {
        SocketAddr::new(
            self.web_ui_host
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            self.web_ui_port.or(workspace_port).unwrap_or(7420),
        )
    }

    pub(crate) fn tls(self) -> anyhow::Result<Option<(PathBuf, PathBuf)>> {
        match (self.web_ui_tls_cert, self.web_ui_tls_key) {
            (Some(cert), Some(key)) if cert.is_absolute() && key.is_absolute() => {
                Ok(Some((cert, key)))
            }
            (None, None) => Ok(None),
            _ => anyhow::bail!("Set both web_ui_tls_cert and web_ui_tls_key to absolute paths."),
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn parse_desktop_address(host: &str, port: &str) -> anyhow::Result<SocketAddr> {
    let host = host
        .trim()
        .parse::<std::net::IpAddr>()
        .map_err(|_| anyhow::anyhow!("Enter an IPv4 or IPv6 address, such as 127.0.0.1 or ::1."))?;
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)
        .ok_or_else(|| anyhow::anyhow!("Enter a port from 1 to 65535."))?;
    Ok(SocketAddr::new(host, port))
}

#[cfg(all(test, feature = "desktop"))]
mod listener_tests {
    use super::*;

    #[test]
    fn desktop_listener_uses_global_preferences_before_workspace_port() {
        let default = DesktopListener::default();
        assert_eq!(default.address(None).to_string(), "127.0.0.1:7420");
        assert_eq!(default.address(Some(8000)).port(), 8000);
        let saved: DesktopListener =
            toml::from_str("web_ui_host = '::1'\nweb_ui_port = 9000").unwrap();
        assert_eq!(saved.address(Some(8000)).to_string(), "[::1]:9000");
    }

    #[test]
    fn desktop_listener_validates_address_and_port_fields() {
        assert_eq!(
            parse_desktop_address(" 0.0.0.0 ", " 65535 ")
                .unwrap()
                .to_string(),
            "0.0.0.0:65535"
        );
        assert!(parse_desktop_address("::1", "1").is_ok());
        for host in ["", "localhost", "127.0.0.1:7420", "256.0.0.1"] {
            assert!(parse_desktop_address(host, "7420").is_err(), "{host:?}");
        }
        for port in ["", "0", "-1", "65536", "http"] {
            assert!(
                parse_desktop_address("127.0.0.1", port).is_err(),
                "{port:?}"
            );
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct DesktopActivity {
    pub label: String,
    pub elapsed: u64,
}

impl Server {
    #[cfg(feature = "desktop")]
    pub(crate) fn set_desktop_activity(&self, activity: HashMap<String, DesktopActivity>) {
        *self.shared.desktop_activity.lock().unwrap() = activity;
    }

    pub fn url(&self) -> String {
        if self.shared.auth.lock().unwrap().configured() {
            self.base.clone()
        } else {
            format!("{}?token={}", self.base, self.shared.token)
        }
    }

    pub fn stop(&self) {
        self.handle.shutdown();
    }
}

struct Shared {
    project: PathBuf,
    token: String,
    model: Option<String>,
    /// Served over HTTPS: the cookie is `Secure`.
    https: bool,
    auth: Mutex<auth::Auth>,
    turns: Mutex<HashMap<String, Arc<Turn>>>,
    desktop_activity: Mutex<HashMap<String, DesktopActivity>>,
}

/// Carries each new line of a turn, with its number.
type Lines = tokio::sync::broadcast::Sender<(usize, String)>;

/// A turn running as a child process.
struct Turn {
    /// Every line it has written, and the channel that carries new ones.
    lines: Mutex<(Vec<String>, Lines)>,
    stdin: tokio::sync::Mutex<Option<tokio::process::ChildStdin>>,
    /// For stopping it with SIGINT; elsewhere stopping closes its stdin instead.
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
}

/// Starts the server; returns once it's listening.
pub async fn start(options: Options) -> anyhow::Result<Server> {
    let tls = tls::config(options.addr.ip(), options.tls).await?;
    let https = tls.is_some();
    let token = new_token();
    let auth = auth::Auth::load()?;
    let shared = Arc::new(Shared {
        project: options.project,
        token: token.clone(),
        model: options.model,
        https,
        auth: Mutex::new(auth),
        turns: Mutex::default(),
        desktop_activity: Mutex::default(),
    });
    let app = Router::new()
        .route("/", get(page))
        .route(
            "/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("web/style.css"),
                )
            }),
        )
        .route("/theme.css", get(theme))
        .route(
            "/api/login",
            post(auth::login).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api/logout", post(auth::logout))
        .route(
            "/api/account",
            get(auth::settings)
                .post(auth::update)
                .layer(axum::extract::DefaultBodyLimit::max(16384)),
        )
        .route("/api/account/enrollment", post(auth::enrollment))
        .route("/api/state", get(state))
        .route("/api/activity", get(desktop_activity))
        .route("/api/sessions/{id}", get(session))
        .route("/api/generated/{session}/{name}", get(generated))
        .route("/api/turns", post(start_turn))
        .route("/api/turns/{id}/events", get(events))
        .route("/api/turns/{id}/reply", post(reply))
        .route("/api/turns/{id}/stop", post(stop))
        .layer(axum::middleware::from_fn(no_cache))
        .with_state(shared.clone());
    let handle = axum_server::Handle::new();
    let server_handle = handle.clone();
    let addr = options.addr;
    tokio::spawn(async move {
        let service = app.into_make_service_with_connect_info::<SocketAddr>();
        let served = match tls {
            Some(tls) => {
                axum_server::bind_rustls(addr, tls)
                    .handle(server_handle)
                    .serve(service)
                    .await
            }
            None => {
                axum_server::bind(addr)
                    .handle(server_handle)
                    .serve(service)
                    .await
            }
        };
        if let Err(error) = served {
            tracing::warn!(%error, "the web UI stopped");
        }
    });
    let bound = handle
        .listening()
        .await
        .ok_or_else(|| anyhow::anyhow!("couldn't listen on {addr}"))?;
    let host = if bound.ip().is_unspecified() {
        "localhost".to_owned()
    } else {
        match bound.ip() {
            std::net::IpAddr::V4(ip) => ip.to_string(),
            std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        }
    };
    let scheme = if https { "https" } else { "http" };
    Ok(Server {
        base: format!("{scheme}://{host}:{}/", bound.port()),
        shared,
        handle,
    })
}

async fn no_cache(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(req).await;
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        response
            .headers_mut()
            .insert(name, axum::http::HeaderValue::from_static(value));
    }
    response
}

/// Whether the request carries the token (the cookie, or `Authorization: Bearer`).
fn authorized(headers: &HeaderMap, shared: &Shared) -> bool {
    shared.auth.lock().unwrap().accepts(headers, &shared.token)
}

/// Compares in constant time, so the token can't be guessed byte by byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn refuse() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        "Sign in, or open the link MAGE printed if no web account is configured.",
    )
        .into_response()
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn page(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    let configured = shared.auth.lock().unwrap().configured();
    if let Some(token) = query.token {
        if configured {
            return Redirect::to("/").into_response();
        }
        if !same(token.as_bytes(), shared.token.as_bytes()) {
            return refuse();
        }
        // The token moves into a cookie, and out of the address bar and history.
        let cookie = auth::cookie(&token, 12 * 60 * 60, shared.https);
        return ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response();
    }
    if !authorized(&headers, &shared) {
        return if configured {
            Html(LOGIN_PAGE).into_response()
        } else {
            refuse()
        };
    }
    Html(PAGE).into_response()
}

async fn theme() -> impl IntoResponse {
    #[cfg(feature = "desktop")]
    let css = crate::ui::theme::web_css();
    #[cfg(not(feature = "desktop"))]
    let css = "";
    (
        [
            (header::CONTENT_TYPE, "text/css"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        css,
    )
}

async fn desktop_activity(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(&*shared.desktop_activity.lock().unwrap()),
    )
        .into_response()
}

async fn state(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Ok(Ok(sessions)) =
        tokio::task::spawn_blocking(|| crate::store::get().all_session_summaries()).await
    else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let running: Vec<String> = shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    Json(json!({
        "project": shared.project.display().to_string(),
        "model": shared.model,
        "running": running,
        "sessions": sessions.iter().filter(|s| !s.id.starts_with("sub-")).map(|s| json!({
            "id": s.id, "title": s.title, "updated": s.updated, "cwd": s.cwd.display().to_string(),
        })).collect::<Vec<_>>(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: Option<i64>,
}

async fn session(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<HistoryQuery>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let loaded = tokio::task::spawn_blocking(move || {
        crate::store::get().web_history(&id, query.before.unwrap_or(i64::MAX))
    })
    .await;
    match loaded {
        Ok(Ok((title, entries, before))) => {
            Json(json!({"title": title, "entries": entries, "before": before})).into_response()
        }
        _ => (StatusCode::NOT_FOUND, "no such session").into_response(),
    }
}

/// A generated image, from mage's own folder of them (nothing else is served).
async fn generated(
    State(shared): State<Arc<Shared>>,
    UrlPath((session, name)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !s.starts_with('.')
    };
    if !plain(&session) || !plain(&name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = crate::config::data_dir()
        .join("generated")
        .join(&session)
        .join(&name);
    let media = match path.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, media)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct NewTurn {
    prompt: String,
    session: Option<String>,
}

async fn start_turn(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<NewTurn>,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    if body.prompt.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "empty prompt").into_response();
    }
    let session = body.session.filter(|id| !id.is_empty());
    if session
        .as_ref()
        .is_some_and(|id| shared.desktop_activity.lock().unwrap().contains_key(id))
    {
        return (
            StatusCode::CONFLICT,
            "This chat is running in the desktop app.",
        )
            .into_response();
    }
    let directory = if let Some(id) = session.as_ref().cloned() {
        match tokio::task::spawn_blocking(move || crate::store::get().session_directory(&id)).await
        {
            Ok(Ok(Some(dir))) => dir,
            Ok(Ok(None)) => return (StatusCode::NOT_FOUND, "no such session").into_response(),
            _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    } else {
        shared.project.clone()
    };
    if !tokio::fs::metadata(&directory)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return (
            StatusCode::CONFLICT,
            "The working directory is unavailable.",
        )
            .into_response();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mage"));
    let mut command = crate::procs::tokio_command(exe);
    command.arg("-C").arg(&directory).args([
        "run",
        "--format",
        "json",
        "--permission-prompt",
        "stdio",
    ]);
    if let Some(id) = session.as_deref() {
        command.args(["-s", id]);
    }
    if let Some(model) = &shared.model {
        command.args(["-m", model]);
    }
    command
        .arg(body.prompt.trim())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // Its own process group: a turn cleans up its group when it ends, and the server
    // mustn't be in it.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
    };
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
    let (tx, _) = tokio::sync::broadcast::channel(1024);
    let turn = Arc::new(Turn {
        lines: Mutex::new((Vec::new(), tx)),
        stdin: tokio::sync::Mutex::new(child.stdin.take()),
        pid: child.id(),
    });
    shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.clone(), turn.clone());
    let stdout = child.stdout.take();
    let (shared_for_task, turn_id) = (shared.clone(), id.clone());
    tokio::spawn(async move {
        let push = |line: String| {
            let mut lines = turn.lines.lock().unwrap_or_else(|e| e.into_inner());
            let seq = lines.0.len();
            lines.0.push(line.clone());
            let _ = lines.1.send((seq, line));
        };
        if let Some(stdout) = stdout {
            let mut reader = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                push(line);
            }
        }
        let status = child.wait().await.ok().and_then(|s| s.code());
        push(json!({"type": "exit", "code": status}).to_string());
        // Kept a while for a page that reconnects, then dropped.
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        shared_for_task
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&turn_id);
    });
    Json(json!({"turn": id})).into_response()
}

fn turn(shared: &Shared, id: &str) -> Option<Arc<Turn>> {
    shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned()
}

/// The turn's lines as server-sent events: everything so far, then each new one.
async fn events(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    // Taking the backlog and subscribing under one lock: nothing is missed or doubled.
    let (backlog, live) = {
        let lines = turn.lines.lock().unwrap_or_else(|e| e.into_inner());
        (lines.0.clone(), lines.1.subscribe())
    };
    let ended = backlog.last().is_some_and(|l| is_exit(l));
    let backlog = futures::stream::iter(
        backlog
            .into_iter()
            .enumerate()
            .map(|(seq, line)| Ok::<_, std::convert::Infallible>(event(seq, line))),
    );
    let live = futures::stream::unfold((live, ended), |(mut live, ended)| async move {
        if ended {
            return None;
        }
        let (seq, line) = loop {
            match live.recv().await {
                Ok(item) => break item,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        };
        let ended = is_exit(&line);
        Some((Ok(event(seq, line)), (live, ended)))
    });
    use futures::StreamExt;
    let stream = backlog
        .chain(live)
        .take_while(move |_| std::future::ready(authorized(&headers, &shared)));
    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

fn event(seq: usize, line: String) -> Event {
    Event::default().id(seq.to_string()).data(line)
}

fn is_exit(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "exit")
}

async fn reply(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    let mut line = json!({"type": "permission_response"});
    for key in ["id", "decision", "answer", "message"] {
        if let Some(value) = body.get(key) {
            line[key] = value.clone();
        }
    }
    let mut stdin = turn.stdin.lock().await;
    let Some(pipe) = stdin.as_mut() else {
        return (StatusCode::GONE, "the turn has ended").into_response();
    };
    match pipe.write_all(format!("{line}\n").as_bytes()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (StatusCode::GONE, error.to_string()).into_response(),
    }
}

/// Interrupts the turn the way ctrl-c would, so it saves what it has.
async fn stop(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    #[cfg(unix)]
    if let Some(pid) = turn.pid {
        // SAFETY: signalling a child process this server started.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
    }
    #[cfg(not(unix))]
    {
        turn.stdin.lock().await.take();
    }
    StatusCode::NO_CONTENT.into_response()
}
