// macOS preview. No pairing is inferred from a name or a server login.
// Only an explicit Pair/Restore registers a new private disk and credentials.
use crate::{remote, vault};
use omni_core::{locations::Locations, media, storage, Result, Runtime};
use reqwest::blocking::Client;
use ring::{
    aead::{Aad, LessSafeKey, Nonce},
    digest::{digest, Context, SHA256},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager};
use zeroize::{Zeroize, Zeroizing};
#[path = "pair_git.rs"]
mod git;
#[path = "pair_store.rs"]
mod store;

const BAD: &str = "备份清单错误或校验失败";
const LOCKED: &str = "请先解锁隐藏库";
const OFFLINE: &str = "无法连接备份服务，请检查网络和服务器版本";
const CHUNK: usize = 4 << 20;
fn check(ok: bool, msg: &str) -> Result<()> {
    if !ok {
        return Err(msg.to_owned().into());
    }
    Ok(())
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| BAD.into())
}
fn clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn hash(data: &[u8]) -> String {
    hex::encode(digest(&SHA256, data))
}
fn file_hash(p: &Path) -> Result<String> {
    let mut c = Context::new(&SHA256);
    let mut f = File::open(p)?;
    let mut buf = vec![0; 262144];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        c.update(&buf[..n])
    }
    Ok(hex::encode(c.finish()))
}
fn key(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn random_id() -> Result<String> {
    Ok(hex::encode(vault::random::<16>()?))
}
fn save<T: Serialize>(p: &Path, v: &T) -> Result<()> {
    storage::save(p, &serde_json::to_value(v)?)
}
fn load<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    Ok(serde_json::from_reader(File::open(p)?)?)
}

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    unpaired: bool,
    id: String,
    name: String,
    address: String,
    #[serde(default)]
    path: Option<PathBuf>,
}
#[derive(Serialize, Deserialize)]
struct Secrets {
    password: String,
    token: String,
    address: String,
    id: String,
}
#[cfg(test)]
static TEST_KEYS: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());
impl Config {
    fn verify(&self) -> Result<()> {
        check(
            media::valid_id(&self.id)
                && remote::origin(&self.address)? == self.address
                && !self.name.trim().is_empty()
                && self.name.chars().count() <= 80,
            BAD,
        )
    }
    fn dir(&self, root: &Path) -> PathBuf {
        self.path.clone().unwrap_or_else(|| root.join(&self.id))
    }
    fn service(&self) -> String {
        format!("org.omnilibrary.desktop.pair.{}", self.id)
    }
    fn remember(&self, s: &Secrets) -> Result<()> {
        let data = Zeroizing::new(serde_json::to_vec(s)?);
        #[cfg(test)]
        if std::env::var_os("OMNI_TEST_ORIGIN").is_some() {
            TEST_KEYS
                .lock()
                .unwrap()
                .insert(self.id.clone(), data.to_vec());
            return Ok(());
        }
        security_framework::passwords::set_generic_password(&self.service(), "session", &data)
            .map_err(|_| "不能保存到钥匙串")?;
        Ok(())
    }
    fn secrets(&self) -> Result<Secrets> {
        #[cfg(test)]
        if std::env::var_os("OMNI_TEST_ORIGIN").is_some() {
            return Ok(serde_json::from_slice(
                TEST_KEYS.lock().unwrap().get(&self.id).ok_or(BAD)?,
            )?);
        }
        let data = Zeroizing::new(
            security_framework::passwords::get_generic_password(&self.service(), "session")
                .map_err(|_| "钥匙串已锁定或尚未授权")?,
        );
        let v: Secrets = serde_json::from_slice(&data)?;
        check(
            v.address == self.address && v.id == self.id,
            "凭据与服务器不一致",
        )?;
        Ok(v)
    }
}
struct Net<'a> {
    cfg: &'a Config,
    auth: &'a Secrets,
    client: Client,
    cipher: LessSafeKey,
}
impl<'a> Net<'a> {
    fn new(cfg: &'a Config, s: &'a Secrets) -> Result<Self> {
        let cipher = Self::derive_key(cfg, &s.password)?;
        Self::session(cfg, s, cipher)
    }
    fn derive_key(cfg: &Config, password: &str) -> Result<LessSafeKey> {
        cfg.verify()?;
        let raw = vault::derive(password, &hex::decode(&cfg.id)?)?;
        vault::aead(raw.as_ref())
    }
    fn session(cfg: &'a Config, s: &'a Secrets, cipher: LessSafeKey) -> Result<Self> {
        check(
            s.id == cfg.id
                && s.address == cfg.address
                && s.password.chars().count() >= 10
                && (32..=256).contains(&s.token.len()),
            "请核对令牌，备份密码至少 10 位",
        )?;
        Ok(Self {
            cfg,
            auth: s,
            cipher,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(7))
                .timeout(Duration::from_secs(90))
                .build()?,
        })
    }
    fn api(&self, method: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        self.client
            .request(method, format!("{}/api/v1/{path}", self.cfg.address))
            .bearer_auth(&self.auth.token)
    }
    fn manage(&self, mut v: Value) -> Result<Value> {
        v["id"] = json!(self.cfg.id);
        let r = self
            .api(reqwest::Method::POST, "spaces")
            .json(&v)
            .send()
            .map_err(|_| OFFLINE)?;
        check(
            r.status().is_success(),
            match r.status().as_u16() {
                401 => "访问令牌无效",
                409 => "名称冲突或版本已变化，请刷新",
                _ => OFFLINE,
            },
        )?;
        let data: Value = serde_json::from_reader(r.take(4 << 20))?;
        if v["action"] == "list" {
            return data
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .find(|p| p["id"] == self.cfg.id && p["encrypted"] == true)
                })
                .cloned()
                .ok_or_else(|| "未找到加密库".into());
        }
        Ok(data)
    }
    fn seal(&self, kind: &str, mut plain: Vec<u8>) -> Result<Vec<u8>> {
        let nonce = vault::random::<12>()?;
        self.cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(format!("OmniPair1/{}/{kind}", self.cfg.id).as_bytes()),
                &mut plain,
            )
            .map_err(|_| BAD)?;
        let mut sealed = nonce.to_vec();
        sealed.extend(plain);
        Ok(sealed)
    }
    fn open(&self, kind: &str, bytes: &mut [u8]) -> Result<Vec<u8>> {
        check(bytes.len() >= 28, BAD)?;
        let (iv, body) = bytes.split_at_mut(12);
        let b = self
            .cipher
            .open_in_place(
                Nonce::try_assume_unique_for_key(iv).map_err(|_| BAD)?,
                Aad::from(format!("OmniPair1/{}/{kind}", self.cfg.id).as_bytes()),
                body,
            )
            .map_err(|_| "备份密码错误或数据损坏")?;
        Ok(b.to_vec())
    }
    fn put(&self, kind: &str, bytes: Vec<u8>) -> Result<String> {
        let data = self.seal(kind, bytes)?;
        let id = hash(&data);
        let r = self
            .api(
                reqwest::Method::PUT,
                &format!("objects/{}/{id}", self.cfg.id),
            )
            .body(data)
            .send()
            .map_err(|_| OFFLINE)?;
        check(r.status().is_success(), "上传失败，保留本机版本")?;
        Ok(id)
    }
    fn get(&self, kind: &str, id: &str) -> Result<Vec<u8>> {
        check(key(id), BAD)?;
        let r = self
            .api(
                reqwest::Method::GET,
                &format!("objects/{}/{id}", self.cfg.id),
            )
            .send()
            .map_err(|_| OFFLINE)?;
        check(r.status().is_success(), "未能读取备份对象")?;
        let mut data = vec![];
        r.take(9 << 20).read_to_end(&mut data)?;
        check(hash(&data) == id, BAD)?;
        self.open(kind, &mut data)
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Asset {
    title: String,
    group: String,
    kind: String,
    size: u64,
    sha: String,
    parts: Vec<String>,
    #[serde(default)]
    hidden: bool,
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Catalog {
    files: BTreeMap<String, Asset>,
    metadata: BTreeMap<String, String>,
    records: BTreeMap<String, Value>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Version {
    parents: Vec<String>,
    commit: String,
    raw: String,
    time: u64,
    parts: Vec<String>,
}
#[derive(Default, Serialize, Deserialize, Clone)]
struct State {
    head: String,
    work: String,
    #[serde(default)]
    pending: String,
}
const DETACH_ERROR: &str = "应用已锁定，加密卷未卸载。请关闭占用文件后重试。";
struct Disk {
    mount: PathBuf,
    attached: bool,
}
impl Disk {
    fn open(dir: &Path, pw: &str, create: bool) -> Result<Self> {
        check(
            !pw.contains(['\0', '\n', '\r']) && pw.len() <= 512,
            "密码格式不支持",
        )?;
        let mount = dir.join("Volume");
        let image = dir.join("Media.sparsebundle");
        check(
            !mount.is_symlink() && !image.is_symlink() && dir.canonicalize()? == dir,
            "无效的存储目录",
        )?;
        fs::create_dir_all(&mount)?;
        check(
            fs::read_dir(&mount)?.next().is_none(),
            "加密卷仍在使用，请先推出原卷",
        )?;
        let run = |command: &mut Command| -> Result<()> {
            #[cfg(test)]
            let started = Instant::now();
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            child.stdin.take().ok_or(BAD)?.write_all(pw.as_bytes())?;
            let status = child.wait()?;
            #[cfg(test)]
            println!(
                "OMNI-APFS:{} {}",
                if command.get_args().next() == Some("create".as_ref()) {
                    "create"
                } else {
                    "attach"
                },
                started.elapsed().as_millis()
            );
            check(
                status.success(),
                "无法创建或解锁加密卷，请核对密码及剩余空间",
            )
        };
        if create {
            check(!image.try_exists()?, "此设备已存在配对副本")?;
            run(Command::new("/usr/bin/hdiutil")
                .args([
                    "create",
                    "-type",
                    "SPARSEBUNDLE",
                    "-size",
                    "4t",
                    "-fs",
                    "APFS",
                    "-volname",
                    "Omni Library",
                    "-encryption",
                    "AES-256",
                    "-stdinpass",
                ])
                .arg(&image))?;
        }
        run(Command::new("/usr/bin/hdiutil")
            .args([
                "attach",
                "-owners",
                "on",
                "-nobrowse",
                "-noautoopen",
                "-stdinpass",
                "-mountpoint",
            ])
            .arg(&mount)
            .arg(&image))?;
        let disk = Self {
            mount,
            attached: true,
        };
        // Bind retries to this exact private volume, not an arbitrary disk
        // later mounted at the same path. The outer marker survives a crash.
        let tag = random_id()?;
        save(&disk.mount.join(".mount-id"), &tag)?;
        save(&dir.join(".mount-id"), &tag)?;
        Ok(disk)
    }
    fn outstanding(dir: &Path) -> bool {
        let p = dir.join("Volume");
        dir.join(".mount-id").is_file() && p.join(".mount-id").is_file()
    }
    fn retry(dir: &Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let mount = dir.join("Volume");
        check(
            mount.canonicalize()? == mount && mount.metadata()?.dev() != dir.metadata()?.dev(),
            DETACH_ERROR,
        )?;
        let tag: String = load(&dir.join(".mount-id"))?;
        check(
            media::valid_id(&tag) && load::<String>(&mount.join(".mount-id"))? == tag,
            DETACH_ERROR,
        )?;
        Self::detach_path(&mount)
    }
    fn detach_path(mount: &Path) -> Result<()> {
        #[cfg(test)]
        let started = Instant::now();
        let out = Command::new("/usr/bin/hdiutil")
            .arg("detach")
            .arg(mount)
            .output()
            .map_err(|_| DETACH_ERROR)?;
        #[cfg(test)]
        println!("OMNI-APFS:detach {}", started.elapsed().as_millis());
        check(out.status.success(), DETACH_ERROR)?;
        if let Some(parent) = mount.parent() {
            let _ = fs::remove_file(parent.join(".mount-id"));
        }
        Ok(())
    }
    fn detach(&mut self) -> Result<()> {
        if !self.attached {
            return Ok(());
        }
        self.attached = false;
        Self::detach_path(&self.mount)
    }
}
impl Drop for Disk {
    fn drop(&mut self) {
        if let Err(err) = self.detach() {
            eprintln!("{err}")
        }
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        self.password.zeroize();
        self.token.zeroize()
    }
}
fn current(root: &Path) -> Result<State> {
    let path = root.join("state.json");
    if !path.try_exists()? {
        return Ok(State::default());
    }
    let st: State = load(&path)?;
    check(
        media::valid_id(&st.work) && (st.head.is_empty() || key(&st.head)),
        BAD,
    )?;
    Ok(st)
}
// Metadata transactions and an online SQLite snapshot must never overlap
// across the book catalog, the collection and the media database. Release
// the short writer gate before any network or full media transfers.
pub(super) static SNAPSHOT: std::sync::RwLock<()> = std::sync::RwLock::new(());
fn inspect(home: &Path, root: &Path, old: &Catalog) -> Result<(tempfile::TempDir, store::Scan)> {
    let _freeze = SNAPSHOT.write().map_err(|_| BAD)?;
    let rt = Runtime::new(home.to_path_buf(), root.join("unused"))?;
    let tmp = tempfile::tempdir_in(root)?;
    let scan = store::scan(&rt, tmp.path(), old)?;
    Ok((tmp, scan))
}
fn send_assets(root: &Path, net: &Net, scan: &mut store::Scan) -> Result<()> {
    // This journal is inside the encrypted disk. Retrying an interrupted file
    // reuses acknowledged chunks only after rechecking the source bytes.
    let cache = root.join("sent");
    fs::create_dir_all(&cache)?;
    for (name, a) in &mut scan.data.files {
        if !a.parts.is_empty() {
            continue;
        }
        let path = scan.paths.get(name).ok_or("找不到原件")?;
        let mut file = File::open(path)?;
        let mut ctx = Context::new(&SHA256);
        let mut count = 0u64;
        loop {
            let mut buf = Vec::new();
            let n = (&mut file).take(CHUNK as u64).read_to_end(&mut buf)?;
            if n == 0 {
                break;
            }
            ctx.update(&buf);
            count += n as u64;
            let mark = cache.join(hash(&buf));
            let part = if mark.is_file() {
                fs::read_to_string(mark)?
            } else {
                let h = net.put("asset", buf)?;
                let mut f = tempfile::NamedTempFile::new_in(&cache)?;
                f.write_all(h.as_bytes())?;
                f.persist(&mark)?;
                h
            };
            check(key(&part), BAD)?;
            a.parts.push(part)
        }
        check(
            count == a.size && hex::encode(ctx.finish()) == a.sha,
            "原件在备份期间已变化，请重新校验",
        )?;
    }
    Ok(())
}
fn download(root: &Path, net: &Net, dest: &Path, a: &Asset) -> Result<()> {
    check(key(&a.sha), BAD)?;
    if dest.try_exists()? {
        return check(file_hash(dest)? == a.sha, "本机存在不同版本，已停止覆盖");
    }
    let parent = dest.parent().ok_or(BAD)?;
    fs::create_dir_all(parent)?;
    let cache = root.join("partial");
    fs::create_dir_all(&cache)?;
    let mut out = tempfile::NamedTempFile::new_in(parent)?;
    let mut pieces = vec![];
    for id in &a.parts {
        check(key(id), BAD)?;
        let mark = cache.join(id);
        let b = if mark.is_file() {
            fs::read(&mark)?
        } else {
            let bytes = net.get("asset", id)?;
            let mut piece = tempfile::NamedTempFile::new_in(&cache)?;
            piece.write_all(&bytes)?;
            piece.persist(&mark)?;
            bytes
        };
        out.write_all(&b)?;
        pieces.push(mark);
    }
    out.as_file().sync_all()?;
    let intact = out.as_file().metadata()?.len() == a.size && file_hash(out.path())? == a.sha;
    for p in pieces {
        let _ = fs::remove_file(p);
    }
    check(intact, "内容校验失败")?;
    out.persist_noclobber(dest)?;
    Ok(())
}
fn usable(root: &Path, rel: &str, a: &Asset) -> bool {
    store::safe(root, rel)
        .ok()
        .and_then(|p| p.metadata().ok())
        .is_some_and(|m| m.is_file() && m.len() == a.size)
}
fn stage(
    root: &Path,
    cfg: &Config,
    old: &State,
    c: &Catalog,
    source: Option<&store::Scan>,
) -> Result<String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};
    let work = random_id()?;
    let stage = tempfile::tempdir_in(root)?;
    for (rel, bytes) in &c.metadata {
        let p = store::safe(stage.path(), rel)?;
        check(rel.ends_with(".sqlite") || rel.ends_with(".json"), BAD)?;
        fs::create_dir_all(p.parent().ok_or(BAD)?)?;
        File::create_new(&p)?.write_all(&B64.decode(bytes)?)?;
        if rel.ends_with(".sqlite") {
            let db = rusqlite::Connection::open_with_flags(
                &p,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            db.execute_batch("PRAGMA trusted_schema=OFF;")?;
            check(
                db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
                BAD,
            )?;
            if rel == "media.sqlite" {
                check(
                    db.query_row(
                        "SELECT count(*) FROM assets WHERE local_path IS NOT NULL",
                        [],
                        |r| r.get::<_, i64>(0),
                    )? == 0,
                    BAD,
                )?;
            }
        }
    }
    for (rel, a) in &c.files {
        let dest = store::safe(stage.path(), rel)?;
        let previous = store::safe(&root.join(&old.work), rel)?;
        let src = source.and_then(|s| s.paths.get(rel)).unwrap_or(&previous);
        if (source.is_some() || !old.work.is_empty()) && src.is_file() && file_hash(src)? == a.sha {
            fs::create_dir_all(dest.parent().ok_or(BAD)?)?;
            check(!dest.exists(), BAD)?;
            fs::copy(src, &dest)?;
            check(file_hash(&dest)? == a.sha, "校验原件失败")?;
        } else if source.is_some() {
            return Err("原件已变化".into());
        }
    }
    let home = stage.path().canonicalize()?;
    let rt = Runtime::new(home.clone(), root.join("unused"))?;
    rt.request("libraries", json!({"action":"list"}))?;
    fs::write(home.join(".omni-location"), &cfg.id)?;
    fs::write(home.join(".paired"), b"1")?;
    fs::rename(&home, root.join(&work))?;
    Ok(work)
}
fn activate(root: &Path, st: &mut State, work: String, head: String) -> Result<()> {
    let version = git::read(root, &head)?.0;
    let old = st.work.clone();
    *st = State {
        head,
        work,
        pending: String::new(),
    };
    save(&root.join("state.json"), st)?;
    git::set_head(root, &version)?;
    // Keep the previous working set until a later successful switch. Only
    // directories we created in this encrypted volume can be reclaimed.
    if old == st.work {
        return Ok(());
    }
    let prev = root.join("previous.json");
    if prev.exists() {
        let p: String = load(&prev)?;
        if media::valid_id(&p) && p != old && p != st.work {
            let _ = fs::remove_dir_all(root.join(p));
        }
    }
    save(&prev, &old)
}
fn upload_version(
    root: &Path,
    net: &Net,
    scan: &mut store::Scan,
    parents: Vec<String>,
    reason: &str,
) -> Result<String> {
    let versions = parents
        .iter()
        .map(|id| git::read(root, id).map(|p| p.0))
        .collect::<Result<Vec<_>>>()?;
    let v = git::checkpoint(root, &scan.data, &versions, reason)?;
    send_assets(root, net, scan)?;
    git::publish(root, net, v, parents, &scan.data)
}
fn initialize(root: &Path, net: &Net, source: Option<&Runtime>, restore: bool) -> Result<()> {
    let mut state = State::default();
    if restore {
        let entry = net.manage(json!({"action":"list"}))?;
        let head = field(&entry, "head")?;
        check(key(head), "云端首次备份尚未完成")?;
        let (_, c) = git::fetch(root, net, head)?;
        let work = stage(root, net.cfg, &state, &c, None)?;
        return activate(root, &mut state, work, head.into());
    }
    let temp = tempfile::tempdir_in(root)?;
    let empty;
    let src = match source {
        Some(rt) => rt,
        None => {
            empty = Runtime::new(temp.path().join("empty"), root.join("unused"))?;
            empty.request("libraries", json!({"action":"list"}))?;
            empty.request("bootstrap", json!({}))?;
            &empty
        }
    };
    let mut scan = store::scan(src, temp.path(), &Catalog::default())?;
    check(!scan.hidden || src.access.unlocked(), LOCKED)?;
    let work = stage(root, net.cfg, &state, &scan.data, Some(&scan))?;
    let entry = net.manage(json!({"action":"create","name":net.cfg.name,"encrypted":true}))?;
    check(entry["head"] == "", "此库已在云端存在，请从目录重建")?;
    let head = upload_version(root, net, &mut scan, vec![], "初始版本")?;
    let reply = net.manage(json!({"action":"publish","base":"","head":head}))?;
    check(reply["head"] == head, "配对冲突")?;
    activate(root, &mut state, work, head)
}
// The manifest is expensive to inflate. A clean checkpoint is useful only
// for this exact local work tree, published head and observed inputs.
fn stamp(home: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let mut values = BTreeMap::new();
    fn add(p: &Path, m: &mut BTreeMap<PathBuf, (u64, u64, i64, i64)>) -> Result<()> {
        match p.symlink_metadata() {
            Ok(meta) => {
                check(!meta.is_symlink(), BAD)?;
                m.insert(
                    p.into(),
                    (meta.ino(), meta.len(), meta.ctime(), meta.ctime_nsec()),
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
    let mut dirs = vec![home.to_path_buf()];
    let books = home.join("Libraries");
    add(&books, &mut values)?;
    if books.is_dir() {
        for item in fs::read_dir(books)? {
            let p = item?.path();
            add(&p, &mut values)?;
            if p.is_dir() {
                dirs.push(p)
            }
        }
    }
    for dir in dirs {
        for rel in [
            "media.sqlite",
            "library.sqlite",
            "Books/.library/collection.sqlite",
            "Books/.library/index.json",
            "Catalog/state.json",
            "preferences.json",
            "Mirrors/sources.json",
            "Private/catalog",
            "Media",
            "Covers",
            "EditionCovers",
            "Books/.library/art",
            "Books/.library/covers",
        ] {
            let p = dir.join(rel);
            add(&p, &mut values)?;
            if rel.ends_with(".sqlite") {
                add(&dir.join(format!("{rel}-wal")), &mut values)?
            }
        }
    }
    let file = home.join("media.sqlite");
    if file.exists() {
        let db = rusqlite::Connection::open_with_flags(
            file,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let mut stmt=db.prepare("SELECT local_path FROM assets WHERE local_path IS NOT NULL UNION SELECT file FROM subtitles WHERE file LIKE '/%'")?;
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let p = PathBuf::from(row?);
            add(&p, &mut values)?;
            if let Some(parent) = p.parent() {
                add(parent, &mut values)?
            }
        }
    }
    Ok(hash(&serde_json::to_vec(&values)?))
}
fn sync(root: &Path, net: &Net, active: bool) -> Result<Value> {
    let mut st = current(root)?;
    check(!st.head.is_empty(), BAD)?;
    let home = root.join(&st.work);
    let marker = root.join("checked.json");
    let before = stamp(&home)?;
    let clean = load::<Value>(&marker).unwrap_or_default();
    let unchanged = st.pending.is_empty()
        && clean["head"] == st.head
        && clean["work"] == st.work
        && clean["stamp"] == before
        && clock()
            .checked_sub(clean["at"].as_u64().unwrap_or_default())
            .is_some_and(|age| age < 3600);
    if unchanged {
        let remote = net.manage(json!({"action":"list"}))?;
        if remote["head"] == st.head && remote["forks"] == json!([]) {
            return Ok(json!({"status":"已同步","head":st.head}));
        }
    }
    let parent = if st.pending.is_empty() {
        st.head.clone()
    } else {
        st.pending.clone()
    };
    let (base, old) = git::read(root, &parent)?;
    let (_tmp, mut scan) = inspect(&home, root, &old)?;
    let changed = scan.data.records != old.records;
    let draft = if changed {
        Some(git::draft(root, &scan.data, &base, &parent)?)
    } else {
        None
    };
    let mut cloud = net.manage(json!({"action":"list"}))?;
    if !st.pending.is_empty() {
        let fork = cloud["forks"]
            .as_array()
            .is_some_and(|f| f.iter().any(|id| id == &parent));
        if !fork && cloud["head"] != parent {
            // If a publish response was lost, retry the same immutable head.
            // A resolved branch already included upstream must not be re-forked.
            let prev = base.parents.first().ok_or(BAD)?;
            if cloud["head"] == *prev
                || cloud["forks"]
                    .as_array()
                    .is_some_and(|f| f.iter().any(|v| v == prev))
            {
                cloud = net.manage(json!({"action":"publish","base":prev,"head":parent}))?;
            } else {
                git::lineage(net, field(&cloud, "head")?, &parent)?;
            }
        }
        if !cloud["forks"]
            .as_array()
            .is_some_and(|f| f.iter().any(|v| v == &parent))
        {
            let work = st.work.clone();
            activate(root, &mut st, work, parent.clone())?;
        }
    }
    if let Some(v) = draft {
        send_assets(root, net, &mut scan)?;
        let next = git::publish(root, net, v, vec![parent.clone()], &scan.data)?;
        st.pending = next.clone();
        save(&root.join("state.json"), &st)?;
        cloud = net.manage(json!({"action":"publish","base":parent,"head":next}))?;
        if cloud["head"] == next {
            let work = st.work.clone();
            activate(root, &mut st, work, next)?;
        }
    }
    if cloud["forks"].as_array().is_some_and(|v| !v.is_empty()) {
        return Ok(json!({"status":"版本冲突","conflict":true}));
    }
    let head = field(&cloud, "head")?;
    if head != st.head {
        git::lineage(net, head, &st.head)?;
        if active {
            return Ok(json!({"status":"云端有新版，锁定后更新目录"}));
        }
        let (v, c) = git::fetch(root, net, head)?;
        check(v.commit != base.commit, "云端版本无效")?;
        let work = stage(root, net.cfg, &st, &c, None)?;
        check(stamp(&home)? == before, "本机有新变更，请重新同步")?;
        activate(root, &mut st, work, head.into())?;
    } else if stamp(&home)? == before {
        save(
            &marker,
            &json!({"stamp":before,"at":clock(),"work":st.work,"head":st.head}),
        )?;
    }
    Ok(json!({"status":"已同步","head":st.head}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn auth(id: &str, address: &str) -> Secrets {
        Secrets {
            id: id.into(),
            address: address.into(),
            password: "synthetic-backup-password".into(),
            token: "a".repeat(40),
        }
    }
    #[test]
    fn sealing_rejects_wrong_password_swaps_and_damage() -> Result<()> {
        let a = "http://127.0.0.1:8811";
        let id = random_id()?;
        let cfg = Config {
            paused: false,
            unpaired: false,
            id: id.clone(),
            name: "demo".into(),
            address: a.into(),
            path: None,
        };
        let s = auth(&id, a);
        let n = Net::new(&cfg, &s)?;
        let mut data = n.seal("asset", b"secret-value".to_vec())?;
        assert_eq!(n.open("asset", &mut data.clone())?, b"secret-value");
        assert!(n.open("version", &mut data.clone()).is_err());
        let mut wrong = auth(&id, a);
        wrong.password.push('1');
        assert!(Net::new(&cfg, &wrong)?
            .open("asset", &mut data.clone())
            .is_err());
        data[18] ^= 1;
        assert!(n.open("asset", &mut data).is_err());
        assert!(store::safe(Path::new("/tmp"), "../x").is_err());
        Ok(())
    }
    #[test]
    fn busy_disk_can_retry() -> Result<()> {
        if std::env::var_os("OMNI_PAIR_FIXTURE").is_none() {
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().canonicalize()?;
        let mut disk = Disk::open(&dir, "synthetic-password", true)?;
        let busy = File::create(disk.mount.join("occupied"))?;
        let outcome = disk.detach();
        drop(busy);
        assert_eq!(outcome.unwrap_err().to_string(), DETACH_ERROR);
        assert!(Disk::outstanding(&dir));
        Disk::retry(&dir)?;
        assert!(!Disk::outstanding(&dir));
        println!("PAIR occupied APFS failed visibly and retry unmounted");
        Ok(())
    }
    #[test]
    fn selection_rejects_partial_or_duplicate_ids() {
        let mut c = Catalog::default();
        c.files.insert("a".into(), Asset::default());
        let id = json!(hash(b"a"));
        assert!(select_files(&c, &[id.clone(), id.clone()]).is_err());
        assert!(select_files(&c, &[id.clone(), json!("unknown")]).is_err());
        assert_eq!(select_files(&c, &[id]).unwrap().len(), 1);
    }
    #[test]
    fn management_pair_lifecycle() -> Result<()> {
        let Ok(address) = std::env::var("OMNI_PAIR_FIXTURE") else {
            return Ok(());
        };
        check(
            address.starts_with("http://127.0.0.1:")
                && std::env::var_os("OMNI_TEST_ORIGIN").is_some(),
            BAD,
        )?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let all = Locations::new(
            Runtime::new(root.join("local"), root.join("old"))?,
            root.join("stable"),
        )?;
        let pairs = Pairs::default();
        let remote = remote::Remote::default();
        let id = random_id()?;
        let s = auth(&id, &address);
        let run = |cmd: &str| {
            pairs.run(&all,&remote,&json!({"action":cmd,"address":address,"id":id,"name":"Synthetic","password":s.password,"token":s.token,"confirm":true}))
        };
        run("create")?;
        run("pause")?;
        assert_eq!(run("list")?[0]["paused"], true);
        run("resume")?;
        assert_eq!(run("list")?[0]["paused"], false);
        run("unpair")?;
        assert_eq!(run("list")?[0]["unpaired"], true);
        assert!(!TEST_KEYS.lock().unwrap().contains_key(&id));
        let opened = pairs.run(
            &all,
            &remote,
            &json!({"action":"open","id":id,"password":s.password}),
        )?;
        let session = field(&opened, "session")?;
        assert!(pairs
            .run(&all, &remote, &json!({"action":"sync","session":session}))
            .is_err());
        all.request(&json!({"action":"leave","session":session}))?;
        pairs.close(Some(session));
        Ok(())
    }
    #[test]
    fn two_devices() -> Result<()> {
        let Ok(address) = std::env::var("OMNI_PAIR_FIXTURE") else {
            return Ok(());
        };
        check(address.starts_with("http://127.0.0.1:"), BAD)?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let id = random_id()?;
        let cfg = Config {
            paused: false,
            unpaired: false,
            id: id.clone(),
            name: "test".into(),
            address: address.clone(),
            path: None,
        };
        let s = auth(&id, &address);
        let n = Net::new(&cfg, &s)?;
        let app = Runtime::new(root.join("source"), root.join("old"))?;
        let lib = app.request(
            "libraries",
            json!({"action":"create","name":"HiddenDemoXYZ","kind":"movie"}),
        )?;
        let video = root.join("clip.mkv");
        let bytes = [b"\x1aE\xdf\xa3".as_slice(), &vec![9u8; CHUNK + 512]].concat();
        fs::write(&video, &bytes)?;
        fs::write(
            video.with_extension("zh.srt"),
            "1\n00:00:00,000 --> 00:00:10,000\nTEST-SUB-SECRET",
        )?;
        let film = app.request(
            "media_add",
            json!({"shelf":lib["id"],"path":video,"title":"PrivateSyntheticFilm","tags":["old"]}),
        )?;
        let book = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures/example.epub")
            .canonicalize()?;
        let result=app.request("import",json!({"library":"main","path":book,"manual":true,"language":"中文","category":"小说","newTitle":"ExampleBookX","series":"demo"}))?;
        assert_eq!(result["status"], "imported");
        fs::create_dir_all(app.home.join("Mirrors"))?;
        fs::write(app.home.join("Mirrors/keychain-host"), "DO-NOT-INCLUDE")?;
        app.access.set_unlocked(true);
        app.request(
            "libraries",
            json!({"action":"visibility","id":lib["id"],"hidden":true}),
        )?;
        let make = |suffix: &str| -> Result<Disk> {
            let dir = root.join(suffix);
            fs::create_dir(&dir)?;
            Disk::open(&dir, &s.password, true)
        };
        let a = make("A")?;
        let b = make("B")?;
        initialize(&a.mount, &n, Some(&app), false)?;
        let initial = current(&a.mount)?;
        let initial_head = initial.head.clone();
        let ca = git::read(&a.mount, &initial.head)?.1;
        assert!(ca.files.values().any(|v| v.kind == "book"));
        assert!(ca.files.values().any(|v| v.kind == "subtitle"));
        assert!(!ca.metadata.keys().any(|k| k.contains("keychain")));
        println!(
            "PAIR uploaded {} objects, {} catalog records",
            ca.files.len(),
            ca.records.len()
        );
        initialize(&b.mount, &n, None, true)?;
        let st = current(&b.mount)?;
        let home = b.mount.join(&st.work);
        assert!(ca.files.iter().all(|(p, a)| !usable(&home, p, a)));
        let second = Runtime::new(home.clone(), root.join("old"))?;
        let meta = second.request("bootstrap", json!({}))?;
        assert!(meta.to_string().contains("ExampleBookX"));
        assert_eq!(meta["works"][0]["local"][0]["cloudOnly"], true);
        let mut stale = ca.clone();
        for entry in stale.files.values_mut() {
            entry.hidden = false
        }
        store::visible(&home, &mut stale, false)?;
        assert!(stale
            .files
            .values()
            .all(|a| a.kind != "media" && a.kind != "subtitle"));
        let no_files = available(&home, &ca, false);
        assert!(!no_files.to_string().contains("PrivateSyntheticFilm"));
        assert!(!second
            .request("libraries", json!({"action":"browse"}))?
            .to_string()
            .contains("PrivateSyntheticFilm"));
        second.access.set_unlocked(true);
        assert!(second
            .request("libraries", json!({"action":"browse"}))?
            .to_string()
            .contains("PrivateSyntheticFilm"));
        let (p, asset) = ca.files.iter().find(|(_, a)| a.kind == "media").unwrap();
        let path = store::safe(&home, p)?;
        assert!(select_files(&stale, &[json!(hash(p.as_bytes()))]).is_err());
        println!("PAIR stale identities denied for hidden media and subtitles");
        let mut damaged = asset.clone();
        damaged.parts[1] = "0".repeat(64);
        assert!(download(&b.mount, &n, &path, &damaged).is_err());
        assert!(!path.exists());
        assert!(b.mount.join("partial").join(&asset.parts[0]).is_file());
        download(&b.mount, &n, &path, asset)?;
        assert!(!b.mount.join("partial").join(&asset.parts[0]).exists());
        println!("PAIR interrupted download left no published file and resumed verified chunks");
        assert_eq!(fs::read(&path)?, bytes);
        let mut bad = asset.clone();
        bad.parts[0] = "0".repeat(64);
        assert!(evict(&second, &n, &[(p, &bad)], second.access.epoch()).is_err());
        assert_eq!(fs::read(&path)?, bytes);
        assert_eq!(
            ca.files.iter().filter(|(p, a)| usable(&home, p, a)).count(),
            1
        );
        println!("PAIR restored directory only, then one exact 2-chunk object; hidden and book checks ok");
        let edit = |rt: &Runtime, title: &str| {
            rt.request("media",json!({"shelf":lib["id"],"action":"edit","id":film["id"],"title":title,"tags":[title]}))
        };
        let first = Runtime::new(a.mount.join(&initial.work), root.join("legacy"))?;
        first.access.set_unlocked(true);
        edit(&first, "changed-on-A")?;
        sync(&a.mount, &n, true)?;
        let a2 = current(&a.mount)?;
        assert_ne!(a2.head, initial_head);
        assert!(git::lineage(&n, &initial_head, &a2.head).is_err());
        let fresh = make("new-device")?;
        initialize(&fresh.mount, &n, None, true)?;
        assert!(git::repo(&fresh.mount)?.is_shallow());
        assert_eq!(git::history(&fresh.mount, &a2.head, None)?["missing"], true);
        git::history(&fresh.mount, &a2.head, Some(&n))?;
        assert!(!git::repo(&fresh.mount)?.is_shallow());
        drop(fresh);
        println!("PAIR shallow Git hydration and server rollback guard passed");
        sync(&b.mount, &n, false)?;
        let st2 = current(&b.mount)?;
        assert_eq!(st2.head, a2.head);
        assert!(usable(&b.mount.join(&st2.work), p, asset));
        let second = Runtime::new(b.mount.join(&st2.work), root.join("legacy"))?;
        second.access.set_unlocked(true);
        edit(&second, "changed-on-B")?;
        sync(&b.mount, &n, true)?;
        edit(&first, "independent-on-A")?;
        assert_eq!(sync(&a.mount, &n, true)?["conflict"], true);
        let info = n.manage(json!({"action":"list"}))?;
        assert_eq!(info["forks"].as_array().unwrap().len(), 1);
        println!("PAIR retained both edits after divergent commits");
        let previous = info["forks"][0].as_str().unwrap().to_owned();
        edit(&first, "after-fork")?;
        assert_eq!(sync(&a.mount, &n, true)?["conflict"], true);
        let info = n.manage(json!({"action":"list"}))?;
        assert_eq!(info["forks"].as_array().unwrap().len(), 1);
        let fork = info["forks"][0].as_str().unwrap().to_string();
        assert_ne!(fork, previous);
        assert_eq!(git::read(&a.mount, &fork)?.0.parents, vec![previous]);
        println!("PAIR edits after fork remained on the same branch");
        let other = field(&info, "head")?;
        git::fetch(&a.mount, &n, other)?;
        assert!(!git::diff(&a.mount, &fork, other)?
            .as_array()
            .unwrap()
            .is_empty());
        choose(&a.mount, &n, &fork)?;
        let merged = current(&a.mount)?;
        let history = git::history(&a.mount, &merged.head, Some(&n))?;
        assert!(history["rows"].as_array().unwrap().len() >= 5);
        let r = git::repo(&a.mount)?;
        assert_eq!(r.head()?.peel_to_commit()?.parent_count(), 2);
        choose(&a.mount, &n, &initial_head)?;
        let reverted = current(&a.mount)?;
        assert_ne!(reverted.head, initial_head);
        assert_eq!(git::read(&a.mount, &reverted.head)?.1.records, ca.records);
        println!("PAIR merge, diff, history hydration and non-destructive rollback ok");
        Ok(())
    }
}

// Choosing a branch always creates a new commit. A concurrent publish must
// leave all original heads intact instead of silently changing the winner.
fn choose(root: &Path, n: &Net, target: &str) -> Result<()> {
    let mut st = current(root)?;
    let cloud = n.manage(json!({"action":"list"}))?;
    let base = field(&cloud, "head")?.to_owned();
    let forks: Vec<String> = serde_json::from_value(cloud["forks"].clone())?;
    let mut parents = vec![base.clone()];
    parents.extend(forks.clone());
    let active = if st.pending.is_empty() {
        &st.head
    } else {
        &st.pending
    };
    check(parents.contains(active), "其他设备已更新，请先同步")?;
    let old = git::read(root, active)?.1;
    let (_, scan) = inspect(&root.join(&st.work), root, &old)?;
    check(
        scan.data.records == old.records,
        "还有新编辑，请先点击「立即同步」后重新选择版本",
    )?;
    for id in &parents {
        git::fetch(root, n, id)?;
    }
    let (_, c) = git::read(root, target)?;
    let new_work = stage(root, n.cfg, &st, &c, None)?;
    let mut bundle = store::Scan {
        data: c,
        paths: BTreeMap::new(),
        hidden: false,
    };
    let next = upload_version(
        root,
        n,
        &mut bundle,
        parents,
        if forks.is_empty() {
            "恢复旧版"
        } else {
            "解决版本冲突"
        },
    )?;
    let res = n.manage(json!({"action":"publish","base":base,"head":next,"resolve":forks}))?;
    check(res["head"] == next, "版本已变化")?;
    activate(root, &mut st, new_work, next)
}
struct Mounted {
    disk: Arc<Disk>,
    cipher: LessSafeKey,
    cfg: Config,
    session: String,
}
#[derive(Default)]
pub struct Pairs {
    opened: Mutex<Option<Mounted>>,
    task: Mutex<()>,
    touched: Mutex<Option<Instant>>,
    statuses: Mutex<BTreeMap<String, String>>,
}
fn registry(root: &Path) -> Result<Vec<Config>> {
    let path = root.join("pairs.json");
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let entries: Vec<Config> = load(&path)?;
    for c in &entries {
        c.verify()?
    }
    Ok(entries)
}
fn select_files<'a>(c: &'a Catalog, ids: &[Value]) -> Result<Vec<(&'a String, &'a Asset)>> {
    use std::collections::HashSet;
    check(!ids.is_empty(), "请选择文件")?;
    let wanted = ids.iter().filter_map(Value::as_str).collect::<HashSet<_>>();
    check(wanted.len() == ids.len(), "文件选择无效")?;
    let result = c
        .files
        .iter()
        .filter(|(p, _)| wanted.contains(hash(p.as_bytes()).as_str()))
        .collect::<Vec<_>>();
    check(result.len() == wanted.len(), "文件清单或权限已更新，请刷新")?;
    Ok(result)
}
fn evict(rt: &Runtime, n: &Net, selected: &[(&String, &Asset)], epoch: u64) -> Result<()> {
    // Verify full remote recoverability before changing *any* local file.
    // The local sent cache cannot prove that the server still has a chunk.
    let mut paths = vec![];
    for &(rel, item) in selected {
        let path = store::safe(&rt.home, rel)?;
        check(
            !item.parts.is_empty() && file_hash(&path)? == item.sha,
            "本机版本与备份不符",
        )?;
        let mut digest = Context::new(&SHA256);
        let mut size = 0;
        for part in &item.parts {
            check(rt.access.epoch() == epoch, LOCKED)?;
            let block = n.get("asset", part)?;
            size += block.len() as u64;
            digest.update(&block);
        }
        check(
            size == item.size && hex::encode(digest.finish()) == item.sha,
            "云端校验失败，已保留本机文件",
        )?;
        paths.push((path, item))
    }
    let _gate = SNAPSHOT.write().map_err(|_| BAD)?;
    check(rt.access.epoch() == epoch, LOCKED)?;
    for (path, item) in &paths {
        check(file_hash(path)? == item.sha, "文件已变更，取消移除")?
    }
    let staging = tempfile::Builder::new()
        .prefix(".evict-")
        .tempdir_in(&rt.home)?;
    for (i, (path, _)) in paths.iter().enumerate() {
        if let Err(e) = fs::rename(path, staging.path().join(i.to_string())) {
            let keep = staging.keep();
            for (j, (old, _)) in paths[..i].iter().enumerate() {
                if !old.exists() {
                    let _ = fs::rename(keep.join(j.to_string()), old);
                }
            }
            let _ = fs::remove_dir(keep);
            return Err(e.into());
        }
    }
    staging.close()?;
    Ok(())
}

fn available(home: &Path, c: &Catalog, unlocked: bool) -> Value {
    Value::Array(c.files.iter().filter(|(_,a)|!a.hidden||unlocked).map(|(path,a)|json!({"id":hash(path.as_bytes()),"sha":a.sha,"title":a.title,"kind":a.kind,"group":a.group,"size":a.size,"local":usable(home,path,a)})).collect())
}
fn has_hidden(c: &Catalog) -> bool {
    c.files.values().any(|a| a.hidden) || c.records.keys().any(|k| k.contains("/hidden_libraries/"))
}
impl Pairs {
    pub fn touch(&self) {
        let mut t = self.touched.lock().unwrap();
        if t.is_some() {
            *t = Some(Instant::now())
        }
    }
    pub fn idle(&self) -> bool {
        self.touched
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(900))
    }
    fn status(&self, id: &str, msg: &str) {
        self.statuses
            .lock()
            .unwrap()
            .insert(id.to_owned(), msg.into());
    }
    fn root(all: &Locations) -> Result<PathBuf> {
        let p = all.primary.home.join("Paired");
        check(!p.is_symlink(), BAD)?;
        Ok(p)
    }
    pub fn close(&self, session: Option<&str>) {
        let mut slot = self.opened.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|x| session.is_none_or(|s| s == x.session))
        {
            let mut mounted = slot.take().unwrap();
            drop(slot);
            *self.touched.lock().unwrap() = None;
            if let Some(disk) = Arc::get_mut(&mut mounted.disk) {
                if disk.detach().is_err() {
                    self.status(&mounted.cfg.id, DETACH_ERROR)
                }
            } else {
                self.status(&mounted.cfg.id, "等待后台任务结束后卸载")
            }
        }
    }
    pub(super) fn run(&self, all: &Locations, remote: &remote::Remote, a: &Value) -> Result<Value> {
        let action = field(a, "action")?;
        let root = Self::root(all)?;
        let mut entries = registry(&root)?;
        if action == "list" {
            let idle = self.task.try_lock().ok();
            let opened = self.opened.try_lock().ok();
            let statuses = self.statuses.lock().unwrap();
            return Ok(Value::Array(entries.iter().map(|p|{
                let pending=idle.is_some()&&opened.as_ref().is_some_and(|m|m.as_ref().is_none_or(|a|a.cfg.id!=p.id))&&Disk::outstanding(&p.dir(&root));
                json!({"paused":p.paused,"unpaired":p.unpaired,"id":p.id,"name":p.name,"address":p.address,"pending":pending,"status":if pending{Some(DETACH_ERROR)}else{statuses.get(&p.id).map(String::as_str)}})
            }).collect()));
        }
        if action == "touch" {
            all.resolve(field(a, "session")?)?;
            self.touch();
            return Ok(Value::Null);
        }
        let _job = self
            .task
            .try_lock()
            .map_err(|_| "正在执行其他备份任务，请稍后重试")?;
        if matches!(action, "pause" | "resume" | "unpair") {
            let mut entries = registry(&root)?;
            let i = entries.iter().position(|p| p.id == a["id"]).ok_or(BAD)?;
            check(self.opened.lock().unwrap().is_none(), "请先锁定配对库")?;
            check(!entries[i].unpaired, "本机已解除配对")?;
            entries[i].paused = action != "resume";
            if action == "unpair" {
                check(a["confirm"] == true, "请确认解除配对")?;
                let cfg = &entries[i];
                let mut disk = Disk::open(&cfg.dir(&root), field(a, "password")?, false)?;
                let st = current(&disk.mount)?;
                let (_, c) = git::read(&disk.mount, &st.head)?;
                let home = disk.mount.join(st.work);
                check(
                    c.files.iter().all(|(path, v)| {
                        usable(&home, path, v)
                            && file_hash(&home.join(path)).is_ok_and(|h| h == v.sha)
                    }),
                    "请先下载所有原件并核对完整性",
                )?;
                disk.detach()?;
                entries[i].unpaired = true;
            }
            save(&root.join("pairs.json"), &entries)?;
            if action == "unpair" {
                let c = &entries[i];
                #[cfg(test)]
                if std::env::var_os("OMNI_TEST_ORIGIN").is_some() {
                    TEST_KEYS.lock().unwrap().remove(&c.id);
                    return Ok(Value::Null);
                }
                if let Err(e) =
                    security_framework::passwords::delete_generic_password(&c.service(), "session")
                {
                    if e.code() != -25300 {
                        return Err("同步已关闭，钥匙串条目未清理，请在钥匙串访问中移除".into());
                    }
                }
            }
            return Ok(Value::Null);
        }
        if action == "detach" {
            let cfg = entries.iter().find(|p| a["id"] == p.id).ok_or(BAD)?;
            check(
                self.opened
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_none_or(|m| m.cfg.id != cfg.id),
                "请先锁定当前库",
            )?;
            Disk::retry(&cfg.dir(&root))?;
            self.status(&cfg.id, "已锁定");
            return Ok(Value::Null);
        }
        if action == "preflight" {
            let rt = all.source(field(a, "source")?)?;
            let tmp = tempfile::tempdir()?;
            let scan = store::scan(&rt, tmp.path(), &Catalog::default())?;
            check(!scan.hidden || rt.access.unlocked(), LOCKED)?;
            return Ok(
                json!({"files":scan.data.files.len(),"size":scan.data.files.values().map(|a|a.size).sum::<u64>(),"hidden":scan.hidden,"records":scan.data.records.len(),"revision":hash(&serde_json::to_vec(&scan.data.records)?)}),
            );
        }
        if action == "create" || action == "restore" {
            check(a["confirm"] == true, "请确认备份范围")?;
            let restore = action == "restore";
            let (address, token) = if restore {
                remote.pair_credentials(field(a, "address")?)?
            } else {
                (
                    remote::origin(field(a, "address")?)?,
                    field(a, "token")?.to_owned(),
                )
            };
            let id = field(a, "id")?.to_string();
            check(
                !entries.iter().any(|c| c.id == id),
                "此库已在本机，请直接解锁",
            )?;
            let path = if let Some(s) = a["path"].as_str() {
                let p = Path::new(s).canonicalize()?;
                check(
                    !p.starts_with(&all.primary.home) && fs::read_dir(&p)?.next().is_none(),
                    "请选择独立的空目录",
                )?;
                Some(p)
            } else {
                None
            };
            let cfg = Config {
                paused: false,
                unpaired: false,
                id: id.clone(),
                address: address.clone(),
                name: field(a, "name")?.trim().into(),
                path,
            };
            let secret = Secrets {
                id: id.clone(),
                address,
                token,
                password: field(a, "password")?.into(),
            };
            let net = Net::new(&cfg, &secret)?;
            let source = a["source"].as_str().map(|s| all.source(s)).transpose()?;
            check(!restore || source.is_none(), BAD)?;
            fs::create_dir_all(&root)?;
            let dir = cfg.dir(&root);
            fs::create_dir_all(&dir)?;
            // Reject an unreachable server or wrong recovery password before
            // allocating a local image. Failed attempts never replace a library.
            if restore {
                let entry = net.manage(json!({"action":"list"}))?;
                net.get("version", field(&entry, "head")?)?;
            } else {
                let res = net
                    .api(reqwest::Method::POST, "spaces")
                    .json(&json!({"action":"list"}))
                    .send()
                    .map_err(|_| OFFLINE)?;
                check(res.status().is_success(), "请检查服务器版本和访问令牌")?;
            }
            let mut disk = Disk::open(&dir, &secret.password, true)?;
            if let Some(rt) = &source {
                let tmp = tempfile::tempdir_in(&disk.mount)?;
                let scan = store::scan(rt, tmp.path(), &Catalog::default())?;
                check(
                    a["revision"] == hash(&serde_json::to_vec(&scan.data.records)?),
                    "预检后资料已变化，请重新预检",
                )?;
            }
            let result = initialize(&disk.mount, &net, source.as_deref(), restore);
            let unmount = disk.detach();
            if let Err(err) = result {
                unmount?;
                // Only discard the incomplete image created by this call.
                if !dir.join("Volume/state.json").exists()
                    && fs::read_dir(dir.join("Volume")).is_ok_and(|mut e| e.next().is_none())
                {
                    let _ = fs::remove_dir_all(dir.join("Media.sparsebundle"));
                }
                return Err(err);
            }
            let unmounted = unmount.is_ok();
            entries.push(cfg.clone());
            save(&root.join("pairs.json"), &entries)?;
            if cfg.remember(&secret).is_err() {
                self.status(&id, "凭据未保存 · 请重新授权");
                return Ok(json!({"id":id,"warning":"钥匙串未授权，已保留离线配对库"}));
            }
            self.status(
                &id,
                if !unmounted {
                    DETACH_ERROR
                } else if restore {
                    "目录已重建"
                } else {
                    "已同步"
                },
            );
            return Ok(json!({"id":id}));
        }
        if action == "open" {
            let cfg = entries.iter().find(|e| a["id"] == e.id).ok_or(BAD)?;
            let mut slot = self.opened.lock().unwrap();
            check(slot.is_none(), "请先锁定当前库")?;
            let disk = Disk::open(&cfg.dir(&root), field(a, "password")?, false)?;
            let state = current(&disk.mount)?;
            let cipher = Net::derive_key(cfg, field(a, "password")?)?;
            check(
                !cfg.unpaired || a["token"].as_str().unwrap_or("").is_empty(),
                "本机已解除配对",
            )?;
            if let Some(token) = a["token"].as_str().filter(|t| !t.is_empty()) {
                let secret = Secrets {
                    id: cfg.id.clone(),
                    address: cfg.address.clone(),
                    password: field(a, "password")?.into(),
                    token: token.into(),
                };
                Net::new(cfg, &secret)?.manage(json!({"action":"list"}))?;
                cfg.remember(&secret)?;
                self.status(&cfg.id, "已更新凭据")
            }
            let v = all.mount(disk.mount.join(state.work), &cfg.id, &cfg.name)?;
            *self.touched.lock().unwrap() = Some(Instant::now());
            *slot = Some(Mounted {
                disk: Arc::new(disk),
                cipher,
                cfg: cfg.clone(),
                session: field(&v, "session")?.into(),
            });
            return Ok(v);
        }
        let session = field(a, "session")?;
        let mut slot = self.opened.lock().unwrap();
        let active = slot
            .as_ref()
            .filter(|m| m.session == session)
            .ok_or("配对库已锁定")?;
        let rt = all.resolve(session)?;
        let mount = &active.disk.mount;
        let cfg = &active.cfg;
        check(
            !cfg.unpaired || matches!(action, "files" | "history" | "diff"),
            "本机已解除配对，仅支持离线操作",
        )?;
        if action == "sync" {
            let s = cfg.secrets()?;
            let n = Net::session(cfg, &s, active.cipher.clone())?;
            check(
                !rt.transferring() && !rt.busy.load(std::sync::atomic::Ordering::SeqCst),
                "请先完成当前操作",
            )?;
            let result = sync(mount, &n, true)?;
            self.status(&cfg.id, field(&result, "status")?);
            return Ok(result);
        }
        let state = current(mount)?;
        let (_, mut c) = git::read(mount, &state.head)?;
        let epoch = rt.access.epoch();
        let unlocked = epoch & 1 == 1;
        let restricted = has_hidden(&c);
        let live_hidden = store::visible(&rt.home, &mut c, unlocked)?;
        if action == "files" {
            return Ok(available(&rt.home, &c, unlocked));
        }
        if matches!(
            action,
            "history" | "diff" | "compare" | "resolve" | "deepen"
        ) {
            check(!(restricted || live_hidden) || unlocked, LOCKED)?;
            if action == "history" {
                let mut h = git::history(mount, &state.head, None)?;
                if let Some(v) = git::pending(mount, &state.head)? {
                    h["draft"] = json!(v.commit)
                }
                return Ok(h);
            }
            if action == "diff" {
                let from = field(a, "from")?;
                let to = field(a, "to")?;
                check(
                    unlocked
                        || (!has_hidden(&git::read(mount, from)?.1)
                            && !has_hidden(&git::read(mount, to)?.1)),
                    LOCKED,
                )?;
                return git::diff(mount, from, to);
            }
        }
        let s = cfg.secrets()?;
        let n = Net::session(cfg, &s, active.cipher.clone())?;
        match action {
            "deepen" => git::history(mount, &state.head, Some(&n)),
            "compare" => {
                let cloud = n.manage(json!({"action":"list"}))?;
                let mut versions = vec![];
                for head in
                    std::iter::once(&cloud["head"]).chain(cloud["forks"].as_array().ok_or(BAD)?)
                {
                    let id = head.as_str().ok_or(BAD)?;
                    let (v, c) = git::fetch(mount, &n, id)?;
                    check(!has_hidden(&c) || unlocked, LOCKED)?;
                    versions.push(json!({"head":id,"commit":v.commit,"time":v.time,"local":id==state.pending||id==state.head}))
                }
                Ok(json!(versions))
            }
            "resolve" => {
                let target = field(a, "target")?;
                check(
                    !has_hidden(&git::read(mount, target)?.1) || unlocked,
                    LOCKED,
                )?;
                check(!all.busy(), "请先完成当前操作")?;
                choose(mount, &n, target)?;
                all.request(&json!({"action":"leave","session":session}))?;
                drop(rt);
                *self.touched.lock().unwrap() = None;
                slot.take();
                Ok(json!({"closed":true}))
            }
            "download" | "evict" => {
                let ids = a["ids"].as_array().ok_or(BAD)?;
                let selected = select_files(&c, ids)?;
                if action == "evict" {
                    let cloud = n.manage(json!({"action":"list"}))?;
                    let remote = field(&cloud, "head")?;
                    git::lineage(&n, remote, &state.head)?;
                    let version: Version = serde_json::from_slice(&n.get("version", &state.head)?)?;
                    for part in version.parts {
                        n.get("catalog", &part)?;
                    }
                    evict(&rt, &n, &selected, epoch)?;
                } else {
                    for (rel, item) in selected {
                        check(rt.access.epoch() == epoch, LOCKED)?;
                        download(mount, &n, &store::safe(&rt.home, rel)?, item)?;
                    }
                }
                Ok(available(&rt.home, &c, unlocked))
            }
            _ => Err(BAD.into()),
        }
    }
}
#[tauri::command]
pub async fn paired(app: tauri::AppHandle, req: Value) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let all = app.state::<Locations>();
        let auth = all.primary.access.epoch();
        let out = app
            .state::<Pairs>()
            .run(&all, &app.state::<remote::Remote>(), &req)
            .map_err(|e| e.to_string())?;
        if auth != all.primary.access.epoch() && out["closed"] != true {
            return Err(LOCKED.to_owned());
        }
        if out["closed"] != true {
            if let Some(session) = req["session"].as_str() {
                all.resolve(session).map_err(|_| "媒体库已锁定")?;
            }
        }
        Ok(out)
    })
    .await
    .map_err(|_| "备份任务中断".to_owned())?
}

pub fn lock(app: &tauri::AppHandle) {
    if let Some(session) = app.state::<Locations>().revoke_pair() {
        app.state::<crate::audio::Engine>().stop();
        let _ = app.run_on_main_thread(crate::cinema::close);
        let _ = app.emit("pair-locked", ());
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || handle.state::<Pairs>().close(Some(&session)));
    }
}
pub(super) fn watch(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        let mut last = Instant::now() - Duration::from_secs(300);
        loop {
            let pairs = app.state::<Pairs>();
            if let Ok(_job) = pairs.task.try_lock() {
                let all = app.state::<Locations>();
                let tick = last.elapsed() >= Duration::from_secs(300);
                if tick {
                    last = Instant::now()
                }
                if let Ok(root) = Pairs::root(&all) {
                    for cfg in registry(&root).unwrap_or_default() {
                        if cfg.paused || cfg.unpaired {
                            continue;
                        }
                        let opened = pairs
                            .opened
                            .lock()
                            .unwrap()
                            .as_ref()
                            .filter(|m| m.cfg.id == cfg.id)
                            .map(|m| (m.disk.clone(), m.cipher.clone()));
                        if !tick && opened.is_none() {
                            continue;
                        }
                        if opened.is_some() && all.busy() {
                            continue;
                        }
                        let attempt = || -> Result<Value> {
                            let secret = cfg.secrets()?;
                            match opened {
                                Some((disk, cipher)) => {
                                    sync(&disk.mount, &Net::session(&cfg, &secret, cipher)?, true)
                                }
                                None => {
                                    let net = Net::new(&cfg, &secret)?;
                                    // Do not mount anything on an offline startup.
                                    net.manage(json!({"action":"list"}))?;
                                    let mut disk =
                                        Disk::open(&cfg.dir(&root), &secret.password, false)?;
                                    let ret = sync(&disk.mount, &net, false);
                                    disk.detach()?;
                                    ret
                                }
                            }
                        };
                        let status = attempt()
                            .map(|v| v["status"].as_str().unwrap_or("已同步").to_string())
                            .unwrap_or_else(|_| "同步暂停，请检查连接或存储位置".to_string());
                        pairs.status(&cfg.id, &status);
                    }
                }
            }
            let _ = app.emit("pair-status", ());
            std::thread::park_timeout(Duration::from_secs(60));
        }
    });
}
