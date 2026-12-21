//! Share this Mac's libraries with paired iPhones and iPads on the local
//! network. Devices get the self-hosted server's media API, over TLS with
//! this Mac's own certificate, which a device pins when it pairs. Each device
//! has its own revocable token and its own unlock state for hidden libraries.
//! Password-opened disks and the private area are never shared.
use crate::bonjour::{self, code};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Extension, Json, Router,
};
use omni_core::{locations::Locations, LibraryAccess};
use omni_server::{Caller, Error, Server, Shared, Source};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

const PENDING: Duration = Duration::from_secs(120);
const WAIT: Duration = Duration::from_secs(25);
const FAILURES: u32 = 5;
const COOLDOWN: Duration = Duration::from_secs(300);
// lazy: the certificate is never renewed; after 800 days devices re-pair.
// Upgrade: keep the key, reissue, and pin the public key instead.
const VALID_DAYS: i64 = 800;

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    // SHA-256 of the token. The token itself is never stored on the Mac.
    hash: String,
    paired: u64,
}
struct Pending {
    id: String,
    name: String,
    nonce: String,
    code: String,
    until: Instant,
    // None: waiting. Some(None): denied. Some(Some(token, device)): approved.
    verdict: Option<Option<(String, String)>>,
}
#[derive(Default)]
struct Unlock {
    access: LibraryAccess,
    last: Option<Instant>,
    failures: u32,
    blocked: Option<Instant>,
}
struct Running {
    _stop: tokio::sync::watch::Sender<()>,
    _advert: bonjour::Advert,
    port: u16,
}
struct Inner<R: Runtime> {
    app: AppHandle<R>,
    dir: PathBuf,
    cert: Vec<u8>,
    key: Vec<u8>,
    fingerprint: String,
    devices: Mutex<Vec<Device>>,
    pending: Mutex<Vec<Pending>>,
    unlock: Mutex<HashMap<String, Unlock>>,
    running: Mutex<Option<Running>>,
}
pub struct Share<R: Runtime = tauri::Wry>(Arc<Inner<R>>);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn sha256(bytes: &[u8]) -> String {
    bonjour::fingerprint(bytes)
}
fn random_hex<const N: usize>() -> Result<String, String> {
    crate::vault::random::<N>()
        .map(|b| hex(&b))
        .map_err(|_| "随机数不可用".into())
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
// Temporary files are created 0600; persisting keeps that mode.
fn private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
fn identity(dir: &std::path::Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (cert, key) = (dir.join("cert.der"), dir.join("key.der"));
    if let (Ok(c), Ok(k)) = (fs::read(&cert), fs::read(&key)) {
        return Ok((c, k));
    }
    let fail = |_| "无法创建共享证书".to_string();
    let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(fail)?;
    let mut p = rcgen::CertificateParams::new(vec!["omni-library.local".into()]).map_err(fail)?;
    p.distinguished_name
        .push(rcgen::DnType::CommonName, "Omni Library");
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let start = time::OffsetDateTime::now_utc() - time::Duration::days(1);
    p.not_before = start;
    p.not_after = start + time::Duration::days(VALID_DAYS);
    let c = p.self_signed(&pair).map_err(fail)?;
    let (c, k) = (c.der().to_vec(), pair.serialize_der());
    private(&key, &k).map_err(|_| "无法保存共享证书")?;
    private(&cert, &c).map_err(|_| "无法保存共享证书")?;
    Ok((c, k))
}

impl<R: Runtime> Share<R> {
    pub fn new(app: &AppHandle<R>, home: &std::path::Path) -> Result<Self, String> {
        let dir = home.join("Share");
        fs::create_dir_all(&dir).map_err(|_| "无法创建共享目录")?;
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .map_err(|_| "无法设置共享目录权限")?;
        let (cert, key) = identity(&dir)?;
        let devices = fs::read(dir.join("devices.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(Self(Arc::new(Inner {
            app: app.clone(),
            fingerprint: sha256(&cert),
            dir,
            cert,
            key,
            devices: Mutex::new(devices),
            pending: Default::default(),
            unlock: Default::default(),
            running: Default::default(),
        })))
    }
    pub fn enabled(&self) -> bool {
        self.0.dir.join("enabled").is_file()
    }
    pub async fn start(&self) -> Result<(), String> {
        if self.0.running.lock().unwrap().is_some() {
            return Ok(());
        }
        // ring is the backend already in this build; aws-lc-rs would add a second
        // C crypto library just for post-quantum key exchange on a LAN link.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(|b| {
                b.with_no_client_auth().with_single_cert(
                    vec![rustls::pki_types::CertificateDer::from(self.0.cert.clone())],
                    rustls::pki_types::PrivateKeyDer::Pkcs8(self.0.key.clone().into()),
                )
            })
            .map_err(|_| "共享证书无效")?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        // Keep last time's port so paired devices find the Mac at the same
        // address after it restarts; another one only if that is taken.
        let saved = fs::read_to_string(self.0.dir.join("port"))
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
            .filter(|p| *p >= 1024);
        let listener = match saved {
            Some(p) => match tokio::net::TcpListener::bind(("::", p)).await {
                Ok(l) => Ok(l),
                Err(_) => tokio::net::TcpListener::bind("[::]:0").await,
            },
            None => tokio::net::TcpListener::bind("[::]:0").await,
        }
        .map_err(|_| "无法打开局域网端口")?;
        let port = listener
            .local_addr()
            .map_err(|_| "无法打开局域网端口")?
            .port();
        if saved != Some(port) {
            let _ = private(&self.0.dir.join("port"), port.to_string().as_bytes());
        }
        let advert = bonjour::Advert::new(
            port,
            &bonjour::txt(&[("v", "1"), ("fp", &self.0.fingerprint)]),
        )?;
        let (stop, mut stopped) = tokio::sync::watch::channel(());
        let app = router(self.0.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                let tcp = tokio::select! {
                    _ = stopped.changed() => return,
                    r = listener.accept() => match r { Ok((tcp, _)) => tcp, Err(_) => continue },
                };
                let (acceptor, app) = (acceptor.clone(), app.clone());
                // Closing the listener alone leaves existing HTTP keep-alive
                // connections authorized. Stop in-flight streams as well.
                let mut closed = stopped.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _=closed.changed()=>{},
                        _=async {
                    let Ok(Ok(tls)) =
                        tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await
                    else {
                        return;
                    };
                    let svc = hyper_util::service::TowerToHyperService::new(app);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), svc)
                        .await;
                        }=>{}
                    }
                });
            }
        });
        *self.0.running.lock().unwrap() = Some(Running {
            _stop: stop,
            _advert: advert,
            port,
        });
        Ok(())
    }
    fn stop(&self) {
        self.0.running.lock().unwrap().take();
        self.0.pending.lock().unwrap().clear();
        for item in self.0.unlock.lock().unwrap().values_mut() {
            item.access.set_unlocked(false);
        }
    }
    fn save(&self, devices: &[Device]) -> Result<(), String> {
        private(
            &self.0.dir.join("devices.json"),
            &serde_json::to_vec(devices).map_err(|_| "保存失败")?,
        )
        .map_err(|_| "无法保存设备列表".into())
    }
    fn status(&self) -> Value {
        let now = Instant::now();
        let mut pending = self.0.pending.lock().unwrap();
        pending.retain(|p| p.until > now);
        json!({
            "enabled": self.enabled(),
            "running": self.0.running.lock().unwrap().as_ref().map(|r| r.port),
            "devices": self.0.devices.lock().unwrap().iter()
                .map(|d| json!({"id":d.id,"name":d.name,"paired":d.paired})).collect::<Vec<_>>(),
            "pending": pending.iter().filter(|p| p.verdict.is_none())
                .map(|p| json!({"id":p.id,"name":p.name,"code":p.code})).collect::<Vec<_>>(),
        })
    }
    async fn run(&self, req: Value) -> Result<Value, String> {
        let id = req["id"].as_str().unwrap_or_default();
        match req["action"].as_str().unwrap_or_default() {
            "status" => {}
            "enable" => {
                private(&self.0.dir.join("enabled"), b"1").map_err(|_| "无法保存设置")?;
                self.start().await?;
            }
            "disable" => {
                let _ = fs::remove_file(self.0.dir.join("enabled"));
                self.stop();
            }
            "approve" | "deny" => {
                let mut pending = self.0.pending.lock().unwrap();
                let p = pending
                    .iter_mut()
                    .find(|p| p.id == id && p.verdict.is_none() && p.until > Instant::now())
                    .ok_or("配对请求已过期")?;
                if req["action"] == "deny" {
                    p.verdict = Some(None);
                } else {
                    let token = random_hex::<32>()?;
                    let device = Device {
                        id: random_hex::<16>()?,
                        name: p.name.clone(),
                        hash: sha256(token.as_bytes()),
                        paired: now(),
                    };
                    let mut devices = self.0.devices.lock().unwrap();
                    let mut next = devices.clone();
                    next.push(device.clone());
                    self.save(&next)?;
                    *devices = next;
                    p.verdict = Some(Some((token, device.id)));
                }
            }
            "revoke" => {
                let mut devices = self.0.devices.lock().unwrap();
                let next: Vec<_> = devices.iter().filter(|d| d.id != id).cloned().collect();
                self.save(&next)?;
                *devices = next;
                self.0.unlock.lock().unwrap().remove(id);
            }
            _ => return Err("无效操作".into()),
        }
        Ok(self.status())
    }
}

impl<R: Runtime> Inner<R> {
    /// This device's unlock state, locked again after the private area's
    /// idle time. None once the device is revoked.
    fn access(&self, device: &str) -> Option<LibraryAccess> {
        if !self.devices.lock().unwrap().iter().any(|d| d.id == device) {
            return None;
        }
        let mut all = self.unlock.lock().unwrap();
        let u = all.entry(device.to_owned()).or_default();
        if u.access.unlocked() && u.last.is_some_and(|t| t.elapsed() >= crate::vault::IDLE) {
            u.access.set_unlocked(false);
        }
        u.last = Some(Instant::now());
        Some(u.access.clone())
    }
}

struct Libraries<R: Runtime>(Arc<Inner<R>>);
impl<R: Runtime> Source for Libraries<R> {
    fn open(&self, space: &str, caller: Option<&Caller>) -> omni_server::Result<Shared> {
        let access = caller
            .and_then(|c| self.0.access(&c.0))
            .ok_or_else(Error::denied)?;
        let rt = self
            .0
            .app
            .state::<Locations>()
            .shared_place(space)
            .map_err(|_| Error::message(StatusCode::NOT_FOUND, "媒体库不在线"))?;
        Ok(Server::paired_mac(rt.view(access)))
    }
}

fn router<R: Runtime>(inner: Arc<Inner<R>>) -> Router {
    let api = omni_server::media_api(Arc::new(Libraries(inner.clone())))
        .merge(
            Router::new()
                .route("/spaces", post(spaces::<R>))
                .route("/privacy", post(privacy::<R>))
                .with_state(inner.clone()),
        )
        .route_layer(middleware::from_fn_with_state(
            inner.clone(),
            authorize::<R>,
        ));
    Router::new()
        .route("/pair/start", post(pair_start::<R>))
        .route("/pair/wait", post(pair_wait::<R>))
        .with_state(inner)
        .nest("/api/v1", api)
        .layer(middleware::from_fn(omni_server::headers))
}

async fn authorize<R: Runtime>(
    State(s): State<Arc<Inner<R>>>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    // Compared as SHA-256 digests: timing reveals nothing about the token.
    let hash = sha256(token.as_bytes());
    let device = (token.len() == 64)
        .then(|| {
            s.devices
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.hash == hash)
                .map(|d| d.id.clone())
        })
        .flatten();
    match device {
        Some(id) => {
            req.extensions_mut().insert(Caller(id));
            next.run(req).await
        }
        None => Error::denied().into_response(),
    }
}

async fn spaces<R: Runtime>(
    State(s): State<Arc<Inner<R>>>,
    Json(a): Json<Value>,
) -> omni_server::Result<Json<Value>> {
    if a["action"] != "list" {
        return Err(Error::bad());
    }
    let app = s.app.clone();
    let list = tauri::async_runtime::spawn_blocking(move || {
        app.state::<Locations>().shared_places().map(|all| {
            all.into_iter()
                .map(|(id, name, _)| json!({"id":id,"name":name,"encrypted":false}))
                .collect::<Vec<_>>()
        })
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or_else(|| Error::message(StatusCode::SERVICE_UNAVAILABLE, "媒体库暂不可用"))?;
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct Privacy {
    action: String,
    #[serde(default)]
    password: String,
}
async fn privacy<R: Runtime>(
    State(s): State<Arc<Inner<R>>>,
    Extension(who): Extension<Caller>,
    Json(p): Json<Privacy>,
) -> omni_server::Result<Json<Value>> {
    let access = s.access(&who.0).ok_or_else(Error::denied)?;
    let home = s.app.state::<Locations>().primary.home.clone();
    match p.action.as_str() {
        "status" => {}
        "lock" => access.set_unlocked(false),
        "unlock" => {
            {
                let mut all = s.unlock.lock().unwrap();
                let u = all.entry(who.0.clone()).or_default();
                if u.blocked.is_some_and(|t| t > Instant::now()) {
                    return Err(Error::message(
                        StatusCode::TOO_MANY_REQUESTS,
                        "尝试次数过多，请 5 分钟后再试",
                    ));
                }
            }
            let password = zeroize::Zeroizing::new(p.password);
            let checked = {
                let home = home.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    crate::vault::verify(&home, &password).map_err(|e| e.to_string())
                })
                .await
                .map_err(|_| Error::bad())?
            };
            let mut all = s.unlock.lock().unwrap();
            let u = all.entry(who.0.clone()).or_default();
            if let Err(e) = checked {
                u.failures += 1;
                if u.failures >= FAILURES {
                    u.failures = 0;
                    u.blocked = Some(Instant::now() + COOLDOWN);
                }
                return Err(Error::message(StatusCode::FORBIDDEN, &e));
            }
            u.failures = 0;
            u.last = Some(Instant::now());
            u.access.set_unlocked(true);
        }
        _ => return Err(Error::bad()),
    }
    Ok(Json(json!({
        "configured": crate::vault::configured(&home),
        "unlocked": access.unlocked(),
    })))
}

fn valid_name(n: &str) -> bool {
    let n = n.trim();
    !n.is_empty() && n.chars().count() <= 60 && !n.chars().any(char::is_control)
}
fn valid_nonce(n: &str) -> bool {
    n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit())
}
async fn pair_start<R: Runtime>(
    State(s): State<Arc<Inner<R>>>,
    Json(a): Json<Value>,
) -> omni_server::Result<Json<Value>> {
    let name = a["name"].as_str().unwrap_or_default();
    let nonce = a["nonce"].as_str().unwrap_or_default();
    if !valid_name(name) || !valid_nonce(nonce) {
        return Err(Error::bad());
    }
    let mine = random_hex::<16>().map_err(|_| Error::bad())?;
    let id = random_hex::<16>().map_err(|_| Error::bad())?;
    let code = code(&s.fingerprint, nonce, &mine);
    {
        let now = Instant::now();
        let mut pending = s.pending.lock().unwrap();
        pending.retain(|p| p.until > now);
        if pending.len() >= 3 {
            return Err(Error::message(
                StatusCode::TOO_MANY_REQUESTS,
                "Mac 上已有待确认的配对请求",
            ));
        }
        pending.push(Pending {
            id: id.clone(),
            name: name.trim().into(),
            nonce: nonce.into(),
            code: code.clone(),
            until: now + PENDING,
            verdict: None,
        });
    }
    if let Some(w) = s.app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
    let _ = s.app.emit(
        "share-pair",
        json!({"id":id,"name":name.trim(),"code":code}),
    );
    Ok(Json(json!({"request":id,"nonce":mine})))
}
async fn pair_wait<R: Runtime>(State(s): State<Arc<Inner<R>>>, Json(a): Json<Value>) -> Response {
    let (id, nonce) = (
        a["request"].as_str().unwrap_or_default().to_owned(),
        a["nonce"].as_str().unwrap_or_default().to_owned(),
    );
    let deadline = Instant::now() + WAIT;
    loop {
        {
            let mut pending = s.pending.lock().unwrap();
            let Some(i) = pending
                .iter()
                .position(|p| p.id == id && p.nonce == nonce && p.until > Instant::now())
            else {
                return Error::message(StatusCode::NOT_FOUND, "配对请求已过期，请重试")
                    .into_response();
            };
            match &pending[i].verdict {
                Some(None) => {
                    pending.remove(i);
                    return Error::message(StatusCode::FORBIDDEN, "Mac 拒绝了配对").into_response();
                }
                Some(Some((token, device))) => {
                    let body = json!({"token":token,"device":device});
                    pending.remove(i);
                    return Json(body).into_response();
                }
                None => {}
            }
        }
        if Instant::now() >= deadline {
            return StatusCode::ACCEPTED.into_response();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[tauri::command]
pub async fn share(state: tauri::State<'_, Share>, req: Value) -> Result<Value, String> {
    state.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::blocking::Client;

    #[test]
    fn pair_unlock_and_revoke_over_pinned_tls() -> omni_core::Result<()> {
        let dir = tempfile::tempdir()?;
        let app = tauri::test::mock_app();
        let rt = omni_core::Runtime::new(dir.path().join("home"), dir.path().join("legacy"))?;
        app.manage(Locations::new(rt, dir.path().join("stable"))?);
        let primary = app.state::<Locations>().primary.clone();
        // The Mac has a private-area password and a hidden library.
        let vault = crate::vault::Vault::for_runtime(&primary);
        crate::vault::fixture(
            &vault,
            &primary.home,
            json!({"action":"create","password":"correct horse"}),
        )?;
        let hidden = primary.request(
            "libraries",
            json!({"action":"create","name":"Secret","kind":"music","hidden":true}),
        )?;
        let audio = primary.request(
            "libraries",
            json!({"action":"create","name":"Test book","kind":"audiobook"}),
        )?;
        let import = |shelf: &Value, title: &str| -> omni_core::Result<String> {
            let path = dir.path().canonicalize()?.join(format!("{title}.flac"));
            fs::write(&path, b"fLaC-synthetic")?;
            Ok(primary.request(
                "media_add",
                json!({"shelf":shelf["id"],"path":path,"title":title}),
            )?["asset"]
                .as_str()
                .unwrap()
                .to_owned())
        };
        let regular = import(&audio, "chapter")?;
        let secret = import(&hidden, "hidden")?;
        crate::vault::fixture(&vault, &primary.home, json!({"action":"lock"}))?;

        let share = Share::new(app.handle(), &primary.home)?;
        let block = tauri::async_runtime::block_on;
        block(share.run(json!({"action":"enable"})))?;
        let port = share.0.running.lock().unwrap().as_ref().unwrap().port;
        let base = format!("https://localhost:{port}");

        // Before pairing: read the certificate, check it against the advertised fingerprint.
        let open = Client::builder()
            .danger_accept_invalid_certs(true)
            .tls_info(true)
            .build()?;
        let start = open
            .post(format!("{base}/pair/start"))
            .json(&json!({"name":"Test iPhone","nonce":"0".repeat(32)}))
            .send()?;
        let cert = start
            .extensions()
            .get::<reqwest::tls::TlsInfo>()
            .and_then(|i| i.peer_certificate())
            .ok_or("no certificate")?
            .to_vec();
        assert_eq!(sha256(&cert), share.0.fingerprint);
        let start: Value = start.json()?;
        let request = start["request"].as_str().unwrap();
        let pending = &share.status()["pending"][0];
        assert_eq!(
            pending["code"],
            code(
                &sha256(&cert),
                &"0".repeat(32),
                start["nonce"].as_str().unwrap()
            )
        );

        // After: only this certificate is trusted, whatever the host name.
        let pinned = Client::builder()
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_der(&cert)?)
            .danger_accept_invalid_hostnames(true)
            .build()?;
        let wrong = pinned
            .post(format!("{base}/pair/wait"))
            .json(&json!({"request":request,"nonce":"1".repeat(32)}))
            .send()?;
        assert_eq!(wrong.status(), 404);
        block(share.run(json!({"action":"approve","id":request})))?;
        let token: Value = pinned
            .post(format!("{base}/pair/wait"))
            .json(&json!({"request":request,"nonce":"0".repeat(32)}))
            .send()?
            .json()?;
        let token = token["token"].as_str().ok_or("no token")?.to_owned();
        let call = |path: &str, body: Value| {
            pinned
                .post(format!("{base}/api/v1/{path}"))
                .bearer_auth(&token)
                .header("x-omni-space", "primary")
                .json(&body)
                .send()
        };
        let spaces: Value = call("spaces", json!({"action":"list"}))?.json()?;
        assert_eq!(spaces[0]["id"], "primary");
        let names = |v: Value| v.as_array().map_or(0, |a| a.len());
        let list = json!({"op":"libraries","args":{"action":"list"}});
        let locked = names(call("rpc", list.clone())?.json()?);

        let stream = |id: &str| {
            pinned
                .get(format!("{base}/api/v1/media/{id}"))
                .bearer_auth(&token)
                .header("Range", "bytes=0-3")
                .send()
        };
        let download = |id: &str| call("download", json!({"op":"media","args":{"id":id}}));
        let chunk = stream(&regular)?;
        assert_eq!(chunk.status(), 206);
        assert_eq!(chunk.bytes()?.as_ref(), b"fLaC");
        assert_eq!(download(&regular)?.bytes()?.as_ref(), b"fLaC-synthetic");
        assert!(!stream(&secret)?.status().is_success());
        assert!(!download(&secret)?.status().is_success());
        // Hidden libraries open per device, with the Mac's password.
        assert_eq!(
            call("privacy", json!({"action":"unlock","password":"wrong"}))?.status(),
            403
        );
        assert_eq!(
            call(
                "privacy",
                json!({"action":"unlock","password":"correct horse"})
            )?
            .status(),
            200
        );
        assert_eq!(names(call("rpc", list.clone())?.json()?), locked + 1);
        assert!(!primary.access.unlocked());

        assert_eq!(stream(&secret)?.status(), 206);
        assert_eq!(download(&secret)?.bytes()?.as_ref(), b"fLaC-synthetic");
        assert!(call("privacy", json!({"action":"lock"}))?
            .status()
            .is_success());
        assert!(!stream(&secret)?.status().is_success());
        // Revoked: the token stops working at once.
        let device = share.status()["devices"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        block(share.run(json!({"action":"revoke","id":device})))?;
        assert_eq!(call("spaces", json!({"action":"list"}))?.status(), 401);
        block(share.run(json!({"action":"disable"})))?;
        // Restarted, the share comes back on the same port.
        block(share.run(json!({"action":"enable"})))?;
        assert_eq!(share.0.running.lock().unwrap().as_ref().unwrap().port, port);
        block(share.run(json!({"action":"disable"})))?;
        Ok(())
    }

    #[test]
    fn codes_bind_certificate_and_both_nonces() {
        let a = code("fp", "11", "22");
        assert_eq!(a.len(), 6);
        assert_eq!(a, code("fp", "11", "22"));
        assert_ne!(a, code("other", "11", "22"));
        assert_ne!(a, code("fp", "12", "22"));
        assert!(valid_nonce(&"a".repeat(32)) && !valid_nonce("xyz"));
        assert!(valid_name("Example's iPhone") && !valid_name(" ") && !valid_name("a\nb"));
    }
}
