//! Native backend shared by the Tauri application and integration tests.
mod catalog;
mod downloads;
mod ebook;
mod identity;
mod importer;
mod indexes;
mod layout;
pub mod locations;
mod lookup;
pub mod media;
mod migration;
mod mirror;
mod packages;
pub use packages::inspect_catalog;
pub use paths::checksum;
mod paths;
mod provider;
pub mod storage;
mod store;
mod transfer;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn server_origin(address: &str) -> std::result::Result<String, String> {
    let u = url::Url::parse(address.trim()).map_err(|_| "服务端地址无效")?;
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
        || u.host().is_none()
    {
        return Err("请填写服务端根地址，不含用户名、路径或参数".into());
    }
    if u.scheme() != "https"
        && !(u.scheme() == "http"
            && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    {
        return Err("远程连接需要 HTTPS，仅本机允许 HTTP".into());
    }
    Ok(u.origin().ascii_serialization())
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(BufReader::new(fs::File::open(
        path,
    )?))?)
}

pub fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    let bytes = bytes.as_ref();
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02x}").expect("writing to String");
    }
    text
}

fn token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn tempdir(home: &Path) -> Result<tempfile::TempDir> {
    Ok(tempfile::tempdir_in(home)?)
}

// Match Runtime::new on macOS: the system temporary directory may start at
// the /var alias, which SQLite's NOFOLLOW correctly refuses to traverse.
#[cfg(test)]
fn test_home() -> Result<tempfile::TempDir> {
    tempdir(&std::env::temp_dir().canonicalize()?)
}

fn require(ok: bool, message: &str) -> Result<()> {
    if !ok {
        return Err(message.to_owned().into());
    }
    Ok(())
}

fn ro(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN")?;
    Ok(db)
}

fn open_db(home: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        home.join("library.sqlite"),
        OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF;
        CREATE TABLE IF NOT EXISTS shelf (kind TEXT, item TEXT, value TEXT, PRIMARY KEY(kind,item));
        CREATE TABLE IF NOT EXISTS ready (token TEXT PRIMARY KEY, filename TEXT, size INTEGER, source TEXT, expires REAL, seconds REAL);
        CREATE TABLE IF NOT EXISTS file_md5 (sha TEXT PRIMARY KEY, md5 TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS file_md5_lookup ON file_md5(md5);
        CREATE TABLE IF NOT EXISTS ready_hash (token TEXT PRIMARY KEY, sha256 TEXT NOT NULL);")?;
    Ok(db)
}

fn resources(home: &Path) -> Result<PathBuf> {
    let state = packages::current(home)?;
    packages::release_path(home, state["active"].as_str().ok_or("书目快照无效")?)
}
fn languages(home: &Path) -> Result<Value> {
    read_json(&resources(home)?.join("Languages.json"))
}

/// Only the native password verifier changes this capability. Neither
/// Web nor desktop requests may supply their own "unlocked" flag.
#[derive(Clone, Default)]
pub struct LibraryAccess(std::sync::Arc<AtomicU64>);
impl LibraryAccess {
    pub fn set_unlocked(&self, unlocked: bool) {
        self.0
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                Some((n + 2) & !1 | u64::from(unlocked))
            })
            .unwrap();
    }
    pub fn epoch(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn unlocked(&self) -> bool {
        self.0.load(Ordering::SeqCst) & 1 == 1
    }
}

/// Catalog switches, file publication and snapshots use one writer gate.
/// Remote lookups have their own gate so they cannot stall local browsing.
///
/// The gates belong to the library on disk, not to a caller: every view of
/// one library shares them, so the desktop window and a paired device never
/// write the same catalog at once. Only `access` differs between views.
#[derive(Default)]
struct Gates {
    books: Mutex<std::collections::HashMap<String, std::sync::Arc<Runtime>>>,
    library: Mutex<LibraryState>,
    lookup: Mutex<()>,
}
#[derive(Default)]
struct LibraryState {
    opened: bool,
    downloads: Option<downloads::Downloads>,
}
pub struct Runtime {
    pub home: PathBuf,
    root: PathBuf,
    legacy: PathBuf,
    gates: std::sync::Arc<Gates>,
    pub busy: std::sync::Arc<AtomicBool>,
    pub access: LibraryAccess,
}

impl Runtime {
    pub fn new(home: PathBuf, legacy: PathBuf) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&home)?;
        let rt = Self::existing(home, legacy)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&rt.home, fs::Permissions::from_mode(0o700))?;
        }
        Ok(rt)
    }
    pub fn catalog_files(home: &Path) -> Result<Vec<(PathBuf, String, String)>> {
        let mut result = vec![];
        let books = home.join("Books");
        for row in store::read_plan(&books)?["editions"]
            .as_array()
            .ok_or("版本清单无效")?
        {
            result.push((
                paths::managed_path(&books, row)?,
                row["sha256"].as_str().ok_or("无效版本")?.to_owned(),
                format!(
                    "{} · {}",
                    row["work"].as_str().unwrap_or(""),
                    row["language"].as_str().unwrap_or("")
                ),
            ));
        }
        Ok(result)
    }
    pub fn transferring(&self) -> bool {
        self.gates.library.lock().map_or(true, |d| {
            d.downloads.as_ref().is_some_and(|jobs| jobs.transferring())
        }) || self
            .gates
            .books
            .lock()
            .map_or(true, |kids| kids.values().any(|child| child.transferring()))
    }
    pub fn existing(home: PathBuf, legacy: PathBuf) -> Result<Self> {
        let home = home.canonicalize()?;
        let legacy = legacy.canonicalize().unwrap_or(legacy);
        require(
            !home.starts_with(&legacy) && !legacy.starts_with(&home),
            "媒体库位置冲突",
        )?;
        Ok(Self {
            root: home.clone(),
            home,
            legacy,
            gates: Default::default(),
            busy: Default::default(),
            access: LibraryAccess::default(),
        })
    }
    /// Another caller's view of this library: same gates and files, its own
    /// unlock state for hidden libraries.
    pub fn view(&self, access: LibraryAccess) -> Self {
        Self {
            home: self.home.clone(),
            root: self.root.clone(),
            legacy: self.legacy.clone(),
            gates: self.gates.clone(),
            busy: self.busy.clone(),
            access,
        }
    }

    // The target is carried on every request. Two browser tabs never share
    // an active-library pointer, including during an upload or a late save.
    pub fn book(&self, id: &str) -> Result<Option<std::sync::Arc<Self>>> {
        self.check_library(id)?;
        if id == "main" {
            return Ok(None);
        }
        require(self.home == self.root && media::valid_id(id), "无效媒体库")?;
        let mut children = self.gates.books.lock().map_err(|_| "媒体库状态异常")?;
        media::require_book(&self.home, id)?;
        if let Some(child) = children.get(id) {
            return Ok(Some(std::sync::Arc::new(child.view(self.access.clone()))));
        }
        let base = self.home.join("Libraries");
        paths::check_link(&base)?;
        let home = base.join(id);
        paths::check_link(&home)?;
        let mut child = Self::new(home, self.legacy.clone())?;
        child.root = self.home.clone();
        child.access = self.access.clone();
        let child = std::sync::Arc::new(child);
        children.insert(id.to_owned(), child.clone());
        Ok(Some(child))
    }

    fn check_library(&self, id: &str) -> Result<()> {
        if self.access.unlocked() {
            return Ok(());
        }
        let file = self.root.join("media.sqlite");
        if !file.try_exists()? {
            return Ok(());
        }
        paths::check_link(&file)?;
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='hidden_libraries')",
            [],
            |r| r.get(0),
        )?;
        if exists {
            media::ensure_visible(self, &db, id)?;
        }
        Ok(())
    }
    fn download_access(&self) -> downloads::Access {
        // Recheck the initiating view at retry time, even if another device
        // has its own unlocked view. Do not retain a cycle through the queue.
        let mut view = self.view(self.access.clone());
        view.gates = Default::default();
        std::sync::Arc::new(move || view.check_book())
    }
    fn check_book(&self) -> Result<()> {
        let id = if self.home == self.root {
            "main"
        } else {
            self.home
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("无效媒体库")?
        };
        self.check_library(id)
    }
    pub fn request(&self, op: &str, args: Value) -> Result<Value> {
        let generation = self.access.0.load(Ordering::SeqCst);
        let mut result = self.dispatch(op, args)?;
        if op == "libraries" && self.home.join(".paired").is_file() {
            for item in result["items"].as_array_mut().into_iter().flatten() {
                for a in item["assets"].as_array_mut().into_iter().flatten() {
                    if a["managed"] == true {
                        let name = format!(
                            "{}.{}",
                            a["sha"].as_str().unwrap_or_default(),
                            a["ext"].as_str().unwrap_or_default()
                        );
                        a["cloudOnly"] = Value::Bool(!self.home.join("Media").join(name).is_file());
                    }
                }
            }
        }
        // A response from a slow, previously unlocked request must never
        // repopulate the locked UI, even if the user has unlocked again.
        if generation & 1 == 1 && self.access.0.load(Ordering::SeqCst) != generation {
            return Err("媒体库已重新锁定".into());
        }
        Ok(result)
    }
    fn dispatch(&self, op: &str, mut args: Value) -> Result<Value> {
        if op == "media_bundle" {
            require(
                self.root == self.home && args.get("library").is_none(),
                "无效媒体库",
            )?;
            return media::bundle::dispatch(self, &args);
        }
        if op == "media_files" {
            require(
                self.root == self.home && args.get("library").is_none(),
                "无效媒体库",
            )?;
            return media::local(self, &args);
        }
        if op == "cover"
            && args["library"]
                .as_str()
                .is_some_and(|id| id.starts_with("media:"))
        {
            let id = &media::arg(&args, "library")?[6..];
            media::check_cover(self, id, media::arg(&args, "key")?)?;
            args.as_object_mut().unwrap().remove("library");
        } else if op == "art" && args["shelf"].is_string() && args.get("library").is_none() {
            self.check_library(media::arg(&args, "shelf")?)?;
        } else if args.get("library").is_none()
            && !matches!(
                op,
                "busy" | "expand" | "libraries" | "media" | "media_expand" | "media_add" | "index"
            )
        {
            self.check_book()?;
        }

        let map = args.as_object_mut().ok_or("请求参数无效")?;
        if let Some(id) = map.remove("library") {
            let id = id.as_str().ok_or("无效媒体库")?;
            if !matches!(op, "busy" | "expand") {
                if let Some(child) = self.book(id)? {
                    require(
                        !matches!(
                            op,
                            "media"
                                | "libraries"
                                | "index"
                                | "media_add"
                                | "media_expand"
                                | "inspect_legacy"
                                | "import_legacy"
                        ),
                        "无效媒体库操作",
                    )?;
                    // No secondary library can overwrite the primary Keychain session.
                    if op == "provider" && (args["remember"] == true || args["action"] == "restore")
                    {
                        return Err("独立媒体库仅支持当前会话登录".into());
                    }
                    let mut value = child.request(op, args)?;
                    if op == "provider" && value.is_object() {
                        value["canRemember"] = serde_json::json!(false)
                    }
                    return Ok(value);
                }
            }
        }
        match op {
            "libraries" => return media::libraries(self, &args),
            "media" => return media::dispatch(self, &args),
            "media_expand" => {
                return storage::expand_files(&args["paths"], Some(media::arg(&args, "kind")?))
            }
            "media_add" => return media::import(self, &args),
            "index" => return indexes::dispatch(self, &args),
            "cover" => {
                if !self.access.unlocked() && self.root == self.home {
                    media::check_shared_art(self, media::arg(&args, "key")?)?;
                }
                return Ok(Value::String(storage::thumbnail(
                    &self.home,
                    args["key"].as_str().ok_or("封面无效")?,
                    args["width"]
                        .as_u64()
                        .filter(|w| *w <= 1440)
                        .ok_or("尺寸无效")? as u32,
                )?));
            }
            _ => {}
        }
        let root = &self.home;
        match op {
            "busy" => {
                self.busy.store(
                    args["value"].as_bool().unwrap_or_default(),
                    Ordering::SeqCst,
                );
                return Ok(Value::Null);
            }
            "expand" => return storage::expand(&args["paths"]),
            "lookup" => {
                let _lookup = self.gates.lookup.lock().map_err(|_| "查询服务状态异常")?;
                if args.get("md5").is_none_or(|v| v == "") {
                    return lookup::lookup(&args);
                }
                let (local, endpoint) = {
                    let _writer = self.gates.library.lock().map_err(|_| "服务状态异常")?;
                    lookup::md5_context(root, &args)?
                };
                return lookup::with_md5(args, local, endpoint.as_ref(), lookup::fetch_md5);
            }
            "art" => {
                let data = if let Some(path) = args["path"].as_str() {
                    storage::file_data(Path::new(path))?
                } else {
                    let _lookup = self.gates.lookup.lock().map_err(|_| "查询服务状态异常")?;
                    lookup::remote_art(args["url"].as_str().ok_or("请选择一张图片")?)?
                };
                let _writer = self.gates.library.lock().map_err(|_| "服务状态异常")?;
                return storage::artwork(root, &data);
            }
            "catalog" | "mirrors" if args["action"] == "export" => {
                self.guard(args["path"].as_str().ok_or("导出位置无效")?, false)?
            }
            "preferences_export" => {
                self.guard(args["path"].as_str().ok_or("导出位置无效")?, false)?
            }
            "save_download" => {
                if let Some(p) = args["path"].as_str() {
                    self.guard(p, false)?;
                }
                if let Some(p) = args["directory"].as_str().filter(|p| !p.is_empty()) {
                    self.guard(p, true)?;
                } else if !args["path"].is_string() {
                    let d = std::env::home_dir().ok_or("主目录缺失")?.join("Downloads");
                    self.guard(d.to_str().ok_or("路径无效")?, true)?;
                }
            }
            _ => {}
        }
        let mut library = self.gates.library.lock().map_err(|_| "服务状态异常")?;
        if matches!(
            op,
            "settings" | "reset_settings" | "preferences_import" | "preferences_export" | "history"
        ) {
            return storage::preferences(root, op, args);
        }

        if !library.opened {
            migration::recover(root)?;
            packages::open(root)?;
            library.opened = true;
        }
        let mut gate;
        let _guard = if matches!(
            op,
            "bootstrap"
                | "detail"
                | "mark"
                | "metadata"
                | "manage"
                | "collect"
                | "import"
                | "maintenance"
        ) {
            gate = packages::gate(root)?;
            Some(gate.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?)
        } else {
            None
        };
        match op {
            "bootstrap" => {
                let mut state = packages::current(root)?;
                state["languages"] = languages(root)?;
                state["shelf"] = catalog::shelf(root, None)?;
                state["lookupSources"] = lookup::sources();
                catalog::snapshot(root, state, storage::settings(root)?)
            }
            "detail" => catalog::detail(root, args["id"].as_i64().ok_or("作品不存在")?),
            "mark" => catalog::shelf(root, Some(&args)),
            "metadata" => store::metadata(root, &args),
            "manage" | "collect" | "import" | "maintenance" => importer::dispatch(root, op, &args),
            "catalog" => {
                let result = packages::switch(root, &args)?;
                if args["action"] != "export" {
                    if let Some(downloads) = library.downloads.as_mut() {
                        downloads.catalog_changed()?;
                    }
                }
                Ok(result)
            }
            "inspect_legacy" | "import_legacy" => {
                let source = Path::new(args["path"].as_str().ok_or("请选择原媒体库")?);
                if op == "inspect_legacy" {
                    return migration::inspect_legacy(root, source);
                }
                let result = migration::import_legacy(root, source)?;
                // A failed open must leave the service uninitialized so retry recovers
                // the committed migration before it can read the previous projection.
                *library = LibraryState::default();
                packages::open(root)?;
                library.opened = true;
                Ok(result)
            }
            "jobs" | "mirrors" | "enqueue" | "save_download" | "provider" => {
                if library.downloads.is_none() {
                    library.downloads = Some(downloads::Downloads::new(root)?);
                }
                let access = matches!(op, "jobs" | "enqueue").then(|| self.download_access());
                library
                    .downloads
                    .as_mut()
                    .ok_or("服务尚未就绪")?
                    .request(op, &args, access)
            }
            _ => Err("不支持的命令".into()),
        }
    }
    pub fn guard_export(&self, path: &str) -> Result<()> {
        self.guard(path, false)
    }
    fn guard(&self, s: &str, dir: bool) -> Result<()> {
        let path = Path::new(s);
        if !path.is_absolute() {
            return Err("请选择绝对路径".into());
        }
        let real = if dir {
            path
        } else {
            path.parent().ok_or("路径无效")?
        }
        .canonicalize()?;
        if real.starts_with(&self.root) || real.starts_with(&self.legacy) {
            return Err("请选择媒体库数据目录以外的位置".into());
        }
        Ok(())
    }
}

// Existing mirror signatures and catalog cache keys use Python's json.dumps(sort_keys=True),
// including ASCII escaping and the spaces following commas and colons.
struct LegacyFormat;
impl serde_json::ser::Formatter for LegacyFormat {
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            w.write_all(b", ")
        }
    }
    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.begin_array_value(w, first)
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
    fn write_string_fragment<W: Write + ?Sized>(&mut self, w: &mut W, s: &str) -> io::Result<()> {
        if s.is_ascii() && !s.contains('\x7f') {
            return w.write_all(s.as_bytes());
        }
        for u in s.encode_utf16() {
            if u < 127 {
                w.write_all(&[u as u8])?
            } else {
                write!(w, "\\u{u:04x}")?
            }
        }
        Ok(())
    }
}

fn legacy_digest(mut data: Value) -> String {
    data.sort_all_objects();
    let mut out = Vec::new();
    data.serialize(&mut serde_json::Serializer::with_formatter(
        &mut out,
        LegacyFormat,
    ))
    .expect("serialize JSON to Vec");
    crate::hex_digest(Sha256::digest(out))
}

impl Runtime {
    /// A remote client can only retrieve an active edition by its recorded key.
    pub fn edition(&self, key: &str) -> Result<fs::File> {
        self.check_book()?;
        let _gate = self.gates.library.lock().map_err(|_| "服务状态异常")?;
        let books = self.home.join("Books");
        let plan = store::read_plan(&books)?;
        let item = plan["editions"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|e| e["file"] == key && e["trashID"].is_null())
            })
            .ok_or("未找到本机版本")?;
        let path = paths::managed_path(&books, item)?;
        let file = fs::File::open(path)?;
        drop(_gate);
        paths::verified(file, &item["sha256"])
    }

    pub fn ready_file(&self, id: &str) -> Result<fs::File> {
        let _gate = self.gates.library.lock().map_err(|_| "服务状态异常")?;
        let (file, info) = downloads::open_ready(&self.home, id)?;
        drop(_gate);
        paths::verified(file, &info["sha256"])
    }
}
