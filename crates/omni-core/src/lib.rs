//! Native backend shared by the Tauri application and integration tests.
mod catalog;
mod downloads;
mod ebook;
mod identity;
mod importer;
mod layout;
mod lookup;
mod migration;
mod mirror;
mod packages;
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
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(BufReader::new(fs::File::open(
        path,
    )?))?)
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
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

/// Catalog switches, file publication and snapshots use one writer gate.
/// Remote lookups have their own gate so they cannot stall local browsing.
pub struct Runtime {
    pub home: PathBuf,
    legacy: PathBuf,
    library: Mutex<Option<downloads::Downloads>>,
    lookup: Mutex<()>,
    pub busy: AtomicBool,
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
        let home = home.canonicalize()?;
        let legacy = legacy.canonicalize().unwrap_or(legacy);
        require(
            !home.starts_with(&legacy) && !legacy.starts_with(&home),
            "书库位置冲突",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            home,
            legacy,
            library: Mutex::new(None),
            lookup: Mutex::new(()),
            busy: AtomicBool::new(false),
        })
    }

    pub fn request(&self, op: &str, args: Value) -> Result<Value> {
        require(args.is_object(), "请求参数无效")?;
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
                let _lookup = self.lookup.lock().map_err(|_| "查询服务状态异常")?;
                if args.get("md5").is_none_or(|v| v == "") {
                    return lookup::lookup(&args);
                }
                let (local, endpoint) = {
                    let _writer = self.library.lock().map_err(|_| "服务状态异常")?;
                    lookup::md5_context(root, &args)?
                };
                return lookup::with_md5(args, local, endpoint.as_ref(), lookup::fetch_md5);
            }
            "art" => {
                let data = if let Some(path) = args["path"].as_str() {
                    storage::file_data(Path::new(path))?
                } else {
                    let _lookup = self.lookup.lock().map_err(|_| "查询服务状态异常")?;
                    lookup::remote_art(args["url"].as_str().ok_or("请选择一张图片")?)?
                };
                let _writer = self.library.lock().map_err(|_| "服务状态异常")?;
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
        let mut library = self.library.lock().map_err(|_| "服务状态异常")?;
        if matches!(
            op,
            "settings" | "reset_settings" | "preferences_import" | "preferences_export" | "history"
        ) {
            return storage::preferences(root, op, args);
        }

        if library.is_none() {
            migration::recover(root)?;
            packages::open(root)?;
            *library = Some(downloads::Downloads::new(root)?);
        }
        let downloads = library.as_mut().ok_or("服务尚未就绪")?;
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
                    downloads.catalog_changed()?;
                }
                Ok(result)
            }
            "inspect_legacy" | "import_legacy" => {
                let source = Path::new(args["path"].as_str().ok_or("请选择原书库")?);
                if op == "inspect_legacy" {
                    return migration::inspect_legacy(root, source);
                }
                let result = migration::import_legacy(root, source)?;
                // A failed open must leave the service uninitialized so retry recovers
                // the committed migration before it can read the previous projection.
                *library = None;
                packages::open(root)?;
                *library = Some(downloads::Downloads::new(root)?);
                Ok(result)
            }
            "jobs" | "mirrors" | "enqueue" | "save_download" | "provider" => {
                downloads.dispatch(op, &args)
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
        if real.starts_with(&self.home) || real.starts_with(&self.legacy) {
            return Err("请选择书库数据目录以外的位置".into());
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
        let _gate = self.library.lock().map_err(|_| "服务状态异常")?;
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
        let _gate = self.library.lock().map_err(|_| "服务状态异常")?;
        let (file, info) = downloads::open_ready(&self.home, id)?;
        drop(_gate);
        paths::verified(file, &info["sha256"])
    }
}
