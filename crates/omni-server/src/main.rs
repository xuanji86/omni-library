//! Single-owner HTTP adapter. Only this process owns its data directory.
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use omni_core::{storage, Runtime};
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

struct Server {
    rt: Runtime,
    auth: Vec<u8>,
    transfers: tokio::sync::Semaphore,
    history: std::sync::Mutex<()>,
}
type Shared = Arc<Server>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    op: String,
    args: Value,
}
struct Error(StatusCode, String);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
type Result<T> = std::result::Result<T, Error>;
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
async fn authorize(State(s): State<Shared>, r: Request, next: Next) -> Response {
    let supplied = r
        .headers()
        .get(header::AUTHORIZATION)
        .map_or(&[][..], |x| x.as_bytes());
    if !bool::from(s.auth.ct_eq(supplied)) {
        return Error(StatusCode::UNAUTHORIZED, "访问令牌无效".into()).into_response();
    }
    next.run(r).await
}
async fn headers(req: Request, next: Next) -> Response {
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
        | "thumbnail" => true,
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
    let mut items = s.rt.request("history", json!({})).map_err(user)?;
    let revision = |v: &Value| {
        let mut h = DefaultHasher::new();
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
        s.rt.request("history", json!({"items":changes}))
            .map_err(user)?;
        items = changes.clone()
    }
    Ok(json!({"revision":revision(&items),"items":items}))
}
async fn rpc(State(s): State<Shared>, Json(c): Json<Call>) -> Result<Json<Value>> {
    if !allowed(&c) {
        return Err(bad());
    }
    thread(move || {
        let mut v = match c.op.as_str() {
            "thumbnail" => {
                let key = c.args["key"].as_str().ok_or_else(bad)?;
                let width = c.args["width"]
                    .as_u64()
                    .filter(|w| *w <= 1440)
                    .ok_or_else(bad)?;
                Value::String(storage::thumbnail(&s.rt.home, key, width as u32).map_err(user)?)
            }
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
        ("import", _, "epub" | "pdf") => Some(256 << 20),
        ("art", _, "jpg" | "jpeg" | "png" | "webp" | "gif") => Some(20 << 20),
        ("catalog", "install", "omnicatalog" | "stcatalog") => Some(2 << 30),
        ("preferences_import", _, "json") => Some(1_000_000),
        ("mirrors", "import", "omnisources" | "json") => Some(2_000_000),
        _ => None,
    }
}
async fn upload(State(s): State<Shared>, mut form: Multipart) -> Result<Json<Value>> {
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
    c.args["path"] = json!(path);
    let rt = s.clone();
    thread(move || {
        let _dir = dir;
        rt.rt.request(&c.op, c.args).map(Json).map_err(user)
    })
    .await
}
async fn download(State(s): State<Shared>, Json(c): Json<Call>) -> Result<Response> {
    let (file, temp) = thread(move || {
        let arg = |key: &str| c.args[key].as_str().ok_or_else(bad);
        let (op, filename) = match c.op.as_str() {
            "book" => return Ok((s.rt.edition(arg("file")?).map_err(user)?, None)),
            "ready" => return Ok((s.rt.ready_file(arg("token")?).map_err(user)?, None)),
            "catalog" => ("catalog", "catalog.omnicatalog"),
            "mirrors" => ("mirrors", "sources.omnisources"),
            "preferences_export" => ("preferences_export", "preferences.json"),
            _ => return Err(bad()),
        };
        let dir = tempfile::tempdir().map_err(|_| fail())?;
        let path = dir.path().join(filename);
        s.rt.request(op, json!({"path":path,"action":"export"}))
            .map_err(user)?;
        Ok((fs::File::open(path).map_err(|_| fail())?, Some(dir)))
    })
    .await?;
    let bytes = file.metadata().map_err(|_| fail())?.len();
    let stream = ReaderStream::new(tokio::fs::File::from_std(file));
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
async fn health() -> Json<Value> {
    Json(json!({"service":"omni","version":env!("CARGO_PKG_VERSION")}))
}
#[tokio::main]
async fn main() -> omni_core::Result<()> {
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
    let state = Arc::new(Server {
        rt,
        auth: format!("Bearer {token}").into_bytes(),
        transfers: tokio::sync::Semaphore::new(3),
        history: Default::default(),
    });
    let api = Router::new()
        .route("/info", get(health))
        .route("/rpc", post(rpc))
        .route("/download", post(download))
        .layer(DefaultBodyLimit::max(8 << 20))
        .route(
            "/upload",
            post(upload).layer(DefaultBodyLimit::max((2usize << 30) + (1 << 20))),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state);
    let app = Router::new()
        .route("/healthz", get(health))
        .nest("/api/v1", api)
        .route_service(
            "/",
            tower_http::services::ServeFile::new(assets.join("index.html")),
        )
        .nest_service("/assets", ServeDir::new(assets.join("assets")))
        .layer(middleware::from_fn(headers));
    let listener = tokio::net::TcpListener::bind(
        env::var("OMNI_BIND").unwrap_or_else(|_| "127.0.0.1:8787".into()),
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
