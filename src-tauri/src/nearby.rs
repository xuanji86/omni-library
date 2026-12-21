//! iPhone and iPad: find Macs sharing on the local network, pair with one,
//! and reconnect later. A pairing keeps the Mac's exact certificate; every
//! later connection trusts that certificate and nothing else.
use crate::{bonjour, remote::Remote};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::Write, path::PathBuf, sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager};

const LOOK: Duration = Duration::from_millis(1500);
const ERROR: &str = "无法连接这台 Mac，请确认它已打开 Omni Library 并开启共享";

#[derive(Clone, Serialize, Deserialize)]
struct Pairing {
    fingerprint: String,
    name: String,
    cert: Vec<u8>,
    token: String,
    host: String,
    port: u16,
}
#[derive(Clone)]
struct Attempt {
    mac: bonjour::Found,
    cert: Vec<u8>,
    request: String,
    nonce: String,
}
#[derive(Default)]
pub struct Nearby(Mutex<Option<Attempt>>);

fn store(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|_| "无法读取应用目录")?;
    fs::create_dir_all(&dir).map_err(|_| "无法读取应用目录")?;
    Ok(dir.join("paired-macs.json"))
}
fn load(app: &AppHandle) -> Result<Vec<Pairing>, String> {
    Ok(fs::read(store(app)?)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default())
}
// Temporary files are 0600; the app's data is also under iOS data protection.
fn save(app: &AppHandle, all: &[Pairing]) -> Result<(), String> {
    let path = store(app)?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|_| "无法保存配对")?;
    tmp.write_all(&serde_json::to_vec(all).map_err(|_| "无法保存配对")?)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "无法保存配对")?;
    tmp.persist(path).map_err(|_| "无法保存配对")?;
    Ok(())
}
fn base(host: &str, port: u16) -> String {
    format!("https://{host}:{port}")
}
fn pinned(cert: &[u8]) -> Result<Client, String> {
    Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_der(cert).map_err(|_| ERROR)?)
        // The certificate is the identity; the Mac's address changes.
        .danger_accept_invalid_hostnames(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| ERROR.into())
}
fn message(r: reqwest::blocking::Response) -> String {
    r.json::<Value>()
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| ERROR.into())
}
fn find(fingerprint: &str) -> Result<bonjour::Found, String> {
    bonjour::browse(LOOK)?
        .into_iter()
        .find(|f| f.fingerprint == fingerprint)
        .ok_or_else(|| ERROR.into())
}
fn connect(app: &AppHandle, p: &Pairing) -> Result<String, String> {
    let client = pinned(&p.cert)?;
    let origin = base(&p.host, p.port);
    let info: Value = client
        .get(format!("{origin}/api/v1/info"))
        .bearer_auth(&p.token)
        .timeout(Duration::from_secs(8))
        .send()
        .map_err(|_| ERROR.to_string())
        .and_then(|r| {
            if r.status() == 401 {
                Err("这台 Mac 已取消配对，请重新配对".into())
            } else if r.status().is_success() {
                r.json().map_err(|_| ERROR.into())
            } else {
                Err(message(r))
            }
        })?;
    if info["service"] != "omni" {
        return Err(ERROR.into());
    }
    app.state::<Remote>()
        .install(origin.clone(), p.token.clone(), client)?;
    Ok(origin)
}

fn run(app: &AppHandle, req: Value) -> Result<Value, String> {
    let state = app.state::<Nearby>();
    let fingerprint = req["fingerprint"].as_str().unwrap_or_default();
    match req["action"].as_str().unwrap_or_default() {
        "list" => {
            let paired = load(app)?;
            let found = match bonjour::browse(LOOK) {
                Ok(found) => found,
                Err(e) if paired.is_empty() => return Err(e),
                Err(_) => vec![],
            };
            Ok(json!({
                "paired": paired.iter().map(|p| json!({
                    "name": p.name, "fingerprint": p.fingerprint,
                    "online": found.iter().any(|f| f.fingerprint == p.fingerprint),
                })).collect::<Vec<_>>(),
                "found": found.iter().filter(|f| !paired.iter().any(|p| p.fingerprint == f.fingerprint))
                    .map(|f| json!({"name": f.name, "fingerprint": f.fingerprint})).collect::<Vec<_>>(),
            }))
        }
        "pair" => {
            let device = req["device"].as_str().unwrap_or("iPhone");
            let mac = find(fingerprint)?;
            let nonce: String = (0..2).map(|_| format!("{:016x}", rand_u64())).collect();
            // Read the certificate first; trust it only if it is the one
            // the Mac advertised. The digits then prove no one is between.
            let open = Client::builder()
                .danger_accept_invalid_certs(true)
                .tls_info(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| ERROR)?;
            let resp = open
                .post(format!("{}/pair/start", base(&mac.host, mac.port)))
                .json(&json!({"name": device, "nonce": nonce}))
                .send()
                .map_err(|_| ERROR)?;
            let cert = resp
                .extensions()
                .get::<reqwest::tls::TlsInfo>()
                .and_then(|i| i.peer_certificate())
                .map(<[u8]>::to_vec)
                .ok_or(ERROR)?;
            if bonjour::fingerprint(&cert) != mac.fingerprint {
                return Err("这台 Mac 的身份与广播不符，已停止配对".into());
            }
            if !resp.status().is_success() {
                return Err(message(resp));
            }
            let started: Value = resp.json().map_err(|_| ERROR)?;
            let code = bonjour::code(
                &mac.fingerprint,
                &nonce,
                started["nonce"].as_str().ok_or(ERROR)?,
            );
            let name = mac.name.clone();
            *state.0.lock().unwrap() = Some(Attempt {
                mac,
                cert,
                request: started["request"].as_str().ok_or(ERROR)?.into(),
                nonce,
            });
            Ok(json!({"code": code, "name": name}))
        }
        "wait" => {
            let a = state.0.lock().unwrap().clone().ok_or("配对已取消")?;
            let client = pinned(&a.cert)?;
            let resp = client
                .post(format!("{}/pair/wait", base(&a.mac.host, a.mac.port)))
                .json(&json!({"request": a.request, "nonce": a.nonce}))
                .timeout(Duration::from_secs(40))
                .send()
                .map_err(|_| ERROR)?;
            if resp.status() == 202 {
                return Ok(json!({"waiting": true}));
            }
            state.0.lock().unwrap().take();
            if !resp.status().is_success() {
                return Err(message(resp));
            }
            let token = resp.json::<Value>().map_err(|_| ERROR)?["token"]
                .as_str()
                .ok_or(ERROR)?
                .to_owned();
            let pairing = Pairing {
                fingerprint: a.mac.fingerprint.clone(),
                name: a.mac.name.clone(),
                cert: a.cert,
                token,
                host: a.mac.host,
                port: a.mac.port,
            };
            let mut all = load(app)?;
            all.retain(|p| p.fingerprint != pairing.fingerprint);
            all.push(pairing.clone());
            save(app, &all)?;
            Ok(json!({"connected": connect(app, &pairing)?}))
        }
        "cancel" => {
            state.0.lock().unwrap().take();
            Ok(Value::Null)
        }
        "connect" => {
            let mut all = load(app)?;
            let i = all
                .iter()
                .position(|p| p.fingerprint == fingerprint)
                .ok_or("请先配对这台 Mac")?;
            // The last address first; if the Mac moved, look for it again.
            if let Ok(origin) = connect(app, &all[i]) {
                return Ok(json!(origin));
            }
            let mac = find(fingerprint)?;
            all[i].host = mac.host;
            all[i].port = mac.port;
            save(app, &all)?;
            Ok(json!(connect(app, &all[i])?))
        }
        "forget" => {
            let mut all = load(app)?;
            all.retain(|p| p.fingerprint != fingerprint);
            save(app, &all)?;
            Ok(Value::Null)
        }
        _ => Err("无效操作".into()),
    }
}
fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b)
        .expect("system random");
    u64::from_le_bytes(b)
}

#[tauri::command]
pub async fn nearby(app: AppHandle, req: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || run(&app, req))
        .await
        .map_err(|_| "操作中断".to_owned())?
}
