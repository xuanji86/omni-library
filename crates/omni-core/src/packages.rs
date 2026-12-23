//! Public, immutable catalog releases and the replaceable local projection.
use crate::{
    layout,
    paths::{check_link, checksum},
    read_json, require, storage, store, tempdir, Result,
};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use zip::{write::SimpleFileOptions, ZipWriter};

#[cfg(test)]
mod tests;
mod validation;

pub const DEFAULT_SERIES: &str = "(不分系列)";
const DB: &str = "catalog.sqlite";
// Keep the old name and the exact imported manifest bytes until export.
// A legacy migration authenticates the selected release by that digest.
const LEGACY_DB: &str = "star_trek_catalog.sqlite";
const RESOURCES: [&str; 3] = ["Languages.json", "TitleAliases.json", "Translations.json"];
const INVALID: &str = "数据包不完整或版本不兼容";
const MANIFEST: &str = "manifest.json";
const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
const SCHEMA: &str = "
CREATE TABLE series (series_id INTEGER PRIMARY KEY, 名称 TEXT NOT NULL UNIQUE, 类型 TEXT, 排序 INTEGER);
CREATE TABLE works (work_id INTEGER PRIMARY KEY, 类别 TEXT, 语言 TEXT, series_id INTEGER REFERENCES series,
    编号 INTEGER, 书名 TEXT NOT NULL, 子系列 TEXT, 作者 TEXT, 年份 INTEGER, isbn TEXT, 系列原文 TEXT,
    文件数 INTEGER, 格式 TEXT, 规范书目 TEXT, 匹配方式 TEXT);
CREATE TABLE files (file_id INTEGER PRIMARY KEY, work_id INTEGER REFERENCES works, 格式 TEXT, 大小 INTEGER,
    md5 TEXT UNIQUE, libgen_e_id INTEGER, libgen_f_id INTEGER, 收录时间 TEXT, 损坏 TEXT, 下架 TEXT);
CREATE TABLE work_md5 (work_id INTEGER PRIMARY KEY REFERENCES works, md5 TEXT NOT NULL UNIQUE
    CHECK (length(md5)=32 AND md5 NOT GLOB '*[^0-9a-f]*'));
CREATE INDEX ix_f_work ON files(work_id);
CREATE INDEX ix_w_series ON works(series_id);
CREATE TABLE book_links (kind TEXT, old_id INTEGER, work_id INTEGER REFERENCES works, PRIMARY KEY(kind,old_id,work_id));
CREATE TABLE metadata (work_id INTEGER PRIMARY KEY REFERENCES works, isbn13 TEXT, 出版社 TEXT, 出版日期 TEXT, 页数 INTEGER,
    装帧 TEXT, 封面画师 TEXT, 简介 TEXT, 封面 TEXT, 封面来源 TEXT, isfdb_id TEXT, ol_work TEXT, 来源 TEXT);
CREATE TABLE reviewed_local(title TEXT,author TEXT,year INTEGER,series TEXT,PRIMARY KEY(title,author,year,series));
CREATE TABLE lookup_sources(work_id INTEGER, lang TEXT, payload TEXT, PRIMARY KEY(work_id,lang));
CREATE VIEW v_works AS SELECT w.work_id, w.类别, w.语言, s.名称 AS 系列, s.类型 AS 系列类型, w.编号,
    w.书名, w.子系列, w.作者, w.年份, w.文件数, w.格式, w.isbn, w.系列原文, w.规范书目, w.匹配方式
    FROM works w JOIN series s USING(series_id);
";

#[derive(Deserialize, Serialize)]
struct Manifest {
    schema: u32,
    works: u64,
    files: BTreeMap<String, String>,
}

fn valid_hex(s: &str, length: usize) -> bool {
    s.len() == length
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn digest(raw: &[u8]) -> String {
    crate::hex_digest(Sha256::digest(raw))
}

pub fn release_path(home: &Path, version: &str) -> Result<PathBuf> {
    require(valid_hex(version, 64), INVALID)?;
    Ok(home.join("Catalog").join(version))
}

pub fn source_in(directory: &Path) -> PathBuf {
    let db = directory.join(DB);
    if db.is_file() {
        db
    } else {
        directory.join(LEGACY_DB)
    }
}

pub fn current(home: &Path) -> Result<Value> {
    let state = home.join("Catalog/state.json");
    check_link(&state)?;
    if !state.try_exists()? {
        return Ok(json!({}));
    }
    let value = read_json(&state)?;
    require(
        value["active"].as_str().is_some_and(|v| valid_hex(v, 64)),
        INVALID,
    )?;
    Ok(value)
}

fn initialize(dir: &Path) -> Result<String> {
    fs::create_dir(dir.join("covers"))?;
    {
        let db = Connection::open(dir.join(DB))?;
        db.execute_batch(SCHEMA)?;
        db.execute(
            "INSERT INTO series VALUES (1,?, '其他', 0)",
            [DEFAULT_SERIES],
        )?;
    }
    let languages = json!({
        "chi":"中文", "eng":"英语", "both":"双语", "fre":"法语", "ger":"德语",
        "spa":"西班牙语", "ita":"意大利语", "cze":"捷克语", "jpn":"日语",
        "rum":"罗马尼亚语", "rus":"俄语", "por":"葡萄牙语", "dut":"荷兰语",
        "kor":"韩语", "pol":"波兰语", "hun":"匈牙利语", "nor":"挪威语", "slo":"斯洛伐克语"
    });
    let mut files = BTreeMap::from([(DB.to_owned(), checksum(&dir.join(DB))?)]);
    for (name, obj) in [
        ("Languages.json", languages),
        ("Translations.json", json!({"variants":{}, "links":{}})),
        ("TitleAliases.json", json!({})),
    ] {
        let raw = serde_json::to_vec(&obj)?;
        fs::write(dir.join(name), &raw)?;
        files.insert(name.to_owned(), digest(&raw));
    }
    let raw = serde_json::to_vec(&Manifest {
        schema: 1,
        works: 0,
        files,
    })?;
    fs::write(dir.join(MANIFEST), &raw)?;
    Ok(digest(&raw))
}

// Validate a delivery before exposing it to another device. The destination
// repeats validation against its own local editions during installation.
pub fn inspect_catalog(path: &Path) -> Result<u64> {
    let dir = tempdir(&std::env::temp_dir().canonicalize()?)?;
    let version = unpack(path, dir.path())?;
    Ok(validation::validate(dir.path(), &json!({"extra":[]}), &version)?.works)
}

fn unpack(path: &Path, dir: &Path) -> Result<String> {
    let mut zip = crate::ebook::open_zip(path)?;
    // lazy: 2 GiB per catalog. Larger libraries need separately validated volumes.
    let limit = 2 * 1024u64.pow(3);
    require(
        zip.decompressed_size()
            .is_none_or(|size| size < u128::from(limit)),
        INVALID,
    )?;
    let mut raw = Vec::new();
    let mut manifest = zip.by_name(MANIFEST)?;
    require(
        manifest.is_file() && manifest.size() < MAX_MANIFEST,
        INVALID,
    )?;
    (&mut manifest).take(MAX_MANIFEST).read_to_end(&mut raw)?;
    require(raw.len() as u64 == manifest.size(), INVALID)?;
    drop(manifest);
    let description = validation::manifest(&raw)?;
    require(zip.len() == description.files.len() + 1, INVALID)?;
    let mut remaining = limit - raw.len() as u64;
    fs::create_dir(dir.join("covers"))?;
    for name in description.files.keys() {
        // Use only the allowlisted manifest name. Never extract an archive path directly.
        let mut entry = zip.by_name(name)?;
        let size = entry.size();
        require(size < remaining && entry.is_file(), INVALID)?;
        let mut file = File::create_new(dir.join(name))?;
        require(
            io::copy(&mut (&mut entry).take(size + 1), &mut file)? == size,
            INVALID,
        )?;
        remaining -= size;
    }
    fs::write(dir.join(MANIFEST), &raw)?;
    Ok(digest(&raw))
}

fn export(home: &Path, path: &Path, version: &str, plan: &Value) -> Result<()> {
    let dir = release_path(home, version)?;
    let mut manifest = validation::validate(&dir, plan, version)?;
    let stage = tempdir(path.parent().ok_or("目标文件夹无效")?)?;
    let tmp = stage.path().join("export");
    let mut zip = ZipWriter::new(File::create_new(&tmp)?);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(1));
    for name in manifest.files.keys() {
        let target = if name == LEGACY_DB { DB } else { name.as_str() };
        zip.start_file(target, options)?;
        io::copy(&mut File::open(dir.join(name))?, &mut zip)?;
    }
    if let Some(hash) = manifest.files.remove(LEGACY_DB) {
        manifest.files.insert(DB.to_owned(), hash);
    }
    zip.start_file(MANIFEST, options)?;
    zip.write_all(&serde_json::to_vec(&manifest)?)?;
    zip.finish()?.sync_all()?;
    // Never overwrite an existing destination, including a dangling symlink.
    fs::hard_link(tmp, path)?;
    Ok(())
}

fn immutable(path: &Path) -> Result<String> {
    let mut uri = url::Url::from_file_path(path.canonicalize()?).map_err(|_| INVALID)?;
    uri.set_query(Some("mode=ro&immutable=1"));
    Ok(uri.into())
}

fn build(path: &Path, source: &Path, extra: &[Value]) -> Result<()> {
    let mut db = Connection::open(path)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
    db.execute_batch(SCHEMA)?;
    db.execute("ATTACH DATABASE ? AS source", [immutable(source)?])?;
    let tx = db.transaction()?;
    // Only copy ordinary rows. Names and DDL must come from our schema,
    // never from a view, trigger or virtual table supplied by a package.
    for table in [
        "series",
        "works",
        "files",
        "metadata",
        "book_links",
        "reviewed_local",
        "lookup_sources",
        "work_md5",
    ] {
        let found: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM source.sqlite_master WHERE name=? AND type='table')",
            [table],
            |r| r.get(0),
        )?;
        if !found
            && matches!(
                table,
                "book_links" | "reviewed_local" | "lookup_sources" | "work_md5"
            )
        {
            continue;
        }
        require(found, INVALID)?;
        let names = tx
            .prepare(&format!("PRAGMA main.table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join(",");
        tx.execute(
            &format!("INSERT INTO main.{table} SELECT {names} FROM source.{table}"),
            [],
        )?;
    }
    // A lookup-only hash must never identify a different downloadable work.
    require(!tx.query_row("SELECT EXISTS(SELECT 1 FROM work_md5 h JOIN files f USING(md5) WHERE f.work_id!=h.work_id)", [], |row| row.get::<_,bool>(0))?, INVALID)?;
    for work in extra {
        let series = work["series"].as_str().ok_or(INVALID)?;
        tx.execute(
            "INSERT OR IGNORE INTO series(名称,类型,排序) VALUES (?, '其他', 9999)",
            [series],
        )?;
        tx.execute(
            "INSERT INTO works(work_id,类别,语言,series_id,书名,作者,年份,文件数,格式)
            VALUES (?,?,?,(SELECT series_id FROM series WHERE 名称=?),?,?,?,0,?)",
            params![
                work["id"].as_i64().ok_or(INVALID)?,
                work["category"].as_str().unwrap_or("小说"),
                work["lang"].as_str().unwrap_or("eng"),
                series,
                work["title"].as_str().ok_or(INVALID)?,
                work["author"].as_str(),
                work["year"].as_i64(),
                work["format"].as_str().unwrap_or("epub")
            ],
        )?;
    }
    if !extra.is_empty() {
        tx.execute("UPDATE works SET 规范书目='Y',匹配方式='人工核对出版记录' WHERE work_id>=900000
            AND EXISTS(SELECT 1 FROM reviewed_local JOIN series ON series.名称=reviewed_local.series
            WHERE title=works.书名 AND author=works.作者 AND year=works.年份 AND series.series_id=works.series_id)", [])?;
    }
    tx.commit()?;
    Ok(())
}

fn project(
    home: &Path,
    version: &str,
    extra: &[Value],
    reuse: bool,
    update: Option<&Value>,
) -> Result<()> {
    let dest = home.join("catalog-local.sqlite");
    let stamp = home.join("catalog-local.sha256");
    check_link(&dest)?;
    check_link(&stamp)?;
    let key = crate::legacy_digest(json!([4, version, extra]));
    if reuse
        && dest.is_file()
        && fs::metadata(&stamp).is_ok_and(|m| m.len() == 128)
        && fs::read_to_string(&stamp)
            .is_ok_and(|s| s.starts_with(&key) && checksum(&dest).is_ok_and(|hash| s[64..] == hash))
    {
        return Ok(());
    }
    let stage = tempdir(home)?;
    let staged = stage.path().join("new.sqlite");
    build(&staged, &source_in(&release_path(home, version)?), extra)?;
    let stamp_value = key + &checksum(&staged)?;
    let old = stage.path().join("old.sqlite");
    if update.is_some() && dest.is_file() {
        fs::copy(&dest, &old)?;
    }
    fs::rename(&staged, &dest)?;
    // The state file is the commit point. A crash between the two renames
    // invalidates the cache stamp; open() rebuilds from the committed release.
    if let Some(state) = update {
        if let Err(error) = storage::save(&home.join("Catalog/state.json"), state) {
            if old.exists() {
                fs::rename(old, &dest)?;
            } else {
                fs::remove_file(&dest)?;
            }
            return Err(error);
        }
    }
    let staged_stamp = stage.path().join("stamp");
    // The stamp only controls reuse. A write failure must not undo a committed switch.
    let _ = fs::write(&staged_stamp, stamp_value).and_then(|_| fs::rename(&staged_stamp, stamp));
    Ok(())
}

pub fn rebuild(home: &Path, extra: &[Value]) -> Result<()> {
    project(
        home,
        current(home)?["active"].as_str().ok_or(INVALID)?,
        extra,
        false,
        None,
    )
}

// A second process (the CLI or an MCP client) cannot share Runtime's mutex.
// Keep the same SQLite gate for projection switches and edition changes.
pub(crate) fn gate(home: &Path) -> Result<Connection> {
    let root = home.join("Catalog");
    fs::create_dir_all(&root)?;
    let lock_path = root.join(".switch.sqlite");
    check_link(&root)?;
    check_link(&lock_path)?;
    let lock = Connection::open_with_flags(
        lock_path,
        rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    lock.busy_timeout(Duration::from_secs(15))?;
    Ok(lock)
}

fn apply(home: &Path, action: &str, path: Option<&Path>) -> Result<()> {
    let mut lock = gate(home)?;
    let _guard = lock.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    let root = home.join("Catalog");
    let books = home.join("Books");
    if action == "open" {
        layout::recover(home)?;
        store::synchronize(&books)?;
    }
    let state = current(home)?;
    let plan = store::read_plan(&books)?;
    let old = state["active"].as_str();
    if action == "export" {
        return export(
            home,
            path.ok_or("请选择导出位置")?,
            old.ok_or(INVALID)?,
            &plan,
        );
    }
    let version = if action == "install" || (action == "open" && old.is_none()) {
        let stage = tempdir(&root)?;
        let incoming = stage.path().join("incoming");
        fs::create_dir(&incoming)?;
        let version = if action == "install" {
            unpack(path.ok_or("请选择书目包或恢复上一版")?, &incoming)?
        } else {
            initialize(&incoming)?
        };
        validation::validate(&incoming, &plan, &version)?;
        let dest = release_path(home, &version)?;
        if dest.try_exists()? {
            validation::validate(&dest, &plan, &version)?;
        } else {
            fs::rename(incoming, dest)?;
        }
        version
    } else {
        let version = if action == "rollback" {
            state["previous"].as_str().ok_or("没有上一版书目")?
        } else {
            old.ok_or("请先导入书目数据包")?
        };
        validation::validate(&release_path(home, version)?, &plan, version)?;
        version.to_owned()
    };
    let changed = Some(version.as_str()) != old;
    if !changed && action != "open" {
        return Ok(());
    }
    if changed && old.is_some() {
        store::backup(&books, "Catalog")?;
    }
    let extra = plan["extra"].as_array().ok_or(INVALID)?;
    let update = changed.then(|| json!({"active":version,"previous":old}));
    project(home, &version, extra, !changed, update.as_ref())?;
    if changed {
        if let Some(stale) = state["previous"]
            .as_str()
            .filter(|s| Some(*s) != old && *s != version)
        {
            if let Ok(path) = release_path(home, stale) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
    if action == "open" && books.join("index.json").is_file() {
        layout::organize(home, &crate::ro(&home.join("catalog-local.sqlite"))?)?;
        store::synchronize(&books)?;
    }
    Ok(())
}

pub fn open(home: &Path) -> Result<()> {
    apply(home, "open", None)
}

pub fn switch(home: &Path, args: &Value) -> Result<Value> {
    let action = args["action"].as_str().ok_or(INVALID)?;
    require(
        matches!(action, "export" | "install" | "rollback"),
        "请选择书目包或恢复上一版",
    )?;
    let path = args["path"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(Path::new);
    apply(home, action, path)?;
    Ok(json!({"status":"ok","message":"书目操作完成"}))
}
