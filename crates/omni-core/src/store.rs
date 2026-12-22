// SQLite is authoritative. The layout journals and older readers use the
// SHA-256 of the exact bytes published as index.json, not a hash of parsed JSON.
use crate::{
    identity::work_title,
    paths::{self, INVALID as BAD_INDEX},
    read_json, require, storage, tempdir, Result,
};
use chrono::Local;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior, MAIN_DB};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub const VERSION: i64 = 1;
const PARSER: i64 = 1;
const BAD_PLAN: &str = "本机索引记录无效";
const BAD_EDITION: &str = "本机版本重复或回收站记录无效";
const BAD_METADATA: &str = "书目信息无效";
const SCHEMA: &str = "
CREATE TABLE local_works(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE editions(
    key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL,
    work INTEGER GENERATED ALWAYS AS (json_extract(data,'$.id')) STORED NOT NULL,
    language TEXT GENERATED ALWAYS AS (json_extract(data,'$.language')) STORED NOT NULL,
    version INTEGER GENERATED ALWAYS AS (json_extract(data,'$.version')) STORED NOT NULL CHECK(version>0),
    file TEXT GENERATED ALWAYS AS (json_extract(data,'$.file')) STORED NOT NULL,
    sha TEXT GENERATED ALWAYS AS (json_extract(data,'$.sha256')) STORED NOT NULL CHECK(length(sha)=64),
    trash TEXT GENERATED ALWAYS AS (json_extract(data,'$.trashID')) STORED
);
CREATE UNIQUE INDEX active_path ON editions(file) WHERE trash IS NULL;
CREATE UNIQUE INDEX active_sha ON editions(sha) WHERE trash IS NULL;
CREATE UNIQUE INDEX active_version ON editions(work,language,version) WHERE trash IS NULL;
CREATE INDEX priority ON editions(work,language,position) WHERE trash IS NULL;
CREATE TABLE fingerprints(sha TEXT PRIMARY KEY, parser INTEGER NOT NULL, body TEXT NOT NULL);
CREATE INDEX same_text ON fingerprints(body);
CREATE TABLE overrides(work INTEGER NOT NULL,base TEXT NOT NULL,layer TEXT NOT NULL,field TEXT NOT NULL,
 value TEXT NOT NULL,PRIMARY KEY(work,layer,field));
CREATE TABLE state(export_hash TEXT NOT NULL, attributes TEXT NOT NULL);
";

pub fn database(books: &Path) -> PathBuf {
    books.join(".library/collection.sqlite")
}

pub fn checked_database(books: &Path) -> Result<PathBuf> {
    let path = database(books);
    for item in path.ancestors().take(3) {
        paths::check_link(item)?;
    }
    Ok(path)
}

fn private_dir(path: &Path, recursive: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(recursive).create(path)?;
    Ok(())
}

pub fn connect(path: &Path, write: bool) -> Result<Connection> {
    paths::check_link(path)?;
    if let Some(parent) = path.parent().filter(|p| p.ends_with(".library")) {
        paths::check_link(parent)?;
        paths::check_link(parent.parent().ok_or(BAD_INDEX)?)?;
    }
    // Do not create a missing database when recovering an interrupted write.
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    require(version == VERSION, "本机数据库版本不兼容")?;
    Ok(db)
}

pub fn backup(books: &Path, reason: &str) -> Result<PathBuf> {
    let path = checked_database(books)?;
    let home = books.parent().ok_or(BAD_INDEX)?;
    let root = home.join("Backups");
    paths::check_link(&root)?;
    private_dir(&root, true)?;
    // replace.json recovery recognizes this exact six-digit timestamp suffix.
    let dest = root.join(format!(
        "{reason}-{}",
        Local::now().format("%Y%m%d-%H%M%S-%6f")
    ));
    private_dir(&dest, false)?;
    for source in [path.clone(), home.join("library.sqlite")] {
        paths::check_link(&source)?;
        if source.is_file() {
            crate::ro(&source)?.backup(
                MAIN_DB,
                dest.join(source.file_name().ok_or(BAD_INDEX)?),
                None,
            )?;
        }
    }
    for source in [
        path.with_file_name("index.json"),
        home.join("downloads.json"),
    ] {
        paths::check_link(&source)?;
        if source.is_file() {
            fs::copy(&source, dest.join(source.file_name().ok_or(BAD_INDEX)?))?;
        }
    }
    Ok(dest)
}

pub fn read_plan(books: &Path) -> Result<Value> {
    let path = checked_database(books)?;
    if !path.try_exists()? {
        let index = paths::index_path(books);
        paths::check_link(&index)?;
        return if index.try_exists()? {
            read_json(&index)
        } else {
            Ok(json!({"extra":[], "editions":[], "layout":2}))
        };
    }
    let mut db = connect(&path, false)?;
    let tx = db.transaction()?;
    plan_from_db(&tx)
}

fn plan_from_db(db: &Connection) -> Result<Value> {
    let attributes: String = db.query_row("SELECT attributes FROM state", [], |r| r.get(0))?;
    let mut plan: Map<String, Value> = serde_json::from_str(&attributes)?;
    let mut works = vec![];
    let mut q = db.prepare("SELECT data FROM local_works ORDER BY id")?;
    for row in q.query_map([], |r| r.get::<_, String>(0))? {
        works.push(serde_json::from_str(&row?)?);
    }
    plan.insert("extra".into(), Value::Array(works));
    plan.insert("editions".into(), json!([]));
    let mut q = db.prepare("SELECT data,trash FROM editions ORDER BY position")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let section = if row.get::<_, Option<String>>(1)?.is_some() {
            "trash"
        } else {
            "editions"
        };
        plan.entry(section)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or(BAD_PLAN)?
            .push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(Value::Object(plan))
}

fn write_rows(db: &Connection, plan: &Value, digest: &str) -> Result<()> {
    // Active keys are hashes. A trashed file may also be kept in the live list.
    // Delete obsolete keys first so restoring/replacing can reuse a unique path.
    let mut previous = db
        .prepare("SELECT key,position,data FROM editions")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, i64>(1)?, r.get::<_, String>(2)?),
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut seen = HashSet::new();
    let mut changed = vec![];
    for section in ["editions", "trash"] {
        let Some(items) = plan.get(section) else {
            continue;
        };
        for (pos, e) in items.as_array().ok_or(BAD_PLAN)?.iter().enumerate() {
            let key = match (section, &e["trashID"]) {
                ("editions", Value::Null) => e["sha256"].as_str().ok_or(BAD_EDITION)?.to_owned(),
                ("trash", Value::String(id)) if !id.is_empty() => format!("trash:{id}"),
                _ => return Err(BAD_EDITION.into()),
            };
            require(seen.insert(key.clone()), BAD_EDITION)?;
            let row = (pos as i64, serde_json::to_string(e)?);
            if previous.remove(&key).as_ref() != Some(&row) {
                changed.push((key, row));
            }
        }
    }
    let mut delete = db.prepare("DELETE FROM editions WHERE key=?")?;
    for key in previous.keys() {
        delete.execute([key])?;
    }
    let mut update = db.prepare(
        "INSERT INTO editions(key,position,data) VALUES(?,?,?)
        ON CONFLICT(key) DO UPDATE SET position=excluded.position,data=excluded.data",
    )?;
    for (key, (position, data)) in changed {
        update.execute(params![key, position, data])?;
    }

    let mut extra = HashMap::new();
    for work in plan["extra"].as_array().ok_or(BAD_PLAN)? {
        let id = work["id"].as_i64().ok_or(BAD_PLAN)?;
        require(
            extra.insert(id, serde_json::to_string(work)?).is_none(),
            "本机书目编号重复",
        )?;
    }
    let old = db
        .prepare("SELECT id,data FROM local_works")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    if extra != old {
        db.execute("DELETE FROM local_works", [])?;
        let mut insert = db.prepare("INSERT INTO local_works VALUES(?,?)")?;
        for (id, data) in extra {
            insert.execute(params![id, data])?;
        }
    }

    let mut attrs = Map::new();
    for (key, value) in plan.as_object().ok_or(BAD_PLAN)? {
        if !matches!(key.as_str(), "extra" | "editions" | "trash") {
            attrs.insert(key.clone(), value.clone());
        }
    }
    if plan.get("trash").is_some() {
        attrs.insert("trash".into(), json!([]));
    }
    db.execute("DELETE FROM state", [])?;
    db.execute(
        "INSERT INTO state VALUES(?,?)",
        params![digest, serde_json::to_string(&attrs)?],
    )?;
    Ok(())
}

fn hash(raw: &[u8]) -> String {
    crate::hex_digest(Sha256::digest(raw))
}

pub fn initialize(books: &Path, raw: &[u8]) -> Result<()> {
    let path = checked_database(books)?;
    let root = path.parent().ok_or(BAD_INDEX)?;
    private_dir(root, true)?;
    let tmp = tempdir(root)?;
    let staged = tmp.path().join("collection.sqlite");
    {
        let mut db = Connection::open(&staged)?;
        let tx = db.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        write_rows(&tx, &serde_json::from_slice(raw)?, &hash(raw))?;
        tx.commit()?;
    }
    {
        let db = connect(&staged, false)?;
        let check = db
            .prepare("PRAGMA integrity_check")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        require(check == ["ok"], "本机数据库校验失败")?;
    }
    fs::rename(staged, path)?;
    Ok(())
}

fn export_hash(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT export_hash FROM state", [], |r| r.get(0))?)
}

pub fn published_hash(books: &Path) -> Result<String> {
    // Opening read/write lets SQLite roll back a hot journal before the move
    // journal chooses which hard link to keep.
    export_hash(&connect(&checked_database(books)?, true)?)
}

pub fn synchronize(books: &Path) -> Result<()> {
    recover_export(books, None)
}

fn recover_export(books: &Path, previous: Option<&[u8]>) -> Result<()> {
    let path = checked_database(books)?;
    let export = path.with_file_name("index.json");
    paths::check_link(&export)?;
    if !path.try_exists()? {
        if export.is_file() {
            backup(books, "BeforeMigration")?;
            initialize(books, &fs::read(export)?)?;
        }
        return Ok(());
    }
    let mut db = connect(&path, true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let expected = export_hash(&tx)?;
    if export.is_file() && paths::checksum(&export)? == expected {
        return Ok(());
    }
    // A crash after the index rename but before COMMIT leaves SQLite in
    // charge. Keep the divergent export for recovery before replacing it.
    if export.try_exists()? {
        backup(books, "Diverged")?;
    }
    // If COMMIT failed in-process, the move journal still checks the old
    // bytes. Re-encoding legacy JSON could change its digest despite equal data.
    let snapshot = match previous.filter(|raw| hash(raw) == expected) {
        Some(raw) => std::borrow::Cow::Borrowed(raw),
        None => std::borrow::Cow::Owned(serde_json::to_vec_pretty(&plan_from_db(&tx)?)?),
    };
    let tmp = tempdir(path.parent().ok_or(BAD_INDEX)?)?;
    let staged = tmp.path().join("index.json");
    fs::write(&staged, &snapshot)?;
    fs::rename(staged, export)?;
    let restored = hash(&snapshot);
    if restored != expected {
        tx.execute("UPDATE state SET export_hash=?", [restored])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn publish(books: &Path, staged: &Path) -> Result<()> {
    let path = checked_database(books)?;
    let export = path.with_file_name("index.json");
    paths::check_link(&export)?;
    paths::check_link(staged)?;
    let raw = fs::read(staged)?;
    if !path.try_exists()? {
        if export.try_exists()? {
            synchronize(books)?;
        } else {
            // The first import has no committed snapshot. Remove its export
            // on failure so a rejected collection cannot migrate on restart.
            fs::rename(staged, &export)?;
            if let Err(err) = initialize(books, &raw) {
                fs::remove_file(&export)?;
                return Err(err);
            }
            return Ok(());
        }
    }
    let mut db = connect(&path, true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = fs::read(&export)?;
    require(
        export_hash(&tx)? == hash(&previous),
        "本机索引已变化，请重新打开媒体库",
    )?;
    write_rows(&tx, &serde_json::from_slice(&raw)?, &hash(&raw))?;
    fs::rename(staged, export)?;
    if let Err(err) = tx.commit() {
        drop(db);
        recover_export(books, Some(&previous))?;
        return Err(err.into());
    }
    Ok(())
}

pub fn fingerprints(books: &Path) -> Result<HashMap<String, String>> {
    let path = checked_database(books)?;
    if !path.try_exists()? {
        return Ok(HashMap::new());
    }
    let db = connect(&path, false)?;
    let mut q = db.prepare("SELECT sha,body FROM fingerprints WHERE parser=?")?;
    let pairs = q.query_map([PARSER], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(pairs.collect::<rusqlite::Result<_>>()?)
}

pub fn remember(books: &Path, values: &HashMap<String, String>) -> Result<()> {
    write_fingerprints(books, values, false)
}

pub fn write_fingerprints(
    books: &Path,
    values: &HashMap<String, String>,
    replace_all: bool,
) -> Result<()> {
    if !replace_all && values.is_empty() {
        return Ok(());
    }
    let path = checked_database(books)?;
    if !path.try_exists()? {
        return Ok(());
    }
    let mut db = connect(&path, true)?;
    let tx = db.transaction()?;
    // Readers must see the previous complete generation if an insert fails.
    if replace_all {
        tx.execute("DELETE FROM fingerprints", [])?;
    }
    {
        let mut insert = tx.prepare("INSERT OR REPLACE INTO fingerprints VALUES(?,?,?)")?;
        for (sha, body) in values {
            if !body.is_empty() {
                insert.execute(params![sha, PARSER, body])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn ensure(books: &Path) -> Result<()> {
    let path = checked_database(books)?;
    if !path.try_exists()? {
        let root = path.parent().ok_or(BAD_INDEX)?;
        private_dir(root, true)?;
        let tmp = tempdir(root)?;
        let staged = tmp.path().join("index.json");
        storage::save(&staged, &read_plan(books)?)?;
        publish(books, &staged)?;
    }
    Ok(())
}

pub fn metadata(home: &Path, args: &Value) -> Result<Value> {
    let wid = args["workID"].as_i64().ok_or("作品不存在")?;
    let (title, series, lang, cat): (String, String, String, String) =
        crate::ro(&home.join("catalog-local.sqlite"))?
            .query_row(
                "SELECT 书名,系列,语言,coalesce(类别,'小说') FROM v_works WHERE work_id=?",
                [wid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or("作品不存在")?;
    let code = match &args["editionCode"] {
        Value::Null => lang.as_str(),
        Value::String(s) if s.is_empty() => lang.as_str(),
        Value::String(s) => s.as_str(),
        _ => return Err("语言不存在".into()),
    };
    require(crate::languages(home)?.get(code).is_some(), "语言不存在")?;
    let mut fields = match args.get("fields") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        _ => return Err(BAD_METADATA.into()),
    };
    if let Some(name) = fields.get("title") {
        let cleaned = work_title(
            name.as_str().ok_or(BAD_METADATA)?,
            fields
                .get("series")
                .and_then(Value::as_str)
                .unwrap_or(&series),
            fields.get("cat").and_then(Value::as_str).unwrap_or(&cat),
        );
        require(!cleaned.is_empty(), "书名不能为空")?;
        fields.insert("title".into(), Value::String(cleaned));
    }
    for key in ["series", "cat"] {
        if let Some(value) = fields.get(key) {
            require(
                !value.as_str().ok_or(BAD_METADATA)?.trim().is_empty(),
                "系列或类别不能为空",
            )?;
        }
    }
    let action = args["metadata"].as_str().ok_or("无效操作")?;
    save_metadata(
        &home.join("Books"),
        wid,
        &title,
        &fields,
        action,
        (code != lang).then_some(code),
    )?;
    Ok(json!({"status":"ok", "message":"", "workID":wid}))
}

fn save_metadata(
    books: &Path,
    wid: i64,
    title: &str,
    fields: &Map<String, Value>,
    action: &str,
    language: Option<&str>,
) -> Result<()> {
    // Legacy primary-edition keys are unscoped. Prefix translations so old
    // clients never apply translated titles/art to the original.
    if let Some(code) = language {
        require(
            (3..=4).contains(&code.len()) && code.bytes().all(|c| c.is_ascii_lowercase()),
            "请核对书目和语言",
        )?;
    }
    require(matches!(action, "edit" | "fill" | "reset"), "无效操作")?;
    let mut values = vec![];
    for (name, value) in fields {
        let field = name.as_str();
        let v = value.as_str().ok_or(BAD_METADATA)?;
        require(
            v.chars().count() <= if field == "summary" { 16000 } else { 600 },
            BAD_METADATA,
        )?;
        match field {
            "year" | "cat" | "series" | "no" if language.is_some() => {
                return Err(BAD_METADATA.into())
            }
            "year" => require(
                v.len() == 4 && v.starts_with(['1', '2']) && v.bytes().all(|b| b.is_ascii_digit()),
                BAD_METADATA,
            )?,
            "pages" | "no" => require(
                (1..=6).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()),
                BAD_METADATA,
            )?,
            "cover" => {
                let sha = v.strip_suffix(".jpg").ok_or("封面无效")?;
                require(
                    sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                    "封面无效",
                )?;
                let art = checked_database(books)?.with_file_name("art");
                paths::check_link(&art)?;
                paths::check_link(&art.join(v))?;
                require(art.join(v).is_file(), "封面无效")?;
            }
            "title" | "author" | "pub" | "date" | "isbn" | "summary" | "source" | "cat"
            | "series" => (),
            _ => return Err("无效操作".into()),
        }
        let name = match language {
            Some(code) => format!("{code}:{field}"),
            None => name.clone(),
        };
        values.push((name, v));
    }

    ensure(books)?;
    if action != "fill" {
        backup(books, "Metadata")?;
    }
    let mut db = connect(&checked_database(books)?, true)?;
    let tx = db.transaction()?;
    if action == "reset" {
        if let Some(code) = language {
            tx.execute(
                "DELETE FROM overrides WHERE work=? AND field GLOB ?",
                params![wid, format!("{code}:*")],
            )?;
        } else {
            tx.execute(
                "DELETE FROM overrides WHERE work=? AND instr(field,':')=0",
                [wid],
            )?;
        }
    } else {
        let layer = if action == "edit" { "manual" } else { "auto" };
        let mut upsert = tx.prepare(
            "INSERT INTO overrides VALUES(?,?,?,?,?) ON CONFLICT(work,layer,field)
            DO UPDATE SET base=excluded.base,value=excluded.value",
        )?;
        for (key, value) in values {
            upsert.execute(params![wid, title, layer, key, value])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_reindex_preserves_previous_fingerprints() -> Result<()> {
        let tmp = crate::test_home()?;
        let books = tmp.path().join("Books");
        fs::create_dir(&books)?;
        ensure(&books)?;
        let before = HashMap::from([("old".to_string(), "digest".to_string())]);
        remember(&books, &before)?;
        let db = connect(&database(&books), true)?;
        db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON fingerprints BEGIN SELECT RAISE(ABORT,'blocked'); END;")?;
        assert!(write_fingerprints(&books, &before, true).is_err());
        assert_eq!(fingerprints(&books)?, before);
        write_fingerprints(&books, &HashMap::new(), true)?;
        assert!(fingerprints(&books)?.is_empty());
        Ok(())
    }

    fn edition(n: i64) -> Value {
        json!({"id":7,"work":"星辰","version":n,"language":"中文",
            "file":format!("丛书/星辰/v{n}.epub"), "sha256":format!("{n:064x}")})
    }

    #[test]
    fn migrate_publish_and_check_versions_without_losing_attributes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let books = tmp.path().canonicalize()?.join("Books");
        let export = paths::index_path(&books);
        fs::create_dir_all(export.parent().unwrap())?;
        let mut trash = edition(1);
        trash["trashID"] = json!("a".repeat(32));
        let plan = json!({"layout":2,"custom":"保留","extra":[{"id":7,"title":"星辰"}],
            "editions":[edition(1),edition(2)],"trash":[trash]});
        let raw = format!("{plan}\n");
        fs::write(&export, &raw)?;
        synchronize(&books)?;
        assert_eq!(read_plan(&books)?, plan);
        assert_eq!(published_hash(&books)?, hash(raw.as_bytes()));
        let saved = fs::read_dir(tmp.path().join("Backups"))?
            .next()
            .unwrap()?
            .path();
        assert_eq!(fs::read_to_string(saved.join("index.json"))?, raw);

        let staged = tmp.path().join("staged");
        let mut next = plan.clone();
        next["editions"] = json!([edition(2), edition(1)]);
        storage::save(&staged, &next)?;
        let expected = paths::checksum(&staged)?;
        publish(&books, &staged)?;
        assert_eq!(read_plan(&books)?, next);
        assert_eq!(published_hash(&books)?, expected);
        assert_eq!(paths::checksum(&export)?, expected);

        for key in ["file", "version", "sha256"] {
            let mut bad = next.clone();
            bad["editions"][0][key] = next["editions"][1][key].clone();
            storage::save(&staged, &bad)?;
            assert!(publish(&books, &staged).is_err(), "{key}");
            assert_eq!(read_plan(&books)?, next);
            assert_eq!(paths::checksum(&export)?, expected);
        }
        Ok(())
    }

    #[test]
    fn recover_diverged_export_and_keep_backups_and_fingerprints() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let books = tmp.path().canonicalize()?.join("Books");
        ensure(&books)?;
        let export = paths::index_path(&books);
        let expected = read_plan(&books)?;
        let sha = "b".repeat(64);
        let cache = HashMap::from([(sha.clone(), "c".repeat(64))]);
        remember(&books, &cache)?;
        connect(&database(&books), true)?
            .execute("INSERT INTO fingerprints VALUES('old',0,'skip')", [])?;
        assert_eq!(fingerprints(&books)?, cache);

        let mut shelf = Connection::open(tmp.path().join("library.sqlite"))?;
        shelf.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE shelf(kind TEXT); INSERT INTO shelf VALUES('books');")?;
        let tx = shelf.transaction()?;
        tx.execute("INSERT INTO shelf VALUES('uncommitted')", [])?;
        fs::write(tmp.path().join("downloads.json"), b"[]")?;
        let staged = tmp.path().join("staged");
        storage::save(&staged, &json!({"extra":[], "editions":[edition(1)]}))?;
        fs::write(&export, b"interrupted")?;
        assert!(publish(&books, &staged).is_err());
        assert_eq!(fs::read(&export)?, b"interrupted");
        synchronize(&books)?;
        assert_eq!(read_json(&export)?, expected);
        assert_eq!(paths::checksum(&export)?, published_hash(&books)?);
        let saved = fs::read_dir(tmp.path().join("Backups"))?
            .next()
            .unwrap()?
            .path();
        assert_eq!(fs::read(saved.join("index.json"))?, b"interrupted");
        assert_eq!(fs::read(saved.join("downloads.json"))?, b"[]");
        let backup_db = connect(&saved.join("collection.sqlite").canonicalize()?, false)?;
        assert_eq!(plan_from_db(&backup_db)?, expected);
        let count: i64 = crate::ro(&saved.join("library.sqlite").canonicalize()?)?.query_row(
            "SELECT count(*) FROM shelf",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        drop(tx);
        fs::remove_file(&export)?;
        synchronize(&books)?;
        assert_eq!(read_json(&export)?, expected);
        publish(&books, &staged)?;
        assert_eq!(fingerprints(&books)?, cache);
        let dir = backup(&books, "Import")?;
        assert!(regex::Regex::new(r"^Import-\d{8}-\d{6}-\d{6}$")?
            .is_match(dir.file_name().unwrap().to_str().unwrap()));
        Ok(())
    }

    #[test]
    fn first_failed_import_and_commit_failure_leave_no_uncommitted_export() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let books = tmp.path().canonicalize()?.join("Books");
        let staged = tmp.path().join("staged");
        let export = paths::index_path(&books);
        fs::create_dir_all(export.parent().unwrap())?;
        storage::save(&staged, &json!({"extra":[{"id":1},{"id":1}],"editions":[]}))?;
        assert!(publish(&books, &staged).is_err());
        assert!(!database(&books).exists() && !export.exists());
        let original = b"{\"extra\": [], \"editions\": [],\"layout\": 2}\n";
        fs::write(&export, original)?;
        synchronize(&books)?;
        let expected = read_plan(&books)?;
        // Force COMMIT itself to fail after the rename, not merely an INSERT.
        connect(&database(&books), true)?.execute_batch("
            CREATE TABLE deferred_error(id INTEGER REFERENCES local_works(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_after_rename AFTER INSERT ON editions
            BEGIN INSERT INTO deferred_error VALUES(99); END;")?;
        storage::save(&staged, &json!({"extra":[], "editions":[edition(1)]}))?;
        assert!(publish(&books, &staged).is_err());
        assert!(!staged.exists());
        assert_eq!(fs::read(&export)?, original);
        assert_eq!(read_json(&export)?, expected);
        assert_eq!(read_plan(&books)?, expected);
        assert_eq!(paths::checksum(&export)?, published_hash(&books)?);
        Ok(())
    }

    #[test]
    fn metadata_keeps_translation_keys_and_edit_layers_separate() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = &tmp.path().canonicalize()?;
        let books = home.join("Books");
        crate::packages::open(home)?;
        crate::packages::rebuild(
            home,
            &[json!({"id":7, "title":"Sky", "series":"Galaxy","lang":"eng"})],
        )?;
        let apply = |action: &str, code: &str, fields: Value| {
            metadata(
                home,
                &json!({"workID":7,"metadata":action,"editionCode":code,"fields":fields}),
            )
        };
        for fields in [
            json!({"year":"2025"}),
            json!({"pages":"-1"}),
            json!({"cover":"../a.jpg"}),
            json!({"title":" "}),
            json!({"summary":"中".repeat(16001)}),
        ] {
            assert!(apply("edit", "chi", fields).is_err());
        }
        assert!(apply("edit", "bad", json!({})).is_err());
        apply("fill", "eng", json!({"title":"Galaxy #2: Far"}))?;
        apply("edit", "eng", json!({"title":"Near"}))?;
        apply("edit", "chi", json!({"title":"银河"}))?;
        let rows = || -> Result<Vec<(String, String, String)>> {
            let db = connect(&database(&books), false)?;
            let mut q = db.prepare("SELECT layer,field,value FROM overrides WHERE work=7 AND base='Sky' ORDER BY layer,field")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let data = rows()?;
        assert_eq!(data.len(), 3);
        assert_eq!(data[0].2, "Far");
        assert_eq!(data[1].1, "chi:title");
        assert_eq!(data[2].2, "Near");
        apply("reset", "eng", json!({}))?;
        assert_eq!(rows()?, [data[1].clone()]);
        apply("reset", "chi", json!({}))?;
        assert!(rows()?.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuse_redirected_database_or_index_and_unknown_schema() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let books = tmp.path().canonicalize()?.join("Books");
        let db = database(&books);
        let target = tmp.path().join("missing");
        assert!(connect(&db, true).is_err() && !db.exists());
        fs::create_dir_all(db.parent().unwrap())?;
        for linked in [db.clone(), paths::index_path(&books)] {
            std::os::unix::fs::symlink(&target, &linked)?;
            assert!(synchronize(&books).is_err() && ensure(&books).is_err());
            assert!(!target.exists());
            fs::remove_file(linked)?;
        }
        ensure(&books)?;
        connect(&db, true)?.pragma_update(None, "user_version", VERSION + 1)?;
        assert!(read_plan(&books).is_err());
        assert!(published_hash(&books).is_err());
        Ok(())
    }
}
