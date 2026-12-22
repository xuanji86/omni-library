//! iPhone and iPad: find Macs sharing on the local network, pair with one,
//! and reconnect later. A pairing keeps the Mac's exact certificate; every
//! later connection trusts that certificate and nothing else.
use crate::{
    bonjour,
    remote::Remote,
    routes::{base, manual, pinned, Attempt, Pairing, REVOKED},
};
use reqwest::blocking::Client;

use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

const LOOK: Duration = Duration::from_millis(1500);
const ERROR: &str = "无法连接这台 Mac，请确认它已打开 Omni Library 并开启共享";

#[derive(Default)]
pub struct Nearby {
    attempt: Mutex<Option<Attempt>>,
    store_lock: Mutex<()>,
    scan: Mutex<Scan>,
    receiving: Mutex<Option<(String, tempfile::NamedTempFile)>>,
}

fn store(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|_| "无法读取应用目录")?;
    fs::create_dir_all(&dir).map_err(|_| "无法读取应用目录")?;
    Ok(dir.join("paired-macs.json"))
}
fn load(app: &AppHandle) -> Result<Vec<Pairing>, String> {
    match fs::read(store(app)?) {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| "配对记录读取失败，已保留原文件".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err("无法读取配对记录".into()),
    }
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
fn message(r: reqwest::blocking::Response) -> String {
    r.json::<Value>()
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| ERROR.into())
}
#[derive(Default)]
struct Scan {
    started: Option<Instant>,
    found: Vec<bonjour::Found>,
}
impl Nearby {
    fn recent(&self, fingerprint: &str) -> Option<bonjour::Found> {
        let scan = self.scan.lock().unwrap();
        // The screen refreshes every eight seconds. Never reuse an old
        // advertisement after waking up on another network.
        if scan.started?.elapsed() > Duration::from_secs(12) {
            return None;
        }
        scan.found
            .iter()
            .find(|v| v.fingerprint == fingerprint)
            .cloned()
    }
}

fn find(fingerprint: &str) -> Result<bonjour::Found, String> {
    let mut selected = None;
    bonjour::discover(LOOK, |mac| {
        if mac.fingerprint != fingerprint {
            return true;
        }
        selected = Some(mac);
        false
    })?;
    selected.ok_or(ERROR.into())
}

#[tauri::command]
pub async fn nearby_scan(
    app: AppHandle,
    updates: tauri::ipc::Channel<Value>,
) -> Result<Vec<Value>, String> {
    let started = Instant::now();
    *app.state::<Nearby>().scan.lock().unwrap() = Scan {
        started: Some(started),
        found: Vec::new(),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Nearby>();
        let mut devices = vec![];
        bonjour::discover(LOOK, |mac| {
            let item = json!({"name":mac.name,"fingerprint":mac.fingerprint});
            {
                let mut scan = state.scan.lock().unwrap();
                if scan.started != Some(started) {
                    return false;
                }
                scan.found.push(mac);
            }
            devices.push(item.clone());
            updates.send(item).is_ok()
        })?;
        Ok(devices)
    })
    .await
    .map_err(|_| "查找设备中断".to_string())?
}
// Discovery can overlap another screen forgetting a device. Update only
// the record we actually probed; never resurrect a revoked pairing.
fn remember(app: &AppHandle, old: &Pairing, p: &Pairing, manual: bool) -> Result<(), String> {
    let state = app.state::<Nearby>();
    let _lock = state.store_lock.lock().map_err(|_| ERROR)?;
    let mut all = load(app)?;
    let saved = all
        .iter_mut()
        .find(|v| v.fingerprint == p.fingerprint && v.token == p.token)
        .ok_or("配对已移除")?;
    if saved.merge(old, p, manual)? {
        save(app, &all)?;
        if manual && !load(app)?.contains(p) {
            return Err("地址写入后校验失败，请重试".into());
        }
    }
    Ok(())
}
fn probe(app: &AppHandle, old: &Pairing, install: bool) -> Result<String, String> {
    let client = pinned(&old.cert)?;
    let state = app.state::<Nearby>();
    // Bonjour is a hint, never an authority to change the saved host or port.
    let check_lan = |mac: Option<bonjour::Found>| {
        let Some(m) = mac.filter(|m| {
            m.port >= 1024
                && m.host.to_ascii_lowercase().ends_with(".local")
                && crate::routes::dns(&m.host)
                && (m.port != old.port || !m.host.eq_ignore_ascii_case(&old.host))
        }) else {
            return Ok(None);
        };
        let mut candidate = old.clone();
        candidate.host = m.host;
        candidate.port = m.port;
        let lan = base(&candidate.host, candidate.port);
        match candidate.probe(&client) {
            Ok(url) if url == lan => Ok(Some((candidate, url))),
            Err(e) if e == REVOKED => Err(e),
            _ => Ok(None),
        }
    };
    let hint = state.recent(&old.fingerprint);
    let scanning = hint.is_none();
    let (mut p, url) = if let Some(verified) = check_lan(hint)? {
        verified
    } else {
        match old.probe(&client) {
            Ok(url) => (old.clone(), url),
            // A tap can beat the first discovery callback. Check for a moved
            // Mac only after a failed dial, never after credential revocation.
            Err(e) if scanning && e != REVOKED => {
                let fresh = state.recent(&old.fingerprint).or_else(|| {
                    if install {
                        find(&old.fingerprint).ok()
                    } else {
                        None
                    }
                });
                check_lan(fresh)?.ok_or(e)?
            }
            Err(e) => return Err(e),
        }
    };
    let via = p.via(&url);
    if install || p.tails.is_empty() || via == "局域网" {
        p.learn(&client, &url);
    }
    remember(app, old, &p, false)?;
    if install {
        app.state::<Remote>()
            .install(url, p.token.clone(), client, p.routes())?;
    }
    Ok(via.into())
}

fn targets(app: &AppHandle, films: bool) -> omni_core::Result<Value> {
    let mut out = Vec::new();
    for (place, name, rt) in app
        .state::<omni_core::locations::Locations>()
        .shared_places()?
    {
        if films {
            out.push(json!({"place":place,"name":name}));
            continue;
        }
        let shelves = rt.request("libraries", json!({"action":"list"}))?;
        for b in shelves.as_array().ok_or("无法读取本机媒体库")? {
            if b["kind"] == "book" && b["archived"] == false && b["hidden"] != true {
                out.push(json!({"place":place,"location":name,"library":b["id"],"name":b["name"]}));
            }
        }
    }
    Ok(json!(out))
}

fn delivery(p: &Pairing, action: &str, id: &str) -> Result<Value, String> {
    let client = pinned(&p.cert)?;
    let build = |url: &str| {
        Ok(client
            .post(format!("{url}/api/v1/delivery"))
            .bearer_auth(&p.token)
            .json(&json!({"action":action,"id":id}))
            .timeout(Duration::from_secs(5)))
    };
    let check = |r: reqwest::blocking::Response| {
        if !r.status().is_success() {
            return Err("数据包已撤回或 Mac 不可用".into());
        }
        crate::routes::json_body(r)
    };
    if action == "list" {
        p.routes().read("", build, check)
    } else {
        check(p.routes().send("", build)?)?.ok_or_else(|| ERROR.into())
    }
}
fn download(p: &Pairing, request: Value, size: u64, file: &mut fs::File) -> Result<(), String> {
    let client = pinned(&p.cert)?;
    p.routes().read(
        "",
        |url| {
            Ok(client
                .post(format!("{url}/api/v1/delivery"))
                .bearer_auth(&p.token)
                .json(&request)
                .timeout(Duration::from_secs(3600)))
        },
        |r| crate::routes::copy_body(r, file, Some(size)),
    )
}

fn receive(app: &AppHandle, req: &Value) -> omni_core::Result<Value> {
    let p = load(app)?
        .into_iter()
        .find(|p| req["fingerprint"] == p.fingerprint)
        .ok_or("已取消配对")?;
    let id = req["id"].as_str().ok_or("请选择数据包")?;
    if req["action"] == "decline" {
        delivery(&p, "decline", id)?;
        return Ok(Value::Null);
    }
    let state = app.state::<Nearby>();
    let mut cache = state
        .receiving
        .try_lock()
        .map_err(|_| "正在接收其他数据包")?;
    let current = || -> omni_core::Result<Value> {
        let info = delivery(&p, "list", "")?;
        if info["id"] != id || info["sha"] != req["sha"] {
            return Err("数据包已更改，请重新选择".into());
        }
        Ok(info)
    };
    let info = current()?;
    let bytes = info["bytes"]
        .as_u64()
        .filter(|n| (1..=2 << 30).contains(n))
        .ok_or("数据包大小无效")?;
    let films = info["format"] == "omnimedia";
    let preview = req["action"] == "previewMedia";
    if preview && !films {
        return Err("请重新选择数据包".into());
    }
    let key = format!("{}:{id}:{}", p.fingerprint, info["sha"]);
    let temp = if films && !preview {
        cache
            .take()
            .filter(|(cached, _)| cached == &key)
            .ok_or("请先预览影视数据包")?
            .1
    } else {
        let mut temp = tempfile::NamedTempFile::new()?;
        download(
            &p,
            json!({"action":"file","id":id}),
            bytes,
            temp.as_file_mut(),
        )?;
        if info["sha"] != omni_core::checksum(temp.path())? {
            return Err("传输不完整，请重新接收".into());
        }
        current()?;
        temp
    };
    let all = app.state::<omni_core::locations::Locations>();
    if all.busy() {
        return Err("请等待本机媒体库操作完成".into());
    }
    let place = req["place"].as_str().ok_or("请选择本机媒体库")?;
    let rt = all.source(place)?;
    if films {
        if preview {
            let plan = omni_core::media::bundle::paired(
                &rt,
                &json!({"action":"preview","path":temp.path()}),
                &p.fingerprint,
            )?;
            *cache = Some((key, temp));
            return Ok(plan);
        }
        omni_core::media::bundle::paired(
            &rt,
            &json!({"action":"install","path":temp.path(),"stamp":req["stamp"],"take":req["take"]}),
            &p.fingerprint,
        )?;
    } else {
        let library = req["library"].as_str().ok_or("请选择本机媒体库")?;
        if !targets(app, false)?
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["place"] == place && b["library"] == library)
        {
            return Err("本机媒体库已不可用".into());
        }
        rt.request(
            "catalog",
            json!({"action":"install","path":temp.path(),"library":library}),
        )?;
    }
    // A failed acknowledgement must never turn a successful switch into a failed import.
    Ok(json!({"ack":delivery(&p,"done",id).is_ok()}))
}

fn original(app: &AppHandle, req: &Value) -> omni_core::Result<Value> {
    let all = app.state::<omni_core::locations::Locations>();
    let session = req["location"].as_str().ok_or(ERROR)?;
    let work = req["work"].as_str().ok_or(ERROR)?;
    let sha = req["sha"].as_str().ok_or(ERROR)?;
    let rt = all.resolve(session)?;
    let info = omni_core::media::bundle::request_original(&rt, work, sha)?;
    let p = load(app)?
        .into_iter()
        .find(|p| info["peer"] == p.fingerprint)
        .ok_or("请先与来源 Mac 配对")?;
    let size = info["bytes"].as_u64().ok_or(ERROR)?;
    let mut path = info["name"].clone();
    let export = crate::export::Export::stage(&mut path)?;
    let path = std::path::Path::new(path.as_str().ok_or(ERROR)?);
    let mut file = fs::File::create_new(path)?;
    download(
        &p,
        json!({"action":"original","source":info["source"],"sha":sha}),
        size,
        &mut file,
    )?;
    if omni_core::checksum(path)? != sha {
        return Err("视频传输不完整或校验失败".into());
    }
    all.resolve(session)?;
    if omni_core::media::bundle::request_original(&rt, work, sha)? != info {
        return Err("目录已变化，请重试".into());
    }
    export.present(app)?;
    Ok(Value::Null)
}

fn run(app: &AppHandle, req: Value) -> Result<Value, String> {
    let state = app.state::<Nearby>();
    let fingerprint = req["fingerprint"].as_str().unwrap_or_default();
    match req["action"].as_str().unwrap_or_default() {
        "original" => original(app, &req).map_err(|e| e.to_string()),
        "peers" => Ok(json!(load(app)?
            .iter()
            .map(|p| &p.fingerprint)
            .collect::<Vec<_>>())),
        "probe" | "inbox" => {
            let p = load(app)?
                .into_iter()
                .find(|p| p.fingerprint == fingerprint)
                .ok_or("已取消配对")?;
            if req["action"] == "probe" {
                return probe(app, &p, false).map(Value::String);
            }
            let info = delivery(&p, "list", "")?;
            Ok(if info.is_null() {
                Value::Null
            } else {
                json!({"mac":p.name,"fingerprint":p.fingerprint,"info":info})
            })
        }
        "targets" => targets(app, req["films"] == true).map_err(|e| e.to_string()),
        "clearPreview" => {
            state.receiving.lock().map_err(|_| ERROR)?.take();
            Ok(Value::Null)
        }
        "receive" | "decline" | "previewMedia" => receive(app, &req).map_err(|e| e.to_string()),
        "list" => Ok(json!(load(app)?.iter().map(|p| json!({
            "name": p.name, "fingerprint": p.fingerprint,
            "code": &bonjour::fingerprint(bonjour::fingerprint(p.token.as_bytes()).as_bytes())[..6],
        })).collect::<Vec<_>>())),
        "pair" => {
            let device = req["device"].as_str().unwrap_or("iPhone");
            let address = req["address"].as_str();
            let nonce: String = (0..2).map(|_| format!("{:016x}", rand_u64())).collect();
            // Read the certificate first; trust it only if it is the one
            // the Mac advertised. The digits then prove no one is between.
            let open = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .danger_accept_invalid_certs(true)
                .tls_info(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| ERROR)?;
            let mac = if let Some(address) = address {
                let (host, port) = manual(address)?;
                let url = base(&host, port);
                // No credentials on this first contact. Known identities must
                // authenticate with their stored certificate and token.
                let r = open
                    .get(format!("{url}/api/v1/info"))
                    .send()
                    .map_err(|_| ERROR)?;
                let cert = r
                    .extensions()
                    .get::<reqwest::tls::TlsInfo>()
                    .and_then(|i| i.peer_certificate())
                    .ok_or(ERROR)?;
                let fp = bonjour::fingerprint(cert);
                if !fingerprint.is_empty() && fingerprint != fp {
                    return Err("地址与已配对设备的证书不符".into());
                }
                if let Some(old) = load(app)?.into_iter().find(|v| v.fingerprint == fp) {
                    let mut updated = old.clone();
                    updated.manual = Some(host.clone());
                    updated.host = host;
                    updated.port = port;
                    updated.tails.clear();
                    let client = pinned(&old.cert)?;
                    let reached = updated.probe(&client)?;
                    updated.learn(&client, &reached);
                    if !updated.host.ends_with(".local") && old.host.ends_with(".local") {
                        updated.tails = vec![updated.host.clone()];
                        updated.host = old.host.clone();
                    }
                    remember(app, &old, &updated, true)?;
                    return Ok(json!({"existing":true}));
                }
                if !fingerprint.is_empty() {
                    return Err("配对已移除".into());
                }
                bonjour::Found {
                    name: host.clone(),
                    host,
                    port,
                    fingerprint: fp,
                }
            } else {
                match state.recent(fingerprint) {
                    Some(mac) => mac,
                    None => find(fingerprint)?,
                }
            };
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
            let request = started["request"].as_str().ok_or(ERROR)?;
            *state.attempt.lock().unwrap() = Some(Attempt {
                mac,
                cert,
                request: request.into(),
                nonce,
            });
            Ok(json!({"code": code, "name": name,"request":request}))
        }
        "wait" => {
            let a = state
                .attempt
                .lock()
                .unwrap()
                .clone()
                .filter(|a| a.request == req["request"])
                .ok_or("配对已取消")?;
            let client = pinned(&a.cert)?;
            let resp = client
                .post(format!("{}/pair/wait", base(&a.mac.host, a.mac.port)))
                .json(&json!({"request": a.request, "nonce": a.nonce}))
                .timeout(Duration::from_secs(40))
                .send()
                .map_err(|_| ERROR)?;
            Attempt::check(&state.attempt.lock().unwrap(), &a)?;
            if resp.status() == 202 {
                return Ok(json!({"waiting": true}));
            }
            if !resp.status().is_success() {
                return Err(message(resp));
            }
            let token = resp.json::<Value>().map_err(|_| ERROR)?["token"]
                .as_str()
                .ok_or(ERROR)?
                .to_owned();
            let mut pairing = Pairing {
                fingerprint: a.mac.fingerprint.clone(),
                name: a.mac.name.clone(),
                cert: a.cert.clone(),
                token,
                host: a.mac.host.clone(),
                port: a.mac.port,
                tails: Vec::new(),
                manual: None,
            };
            // Do not hold the cancellation lock over network I/O. A late
            // response can commit only while the original request still owns it.
            let url = pairing.probe(&client)?;
            pairing.learn(&client, &url);
            let _lock = state.store_lock.lock().map_err(|_| ERROR)?;
            let mut pending = state.attempt.lock().unwrap();
            Attempt::check(&pending, &a)?;
            let mut all = load(app)?;
            all.retain(|p| p.fingerprint != pairing.fingerprint);
            all.push(pairing.clone());
            save(app, &all)?;
            app.state::<Remote>().install(
                url.clone(),
                pairing.token.clone(),
                client,
                pairing.routes(),
            )?;
            pending.take();
            Ok(json!({"connected":pairing.via(&url)}))
        }
        "cancel" => {
            let cancelled = Attempt::cancel(&mut state.attempt.lock().unwrap(), &req["request"]);
            if let Some(a) = cancelled {
                // Local cancellation is final even when the Mac has gone offline.
                let _ = pinned(&a.cert)?
                    .post(format!("{}/pair/cancel", base(&a.mac.host, a.mac.port)))
                    .json(&json!({"request":a.request,"nonce":a.nonce}))
                    .timeout(Duration::from_secs(5))
                    .send();
            }
            Ok(Value::Null)
        }
        "connect" => {
            let all = load(app)?;
            let p = all
                .iter()
                .find(|v| v.fingerprint == fingerprint)
                .ok_or("请先配对这台 Mac")?;
            probe(app, p, true).map(Value::String)
        }
        "forget" => {
            let _lock = state.store_lock.lock().map_err(|_| ERROR)?;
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
