//! Local, password-gated storage. Never attach this catalogue to the public
//! Runtime, search index, thumbnail cache, URI scheme or RPC dispatcher.
use argon2::{Algorithm, Argon2, Params, Version};
use omni_core::{media, Result};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use zeroize::{Zeroize, Zeroizing};

const CHUNK: usize = 1 << 20;
const TAG: usize = 16;
const MAGIC: &[u8] = b"OmniVault1";
const LOCKED: &str = "请先输入密码解锁";
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "系统随机源不可用")?;
    Ok(b)
}
pub(crate) fn derive(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0; 32]);
    let params = Params::new(65536, 3, 1, Some(32)).map_err(|_| "密钥参数错误")?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|_| "密钥生成失败")?;
    Ok(key)
}
pub(crate) fn aead(key: &[u8]) -> Result<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| "密钥无效")?,
    ))
}
fn nonce(i: u64) -> Nonce {
    let mut n = [0; 12];
    n[4..].copy_from_slice(&i.to_be_bytes());
    Nonce::assume_unique_for_key(n)
}
#[derive(Serialize, Deserialize)]
struct Info {
    id: String,
    title: String,
    ext: String,
    bytes: u64,
    position: u64,
    kind: String,
    #[serde(default)]
    cover: String,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    info: Info,
    key: [u8; 32],
}
impl Drop for Entry {
    fn drop(&mut self) {
        self.key.zeroize();
        self.info.title.zeroize();
        self.info.cover.zeroize();
    }
}
struct Open {
    salt: [u8; 16],
    key: Zeroizing<[u8; 32]>,
    entries: Vec<Entry>,
    active: Instant,
}
impl Open {
    fn save(&self, dir: &Path, create: bool) -> Result<()> {
        let mut data = Zeroizing::new(serde_json::to_vec(&self.entries)?);
        if data.len() > 64 * 1024 * 1024 {
            return Err("加密目录过大，请减少封面体积".into());
        }
        let iv = random::<12>()?;
        aead(self.key.as_ref())?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(iv),
                Aad::from(MAGIC),
                &mut *data,
            )
            .map_err(|_| "加密目录失败")?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        for buf in [MAGIC, &self.salt, &iv, &data] {
            file.write_all(buf)?;
        }
        file.as_file().sync_all()?;
        let dest = dir.join("catalog");
        if create {
            file.persist_noclobber(dest)?;
        } else {
            file.persist(dest)?;
        }
        Ok(())
    }
    fn list(&self) -> Value {
        json!(self.entries.iter().map(|e| &e.info).collect::<Vec<_>>())
    }
    fn item(&self, id: &str) -> Result<&Entry> {
        self.entries
            .iter()
            .find(|e| e.info.id == id)
            .ok_or_else(|| "文件不存在".into())
    }
}
#[derive(Default)]
struct State {
    epoch: u64,
    open: Option<Open>,
}
#[derive(Clone, Default)]
pub struct Vault(Arc<Mutex<State>>, omni_core::LibraryAccess);
impl Vault {
    pub fn for_runtime(rt: &omni_core::Runtime) -> Self {
        Self(Default::default(), rt.access.clone())
    }

    fn unlock(&self, dir: &Path, password: Zeroizing<String>, create: bool) -> Result<Value> {
        let epoch = self.0.lock().unwrap().epoch;
        let path = dir.join("catalog");
        if password.len() > 1024 || password.is_empty() {
            return Err("请输入密码".into());
        }
        let open = if create {
            if password.chars().count() < 8 {
                return Err("密码至少需要 8 个字符".into());
            }
            if path.try_exists()? {
                return Err("已设置密码，请直接解锁".into());
            }
            let salt = random()?;
            Open {
                key: derive(&password, &salt)?,
                salt,
                entries: vec![],
                active: Instant::now(),
            }
        } else {
            open_catalog(&path, &password)?
        };
        let mut state = self.0.lock().unwrap();
        if state.epoch != epoch {
            return Err(LOCKED.into());
        }
        if create {
            fs::create_dir_all(dir)?;
            open.save(dir, true)?;
        }
        state.epoch += 1;
        let list = open.list();
        state.open = Some(open);
        self.1.set_unlocked(true);
        Ok(list)
    }
    fn lock(&self, idle_only: bool) -> bool {
        let mut st = self.0.lock().unwrap();
        if idle_only
            && st
                .open
                .as_ref()
                .is_none_or(|o| o.active.elapsed() < TIMEOUT)
        {
            return false;
        }
        st.epoch += 1;
        self.1.set_unlocked(false);
        st.open.take().is_some()
    }
    pub fn touch(&self) {
        if let Some(o) = &mut self.0.lock().unwrap().open {
            o.active = Instant::now()
        }
    }
    fn add(&self, dir: &Path, path: &Path) -> Result<Value> {
        let epoch = self.epoch()?;
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 {
            return Err("请选择非空文件".into());
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let kind = if media::supported("movie", &ext) {
            "video"
        } else if media::supported("music", &ext) {
            "audio"
        } else {
            "file"
        };
        let id = hex::encode(random::<16>()?);
        let entry = Entry {
            key: random()?,
            info: Info {
                id: id.clone(),
                title: path
                    .file_name()
                    .ok_or("缺少文件名")?
                    .to_string_lossy()
                    .to_string(),
                ext,
                bytes: meta.len(),
                position: 0,
                kind: kind.into(),
                cover: String::new(),
            },
        };
        let key = aead(&entry.key)?;
        let mut out = tempfile::NamedTempFile::new_in(dir)?;
        let mut buf = Zeroizing::new(Vec::with_capacity(CHUNK + TAG));
        for i in 0..meta.len().div_ceil(CHUNK as u64) {
            if self.epoch()? != epoch {
                return Err(LOCKED.into());
            }
            buf.resize(
                (meta.len() - i * CHUNK as u64).min(CHUNK as u64) as usize,
                0,
            );
            file.read_exact(&mut buf)?;
            key.seal_in_place_append_tag(nonce(i), Aad::from(id.as_bytes()), &mut *buf)
                .map_err(|_| "文件加密失败")?;
            out.write_all(&buf)?;
        }
        if file.metadata()?.len() != meta.len()
            || file.metadata()?.modified()? != meta.modified()?
        {
            return Err("导入期间文件发生变化".into());
        }
        out.as_file().sync_all()?;
        let mut st = self.0.lock().unwrap();
        if st.epoch != epoch {
            return Err(LOCKED.into());
        }
        let o = st.open.as_mut().ok_or(LOCKED)?;
        let dest = dir.join(&id);
        out.persist_noclobber(&dest)?;
        o.entries.push(entry);
        if let Err(e) = o.save(dir, false) {
            o.entries.pop();
            let _ = fs::remove_file(dest);
            return Err(e);
        }
        Ok(o.list())
    }
    fn epoch(&self) -> Result<u64> {
        let st = self.0.lock().unwrap();
        st.open.as_ref().ok_or(LOCKED)?;
        Ok(st.epoch)
    }
    pub fn reader(&self, dir: &Path, id: &str, kind: &str) -> Result<Reader> {
        let st = self.0.lock().unwrap();
        let e = st.open.as_ref().ok_or(LOCKED)?.item(id)?;
        if !media::valid_id(id) || (!kind.is_empty() && e.info.kind != kind) {
            return Err("无效文件".into());
        }
        let len = e.info.bytes;
        let file = File::open(dir.join(id))?;
        if file.metadata()?.len() != len + len.div_ceil(CHUNK as u64) * TAG as u64 {
            return Err("加密文件不完整".into());
        }
        Ok(Reader {
            file,
            vault: self.clone(),
            id: id.into(),
            epoch: st.epoch,
            pos: 0,
            len,
            buf: Zeroizing::new(Vec::new()),
            index: None,
        })
    }
    fn change(
        &self,
        dir: &Path,
        id: &str,
        action: &str,
        position: u64,
        path: &Path,
    ) -> Result<Value> {
        let epoch = self.epoch()?;
        let mut cover = String::new();
        if action == "cover" {
            use base64::Engine;
            let mut bytes = Zeroizing::new(vec![]);
            File::open(path)?.take(1048577).read_to_end(&mut bytes)?;
            let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "png"
            } else if bytes.starts_with(b"\xff\xd8\xff") {
                "jpeg"
            } else {
                return Err("请选择 PNG 或 JPEG 封面".into());
            };
            if bytes.len() > 1048576 {
                return Err("封面不能超过 1 MiB".into());
            }
            cover = format!(
                "data:image/{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes[..])
            );
        }
        let mut st = self.0.lock().unwrap();
        if st.epoch != epoch {
            return Err(LOCKED.into());
        }
        let o = st.open.as_mut().ok_or(LOCKED)?;
        let i = o
            .entries
            .iter()
            .position(|e| e.info.id == id)
            .ok_or("无效文件")?;
        match action {
            "progress" => {
                let old = std::mem::replace(&mut o.entries[i].info.position, position);
                if old != position {
                    if let Err(e) = o.save(dir, false) {
                        o.entries[i].info.position = old;
                        return Err(e);
                    }
                }
                return Ok(Value::Null);
            }
            "cover" => {
                let old = std::mem::replace(&mut o.entries[i].info.cover, cover);
                if let Err(e) = o.save(dir, false) {
                    o.entries[i].info.cover = old;
                    return Err(e);
                }
            }
            "remove" => {
                let e = o.entries.remove(i);
                if let Err(err) = o.save(dir, false) {
                    o.entries.insert(i, e);
                    return Err(err);
                }
                fs::remove_file(dir.join(id))?;
            }
            _ => return Err("未知操作".into()),
        }
        Ok(o.list())
    }
}
pub struct Reader {
    file: File,
    vault: Vault,
    id: String,
    epoch: u64,
    pos: u64,
    pub len: u64,
    buf: Zeroizing<Vec<u8>>,
    index: Option<u64>,
}
impl Seek for Reader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.pos = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}
impl Read for Reader {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || dst.is_empty() {
            return Ok(0);
        }
        let st = self.vault.0.lock().unwrap();
        if st.epoch != self.epoch {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let o = st.open.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        let idx = self.pos / CHUNK as u64;
        if self.index != Some(idx) {
            self.index = None;
            let key =
                aead(&o.item(&self.id).map_err(io::Error::other)?.key).map_err(io::Error::other)?;
            let n = (self.len - idx * CHUNK as u64).min(CHUNK as u64) as usize;
            self.file
                .seek(SeekFrom::Start(idx * (CHUNK + TAG) as u64))?;
            self.buf.resize(n + TAG, 0);
            self.file.read_exact(&mut self.buf)?;
            key.open_in_place(nonce(idx), Aad::from(self.id.as_bytes()), &mut self.buf)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            self.buf.truncate(n);
            self.index = Some(idx);
        }
        let n = (&self.buf[self.pos as usize % CHUNK..]).read(dst)?;
        self.pos += n as u64;
        Ok(n)
    }
}

fn open_catalog(path: &Path, password: &str) -> Result<Open> {
    let mut data = Zeroizing::new(Vec::new());
    File::open(path)
        .map_err(|_| "请先设置密码")?
        .take(65 * 1024 * 1024)
        .read_to_end(&mut data)?;
    if !data.starts_with(MAGIC) || data.len() < 54 {
        return Err("加密目录损坏".into());
    }
    let salt: [u8; 16] = data[10..26].try_into()?;
    let iv: [u8; 12] = data[26..38].try_into()?;
    let key = derive(password, &salt)?;
    let plain = aead(key.as_ref())?
        .open_in_place(
            Nonce::assume_unique_for_key(iv),
            Aad::from(MAGIC),
            &mut data[38..],
        )
        .map_err(|_| "密码不正确或加密目录损坏")?;
    Ok(Open {
        key,
        salt,
        entries: serde_json::from_slice(plain)?,
        active: Instant::now(),
    })
}
/// Check the private-area password for a paired device. Opens nothing on
/// this Mac and leaves its own unlock state alone.
pub fn verify(home: &Path, password: &str) -> Result<()> {
    if password.is_empty() || password.len() > 1024 {
        return Err("请输入密码".into());
    }
    open_catalog(&root(home).join("catalog"), password).map(drop)
}
pub fn configured(home: &Path) -> bool {
    root(home).join("catalog").is_file()
}
pub const IDLE: Duration = TIMEOUT;
pub fn root(home: &Path) -> PathBuf {
    home.join("Private")
}
#[derive(Deserialize)]
pub struct Request {
    action: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    path: PathBuf,
    #[serde(default)]
    position: u64,
}
fn run(state: &Vault, dir: &Path, req: Request) -> Result<Value> {
    let Request {
        action,
        password,
        id,
        path,
        position,
    } = req;
    let password = Zeroizing::new(password);
    match action.as_str() {
        "unlock" | "create" => state.unlock(dir, password, action == "create"),
        "add" => state.add(dir, &path),
        "touch" => {
            state.touch();
            Ok(Value::Null)
        }
        "export" => {
            let mut reader = state.reader(dir, &id, "")?;
            let parent = path.parent().ok_or("无效路径")?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            io::copy(&mut reader, &mut file)?;
            file.as_file().sync_all()?;
            if state.epoch()? != reader.epoch {
                return Err(LOCKED.into());
            }
            file.persist_noclobber(path)?;
            Ok(Value::Null)
        }
        _ => state.change(dir, &id, &action, position, &path),
    }
}
#[tauri::command]
pub async fn private_area(
    app: tauri::AppHandle,
    req: Request,
) -> std::result::Result<Value, String> {
    if req.action == "lock" {
        lock(&app, false);
        return Ok(Value::Null);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let home = &app.state::<omni_core::locations::Locations>().primary.home;
        run(&app.state::<Vault>(), &root(home), req).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "存储区操作中断")?
}
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
pub fn lock(app: &tauri::AppHandle, idle_only: bool) {
    if app.state::<Vault>().lock(idle_only) {
        app.state::<crate::audio::Engine>().stop();
        let _ = app.run_on_main_thread(|| {
            crate::cinema::close();
            crate::now_playing::clear();
        });
        let _ = app.emit("private-locked", ());
    }
}
extern "C" fn system_lock() {
    if let Some(app) = APP.get() {
        crate::paired::lock(app);
        app.state::<crate::audio::Engine>().stop();
        let _ = app.run_on_main_thread(|| {
            crate::cinema::close();
            crate::now_playing::clear();
        });
        let _ = app.emit("playback-lock", ());
        lock(app, false)
    }
}
extern "C" {
    fn omni_watch_lock(lock: extern "C" fn());
}
pub fn watch(app: tauri::AppHandle) {
    let _ = APP.set(app.clone());
    unsafe {
        omni_watch_lock(system_lock);
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        // WebKit may suspend JS timers for minimized windows. Check the native
        // players before expiring a session, without relying on a UI heartbeat.
        if app.state::<crate::paired::Pairs>().idle() {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if crate::cinema::playing() || handle.state::<crate::audio::Engine>().playing() {
                    handle.state::<crate::paired::Pairs>().touch()
                } else {
                    crate::paired::lock(&handle);
                    lock(&handle, false)
                }
            });
        }
        let due = app
            .state::<Vault>()
            .0
            .lock()
            .unwrap()
            .open
            .as_ref()
            .is_some_and(|o| o.active.elapsed() >= TIMEOUT);
        if due {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if crate::cinema::private_playing()
                    || handle.state::<crate::audio::Engine>().private_playing()
                {
                    handle.state::<Vault>().touch();
                } else {
                    lock(&handle, true)
                }
            });
        }
    });
}

#[cfg(test)]
pub(super) fn fixture(state: &Vault, home: &Path, req: Value) -> Result<Value> {
    let req: Request = serde_json::from_value(req)?;
    if req.action == "lock" {
        state.lock(false);
        return Ok(Value::Null);
    }
    run(state, &root(home), req)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_file_roundtrip_and_lock() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = root(tmp.path());
        let v = Vault::default();
        let pass = || Zeroizing::new("temporary fixture phrase".to_string());
        let src = tmp.path().join("hidden-example.aac");
        let data = vec![0x42; CHUNK + 17];
        fs::write(&src, &data)?;
        assert!(v.add(&dir, &src).is_err());
        v.unlock(&dir, pass(), true)?;
        assert!(v.unlock(&dir, pass(), true).is_err());
        let list = v.add(&dir, &src)?;
        let id = list[0]["id"].as_str().unwrap();
        v.change(&dir, id, "progress", 23, Path::new(""))?;
        assert_eq!(fs::read(&src)?, data);
        assert!(!fs::read(dir.join("catalog"))?
            .windows(14)
            .any(|x| x == b"hidden-example"));
        let encrypted = fs::read(dir.join(id))?;
        assert!(!encrypted.windows(64).any(|x| x == [0x42; 64]));
        let mut r = v.reader(&dir, id, "audio")?;
        r.seek(SeekFrom::Start(CHUNK as u64 - 3))?;
        let mut got = [0; 9];
        r.read_exact(&mut got)?;
        assert_eq!(got, [0x42; 9]);
        assert!(!v.lock(true));
        v.0.lock().unwrap().open.as_mut().unwrap().active = Instant::now() - TIMEOUT;
        v.touch();
        assert!(!v.lock(true));
        v.0.lock().unwrap().open.as_mut().unwrap().active = Instant::now() - TIMEOUT;
        assert!(v.lock(true));
        assert!(r.read(&mut got).is_err());
        assert!(v.reader(&dir, id, "audio").is_err());
        assert!(v
            .unlock(&dir, Zeroizing::new("incorrect".into()), false)
            .is_err());
        assert_eq!(v.unlock(&dir, pass(), false)?[0]["position"], 23);
        assert!(r.read(&mut got).is_err());
        let mut restored = Vec::new();
        v.reader(&dir, id, "audio")?.read_to_end(&mut restored)?;
        assert_eq!(restored, data);
        let mut broken = encrypted;
        broken[1] ^= 1;
        fs::write(dir.join(id), broken)?;
        assert!(v.reader(&dir, id, "audio")?.read(&mut got).is_err());
        v.lock(false);
        let mut cat = fs::read(dir.join("catalog"))?;
        *cat.last_mut().unwrap() ^= 1;
        fs::write(dir.join("catalog"), cat)?;
        assert!(v.unlock(&dir, pass(), false).is_err());
        Ok(())
    }
    #[test]
    fn isolated_macos_fixture() -> Result<()> {
        let Some(file) = std::env::var_os("OMNI_MOVIE_FIXTURE") else {
            return Ok(());
        };
        let dir = PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("Library/Application Support/org.omnilibrary.preview.pluginsmoke");
        assert!(!dir.exists(), "Use a fresh test profile");
        let rt = omni_core::Runtime::new(dir.clone(), dir.with_extension("unused"))?;
        let movie = rt.request(
            "libraries",
            json!({"action":"create","kind":"movie","name":"测试影院"}),
        )?;
        rt.request(
            "media_add",
            json!({"shelf":movie["id"],"title":"影像测试","path":Path::new(&file),"copy":true}),
        )?;
        let v = Vault::default();
        let storage = root(&dir);
        v.unlock(&storage, Zeroizing::new("demo playback 040".into()), true)?;
        let entry = v.add(&storage, Path::new(&file))?;
        assert_eq!(entry[0]["kind"], "video");
        let mut bytes = vec![];
        v.reader(&storage, entry[0]["id"].as_str().unwrap(), "video")?
            .read_to_end(&mut bytes)?;
        assert_eq!(bytes, fs::read(file)?);
        assert_eq!(
            rt.request("libraries", json!({"action":"browse"}))?["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        Ok(())
    }
}
