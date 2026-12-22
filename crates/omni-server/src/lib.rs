//! HTTP adapter for one or more libraries. The self-hosted server owns its
//! data directory; the desktop app embeds the same media routes for paired
//! devices on the local network.
mod spaces;
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use omni_core::{media, Runtime};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use tower_http::services::ServeDir;

type PendingFiles =
    std::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant, Response)>>;
pub struct Server {
    paired_mac: bool,
    files: PendingFiles,
    rt: Runtime,
    transfers: tokio::sync::Semaphore,
    history: std::sync::Mutex<()>,
    streams: std::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant)>>,
}
pub type Shared = Arc<Server>;
impl Server {
    pub fn new(rt: Runtime) -> Shared {
        Self::build(rt, false)
    }
    /// Only the authenticated Mac LAN adapter supplies a per-device view.
    /// Cloud libraries must never interpret local paths from a database.
    pub fn paired_mac(rt: Runtime) -> Shared {
        Self::build(rt, true)
    }
    fn media_path(&self, id: &str) -> Result<std::path::PathBuf> {
        if self.paired_mac {
            media::local_asset(&self.rt, id)
                .map(|(p, _)| p)
                .map_err(user)
        } else {
            media::asset(&self.rt.home, id, false).map_err(user)
        }
    }
    fn build(rt: Runtime, paired_mac: bool) -> Shared {
        Arc::new(Self {
            paired_mac,
            files: Default::default(),
            rt,
            transfers: tokio::sync::Semaphore::new(3),
            history: Default::default(),
            streams: Default::default(),
        })
    }
}
/// Who answers for a library ("space") named by a request. `caller` is the
/// authenticated client the embedding app put in the request, if any.
pub trait Source: Send + Sync + 'static {
    fn open(&self, space: &str, caller: Option<&Caller>) -> Result<Shared>;
}
#[derive(Clone)]
pub struct Caller(pub String);
pub type Sources = Arc<dyn Source>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    op: String,
    args: Value,
}
pub struct Error(StatusCode, String);
impl Error {
    pub fn denied() -> Self {
        Self(StatusCode::UNAUTHORIZED, "访问令牌无效".into())
    }
    pub fn bad() -> Self {
        bad()
    }
    pub fn message(code: StatusCode, msg: &str) -> Self {
        Self(code, msg.into())
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn bad() -> Error {
    Error(StatusCode::BAD_REQUEST, "不支持此远程操作或参数无效".into())
}
fn fail() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "服务端操作失败，请检查服务端存储".into(),
    )
}
fn user(e: Box<dyn std::error::Error + Send + Sync>) -> Error {
    let msg = e.to_string();
    if msg.contains('/') || msg.contains('\\') || msg.contains("http:") || msg.contains("https:") {
        return bad();
    }
    Error(StatusCode::BAD_REQUEST, msg)
}
async fn thread<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| fail())?
}
async fn authorize(State(s): State<spaces::Fleet>, r: Request, next: Next) -> Response {
    let supplied = r
        .headers()
        .get(header::AUTHORIZATION)
        .map_or(&[][..], |x| x.as_bytes());
    if !bool::from(s.auth.ct_eq(supplied)) {
        return Error(StatusCode::UNAUTHORIZED, "访问令牌无效".into()).into_response();
    }
    next.run(r).await
}
pub async fn headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'".parse().unwrap());
    resp
}
fn allowed(c: &Call) -> bool {
    let a = &c.args;
    if !a.is_object()
        || a.get("path").is_some_and(|v| !v.is_null() && v != "")
        || a.get("paths").is_some()
        || a.get("directory").is_some_and(|v| v != "")
    {
        return false;
    }
    let action = a["action"].as_str().unwrap_or("");
    match c.op.as_str() {
        "bootstrap" | "mark" | "detail" | "lookup" | "metadata" | "manage" | "maintenance"
        | "settings" | "reset_settings" | "enqueue" | "jobs" | "collect" | "history"
        | "thumbnail" | "cover" | "libraries" | "media" => true,
        "index" => {
            matches!(action, "pause" | "resume" | "identity" | "unsubscribe")
                || (matches!(action, "preview" | "accept")
                    && (a["url"].is_string() || a["refresh"].is_string())
                    && a.get("path").is_none())
        }
        "provider" => {
            matches!(
                action,
                "" | "status" | "configure" | "login" | "profile" | "logout" | "search" | "test"
            ) && a.get("remember").is_none_or(|x| x == false)
        }
        "mirrors" => matches!(action, "" | "add" | "toggle" | "delete" | "reset" | "test"),
        "art" => a["url"].is_string() && a.get("path").is_none(),
        "import" => a["manual"] == true && a.get("path").is_none_or(|v| v == ""),
        "catalog" => action == "rollback",
        _ => false,
    }
}
fn history(s: &Server, args: &Value) -> Result<Value> {
    use std::hash::{DefaultHasher, Hasher};
    // A stale second client must not replace a newer download list.
    let _guard = s.history.lock().map_err(|_| fail())?;
    let id = scope(args)?;
    let mut items =
        s.rt.request("history", json!({"library":id}))
            .map_err(user)?;
    let revision = |v: &Value| {
        let mut h = DefaultHasher::new();
        h.write(id.as_bytes());
        h.write(v.to_string().as_bytes());
        format!("{:016x}", h.finish())
    };
    if let Some(changes) = args.get("items") {
        if args["revision"] != revision(&items) {
            return Err(Error(
                StatusCode::CONFLICT,
                "下载历史已在其他客户端更新，请刷新后重试".into(),
            ));
        }
        s.rt.request("history", json!({"items":changes,"library":id}))
            .map_err(user)?;
        items = changes.clone()
    }
    Ok(json!({"revision":revision(&items),"items":items}))
}
async fn rpc(Extension(s): Extension<Shared>, Json(c): Json<Call>) -> Result<Json<Value>> {
    if !allowed(&c) {
        return Err(bad());
    }
    thread(move || {
        let mut v = match c.op.as_str() {
            "thumbnail" => s.rt.request("cover", c.args).map_err(user)?,
            "history" => history(&s, &c.args)?,
            _ => s.rt.request(&c.op, c.args).map_err(user)?,
        };
        match c.op.as_str() {
            "provider" if v.is_object() => {
                v["canRemember"] = json!(false);
                v["remembered"] = json!(false);
            }
            "bootstrap" => v["settings"]["directory"] = json!(""),
            "maintenance" => {
                if let Some(map) = v.as_object_mut() {
                    map.remove("pathName");
                }
            }
            _ => {}
        }
        Ok(Json(v))
    })
    .await
}
fn upload_limit(c: &Call, ext: &str) -> Option<usize> {
    let action = c.args["action"].as_str().unwrap_or("");
    match (c.op.as_str(), action, ext) {
        ("index", "preview" | "accept", "omniindex") => Some(8 << 20),
        ("media_add", _, _)
            if ["movie", "music", "audiobook", "comic"]
                .iter()
                .any(|k| media::supported(k, ext)) =>
        {
            Some(16usize << 30)
        }
        ("import", _, "epub" | "pdf") => Some(256 << 20),
        ("art", _, "jpg" | "jpeg" | "png" | "webp" | "gif") => Some(20 << 20),
        ("catalog", "install", "omnicatalog" | "stcatalog") => Some(2 << 30),
        ("preferences_import", _, "json") => Some(1_000_000),
        ("mirrors", "import", "omnisources" | "json") => Some(2_000_000),
        _ => None,
    }
}
async fn upload(Extension(s): Extension<Shared>, mut form: Multipart) -> Result<Json<Value>> {
    let _slot = s
        .transfers
        .try_acquire()
        .map_err(|_| Error(StatusCode::TOO_MANY_REQUESTS, "请稍后重试".into()))?;
    let mut field = form
        .next_field()
        .await
        .map_err(|_| bad())?
        .ok_or_else(bad)?;
    if field.name() != Some("request") {
        return Err(bad());
    }
    let mut raw = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| bad())? {
        if raw.len() + chunk.len() > 128 * 1024 {
            return Err(bad());
        }
        raw.extend_from_slice(&chunk);
    }
    drop(field);
    let mut c: Call = serde_json::from_slice(&raw).map_err(|_| bad())?;
    if !c.args.is_object() || c.args.get("path").is_some() {
        return Err(bad());
    }
    let mut field = form
        .next_field()
        .await
        .map_err(|_| bad())?
        .ok_or_else(bad)?;
    if field.name() != Some("file") {
        return Err(bad());
    }
    let name = field.file_name().ok_or_else(bad)?;
    if name.len() > 255
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(bad());
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .ok_or_else(bad)?
        .to_ascii_lowercase();
    let limit = upload_limit(&c, &ext).ok_or_else(bad)?;
    let dir = tempfile::tempdir().map_err(|_| fail())?;
    let path = dir.path().join(name);
    let mut file = tokio::fs::File::create_new(&path)
        .await
        .map_err(|_| fail())?;
    let mut size = 0;
    while let Some(chunk) = field.chunk().await.map_err(|_| bad())? {
        size += chunk.len();
        if size > limit {
            return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "上传文件过大".into()));
        }
        file.write_all(&chunk).await.map_err(|_| fail())?;
    }
    file.flush().await.map_err(|_| fail())?;
    drop(file);
    drop(field);
    if size == 0 || form.next_field().await.map_err(|_| bad())?.is_some() {
        return Err(bad());
    }
    if c.op == "media_add" {
        c.args["copy"] = json!(true);
        c.args["sidecars"] = json!(false);
    }
    if c.op == "index" && (c.args.get("url").is_some() || c.args.get("refresh").is_some()) {
        return Err(bad());
    }
    c.args["path"] = json!(path);
    let rt = s.clone();
    thread(move || {
        let _dir = dir;
        rt.rt.request(&c.op, c.args).map(Json).map_err(user)
    })
    .await
}
fn scope(a: &Value) -> Result<&str> {
    a.get("library")
        .map_or(Ok("main"), |v| v.as_str().ok_or_else(bad))
}

// HTML media elements cannot attach a bearer header to range requests.
// Issue one short-lived, file-bound HTTP-only cookie. No credentials in URLs.
fn stream_key(headers: &axum::http::HeaderMap) -> &str {
    headers
        .get(header::COOKIE)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .find_map(|v| v.trim().strip_prefix("omni_play="))
        })
        .unwrap_or("")
}
async fn grant_stream(
    Extension(s): Extension<Shared>,
    headers: axum::http::HeaderMap,
    Json(a): Json<Value>,
) -> Result<Response> {
    let id = a["id"].as_str().ok_or_else(bad)?.to_string();
    if !id.is_empty() {
        let rt = s.clone();
        let key = id.clone();
        thread(move || media::asset(&rt.rt.home, &key, false).map_err(user)).await?;
    }
    let mut tickets = s.streams.lock().map_err(|_| fail())?;
    tickets.retain(|_, (_, until)| *until > std::time::Instant::now());
    tickets.remove(stream_key(&headers));
    let key = if id.is_empty() {
        String::new()
    } else {
        if tickets.len() >= 128 {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "播放会话已满".into()));
        }
        let key = format!("{:032x}", rand::random::<u128>());
        tickets.insert(
            key.clone(),
            (
                id,
                std::time::Instant::now() + std::time::Duration::from_secs(14400),
            ),
        );
        key
    };
    let secure = secure_cookie(&headers);
    let cookie = format!(
        "omni_play={key}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
        if key.is_empty() { 0 } else { 14400 },
        secure
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}
async fn stream(
    Extension(s): Extension<Shared>,
    axum::extract::Path(id): axum::extract::Path<String>,
    r: Request,
) -> Result<Response> {
    let key = stream_key(r.headers());
    if !s
        .streams
        .lock()
        .map_err(|_| fail())?
        .get(key)
        .is_some_and(|(asset, until)| *asset == id && *until > std::time::Instant::now())
    {
        return Err(Error(StatusCode::UNAUTHORIZED, "请重新开始播放".into()));
    }
    authorized_media(Extension(s), axum::extract::Path(id), r).await
}
async fn authorized_media(
    Extension(s): Extension<Shared>,
    axum::extract::Path(id): axum::extract::Path<String>,
    r: Request,
) -> Result<Response> {
    let path = thread(move || s.media_path(&id)).await?;
    let mut response = tower_http::services::ServeFile::new(path)
        .try_call(r)
        .await
        .map_err(|_| fail())?
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'".parse().unwrap(),
    );
    Ok(response)
}

fn secure_cookie(headers: &axum::http::HeaderMap) -> &'static str {
    if headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| {
            h.starts_with("127.0.0.1:") || h.starts_with("localhost:") || h.starts_with("[::1]:")
        })
    {
        ""
    } else {
        "; Secure"
    }
}

async fn grant_file(
    Extension(s): Extension<Shared>,
    headers: axum::http::HeaderMap,
    c: Json<Call>,
) -> Result<Response> {
    let response = download(Extension(s.clone()), c).await?;
    let mut files = s.files.lock().map_err(|_| fail())?;
    let now = std::time::Instant::now();
    files.retain(|_, (_, until, _)| *until > now);
    if files.len() >= 32 {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "下载任务过多".into()));
    }
    let ticket = format!("{:032x}", rand::random::<u128>());
    let secret = format!("{:032x}", rand::random::<u128>());
    let cookie = format!(
        "omni_file={secret}; Path=/fetch/{ticket}; HttpOnly; SameSite=Strict; Max-Age=60{}",
        secure_cookie(&headers)
    );
    files.insert(
        ticket.clone(),
        (secret, now + std::time::Duration::from_secs(60), response),
    );
    drop(files);
    let weak = Arc::downgrade(&s);
    let pending = ticket.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(61)).await;
        if let Some(server) = weak.upgrade() {
            if let Ok(mut map) = server.files.lock() {
                map.remove(&pending);
            }
        }
    });
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(json!({"ticket":ticket})),
    )
        .into_response())
}
async fn take_file(
    Extension(s): Extension<Shared>,
    axum::extract::Path(ticket): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .find_map(|v| v.trim().strip_prefix("omni_file="))
        })
        .unwrap_or_default();
    let mut files = s.files.lock().map_err(|_| fail())?;
    if !files.get(&ticket).is_some_and(|(secret, until, _)| {
        *until > std::time::Instant::now() && bool::from(secret.as_bytes().ct_eq(cookie.as_bytes()))
    }) {
        return Err(Error(StatusCode::UNAUTHORIZED, "请重新请求下载".into()));
    }
    Ok(files.remove(&ticket).ok_or_else(bad)?.2)
}
async fn download(Extension(s): Extension<Shared>, Json(c): Json<Call>) -> Result<Response> {
    let (file, temp) = thread(move || {
        let arg = |key: &str| c.args[key].as_str().ok_or_else(bad);
        let child = s.rt.book(scope(&c.args)?).map_err(user)?;
        let book = child.as_deref().unwrap_or(&s.rt);
        let (op, filename) = match c.op.as_str() {
            "media" => {
                return Ok((
                    fs::File::open(s.media_path(arg("id")?)?).map_err(|_| fail())?,
                    None,
                ))
            }
            "index" => ("index", "catalog.omniindex"),
            "book" => return Ok((book.edition(arg("file")?).map_err(user)?, None)),
            "ready" => return Ok((book.ready_file(arg("token")?).map_err(user)?, None)),
            "catalog" => ("catalog", "catalog.omnicatalog"),
            "mirrors" => ("mirrors", "sources.omnisources"),
            "preferences_export" => ("preferences_export", "preferences.json"),
            _ => return Err(bad()),
        };
        let dir = tempfile::tempdir().map_err(|_| fail())?;
        let path = dir.path().join(filename);
        if op == "index" {
            let mut args = c.args;
            if !args.is_object() {
                return Err(bad());
            }
            args["action"] = json!("publish");
            args["path"] = json!(path);
            s.rt.request("index", args).map_err(user)?;
        } else {
            book.request(op, json!({"path":path,"action":"export"}))
                .map_err(user)?;
        }
        Ok((fs::File::open(path).map_err(|_| fail())?, Some(dir)))
    })
    .await?;
    file_response(file, temp)
}

pub fn file_response(file: fs::File, temp: Option<tempfile::TempDir>) -> Result<Response> {
    let bytes = file.metadata().map_err(|_| fail())?.len();
    let stream = ReaderStream::with_capacity(tokio::fs::File::from_std(file), 128 * 1024);
    // Keep temporary exports alive until the last read, including on Windows.
    let body = Body::from_stream(stream);
    let mut res = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(header::CONTENT_LENGTH, bytes)
        .body(body)
        .map_err(|_| fail())?;
    if let Some(dir) = temp {
        res.extensions_mut().insert(Arc::new(dir));
    }
    Ok(res)
}
pub async fn health() -> Json<Value> {
    Json(json!({"service":"omni","mediaApi":1,"spaces":1,"version":env!("CARGO_PKG_VERSION")}))
}
/// Media routes for `/api/v1`, before authentication. The caller adds its own
/// auth layer, and puts a `Caller` extension in requests it authenticates.
pub fn media_api(source: Sources) -> Router {
    Router::new()
        .route("/info", get(health))
        .route("/rpc", post(rpc))
        .route("/download", post(download))
        .route("/grant-file", post(grant_file))
        .route("/stream", post(grant_stream))
        .route("/media/{id}", get(authorized_media))
        .layer(DefaultBodyLimit::max(8 << 20))
        .route(
            "/upload",
            post(upload).layer(DefaultBodyLimit::max((16usize << 30) + (1 << 20))),
        )
        .route_layer(middleware::from_fn_with_state(source, select))
}
/// Cookie-bound routes that browsers use outside `/api/v1`.
pub fn browser_routes(source: Sources) -> Router {
    Router::new()
        .route("/fetch/{ticket}", get(take_file))
        .route("/play/{id}", get(stream))
        .route_layer(middleware::from_fn_with_state(source, select))
}
async fn select(State(source): State<Sources>, mut req: Request, next: Next) -> Result<Response> {
    let id = match req.headers().get("x-omni-space") {
        Some(s) => s.to_str().map_err(|_| bad())?,
        None => req
            .uri()
            .query()
            .and_then(|q| q.strip_prefix("space="))
            .unwrap_or("primary"),
    }
    .to_owned();
    let caller = req.extensions().get::<Caller>().cloned();
    let s = thread(move || source.open(&id, caller.as_ref())).await?;
    req.extensions_mut().insert(s);
    Ok(next.run(req).await)
}
pub async fn run_cloud() -> omni_core::Result<()> {
    let token = match env::var_os("OMNI_TOKEN_FILE") {
        Some(name) => fs::read_to_string(name)?.trim().to_owned(),
        None => env::var("OMNI_TOKEN").unwrap_or_default(),
    };
    if !(32..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err("Set OMNI_TOKEN_FILE or OMNI_TOKEN to a random 32-256 character secret".into());
    }
    let home = PathBuf::from(env::var_os("OMNI_DATA").unwrap_or_else(|| "server-data".into()));
    let assets =
        PathBuf::from(env::var_os("OMNI_WEB").unwrap_or_else(|| "dist".into())).canonicalize()?;
    if !assets.join("index.html").is_file() {
        return Err("OMNI_WEB must point to the built frontend".into());
    }
    fs::create_dir_all(&home)?;
    let home = home.canonicalize()?;
    // Never adopt an existing desktop library or other personal directory by mistake.
    let marker = home.join(".server-lock");
    if home.starts_with(&assets)
        || assets.starts_with(&home)
        || home.join("Mirrors/keychain-host").exists()
        || marker.is_symlink()
        || (!marker.is_file() && fs::read_dir(&home)?.next().is_some())
    {
        return Err("Use a separate server data directory".into());
    }
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(marker)?;
    lock.try_lock()
        .map_err(|_| "This server data directory is already in use")?;
    let rt = Runtime::new(home.clone(), home.with_file_name(".desktop-only"))?;
    rt.request("bootstrap", json!({}))?;
    let state = spaces::Cloud::new(rt, token)?;
    let source: Sources = state.clone();
    let cloud = Router::new()
        .route("/spaces", post(spaces::manage))
        .route(
            "/objects/{space}/{key}",
            get(spaces::read)
                .put(spaces::put)
                .layer(DefaultBodyLimit::max(9 << 20)),
        )
        .with_state(state.clone());
    let api = media_api(source.clone())
        .merge(cloud)
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize));
    let app = Router::new()
        .route("/healthz", get(health))
        .merge(browser_routes(source))
        .nest("/api/v1", api)
        .route_service(
            "/",
            tower_http::services::ServeFile::new(assets.join("index.html")),
        )
        .nest_service("/assets", ServeDir::new(assets.join("assets")))
        .layer(middleware::from_fn(headers));
    let listener = tokio::net::TcpListener::bind(
        env::var("OMNI_BIND").unwrap_or_else(|_| "127.0.0.1:8788".into()),
    )
    .await?;
    println!("Omni Library listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
