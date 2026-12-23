// Personal library registry. Books keep their original catalog, edits, shelf,
// files and job machinery. A book ID is meaningful only within one library.
mod audiobook;
pub mod bundle;
mod manage;
pub(crate) use manage::local;
pub use manage::trash_copy;
pub mod jav;
pub mod subtitles;
use crate::{paths, require, token, Result, Runtime};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
pub(crate) fn db(home: &Path) -> Result<Connection> {
    let path = home.join("media.sqlite");
    paths::check_link(&path)?;
    let mut db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;
    CREATE TABLE IF NOT EXISTS libraries(id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE,kind TEXT NOT NULL,archived INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS hidden_libraries(library TEXT PRIMARY KEY REFERENCES libraries(id) ON DELETE CASCADE);
    INSERT OR IGNORE INTO libraries(id,name,kind) VALUES ('main','我的媒体库','book');
    CREATE TABLE IF NOT EXISTS works(id TEXT PRIMARY KEY, library TEXT NOT NULL REFERENCES libraries, title TEXT NOT NULL,creator TEXT NOT NULL, collection TEXT NOT NULL,year INTEGER,season INTEGER,number INTEGER,cover TEXT,star INTEGER NOT NULL DEFAULT 0,archived INTEGER NOT NULL DEFAULT 0,UNIQUE(id,library));
    CREATE TABLE IF NOT EXISTS media_catalogs(library TEXT PRIMARY KEY REFERENCES libraries ON DELETE CASCADE,source TEXT NOT NULL,peer TEXT NOT NULL,revision TEXT NOT NULL,previous TEXT,UNIQUE(source,peer));
    CREATE TABLE IF NOT EXISTS media_catalog_rows(work TEXT PRIMARY KEY REFERENCES works ON DELETE CASCADE,original TEXT NOT NULL,missing INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS actor_profiles(library TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,actor TEXT NOT NULL,profile TEXT NOT NULL,PRIMARY KEY(library,actor));
    CREATE TABLE IF NOT EXISTS movie_tags(work TEXT PRIMARY KEY REFERENCES works(id) ON DELETE CASCADE,labels TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS movie_covers(work TEXT PRIMARY KEY REFERENCES works(id) ON DELETE CASCADE, wide TEXT NOT NULL, poster TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS movie_details(work TEXT PRIMARY KEY REFERENCES works(id) ON DELETE CASCADE, metadata TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS assets(id TEXT PRIMARY KEY,work TEXT NOT NULL,library TEXT NOT NULL, label TEXT NOT NULL,ext TEXT NOT NULL,bytes INTEGER NOT NULL,sha TEXT NOT NULL,local_path TEXT,position INTEGER NOT NULL DEFAULT 0, FOREIGN KEY(work,library) REFERENCES works(id,library),UNIQUE(library,sha));
    CREATE TABLE IF NOT EXISTS subtitles(asset TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,file TEXT NOT NULL,title TEXT NOT NULL,manual INTEGER NOT NULL,PRIMARY KEY(asset,file));
    CREATE INDEX IF NOT EXISTS asset_work ON assets(work);
    CREATE TABLE IF NOT EXISTS subscriptions(id TEXT PRIMARY KEY REFERENCES libraries,seq INTEGER NOT NULL,digest TEXT NOT NULL,url TEXT,paused INTEGER NOT NULL DEFAULT 0,original TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS indexed(library TEXT NOT NULL REFERENCES subscriptions,id TEXT NOT NULL,entry TEXT NOT NULL,PRIMARY KEY(library,id));
    CREATE TABLE IF NOT EXISTS index_stars(library TEXT NOT NULL REFERENCES subscriptions,id TEXT NOT NULL,sha TEXT NOT NULL, PRIMARY KEY(library,id,sha));
    CREATE TABLE IF NOT EXISTS publishing(library TEXT PRIMARY KEY REFERENCES libraries,seq INTEGER NOT NULL,secret BLOB NOT NULL);")?;
    audiobook::migrate(&mut db)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS preferred(asset TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE);
     CREATE TABLE IF NOT EXISTS detached(sha TEXT NOT NULL,ext TEXT NOT NULL,bytes INTEGER NOT NULL,hidden INTEGER NOT NULL,PRIMARY KEY(sha,ext));
     CREATE TRIGGER IF NOT EXISTS live_asset AFTER INSERT ON assets WHEN new.local_path IS NULL BEGIN DELETE FROM detached WHERE sha=new.sha AND ext=new.ext; END;")?;
    Ok(db)
}

pub(crate) fn arg<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "参数不完整".into())
}
pub(crate) fn clean(s: &str) -> Result<&str> {
    let s = s.trim();
    require(
        s.chars().count() <= 256 && !s.chars().any(char::is_control),
        "名称过长或含控制字符",
    )?;
    Ok(s)
}
pub(crate) fn name(s: &str) -> Result<&str> {
    let s = clean(s)?;
    require(!s.is_empty(), "名称不能为空")?;
    Ok(s)
}
pub fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
pub(crate) fn require_book(home: &Path, id: &str) -> Result<()> {
    require(
        db(home)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM libraries WHERE id=? AND kind='book')",
            [id],
            |r| r.get(0),
        )?,
        "找不到媒体库",
    )
}
const LOCKED: &str = "请先解锁隐藏媒体库";
pub(crate) fn ensure_visible(rt: &Runtime, db: &Connection, id: &str) -> Result<()> {
    if !rt.access.unlocked() {
        let hidden: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM hidden_libraries WHERE library=?)",
            [id],
            |r| r.get(0),
        )?;
        require(!hidden, LOCKED)?;
    }
    Ok(())
}
// The old cover command takes only a shared artwork key. A caller must
// not recover a hidden-only poster by replaying that key after locking.
pub(crate) fn check_shared_art(rt: &Runtime, key: &str) -> Result<()> {
    if !key.starts_with("Books/.library/art/") || !rt.home.join("media.sqlite").try_exists()? {
        return Ok(());
    }
    let conn = db(&rt.home)?;
    let only_hidden:bool=conn.query_row("SELECT count(*)>0 AND count(*)=count(h.library) FROM works w LEFT JOIN hidden_libraries h ON h.library=w.library LEFT JOIN movie_covers p ON p.work=w.id WHERE ? IN (w.cover,p.wide,p.poster)",[key],|r|r.get(0))?;
    require(!only_hidden, LOCKED)
}
pub(crate) fn check_cover(rt: &Runtime, id: &str, key: &str) -> Result<()> {
    let db = db(&rt.home)?;
    ensure_visible(rt, &db, id)?;
    require(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM works WHERE library=? AND cover=? AND NOT archived)",
            params![id, key],
            |r| r.get(0),
        )?,
        "无效封面",
    )
}
fn list(db: &Connection, unlocked: bool) -> Result<Value> {
    let mut query=db.prepare("SELECT l.id,name,kind,archived,seq,paused,url IS NOT NULL,h.library IS NOT NULL,c.library IS NOT NULL,c.previous IS NOT NULL,coalesce(c.peer,'')<>'' FROM libraries l LEFT JOIN media_catalogs c ON c.library=l.id LEFT JOIN subscriptions s ON s.id=l.id LEFT JOIN hidden_libraries h ON h.library=l.id WHERE ? OR h.library IS NULL ORDER BY l.rowid")?;
    let rows=query.query_map([unlocked],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"archived":r.get::<_,bool>(3)?,"seq":r.get::<_,Option<i64>>(4)?,"paused":r.get::<_,Option<bool>>(5)?,"online":r.get::<_,bool>(6)?,"hidden":r.get::<_,bool>(7)?,"catalog":r.get::<_,bool>(8)?,"rollback":r.get::<_,bool>(9)?,"pairedCatalog":r.get::<_,bool>(10)?})))?;
    let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    // Old installations store the original default as data. Do not rename user
    // libraries or mask a different shelf already using the new display name.
    if !rows.iter().any(|r| r["name"] == "我的媒体库") {
        if let Some(main) = rows
            .iter_mut()
            .find(|r| r["id"] == "main" && r["name"] == "我的书库")
        {
            main["name"] = json!("我的媒体库");
        }
    }
    Ok(Value::Array(rows))
}
// Build once for older libraries. Only changed cast lists need retokenizing.
fn actor_page(rt: &Runtime, db: &mut Connection, a: &Value) -> Result<Value> {
    fn normalize(s: &str) -> String {
        use unicode_normalization::UnicodeNormalization;
        s.nfkc()
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
    let actor = normalize(arg(a, "actor")?);
    require(
        !actor.is_empty() && actor.chars().count() <= 1024,
        "演员名无效",
    )?;
    let offset = a["offset"].as_u64().unwrap_or(0);
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !tx.table_exists(None, "actor_index")? {
        tx.execute_batch("CREATE TABLE actor_index(name TEXT NOT NULL,work TEXT NOT NULL REFERENCES movie_details(work) ON DELETE CASCADE,PRIMARY KEY(name,work));
        CREATE INDEX actor_work ON actor_index(work);
        CREATE TABLE actor_dirty(work TEXT PRIMARY KEY REFERENCES movie_details(work) ON DELETE CASCADE);
        INSERT INTO actor_dirty SELECT work FROM movie_details;
        CREATE TRIGGER actor_created AFTER INSERT ON movie_details BEGIN INSERT OR IGNORE INTO actor_dirty VALUES(new.work); END;
        CREATE TRIGGER actor_changed AFTER UPDATE OF metadata ON movie_details WHEN NOT EXISTS(SELECT 1 FROM actor_dirty WHERE work=new.work) BEGIN INSERT OR IGNORE INTO actor_dirty VALUES(new.work); END;")?;
    }
    {
        let mut dirty=tx.prepare("SELECT d.work,json_extract(m.metadata,'$.actors') FROM actor_dirty d JOIN movie_details m ON m.work=d.work")?;
        let mut add = tx.prepare("INSERT OR IGNORE INTO actor_index VALUES(?,?)")?;
        let mut remove = tx.prepare("DELETE FROM actor_index WHERE work=?")?;
        let mut rows = dirty.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            remove.execute([&id])?;
            let names: Option<String> = row.get(1)?;
            for s in names
                .unwrap_or_default()
                .split(['、', '，', ',', ';', '；', '|', '\n'])
            {
                let k = normalize(s);
                if !k.is_empty() {
                    add.execute(params![k, id])?;
                }
            }
        }
    }
    tx.execute("DELETE FROM actor_dirty", [])?;
    let unlocked = rt.access.unlocked();
    let libs = list(&tx, unlocked)?;
    let join="FROM actor_index i JOIN works w ON w.id=i.work JOIN libraries l ON l.id=w.library LEFT JOIN hidden_libraries h ON h.library=l.id WHERE i.name=? AND NOT w.archived AND NOT l.archived AND l.kind IN ('movie','episode') AND (? OR h.library IS NULL)";
    let count: i64 = tx.query_row(
        &format!("SELECT count(*) {join}"),
        params![actor, unlocked],
        |r| r.get(0),
    )?;
    let items=tx.prepare(&format!("SELECT w.id,w.library,w.title,w.cover,w.year {join} ORDER BY l.kind DESC,l.rowid,w.rowid DESC LIMIT 100 OFFSET ?"))?.query_map(params![actor,unlocked,offset],|r|Ok(json!({"id":r.get::<_,String>(0)?,"library":r.get::<_,String>(1)?,"title":r.get::<_,String>(2)?,"cover":r.get::<_,Option<String>>(3)?,"year":r.get::<_,Option<i64>>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    tx.commit()?;
    Ok(json!({"items":items,"libraries":libs,"total":count}))
}

pub(crate) fn libraries(rt: &Runtime, a: &Value) -> Result<Value> {
    let mut db = db(&rt.home)?;
    let action = arg(a, "action")?;
    if matches!(action, "rename" | "archive" | "restore") {
        ensure_visible(rt, &db, arg(a, "id")?)?;
    }
    match action {
        "list" => list(&db, rt.access.unlocked()),
        "actor" => actor_page(rt, &mut db, a),
        "visibility" => {
            require(rt.access.unlocked(), LOCKED)?;
            let id = arg(a, "id")?;
            let hide = a["hidden"].as_bool().ok_or("隐藏状态无效")?;
            require(
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM libraries WHERE id=?)",
                    [id],
                    |r| r.get(0),
                )?,
                "媒体库不存在",
            )?;
            if hide {
                db.execute(
                    "INSERT OR IGNORE INTO hidden_libraries(library) VALUES(?)",
                    [id],
                )?;
            } else {
                db.execute("DELETE FROM hidden_libraries WHERE library=?", [id])?;
            }
            Ok(Value::Null)
        }
        "create" | "rename" => {
            let label = name(arg(a, "name")?)?;
            require(label.chars().count() <= 80, "库名最多 80 个字符")?;
            let id = if action == "create" {
                token()
            } else {
                arg(a, "id")?.into()
            };
            require(
                !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM libraries WHERE name=? COLLATE NOCASE AND id<>?)",
                    params![label, id],
                    |r| r.get::<_, bool>(0),
                )?,
                "库名已存在",
            )?;
            if action == "create" {
                let kind = arg(a, "kind")?;
                require(
                    matches!(
                        kind,
                        "book" | "movie" | "episode" | "music" | "audiobook" | "comic"
                    ),
                    "无效媒体类型",
                )?;
                let hide = a
                    .get("hidden")
                    .map_or(Ok(false), |v| v.as_bool().ok_or("隐藏状态无效"))?;
                require(!hide || rt.access.unlocked(), LOCKED)?;
                let tx = db.transaction()?;
                tx.execute(
                    "INSERT INTO libraries(id,name,kind) VALUES (?,?,?)",
                    params![id, label, kind],
                )?;
                if hide {
                    tx.execute("INSERT INTO hidden_libraries(library) VALUES(?)", [&id])?;
                }
                tx.commit()?;
            } else {
                require(
                    db.execute("UPDATE libraries SET name=? WHERE id=?", params![label, id])? == 1,
                    "媒体库不存在",
                )?;
            }
            Ok(json!({"id":id}))
        }
        "archive" | "restore" => {
            let id = arg(a, "id")?;
            require(
                id != "main"
                    && db.execute(
                        "UPDATE libraries SET archived=? WHERE id=?",
                        params![action == "archive", id],
                    )? == 1,
                "主媒体库不能归档",
            )?;
            Ok(Value::Null)
        }
        "overview" => {
            // A type chooser needs counts only. Never bootstrap an unrelated
            // book library, start its download manager, or fetch cover bytes.
            let mut libs = list(&db, rt.access.unlocked())?;
            for lib in libs
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .filter(|l| l["archived"] == false)
            {
                let id = arg(lib, "id")?;
                let n: i64 = match arg(lib, "kind")? {
                    "book" => {
                        let dir = if id == "main" {
                            rt.home.clone()
                        } else {
                            require(valid_id(id), "无效媒体库")?;
                            let base = rt.home.join("Libraries");
                            paths::check_link(&base)?;
                            let dir = base.join(id);
                            paths::check_link(&dir)?;
                            dir
                        };
                        let catalog = dir.join("catalog-local.sqlite");
                        if catalog.try_exists()? {
                            crate::ro(&catalog)?.query_row(
                                "SELECT count(*) FROM works w JOIN series s USING(series_id)",
                                [],
                                |r| r.get(0),
                            )?
                        } else {
                            0
                        }
                    }
                    "index" => {
                        db.query_row("SELECT count(*) FROM indexed WHERE library=?", [id], |r| {
                            r.get(0)
                        })?
                    }
                    _ => db.query_row(
                        "SELECT count(*) FROM works WHERE library=? AND NOT archived",
                        [id],
                        |r| r.get(0),
                    )?,
                };
                lib["count"] = json!(n);
            }
            Ok(json!({"libraries":libs,"items":[]}))
        }
        "browse" => {
            let libs = list(&db, rt.access.unlocked())?;
            let mut all = Vec::new();
            let mut matches = std::collections::HashMap::<String, Vec<Value>>::new();
            for lib in libs
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["archived"] == false)
            {
                if let Some(kind) = a["kind"].as_str().filter(|k| !k.is_empty()) {
                    if lib["kind"] != kind && !(kind == "index" && lib["kind"] == "book") {
                        continue;
                    }
                }
                let id = arg(lib, "id")?;
                match arg(lib, "kind")? {
                    "book" => {
                        let data = rt.request("bootstrap", json!({"library":id}))?;
                        for w in data["works"].as_array().unwrap() {
                            let wid = w["id"].to_string();
                            for edition in w["local"].as_array().ok_or("版本信息无效")? {
                                if let Some(sha) = edition["sha256"].as_str() {
                                    matches
                                        .entry(sha.to_owned())
                                        .or_default()
                                        .push(json!({"id":wid,"library":id}));
                                }
                            }
                            all.push(json!({"id":wid,"library":id,"title":w["displayTitle"],"creator":w["author"].as_str().unwrap_or(""),"collection":w["series"],"year":w["year"],"cover":w["cover"],"star":data["shelf"]["books"][&wid]=="1","search":w["searchable"],"assets":[]}));
                        }
                    }
                    "index" => crate::indexes::items(&db, id, &mut all)?,
                    _ => items(&db, id, &mut all, false)?,
                }
            }
            for item in &mut all {
                if let Some(rows) = item["sha"].as_str().and_then(|sha| matches.get(sha)) {
                    item["matches"] = json!(rows);
                }
            }
            Ok(json!({"libraries":libs,"items":all}))
        }
        _ => Err("未知媒体库操作".into()),
    }
}

fn items(db: &Connection, id: &str, out: &mut Vec<Value>, include_dormant: bool) -> Result<()> {
    let mut works=db.prepare("SELECT w.id,w.title,w.creator,w.collection,w.year,w.season,w.number,w.cover,w.star,w.archived,c.asset,c.finished,m.metadata,
        CASE w.cover WHEN p.wide THEN 'wide' WHEN p.poster THEN 'poster' END,t.labels,json_extract(b.original,'$.versions'),b.missing
        FROM works w LEFT JOIN media_catalog_rows b ON b.work=w.id LEFT JOIN movie_tags t ON t.work=w.id LEFT JOIN movie_covers p ON p.work=w.id LEFT JOIN movie_details m ON w.id=m.work LEFT JOIN audio_cursor c ON w.id=c.book WHERE w.library=? AND (? OR b.work IS NULL OR NOT w.archived) ORDER BY w.rowid DESC")?;
    let mut assets=db.prepare("SELECT a.id,a.label,a.ext,a.bytes,a.sha,a.local_path IS NULL,a.position,c.id,c.title,c.number,p.asset IS NOT NULL
        FROM assets a LEFT JOIN audio_chapters c ON a.chapter=c.id LEFT JOIN preferred p ON p.asset=a.id WHERE a.work=? ORDER BY c.number,c.rowid,(p.asset IS NOT NULL) DESC,a.rowid")?;
    let mut rows = works.query(params![id, include_dormant])?;
    while let Some(r) = rows.next()? {
        let wid: String = r.get(0)?;
        let versions=assets.query_map([&wid],|a|{
            let mut file=json!({"preferred":a.get::<_,bool>(10)?,"id":a.get::<_,String>(0)?,"label":a.get::<_,String>(1)?,"ext":a.get::<_,String>(2)?,"bytes":a.get::<_,u64>(3)?,"sha":a.get::<_,String>(4)?,"managed":a.get::<_,bool>(5)?,"position":a.get::<_,u64>(6)?});
            if let Some(chapter)=a.get::<_,Option<String>>(7)?{
                file["chapter"]=json!(chapter);
                file["chapterTitle"]=json!(a.get::<_,String>(8)?);
                file["chapterNumber"]=json!(a.get::<_,i64>(9)?);
            }
            Ok(file)
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        let details = r
            .get::<_, Option<String>>(12)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;
        let tags = r
            .get::<_, Option<String>>(14)?
            .map(|v| serde_json::from_str::<Vec<String>>(&v))
            .transpose()?
            .unwrap_or_default();
        let catalog: Option<String> = r.get(15)?;
        let versions_meta = catalog
            .map(|v| serde_json::from_str::<Value>(&v))
            .transpose()?;
        out.push(json!({"catalogVersions":versions_meta,"sourceMissing":r.get::<_,Option<bool>>(16)?,"tags":tags,"orientation":r.get::<_,Option<String>>(13)?,"details":details,"library":id,"id":wid,"title":r.get::<_,String>(1)?,"creator":r.get::<_,String>(2)?,"collection":r.get::<_,String>(3)?,"year":r.get::<_,Option<i64>>(4)?,"season":r.get::<_,Option<i64>>(5)?,"number":r.get::<_,Option<i64>>(6)?,"cover":r.get::<_,Option<String>>(7)?,"star":r.get::<_,bool>(8)?,"archived":r.get::<_,bool>(9)?,"resume":r.get::<_,Option<String>>(10)?,"finished":r.get::<_,Option<bool>>(11)?.unwrap_or(false),"assets":versions}));
    }
    Ok(())
}

fn folder(home: &Path) -> Result<PathBuf> {
    let dir = home.join("Media");
    paths::check_link(&dir)?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn supported(kind: &str, ext: &str) -> bool {
    match kind {
        "movie" | "episode" => matches!(ext, "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi"),
        "music" | "audiobook" => matches!(
            ext,
            "mp3" | "flac" | "m4a" | "m4b" | "aac" | "wav" | "ogg" | "opus"
        ),
        "comic" => matches!(ext, "cbz" | "cbr" | "pdf"),
        _ => false,
    }
}
fn check_header(ext: &str, head: &[u8]) -> Result<()> {
    let magic = |b: &[u8]| head.starts_with(b);
    let ok = match ext {
        "pdf" => magic(b"%PDF-"),
        "cbz" => magic(b"PK\x03\x04"),
        "cbr" => magic(b"Rar!\x1a\x07"),
        "flac" => magic(b"fLaC") || magic(b"ID3"),
        "wav" => magic(b"RIFF") && head.get(8..12) == Some(b"WAVE"),
        "avi" => magic(b"RIFF") && head.get(8..12) == Some(b"AVI "),
        "ogg" | "opus" => magic(b"OggS"),
        "mkv" | "webm" => magic(b"\x1aE\xdf\xa3"),
        "mp3" | "aac" => {
            magic(b"ID3") || (head.len() > 2 && head[0] == 255 && head[1] & 0xe0 == 0xe0)
        }
        "mov" | "mp4" | "m4a" | "m4b" | "m4v" => {
            matches!(head.get(4..8), Some(b"ftyp" | b"moov" | b"wide" | b"mdat"))
        }
        _ => false,
    };
    require(ok, "文件头与媒体格式不一致")
}

// User labels have their own table: a scraper can replace movie_details
// without overwriting any manually maintained tag.
fn tags(conn: &Connection, kind: &str, id: &str, a: &Value) -> Result<()> {
    let Some(raw) = a.get("tags") else {
        return Ok(());
    };
    require(matches!(kind, "movie" | "episode"), "仅影片支持自定义标签")?;
    let list = raw.as_array().ok_or("标签格式无效")?;
    require(list.len() <= 128, "单部影片的标签不能超过 128 个")?;
    let mut seen = std::collections::HashSet::new();
    let mut values = vec![];
    for item in list {
        use unicode_normalization::UnicodeNormalization;
        let label = name(item.as_str().ok_or("标签格式无效")?)?;
        require(label.chars().count() <= 64, "每个标签最多 64 个字符")?;
        if seen.insert(label.nfkc().collect::<String>().to_lowercase()) {
            values.push(label)
        }
    }
    if values.is_empty() {
        conn.execute("DELETE FROM movie_tags WHERE work=?", [id])?;
    } else {
        conn.execute("INSERT INTO movie_tags(work,labels) VALUES(?,?) ON CONFLICT(work) DO UPDATE SET labels=excluded.labels",params![id,serde_json::to_string(&values)?])?;
    }
    Ok(())
}

fn metadata(a: &Value) -> Result<Value> {
    let label = |k: &str| clean(a[k].as_str().unwrap_or_default());
    let num = |k: &str, max: u64| -> Result<Option<u64>> {
        if a[k].is_null() {
            return Ok(None);
        }
        Ok(Some(
            a[k].as_u64().filter(|v| *v <= max).ok_or("数值超出范围")?,
        ))
    };
    Ok(
        json!({"title":name(arg(a,"title")?)?,"creator":label("creator")?,"collection":label("collection")?,"year":num("year",9999)?,"season":num("season",9999)?,"number":num("number",999999)?}),
    )
}

fn library_kind(conn: &Connection, id: &str) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT kind FROM libraries WHERE id=? AND archived=0",
            [id],
            |r| r.get(0),
        )
        .map_err(|_| "请先选择可用的媒体库")?)
}

pub(crate) fn import(rt: &Runtime, a: &Value) -> Result<Value> {
    let lib = arg(a, "shelf")?;
    let mut conn = db(&rt.home)?;
    ensure_visible(rt, &conn, lib)?;
    let kind = library_kind(&conn, lib)?;
    require(!bundle::is_catalog(&conn, lib)?, "目录子库不存放原文件")?;
    let source = Path::new(arg(a, "path")?);
    require(
        source.is_absolute() && source.symlink_metadata()?.is_file(),
        "请选择普通文件",
    )?;
    let source = source.canonicalize()?;
    require(
        !source.starts_with(&rt.root) && !source.starts_with(&rt.legacy),
        "不能引用媒体库内部文件",
    )?;
    let ext = source
        .extension()
        .and_then(|v| v.to_str())
        .ok_or("缺少扩展名")?
        .to_ascii_lowercase();
    require(supported(&kind, &ext), "当前媒体库不支持此格式")?;
    let managed = a["copy"] == true;
    let mut src = fs::File::open(&source)?;
    let before = src.metadata()?;
    require(before.len() > 0, "文件为空")?;
    let dir = folder(&rt.home)?;
    let mut stage = if managed {
        Some(tempfile::NamedTempFile::new_in(&dir)?)
    } else {
        None
    };
    let mut state = Sha256::new();
    let mut buf = vec![0; 512 * 1024];
    let mut size = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if size == 0 {
            check_header(&ext, &buf[..n])?;
        }
        state.update(&buf[..n]);
        if let Some(dest) = stage.as_mut() {
            dest.write_all(&buf[..n])?;
        }
        size += n as u64;
    }
    require(
        before.len() == size && before.modified()? == source.metadata()?.modified()?,
        "导入时文件发生变化，请重试",
    )?;
    let sha = crate::hex_digest(state.finalize());
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_visible(rt, &tx, lib)?;
    require(library_kind(&tx, lib)? == kind, "目标库已改变")?;
    use rusqlite::OptionalExtension;
    if let Some(relink) = a["relink"].as_str() {
        require(!managed && tx.execute("UPDATE assets SET local_path=? WHERE id=? AND library=? AND sha=? AND ext=? AND local_path IS NOT NULL",
            params![source.to_str().ok_or("文件路径无效")?,relink,lib,sha,ext])?==1,"重新定位必须选择内容完全相同的原文件")?;
        tx.commit()?;
        return Ok(json!({"status":"linked"}));
    }
    if let Some((id,archived))=tx.query_row("SELECT w.id, w.archived FROM assets a JOIN works w ON w.id=a.work WHERE a.library=? AND sha=?",params![lib,sha],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional()? {
        return Ok(json!({"id":id,"status":"duplicate","archived":archived}))
    }
    let mut chapter = None;
    let wid = if kind == "audiobook" {
        let (book, key) = audiobook::add(&tx, lib, a)?;
        chapter = Some(key);
        book
    } else if let Some(work) = a["work"].as_str() {
        require(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM works WHERE id=? AND library=? AND archived=0)",
                params![work, lib],
                |r| r.get(0),
            )?,
            "作品不属于此库",
        )?;
        work.to_owned()
    } else {
        let w = metadata(a)?;
        let id = token();
        tx.execute("INSERT INTO works(id,library,title,creator,collection,year,season,number) VALUES(?,?,?,?,?,?,?,?)",params![id,lib,w["title"].as_str(),w["creator"].as_str(),w["collection"].as_str(),w["year"].as_i64(),w["season"].as_i64(),w["number"].as_i64()])?;
        id
    };
    if a.get("work").is_none() {
        tags(&tx, &kind, &wid, a)?;
    }
    let local = if managed {
        None
    } else {
        Some(source.to_str().ok_or("请选择 Unicode 文件名")?)
    };
    let label = clean(a["label"].as_str().unwrap_or_default())?;
    let asset = token();
    tx.execute("INSERT INTO assets(id,work,library,label,ext,bytes,sha,local_path,chapter) VALUES(?,?,?,?,?,?,?,?,?)",params![asset,wid,lib,label,ext,size,sha,local,chapter])?;
    if managed && matches!(kind.as_str(), "movie" | "episode") && a["sidecars"] == true {
        subtitles::import(&tx, rt, &asset, &source)?;
    }
    if let Some(file) = stage {
        file.as_file().sync_all()?;
        let dest = dir.join(format!("{sha}.{ext}"));
        paths::check_link(&dest)?;
        if dest.exists() {
            require(paths::checksum(&dest)? == sha, "托管文件校验不一致")?;
        } else {
            file.persist_noclobber(dest)?;
        }
    }
    tx.commit()?;
    Ok(json!({"status":"imported","id":wid,"asset":asset}))
}

pub(crate) fn dispatch(rt: &Runtime, a: &Value) -> Result<Value> {
    if a["action"] == "manage" {
        return manage::manage(rt, a);
    }
    let id = arg(a, "id")?;
    let lib = arg(a, "shelf")?;
    let mut conn = db(&rt.home)?;
    ensure_visible(rt, &conn, lib)?;
    let kind = library_kind(&conn, lib)?;
    if bundle::is_catalog(&conn, lib)? {
        require(
            matches!(arg(a, "action")?, "edit" | "star"),
            "目录子库仅支持编辑信息和收藏",
        )?;
    }
    let n = match arg(a, "action")? {
        "edit" => {
            let w = metadata(a)?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // A CLI metadata patch reads the original row before merging. Check
            // inside the write transaction so another client cannot lose edits.
            if let Some(expected) = a.get("expected") {
                let actual=tx.query_row("SELECT title,creator,collection,year,season,number FROM works WHERE id=? AND library=? AND archived=0",params![id,lib],|r|Ok(json!({
                    "title":r.get::<_,String>(0)?, "creator":r.get::<_,String>(1)?,
                    "collection":r.get::<_,String>(2)?, "year":r.get::<_,Option<i64>>(3)?,
                    "season":r.get::<_,Option<i64>>(4)?, "number":r.get::<_,Option<i64>>(5)?
                })))?;
                require(&actual == expected, "作品已更新，请重新读取后编辑")?;
            }
            let count=tx.execute("UPDATE works SET title=?,creator=?,collection=?,year=?,season=?,number=? WHERE id=? AND library=? AND archived=0",params![w["title"].as_str(),w["creator"].as_str(),w["collection"].as_str(),w["year"].as_i64(),w["season"].as_i64(),w["number"].as_i64(),id,lib])?;
            require(count == 1, "作品不存在或已归档")?;
            tags(&tx, &kind, id, a)?;
            tx.commit()?;
            count
        }
        "art" => {
            let file = arg(a, "cover")?;
            require(
                file.len() == 68
                    && file.ends_with(".jpg")
                    && file[..64].bytes().all(|c| c.is_ascii_hexdigit()),
                "封面无效",
            )?;
            let key = format!("Books/.library/art/{file}");
            crate::storage::confined(&rt.home, &key)?;
            conn.execute(
                "UPDATE works SET cover=? WHERE id=? AND library=?",
                params![key, id, lib],
            )?
        }
        "star" if kind == "index" => {
            let hash = arg(a, "sha")?;
            if a["value"] == true {
                conn.execute("INSERT OR REPLACE INTO index_stars SELECT library,id,? FROM indexed WHERE library=? AND id=? AND json_extract(entry,'$.sha256')=?",params![hash,lib,id,hash])?
            } else {
                conn.execute(
                    "DELETE FROM index_stars WHERE library=? AND id=? AND sha=?",
                    params![lib, id, hash],
                )?
            }
        }
        "star" => conn.execute(
            "UPDATE works SET star=? WHERE id=? AND library=?",
            params![a["value"].as_bool().ok_or("收藏状态无效")?, id, lib],
        )?,
        "archive" | "restore" => conn.execute(
            "UPDATE works SET archived=? WHERE id=? AND library=?",
            params![a["action"] == "archive", id, lib],
        )?,
        "progress" if kind == "audiobook" => return audiobook::progress(&mut conn, lib, id, a),
        "progress" => conn.execute(
            "UPDATE assets SET position=? WHERE id=? AND library=?",
            params![
                a["position"]
                    .as_u64()
                    .filter(|n| *n <= 99_999_999)
                    .ok_or("进度无效")?,
                id,
                lib
            ],
        )?,
        _ => return Err("媒体操作无效".into()),
    };
    require(n == 1, "未找到此库中的记录")?;
    Ok(Value::Null)
}

// Paths never cross the HTTP boundary. A web request cannot read a desktop
// reference, even if somebody copies a desktop database into the server.
pub fn asset(home: &Path, id: &str, allow_reference: bool) -> Result<PathBuf> {
    resolve(home, id, allow_reference, false).map(|(path, _)| path)
}
pub fn local_asset(rt: &Runtime, id: &str) -> Result<(PathBuf, bool)> {
    resolve(&rt.home, id, true, rt.access.unlocked())
}
fn resolve(
    home: &Path,
    id: &str,
    allow_reference: bool,
    unlocked: bool,
) -> Result<(PathBuf, bool)> {
    let conn = db(home)?;
    let (kind,external,sha,ext,bytes,hidden):(String,Option<String>,String,String,u64,bool)=conn.query_row(
        "SELECT l.kind,a.local_path,a.sha,a.ext,a.bytes,EXISTS(SELECT 1 FROM hidden_libraries h WHERE h.library=l.id) FROM assets a JOIN works w ON w.id=a.work JOIN libraries l ON l.id=w.library WHERE a.id=? AND w.archived=0 AND l.archived=0",[id],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).map_err(|_|"媒体已归档或不存在")?;
    require(!hidden || unlocked, LOCKED)?;
    require(
        supported(&kind, &ext) && sha.len() == 64 && sha.bytes().all(|v| v.is_ascii_hexdigit()),
        "无效文件记录",
    )?;
    let path = match external {
        Some(p) if allow_reference => PathBuf::from(p),
        None => folder(home)?.join(format!("{sha}.{ext}")),
        _ => return Err("服务端不能读取本机引用".into()),
    };
    require(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(&ext)),
        "媒体路径无效",
    )?;
    let meta = path.symlink_metadata().map_err(|_| "原文件已移动或离线")?;
    require(
        meta.is_file() && meta.len() == bytes && path.canonicalize()? == path,
        "文件已改变，请重新核对",
    )?;
    let mut head = [0; 16];
    let n = fs::File::open(&path)?.read(&mut head)?;
    check_header(&ext, &head[..n])?;
    Ok((path, hidden))
}

#[cfg(test)]
mod tests;
