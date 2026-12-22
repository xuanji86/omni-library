//! Read a closed 1.15 data directory without opening source databases for writes.
//! Keep the migration journal format compatible with previously interrupted imports.
use crate::{
    importer::DOWNLOAD_FORMATS, packages, paths, read_json, require, storage, store, Result,
};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

const ROOTS: [&str; 3] = ["Books", "Covers", "EditionCovers"];
const MARKER: &str = ".legacy-import";
const INVALID: &str = "原媒体库记录无效，请先在原应用中检查数据库";
const OCCUPIED: &str = "当前库已有个人记录或文件，不能覆盖";
const UNSAFE_PATH: &str = "迁移路径不安全，请勿使用链接或目录跳转";

fn hex(s: &str, width: usize) -> bool {
    s.len() == width
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

// Canonicalizing a missing leaf is impossible. Inspect each existing ancestor too.
fn inside(root: &Path, path: &Path) -> Result<()> {
    let mut p = root.to_path_buf();
    for part in path.strip_prefix(root)?.components() {
        let Component::Normal(name) = part else {
            return Err(UNSAFE_PATH.into());
        };
        p.push(name);
        paths::check_link(&p)?;
    }
    Ok(())
}

fn legacy_db(path: &Path) -> Result<Connection> {
    require(path.is_file(), "缺少原版本机数据库，请选择原应用的数据目录")?;
    // Immutable reads cannot see uncheckpointed data and must never create a
    // journal, shared-memory file or WAL in the original application directory.
    for ext in ["-wal", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(ext);
        let side = PathBuf::from(name);
        require(
            !side.is_symlink() && (!side.try_exists()? || side.metadata()?.len() == 0),
            "原媒体库有未完成的事务，请正常退出原应用",
        )?;
    }
    let mut uri = url::Url::from_file_path(path).map_err(|_| UNSAFE_PATH)?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")?;
    require(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
        INVALID,
    )?;
    Ok(db)
}

fn check_tree(home: &Path, top: &Path) -> Result<()> {
    let mut dirs = vec![top.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for f in fs::read_dir(dir)? {
            let f = f?;
            let p = f.path();
            paths::check_link(&p)?;
            if f.file_type()?.is_dir() {
                dirs.push(p);
                continue;
            }
            require(f.file_type()?.is_file(), UNSAFE_PATH)?;
            if p == home.join("Books/.library/collection.sqlite") {
                let db = store::connect(&p, false)?;
                for t in ["local_works", "editions", "overrides", "fingerprints"] {
                    require(
                        !db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {t})"), [], |r| {
                            r.get::<_, bool>(0)
                        })?,
                        OCCUPIED,
                    )?;
                }
            } else if p == home.join("Books/.library/index.json") {
                let plan = read_json(&p)?;
                for key in ["extra", "editions", "trash"] {
                    require(
                        plan.get(key)
                            .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty)),
                        OCCUPIED,
                    )?;
                }
            } else {
                return Err(OCCUPIED.into());
            }
        }
    }
    Ok(())
}

fn check_empty(home: &Path) -> Result<()> {
    for name in ROOTS {
        let top = home.join(name);
        inside(home, &top)?;
        if top.try_exists()? {
            require(top.is_dir(), OCCUPIED)?;
            check_tree(home, &top)?;
        }
    }
    let file = home.join("library.sqlite");
    inside(home, &file)?;
    if file.try_exists()? {
        let db = crate::ro(&file)?;
        if db.table_exists(None, "shelf")? {
            require(
                !db.query_row("SELECT EXISTS(SELECT 1 FROM shelf)", [], |r| {
                    r.get::<_, bool>(0)
                })?,
                OCCUPIED,
            )?;
        }
    }
    Ok(())
}

fn keep(row: &mut Value, fields: &[&str]) -> Result<()> {
    row.as_object_mut()
        .ok_or(INVALID)?
        .retain(|k, _| fields.contains(&k.as_str()));
    Ok(())
}

#[derive(Default)]
struct Snapshot {
    extra: Vec<Value>,
    editions: Vec<Value>,
    trash: Vec<Value>,
    overrides: Vec<(i64, String, String, String, String)>,
    fingerprints: Vec<(String, i64, String)>,
    shelf: Vec<(String, String, String)>,
    covers: Vec<Value>,
    files: BTreeMap<PathBuf, Option<String>>,
}

impl Snapshot {
    fn add(&mut self, source: &Path, path: PathBuf, expected: Option<&str>) -> Result<()> {
        inside(source, &path)?;
        require(path.is_file(), "索引引用的文件缺失，请先检查原媒体库")?;
        require(expected.is_none_or(|s| hex(s, 64)), INVALID)?;
        let expected = expected.map(str::to_owned);
        if let Some(old) = self.files.insert(path, expected.clone()) {
            require(old == expected, INVALID)?;
        }
        Ok(())
    }

    fn collection(
        &mut self,
        source: &Path,
        db_file: &Path,
        titles: &mut HashMap<i64, String>,
        languages: &Value,
    ) -> Result<()> {
        let books = source.join("Books");
        if !db_file.try_exists()? {
            // A user can have favorites and reading records without any local books.
            return require(
                !books.try_exists()? || fs::read_dir(books)?.next().is_none(),
                "缺少旧版藏书数据库，请先在原应用中检查",
            );
        }
        let db = legacy_db(db_file)?;
        require(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == store::VERSION,
            "原版数据库版本不兼容",
        )?;
        let languages = languages.as_object().ok_or(INVALID)?;
        let mut q = db.prepare("SELECT data FROM local_works ORDER BY id")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let mut w: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
            let id = w["id"].as_i64().ok_or(INVALID)?;
            let title = w["title"].as_str().ok_or(INVALID)?;
            require(
                !title.trim().is_empty()
                    && !w["series"].as_str().unwrap_or_default().trim().is_empty()
                    && w.get("lang")
                        .is_none_or(|v| v.as_str().is_some_and(|s| languages.contains_key(s)))
                    && titles.insert(id, title.to_owned()).is_none(),
                INVALID,
            )?;
            if w.get("author").is_none() {
                w["author"] = json!("")
            }
            if let Some(year) = w["year"].as_str() {
                let y = year.parse::<i64>()?;
                require(year.len() == 4 && (1000..3000).contains(&y), INVALID)?;
                w["year"] = json!(y);
            }
            require(
                w["author"].is_string() && (w["year"].is_null() || w["year"].is_i64()),
                INVALID,
            )?;
            keep(
                &mut w,
                &[
                    "id", "title", "author", "year", "series", "lang", "format", "category",
                ],
            )?;
            self.extra.push(w);
        }

        // The first active row for a language is the primary, even when it is v02.
        let mut hashes = HashSet::new();
        let mut q = db.prepare("SELECT data,trash FROM editions ORDER BY position")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let mut e: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
            let trash = row.get::<_, Option<String>>(1)?;
            let id = e["id"].as_i64().ok_or(INVALID)?;
            require(
                e["work"].as_str().ok_or(INVALID)? == titles.get(&id).ok_or(INVALID)?
                    && languages.values().any(|l| l == &e["language"])
                    && e["version"].as_i64().unwrap_or(0) > 0
                    && e["trashID"].as_str() == trash.as_deref()
                    && !e["title"].as_str().unwrap_or("").trim().is_empty(),
                INVALID,
            )?;
            for (key, n) in [("sourceMD5", 32), ("pdfTextSHA256", 64)] {
                require(
                    e.get(key)
                        .is_none_or(|v| v.as_str().is_some_and(|h| hex(h, n))),
                    INVALID,
                )?;
            }
            let src = paths::managed_path(&books, &e)?;
            let ext = src
                .extension()
                .and_then(|s| s.to_str())
                .ok_or(INVALID)?
                .to_ascii_lowercase();
            require(DOWNLOAD_FORMATS.contains(&ext.as_str()), INVALID)?;
            let h = e["sha256"].as_str().ok_or(INVALID)?;
            self.add(source, src.clone(), Some(h))?;
            hashes.insert(h.to_owned());
            keep(
                &mut e,
                &[
                    "id",
                    "work",
                    "title",
                    "language",
                    "version",
                    "file",
                    "sha256",
                    "sourceMD5",
                    "pdfTextSHA256",
                    "trashID",
                    "deletedAt",
                ],
            )?;
            e["size"] = json!(src.metadata()?.len());
            if trash.is_some() {
                self.trash.push(e)
            } else {
                self.editions.push(e)
            }
        }

        let mut q = db.prepare("SELECT work,base,layer,field,value FROM overrides")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let layer: String = row.get(2)?;
            let key: String = row.get(3)?;
            let value: String = row.get(4)?;
            let (lang, field) = key.rsplit_once(':').unwrap_or(("", &key));
            if field == "source" {
                continue;
            }
            require(
                matches!(layer.as_str(), "manual" | "auto")
                    && (lang.is_empty() || languages.contains_key(lang))
                    && matches!(
                        field,
                        "title"
                            | "author"
                            | "year"
                            | "pub"
                            | "date"
                            | "isbn"
                            | "summary"
                            | "pages"
                            | "cover"
                            | "cat"
                            | "series"
                            | "no"
                    ),
                INVALID,
            )?;
            if field == "cover" {
                let h = value.strip_suffix(".jpg").ok_or(INVALID)?;
                require(hex(h, 64), INVALID)?;
                self.add(source, books.join(".library/art").join(&value), Some(h))?;
            }
            self.overrides
                .push((row.get(0)?, row.get(1)?, layer, key, value));
        }
        let mut q = db.prepare("SELECT sha,parser,body FROM fingerprints")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let h: String = row.get(0)?;
            let body: String = row.get(2)?;
            if hashes.contains(&h) && hex(&body, 64) {
                self.fingerprints.push((h, row.get(1)?, body))
            }
        }
        for h in hashes {
            let image = source.join("EditionCovers").join(h);
            inside(source, &image)?;
            if image.try_exists()? {
                self.add(source, image, None)?
            }
        }
        Ok(())
    }

    fn read_shelf(&mut self, path: &Path) -> Result<()> {
        if !path.try_exists()? {
            return Ok(());
        }
        let db = legacy_db(path)?;
        let mut q = db.prepare("SELECT kind,item,value FROM shelf")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let item: String = row.get(1)?;
            let value: String = row.get(2)?;
            let numeric = !item.is_empty() && item.bytes().all(|c| c.is_ascii_digit());
            require(
                match kind.as_str() {
                    "series" => value == "1",
                    "books" => numeric && value == "1",
                    "reading" => numeric && matches!(value.as_str(), "want" | "reading" | "read"),
                    _ => false,
                },
                INVALID,
            )?;
            self.shelf.push((kind, item, value));
        }
        Ok(())
    }

    fn read_covers(&mut self, source: &Path, titles: &HashMap<i64, String>) -> Result<()> {
        let index = source.join("Covers/index.json");
        inside(source, &index)?;
        if index.try_exists()? {
            require(index.is_file(), UNSAFE_PATH)?;
            for x in read_json(&index)?.as_array().ok_or(INVALID)? {
                let id = x["id"].as_i64().ok_or(INVALID)?;
                let file = x["file"].as_str().ok_or(INVALID)?;
                require(
                    ["jpg", "png", "webp"]
                        .iter()
                        .any(|ext| file == format!("{id}.{ext}")),
                    INVALID,
                )?;
                self.add(source, source.join("Covers").join(file), None)?;
                self.covers
                    .push(json!({"id":id,"file":file,"title":x["title"].as_str().ok_or(INVALID)?}));
            }
        }
        for id in titles.keys() {
            let path = source
                .join("Books/.library/covers")
                .join(format!("{id}.jpg"));
            inside(source, &path)?;
            if path.try_exists()? {
                self.add(source, path, None)?
            }
        }
        Ok(())
    }

    fn copy(&self, source: &Path, stage: &Path) -> Result<()> {
        for name in ROOTS {
            fs::create_dir(stage.join(name))?;
        }
        for (src, expected) in &self.files {
            inside(source, src)?;
            let dst = stage.join(src.strip_prefix(source)?);
            fs::create_dir_all(dst.parent().ok_or(INVALID)?)?;
            let mut out = File::create_new(&dst)?;
            io::copy(&mut File::open(src)?, &mut out)?;
            out.sync_all()?;
            drop(out);
            let valid = match expected {
                Some(hash) => paths::checksum(&dst)? == *hash,
                None => paths::checksum(&dst)? == paths::checksum(src)?,
            };
            require(valid, "迁移副本校验失败，未更改原媒体库")?;
        }
        if !self.covers.is_empty() {
            storage::save(&stage.join("Covers/index.json"), &json!(self.covers))?
        }
        let books = stage.join("Books");
        let path = store::database(&books).with_file_name("index.json");
        fs::create_dir_all(path.parent().ok_or(INVALID)?)?;
        let raw = serde_json::to_vec_pretty(
            &json!({"layout":2,"extra":self.extra,"editions":self.editions,"trash":self.trash}),
        )?;
        fs::write(path, &raw)?;
        store::initialize(&books, &raw)?;
        let mut db = store::connect(&store::database(&books), true)?;
        let tx = db.transaction()?;
        for (wid, base, layer, k, v) in &self.overrides {
            tx.execute(
                "INSERT INTO overrides VALUES(?,?,?,?,?)",
                params![wid, base, layer, k, v],
            )?;
        }
        for (h, parser, body) in &self.fingerprints {
            tx.execute(
                "INSERT INTO fingerprints VALUES(?,?,?)",
                params![h, parser, body],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn stamps(files: &[&Path]) -> Result<Vec<Option<(u64, SystemTime)>>> {
    files
        .iter()
        .map(|p| {
            if p.try_exists()? {
                let m = p.metadata()?;
                Ok(Some((m.len(), m.modified()?)))
            } else {
                Ok(None)
            }
        })
        .collect()
}

fn snapshot(home: &Path, source: &Path, stage: Option<&Path>) -> Result<(Value, Snapshot)> {
    require(
        source.is_dir() && !source.is_symlink(),
        "请选择原应用的数据目录",
    )?;
    paths::check_link(source)?;
    let source = source.canonicalize()?;
    require(
        !home.starts_with(&source) && !source.starts_with(home),
        "新旧媒体库的目录不能相同或互相包含",
    )?;
    let state = source.join("Catalog/state.json");
    let books = source.join("Books");
    let db_file = store::database(&books);
    let shelf_file = source.join("library.sqlite");
    let watched = [state.as_path(), db_file.as_path(), shelf_file.as_path()];
    for p in watched {
        inside(&source, p)?
    }
    let before = stamps(&watched)?;
    require(
        state.is_file(),
        "请选择含 Catalog 和 Books 的原应用数据目录",
    )?;
    let version = read_json(&state)?;
    let revision = version["active"].as_str().ok_or(INVALID)?;
    require(
        packages::current(home)?["active"] == revision,
        "请先导入与原应用相同的书目数据包",
    )?;
    let dir = packages::release_path(home, revision)?;
    let manifest = packages::release_path(&source, revision)?.join("manifest.json");
    inside(&source, &manifest)?;
    require(
        manifest.is_file() && paths::checksum(&manifest)? == revision,
        INVALID,
    )?;
    let languages = read_json(&dir.join("Languages.json"))?;
    let catalog = legacy_db(&packages::source_in(&dir))?;
    let mut titles = catalog
        .prepare("SELECT work_id,书名 FROM works")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    for name in [
        ".books-migration",
        "Books/.library/move.json",
        "Books/.library/replace.json",
    ] {
        let p = source.join(name);
        inside(&source, &p)?;
        require(!p.try_exists()?, "请先用原应用恢复中断的文件操作")?;
    }
    let mut s = Snapshot::default();
    s.collection(&source, &db_file, &mut titles, &languages)?;
    s.read_shelf(&shelf_file)?;
    s.read_covers(&source, &titles)?;
    let mut bytes = 0u64;
    for f in s.files.keys() {
        bytes += f.metadata()?.len()
    }
    let works = s
        .editions
        .iter()
        .filter_map(|e| e["id"].as_i64())
        .collect::<HashSet<_>>();
    let covers = s
        .files
        .len()
        .checked_sub(s.editions.len() + s.trash.len())
        .ok_or(INVALID)?;
    let summary = json!({"status":"ok","message":if stage.is_some(){"已迁入本机藏书和个人记录"}else{"迁移预览"},
        "revision":revision,"works":works.len(),"editions":s.editions.len(),"trash":s.trash.len(),"extra":s.extra.len(),
        "shelf":s.shelf.len(),"overrides":s.overrides.len(),"covers":covers,"bytes":bytes});
    if let Some(stage) = stage {
        s.copy(&source, stage)?
    }
    require(
        before == stamps(&watched)? && read_json(&state)?["active"] == revision,
        "原媒体库在迁移时变化，请退出原应用后重试",
    )?;
    Ok((summary, s))
}

pub fn inspect_legacy(home: &Path, source: &Path) -> Result<Value> {
    let home = home.canonicalize()?;
    check_empty(&home)?;
    Ok(snapshot(&home, source, None)?.0)
}

pub fn recover(home: &Path) -> Result<()> {
    if !home.join(MARKER).try_exists()? {
        return Ok(());
    }
    let home = home.canonicalize()?;
    let file = home.join("library.sqlite");
    inside(&home, &file)?;
    let mut db =
        Connection::open_with_flags(file, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let marker = home.join(MARKER);
    inside(&home, &marker)?;
    if !marker.try_exists()? {
        return Ok(());
    }
    require(marker.is_file(), UNSAFE_PATH)?;
    let token = fs::read_to_string(&marker)?;
    require(hex(&token, 32), INVALID)?;
    let pending = home.join(format!(".legacy-{token}"));
    inside(&home, &pending)?;
    require(pending.is_dir(), "上次迁移被中断，暂存目录缺失")?;
    // The commit witness lives in the same transaction as the shelf records.
    // A crash after directory renames but before COMMIT must still roll back.
    let committed = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM omni_migrations WHERE id=?)",
        [&token],
        |r| r.get::<_, bool>(0),
    )?;
    if !committed {
        for name in ROOTS {
            let dest = home.join(name);
            let old = pending.join(format!("old-{name}"));
            let incoming = pending.join(name);
            for p in [&dest, &old, &incoming] {
                inside(&home, p)?
            }
            if !incoming.try_exists()? {
                fs::rename(&dest, &incoming)?;
            }
            if old.try_exists()? {
                fs::rename(old, dest)?;
            }
        }
    }
    fs::remove_file(marker)?;
    tx.commit()?;
    // Once the journal is gone a failed cleanup must not look like a failed import.
    if fs::remove_dir_all(pending).is_err() {
        eprintln!("迁移已结束，清理暂存目录失败");
    }
    Ok(())
}

fn publish(home: &Path, stage: &Path, revision: &str, s: &Snapshot) -> Result<()> {
    let path = home.join("library.sqlite");
    inside(home, &path)?;
    let mut db =
        Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS shelf(kind TEXT,item TEXT,value TEXT,PRIMARY KEY(kind,item));
        CREATE TABLE IF NOT EXISTS omni_migrations(id TEXT PRIMARY KEY);",
    )?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require(
        !home.join(MARKER).try_exists()?,
        "上次迁移尚未结束，请重新启动",
    )?;
    check_empty(home)?;
    require(
        packages::current(home)?["active"] == revision,
        "目标书目已变化",
    )?;
    for (kind, item, value) in &s.shelf {
        tx.execute(
            "INSERT INTO shelf VALUES(?,?,?)",
            params![kind, item, value],
        )?;
    }
    let token = crate::token();
    tx.execute("INSERT INTO omni_migrations VALUES(?)", [&token])?;
    let pending = home.join(format!(".legacy-{token}"));
    fs::write(stage.join("marker"), &token)?;
    fs::rename(stage, &pending)?;
    if let Err(err) = fs::rename(pending.join("marker"), home.join(MARKER)) {
        // No directory was swapped yet; return ownership to TempDir.
        fs::rename(&pending, stage)?;
        return Err(err.into());
    }
    for name in ROOTS {
        let dest = home.join(name);
        if dest.try_exists()? {
            fs::rename(&dest, pending.join(format!("old-{name}")))?
        }
        fs::rename(pending.join(name), dest)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn import_legacy(home: &Path, source: &Path) -> Result<Value> {
    let home = home.canonicalize()?;
    recover(&home)?;
    check_empty(&home)?;
    let stage = crate::tempdir(&home)?;
    let (summary, s) = snapshot(&home, source, Some(stage.path()))?;
    let result = publish(
        &home,
        stage.path(),
        summary["revision"].as_str().ok_or(INVALID)?,
        &s,
    );
    recover(&home)?;
    result?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture() -> Result<(TempDir, PathBuf, PathBuf)> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let old = root.join("Old % #");
        let dst = root.join("New");
        fs::create_dir(&dst)?;
        packages::open(&dst)?;
        store::ensure(&dst.join("Books"))?;
        let state = packages::current(&dst)?;
        let version = state["active"].as_str().unwrap();
        let release = packages::release_path(&old, version)?;
        fs::create_dir_all(&release)?;
        fs::copy(
            packages::release_path(&dst, version)?.join("manifest.json"),
            release.join("manifest.json"),
        )?;
        storage::save(&old.join("Catalog/state.json"), &state)?;
        let books = old.join("Books");
        let meta = books.join(".library");
        let mut rows = vec![];
        for version in [2, 1, 3] {
            let mut e = json!({"id":900010,"title":"Title","work":"Ocean","language":"英语",
                "version":version,"file":format!("Sea/Ocean/Title v{version:02}.epub"),
                "source":"/Users/REDACTED/private.epub","token":"REDACTED"});
            if version == 3 {
                e["trashID"] = json!("a".repeat(32));
                e["deletedAt"] = json!(123);
            }
            let p = paths::managed_path(&books, &e)?;
            fs::create_dir_all(p.parent().unwrap())?;
            fs::write(&p, format!("edition {version}"))?;
            e["sha256"] = json!(paths::checksum(&p)?);
            rows.push(e);
        }
        let h = rows[0]["sha256"].as_str().unwrap();
        let plan = json!({"layout":2,"extra":[{"id":900010,"title":"Ocean","series":"Sea","year":2014,
            "author":"Writer","lang":"eng","format":"epub","session":"REDACTED"}],
            "editions":rows[..2],"trash":rows[2..]});
        store::initialize(&books, &serde_json::to_vec(&plan)?)?;
        // 1.15 SQLite takes precedence over an outdated compatibility export.
        fs::write(meta.join("index.json"), "{}")?;
        let image = b"\xff\xd8jpeg";
        let file = meta.join("covers/900010.jpg");
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&file, image)?;
        let art = format!("{}.jpg", paths::checksum(&file)?);
        for path in [
            meta.join("art").join(&art),
            old.join("Covers/900010.jpg"),
            old.join("EditionCovers").join(h),
        ] {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, image)?;
        }
        storage::save(
            &old.join("Covers/index.json"),
            &json!([{"id":900010,"title":"Ocean","file":"900010.jpg","source":"REDACTED"}]),
        )?;
        fs::write(old.join("downloads.json"), "REDACTED")?;
        let db = store::connect(&store::database(&books), true)?;
        db.execute(
            "INSERT INTO fingerprints VALUES(?,1,?)",
            params![h, "b".repeat(64)],
        )?;
        db.execute("INSERT INTO overrides VALUES (900010,'Ocean','manual','chi:title','海洋'),(900010,'Ocean','manual','cover',?)",[&art])?;
        Connection::open(old.join("library.sqlite"))?.execute_batch(
            "CREATE TABLE shelf(kind,item,value);
             INSERT INTO shelf VALUES ('series','Sea','1'),('books','900010','1'),('reading','900010','read');
             CREATE TABLE ready(token); INSERT INTO ready VALUES('REDACTED');")?;
        Ok((tmp, old, dst))
    }

    fn tree(root: &Path) -> Result<BTreeMap<PathBuf, String>> {
        let mut result = BTreeMap::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for item in fs::read_dir(dir)? {
                let path = item?.path();
                if path.is_dir() {
                    dirs.push(path)
                } else {
                    result.insert(path.strip_prefix(root)?.into(), paths::checksum(&path)?);
                }
            }
        }
        Ok(result)
    }

    #[test]
    fn copy_preserves_relations_and_no_secrets() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let original = tree(&old)?;
        let preview = inspect_legacy(&dst, &old)?;
        for (k, n) in [
            ("works", 1),
            ("editions", 2),
            ("trash", 1),
            ("extra", 1),
            ("overrides", 2),
            ("shelf", 3),
            ("covers", 4),
        ] {
            assert_eq!(preview[k], n, "{k}");
        }
        import_legacy(&dst, &old)?;
        assert_eq!(tree(&old)?, original);
        assert!(import_legacy(&dst, &old).is_err());
        packages::open(&dst)?;
        let c = crate::ro(&dst.join("catalog-local.sqlite"))?;
        assert_eq!(
            c.query_row("select 书名 from works where work_id=900010", [], |r| {
                r.get::<_, String>(0)
            })?,
            "Ocean"
        );
        let books = dst.join("Books");
        let plan = store::read_plan(&books)?;
        assert_eq!(plan["editions"][0]["version"], 2);
        assert_eq!(plan["editions"][1]["version"], 1);
        assert_eq!(plan["trash"][0]["deletedAt"], 123);
        for section in ["editions", "trash"] {
            for e in plan[section].as_array().unwrap() {
                assert_eq!(
                    paths::checksum(&paths::managed_path(&books, e)?)?,
                    e["sha256"].as_str().unwrap()
                );
            }
        }
        assert_eq!(
            store::fingerprints(&books)?,
            store::fingerprints(&old.join("Books"))?
        );
        assert!(!plan.to_string().contains("REDACTED"));
        for file in tree(&dst)?.keys() {
            assert!(!fs::read(dst.join(file))?
                .windows(8)
                .any(|w| w == b"REDACTED"));
        }
        assert!(!fs::read_to_string(dst.join("Covers/index.json"))?.contains("REDACTED"));
        assert!(!dst.join("downloads.json").exists());
        let db = store::connect(&store::database(&books), false)?;
        assert_eq!(
            db.query_row(
                "SELECT value FROM overrides WHERE field='chi:title'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "海洋"
        );
        let db = crate::ro(&dst.join("library.sqlite"))?;
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM shelf", [], |r| r.get::<_, i64>(0))?,
            3
        );
        assert!(!db.table_exists(None, "ready")?);
        Ok(())
    }

    #[test]
    fn accept_shelf_only() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        for d in ROOTS {
            fs::remove_dir_all(old.join(d))?
        }
        Connection::open(old.join("library.sqlite"))?
            .execute("DELETE FROM shelf WHERE kind!='series'", [])?;
        let summary = import_legacy(&dst, &old)?;
        assert_eq!(summary["editions"], 0);
        assert_eq!(summary["shelf"], 1);
        Ok(())
    }

    #[test]
    fn reject_nonempty_or_mismatched_catalog() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let db = store::connect(&store::database(&dst.join("Books")), true)?;
        db.execute(
            "INSERT INTO overrides VALUES (1,'X','manual','title','Keep')",
            [],
        )?;
        assert!(inspect_legacy(&dst, &old)
            .unwrap_err()
            .to_string()
            .contains("不能覆盖"));
        db.execute("DELETE FROM overrides", [])?;
        storage::save(
            &old.join("Catalog/state.json"),
            &json!({"active":"0".repeat(64)}),
        )?;
        assert!(inspect_legacy(&dst, &old)
            .unwrap_err()
            .to_string()
            .contains("相同"));
        Ok(())
    }

    #[test]
    fn reject_links_and_changed_bytes() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let path = old.join("Books/Sea/Ocean/Title v02.epub");
        #[cfg(unix)]
        {
            fs::remove_file(&path)?;
            std::os::unix::fs::symlink(old.join("downloads.json"), &path)?;
            assert!(inspect_legacy(&dst, &old).is_err());
            fs::remove_file(&path)?;
        }
        fs::write(path, "corrupt")?;
        assert!(import_legacy(&dst, &old)
            .unwrap_err()
            .to_string()
            .contains("校验失败"));
        assert_eq!(store::read_plan(&dst.join("Books"))?["editions"], json!([]));
        Ok(())
    }

    #[test]
    fn reject_uncheckpointed_source_and_untracked_destination() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let wal = old.join("library.sqlite-wal");
        fs::write(&wal, "pending")?;
        assert!(inspect_legacy(&dst, &old)
            .unwrap_err()
            .to_string()
            .contains("未完成的事务"));
        assert_eq!(fs::read_to_string(&wal)?, "pending");
        fs::remove_file(wal)?;
        let file = dst.join("Books/other.epub");
        fs::write(&file, "private")?;
        assert!(import_legacy(&dst, &old)
            .unwrap_err()
            .to_string()
            .contains("不能覆盖"));
        assert_eq!(fs::read_to_string(file)?, "private");
        Ok(())
    }

    #[test]
    fn concurrent_shelf_edit_wins() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let stage = crate::tempdir(&dst)?;
        let (preview, s) = snapshot(&dst, &old, Some(stage.path()))?;
        let db = Connection::open(dst.join("library.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS shelf(kind,item,value);
             INSERT INTO shelf VALUES ('series','Another','1');",
        )?;
        assert!(publish(
            &dst,
            stage.path(),
            preview["revision"].as_str().unwrap(),
            &s
        )
        .unwrap_err()
        .to_string()
        .contains("不能覆盖"));
        assert_eq!(
            db.query_row("select item from shelf", [], |r| r.get::<_, String>(0))?,
            "Another"
        );
        assert_eq!(store::read_plan(&dst.join("Books"))?["editions"], json!([]));
        Ok(())
    }

    #[test]
    fn recovery_before_commit_reverts_even_partial_directory_swap() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let token = crate::token();
        let pending = dst.join(format!(".legacy-{token}"));
        fs::create_dir(&pending)?;
        snapshot(&dst, &old, Some(&pending))?;
        Connection::open(dst.join("library.sqlite"))?
            .execute_batch("CREATE TABLE omni_migrations(id TEXT PRIMARY KEY)")?;
        fs::write(dst.join(MARKER), token)?;
        fs::rename(dst.join("Books"), pending.join("old-Books"))?;
        fs::rename(pending.join("Books"), dst.join("Books"))?;
        recover(&dst)?;
        assert_eq!(store::read_plan(&dst.join("Books"))?["editions"], json!([]));
        assert!(!dst.join(MARKER).exists());
        assert_eq!(import_legacy(&dst, &old)?["editions"], 2);
        Ok(())
    }

    #[test]
    fn recovery_after_commit_keeps_the_copies() -> Result<()> {
        let (_t, old, dst) = fixture()?;
        let stage = crate::tempdir(&dst)?;
        let (preview, s) = snapshot(&dst, &old, Some(stage.path()))?;
        publish(
            &dst,
            stage.path(),
            preview["revision"].as_str().unwrap(),
            &s,
        )?;
        assert!(dst.join(MARKER).is_file());
        recover(&dst)?;
        recover(&dst)?;
        assert_eq!(
            store::read_plan(&dst.join("Books"))?["editions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            crate::ro(&dst.join("library.sqlite"))?.query_row(
                "SELECT COUNT(*) FROM shelf",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            3
        );
        Ok(())
    }
}
