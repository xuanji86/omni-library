use super::*;
use rusqlite::TransactionBehavior;
use std::collections::{HashMap, HashSet};

fn selected(a: &Value, key: &str) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut ids = vec![];
    for v in a[key].as_array().ok_or("请选择条目")? {
        let s = v.as_str().ok_or("无效条目")?;
        require(valid_id(s) && seen.insert(s), "无效或重复的条目")?;
        ids.push(s.to_string());
    }
    require(!ids.is_empty(), "请选择条目")?;
    Ok(ids)
}
fn strings(db: &Connection, sql: &str, id: &str) -> Result<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
fn remove_asset(db: &Connection, id: &str) -> Result<()> {
    // Keep content-addressed bytes until a separate, explicit cleanup.
    db.execute("INSERT OR IGNORE INTO detached(sha,ext,bytes,hidden) SELECT sha,ext,bytes,EXISTS(SELECT 1 FROM hidden_libraries WHERE library=assets.library) FROM assets WHERE id=? AND local_path IS NULL",[id])?;
    db.execute("DELETE FROM audio_cursor WHERE asset=?", [id])?;
    require(
        db.execute("DELETE FROM assets WHERE id=?", [id])? == 1,
        "文件版本已变化",
    )?;
    Ok(())
}
fn remove_work(db: &Connection, id: &str) -> Result<()> {
    for file in strings(db, "SELECT id FROM assets WHERE work=?", id)? {
        remove_asset(db, &file)?
    }
    db.execute("DELETE FROM audio_chapters WHERE book=?", [id])?;
    db.execute("DELETE FROM works WHERE id=?", [id])?;
    Ok(())
}
fn trim(db: &Connection, book: &str) -> Result<()> {
    db.execute("DELETE FROM audio_chapters WHERE book=? AND NOT EXISTS(SELECT 1 FROM assets WHERE chapter=audio_chapters.id)",[book])?;
    db.execute(
        "DELETE FROM works WHERE id=? AND NOT EXISTS(SELECT 1 FROM assets WHERE work=works.id)",
        [book],
    )?;
    Ok(())
}
fn copy_work(db: &Connection, src: &str, dst: &str) -> Result<String> {
    let work = token();
    db.execute("INSERT INTO works SELECT ?,?,title,creator,collection,year,season,number,cover,star,archived FROM works WHERE id=?",params![work,dst,src])?;
    for (table, cols) in [
        ("movie_details", "metadata"),
        ("movie_tags", "labels"),
        ("movie_covers", "wide,poster"),
    ] {
        db.execute(
            &format!("INSERT INTO {table} SELECT ?,{cols} FROM {table} WHERE work=?"),
            params![work, src],
        )?;
    }
    let mut chapters = HashMap::new();
    for old in strings(
        db,
        "SELECT id FROM audio_chapters WHERE book=? ORDER BY number,rowid",
        src,
    )? {
        let new = token();
        db.execute("INSERT INTO audio_chapters SELECT ?,?,title,number,cover,star,year FROM audio_chapters WHERE id=?",params![new,work,old])?;
        chapters.insert(old, new);
    }
    for old in strings(db, "SELECT id FROM assets WHERE work=? ORDER BY rowid", src)? {
        let asset = token();
        let chapter: Option<String> =
            db.query_row("SELECT chapter FROM assets WHERE id=?", [&old], |r| {
                r.get(0)
            })?;
        let chapter = chapter
            .map(|id| chapters.get(&id).ok_or("章节不存在"))
            .transpose()?;
        db.execute("INSERT INTO assets(id,work,library,label,ext,bytes,sha,local_path,position,chapter) SELECT ?,?,?,label,ext,bytes,sha,local_path,position,? FROM assets WHERE id=?",params![asset,work,dst,chapter,old])?;
        db.execute(
            "INSERT INTO subtitles SELECT ?,file,title,manual FROM subtitles WHERE asset=?",
            params![asset, old],
        )?;
        db.execute(
            "INSERT INTO preferred SELECT ? FROM preferred WHERE asset=?",
            params![asset, old],
        )?;
        db.execute(
            "INSERT INTO audio_cursor SELECT ?,?,finished FROM audio_cursor WHERE asset=?",
            params![work, asset, old],
        )?;
    }
    Ok(work)
}
fn chapters(db: &Connection, book: &str, a: &Value, cmd: &str) -> Result<Option<String>> {
    let ids = selected(a, "chapters")?;
    let original = strings(
        db,
        "SELECT id FROM audio_chapters WHERE book=? ORDER BY number,rowid",
        book,
    )?;
    let owned: HashSet<_> = original.iter().collect();
    require(
        ids.iter().all(|id| owned.contains(id)),
        "章节已变化，请刷新",
    )?;
    match cmd {
        "chapters" => {
            require(
                ids.len() == original.len() && a["before"] == json!(original),
                "章节列表已变化，请刷新",
            )?;
            // IDs alone cannot reveal a retitled or renumbered chapter, and rows
            // overwrite every one. 0.4.9 clients do not send the content they read.
            if let Some(expected) = a.get("expected") {
                let actual = db
                    .prepare("SELECT id,number,title FROM audio_chapters WHERE book=? ORDER BY number,rowid")?
                    .query_map([book], |r| {
                        Ok(json!({"id":r.get::<_,String>(0)?,"number":r.get::<_,i64>(1)?,"title":r.get::<_,String>(2)?}))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                require(*expected == json!(actual), "章节内容已变化，请刷新")?;
            }
            let rows = a["rows"].as_array().ok_or("缺少章节信息")?;
            require(rows.len() == ids.len(), "章节数不符")?;
            let mut update =
                db.prepare("UPDATE audio_chapters SET title=?,number=? WHERE id=? AND book=?")?;
            for (id, row) in ids.iter().zip(rows) {
                let number = row["number"]
                    .as_u64()
                    .filter(|x| *x <= 999999)
                    .ok_or("章节编号无效")?;
                update.execute(params![name(arg(row, "title")?)?, number, id, book])?;
            }
        }
        "split" => {
            require(ids.len() < original.len(), "拆分后原书至少保留一章")?;
            let new = token();
            db.execute("INSERT INTO works SELECT ?,library,?,creator,'',year,NULL,NULL,cover,star,0 FROM works WHERE id=?",params![new,name(arg(a,"title")?)?,book])?;
            for id in ids {
                db.execute("UPDATE audio_cursor SET book=? WHERE book=? AND asset IN(SELECT id FROM assets WHERE chapter=?)",params![new,book,id])?;
                db.execute(
                    "UPDATE audio_chapters SET book=? WHERE id=?",
                    params![new, id],
                )?;
                db.execute("UPDATE assets SET work=? WHERE chapter=?", params![new, id])?;
            }
            return Ok(Some(new));
        }
        "removeChapters" => {
            for c in ids {
                for id in strings(db, "SELECT id FROM assets WHERE chapter=?", &c)? {
                    remove_asset(db, &id)?
                }
            }
            trim(db, book)?;
        }
        _ => return Err("不支持的章节操作".into()),
    }
    Ok(None)
}
fn merge(db: &Connection, ids: &[String]) -> Result<()> {
    require(ids.len() > 1, "请至少选择两本书")?;
    let first = &ids[0];
    let mut number = 0;
    for book in ids {
        for id in strings(
            db,
            "SELECT id FROM audio_chapters WHERE book=? ORDER BY number,rowid",
            book,
        )? {
            number += 1;
            db.execute(
                "UPDATE audio_chapters SET book=?,number=? WHERE id=?",
                params![first, number, id],
            )?;
        }
        if book != first {
            db.execute(
                "UPDATE works SET star=max(star,(SELECT star FROM works WHERE id=?)) WHERE id=?",
                params![book, first],
            )?;
            db.execute(
                "UPDATE assets SET work=? WHERE work=?",
                params![first, book],
            )?;
            db.execute(
                "UPDATE OR IGNORE audio_cursor SET book=? WHERE book=?",
                params![first, book],
            )?;
            db.execute("DELETE FROM audio_cursor WHERE book=?", [book])?;
            db.execute("DELETE FROM works WHERE id=?", [book])?;
        }
    }
    Ok(())
}
pub(super) fn manage(rt: &Runtime, a: &Value) -> Result<Value> {
    let lib = arg(a, "shelf")?;
    let cmd = arg(a, "cmd")?;
    let mut conn = db(&rt.home)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let epoch = rt.access.epoch();
    ensure_visible(rt, &tx, lib)?;
    let kind: String = tx.query_row(
        "SELECT kind FROM libraries WHERE id=? AND (NOT archived OR ?='deleteShelf')",
        params![lib, cmd],
        |r| r.get(0),
    )?;
    require(kind != "index" && lib != "main", "请使用主书架或订阅管理")?;
    require(
        cmd == "deleteShelf" || !bundle::is_catalog(&tx, lib)?,
        "请使用影视数据包管理目录子库",
    )?;
    let ids = if cmd == "deleteShelf" {
        strings(&tx, "SELECT id FROM works WHERE library=?", lib)?
    } else {
        selected(a, "ids")?
    };
    for id in &ids {
        require(tx.query_row("SELECT EXISTS(SELECT 1 FROM works WHERE id=? AND library=? AND (NOT archived OR ? IN ('deleteShelf','remove','restore')))",params![id,lib,cmd],|r|r.get(0))?,"作品不存在或已归档")?;
    }
    let first = ids.first().map(String::as_str).unwrap_or("");
    if matches!(
        cmd,
        "finish" | "chapters" | "merge" | "split" | "removeChapters"
    ) {
        require(kind == "audiobook", "仅适用于有声书")?
    }
    let mut created = vec![];
    match cmd {
        "deleteShelf" => {
            require(a["confirm"] == true, "请确认删除子库")?;
            for work in &ids {
                remove_work(&tx, work)?
            }
            tx.execute("DELETE FROM publishing WHERE library=?", [lib])?;
            tx.execute("DELETE FROM libraries WHERE id=?", [lib])?;
        }
        "remove" => {
            for work in &ids {
                remove_work(&tx, work)?
            }
        }
        "archive" | "restore" | "star" => {
            for work in &ids {
                if cmd == "star" {
                    tx.execute(
                        "UPDATE works SET star=? WHERE id=?",
                        params![a["value"].as_bool().ok_or("缺少收藏状态")?, work],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE works SET archived=? WHERE id=?",
                        params![cmd == "archive", work],
                    )?;
                }
            }
        }
        "edit" => {
            for work in &ids {
                for key in ["creator", "collection", "year"] {
                    if let Some(v) = a.get(key) {
                        if key == "year" {
                            let year = if v.is_null() {
                                None
                            } else {
                                Some(v.as_u64().filter(|y| *y <= 9999).ok_or("年份无效")?)
                            };
                            tx.execute("UPDATE works SET year=? WHERE id=?", params![year, work])?;
                        } else {
                            require(
                                key != "collection" || kind != "audiobook",
                                "请在章节管理中操作",
                            )?;
                            tx.execute(
                                &format!("UPDATE works SET {key}=? WHERE id=?"),
                                params![clean(v.as_str().ok_or("无效文本")?)?, work],
                            )?;
                        }
                    }
                }
                tags(&tx, &kind, work, a)?;
            }
        }
        "move" | "copy" => {
            let dest = arg(a, "target")?;
            ensure_visible(rt, &tx, dest)?;
            require(
                dest != lib && !bundle::is_catalog(&tx, dest)? && library_kind(&tx, dest)? == kind,
                "请选择其他同类型子库",
            )?;
            tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
            for work in &ids {
                require(!tx.query_row("SELECT EXISTS(SELECT 1 FROM assets x JOIN assets y ON x.sha=y.sha WHERE x.work=? AND y.library=?)",params![work,dest],|r|r.get::<_,bool>(0))?,"目标库已有相同文件，本批未写入")?;
                if cmd == "copy" {
                    created.push(copy_work(&tx, work, dest)?)
                } else {
                    tx.execute("UPDATE works SET library=? WHERE id=?", params![dest, work])?;
                    tx.execute(
                        "UPDATE assets SET library=? WHERE work=?",
                        params![dest, work],
                    )?;
                }
            }
        }
        "preferred" | "removeVersion" | "renameVersion" => {
            let file = arg(a, "asset")?;
            require(
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM assets WHERE id=? AND work=?)",
                    params![file, first],
                    |r| r.get(0),
                )?,
                "版本已变更",
            )?;
            if cmd == "removeVersion" {
                remove_asset(&tx, file)?;
                trim(&tx, first)?
            } else if cmd == "renameVersion" {
                tx.execute(
                    "UPDATE assets SET label=? WHERE id=?",
                    params![clean(a["label"].as_str().unwrap_or(""))?, file],
                )?;
            } else {
                tx.execute("DELETE FROM preferred WHERE asset IN(SELECT id FROM assets WHERE work=? AND chapter IS (SELECT chapter FROM assets WHERE id=?))",params![first,file])?;
                tx.execute("INSERT INTO preferred VALUES(?)", [file])?;
                tx.execute("UPDATE audio_cursor SET asset=? WHERE book=? AND asset IN(SELECT id FROM assets WHERE chapter=(SELECT chapter FROM assets WHERE id=?))",params![file,first,file])?;
            }
        }
        "merge" => merge(&tx, &ids)?,
        "split" | "chapters" | "removeChapters" => created.extend(chapters(&tx, first, a, cmd)?),
        "reset" | "finish" => {
            for work in &ids {
                tx.execute("UPDATE assets SET position=0 WHERE work=?", [work])?;
                tx.execute("DELETE FROM audio_cursor WHERE book=?", [work])?;
                if cmd == "finish" {
                    tx.execute("INSERT INTO audio_cursor SELECT ?,a.id,1 FROM assets a JOIN audio_chapters c ON a.chapter=c.id WHERE a.work=? ORDER BY c.number DESC,c.rowid DESC LIMIT 1",params![work,work])?;
                }
            }
        }
        _ => return Err("未知管理操作".into()),
    }
    require(epoch == rt.access.epoch(), LOCKED)?;
    tx.commit()?;
    Ok(json!({"created":created}))
}

fn external(rt: &Runtime, p: &Path) -> Result<PathBuf> {
    require(p.is_absolute() && !p.is_symlink(), "请选择实际路径")?;
    let path = p.canonicalize()?;
    require(
        !path.starts_with(&rt.root) && !path.starts_with(&rt.legacy),
        "不能选择库内目录",
    )?;
    Ok(path)
}
fn detached(db: &Connection, rt: &Runtime) -> Result<Value> {
    let mut q=db.prepare("SELECT sha,ext,bytes FROM detached d WHERE (? OR NOT hidden) AND NOT EXISTS(SELECT 1 FROM assets a WHERE a.sha=d.sha AND a.ext=d.ext AND a.local_path IS NULL)")?;
    let mut rows = q.query([rt.access.unlocked()])?;
    let mut files = vec![];
    while let Some(r) = rows.next()? {
        let sha: String = r.get(0)?;
        let ext: String = r.get(1)?;
        let key = format!("{sha}.{ext}");
        if rt.home.join("Media").join(&key).is_file() {
            files.push(json!({"key":key,"bytes":r.get::<_,u64>(2)?}))
        }
    }
    Ok(json!(files))
}
// Never accept an arbitrary path from the UI. Check the last link and hash
// under the same writer lock that protects reimport and cross-shelf copies.
pub fn trash_copy(rt: &Runtime, key: &str, trash: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    require(
        !rt.home.join(".paired").exists(),
        "配对库请使用按需下载管理",
    )?;
    let (sha, ext) = key.split_once('.').ok_or("无效文件")?;
    require(
        sha.len() == 64
            && sha.bytes().all(|c| c.is_ascii_hexdigit())
            && ext.bytes().all(|c| c.is_ascii_alphanumeric()),
        "无效文件",
    )?;
    let mut conn = db(&rt.home)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let epoch = rt.access.epoch();
    require(
        detached(&tx, rt)?
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["key"] == key),
        "文件已被引用或不可清理",
    )?;
    let p = folder(&rt.home)?.join(key);
    paths::check_link(&p)?;
    require(
        p.is_file() && p.canonicalize()? == p && paths::checksum(&p)? == sha,
        "托管副本已经变化",
    )?;
    require(epoch == rt.access.epoch(), LOCKED)?;
    trash(&p)?;
    tx.execute(
        "DELETE FROM detached WHERE sha=? AND ext=?",
        params![sha, ext],
    )?;
    tx.commit()?;
    Ok(())
}
fn convert(rt: &Runtime, conn: &mut Connection, lib: &str, a: &Value) -> Result<Value> {
    let id = arg(a, "asset")?;
    let epoch = rt.access.epoch();
    let (src, _) = local_asset(rt, id)?;
    let (sha, ext, managed): (String, String, bool) = conn.query_row(
        "SELECT sha,ext,local_path IS NULL FROM assets WHERE id=? AND library=?",
        params![id, lib],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    require(a["copy"] == !managed, "文件状态已改变")?;
    let to = if managed {
        let dest = Path::new(arg(a, "path")?);
        require(
            dest.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(&ext)),
            "输出格式必须保持不变",
        )?;
        external(rt, dest.parent().ok_or("请选择输出目录")?)?
            .join(dest.file_name().ok_or("无效文件名")?)
    } else {
        folder(&rt.home)?.join(format!("{sha}.{ext}"))
    };
    paths::check_link(&to)?;
    let mut tmp = tempfile::NamedTempFile::new_in(to.parent().ok_or("无效目录")?)?;
    std::io::copy(&mut fs::File::open(&src)?, &mut tmp)?;
    tmp.as_file().sync_all()?;
    require(paths::checksum(tmp.path())? == sha, "原件与入库记录不符")?;
    let tracks = if !managed && matches!(library_kind(conn, lib)?.as_str(), "movie" | "episode") {
        subtitles::tracks(rt, id)?
    } else {
        vec![]
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_visible(rt, &tx, lib)?;
    if managed {
        tx.execute("INSERT OR IGNORE INTO detached SELECT sha,ext,bytes,EXISTS(SELECT 1 FROM hidden_libraries WHERE library=assets.library) FROM assets WHERE id=?",[id])?;
    }
    let dest = if managed {
        Some(to.to_str().ok_or("无效文件名")?)
    } else {
        None
    };
    require(tx.execute("UPDATE assets SET local_path=? WHERE id=? AND library=? AND (local_path IS NULL)=? AND sha=?",params![dest,id,lib,managed,sha])?==1,"版本已变化")?;
    if managed {
        tx.execute(
            "UPDATE subtitles SET file=?||file WHERE asset=? AND instr(file,'/')=0",
            params![format!("{}/", folder(&rt.home)?.display()), id],
        )?;
    } else {
        tx.execute(
            "DELETE FROM detached WHERE sha=? AND ext=?",
            params![sha, ext],
        )?;
        tx.execute("DELETE FROM subtitles WHERE asset=?", [id])?;
        for t in tracks {
            if t.path.starts_with(rt.home.join("Media")) {
                tx.execute(
                    "INSERT OR IGNORE INTO subtitles VALUES(?,?,?,1)",
                    params![
                        id,
                        t.path
                            .file_name()
                            .and_then(|f| f.to_str())
                            .ok_or("无效字幕")?,
                        t.title
                    ],
                )?;
            } else {
                subtitles::remember(&tx, rt, id, &t.path, true, true)?;
            }
        }
    }
    require(epoch == rt.access.epoch(), LOCKED)?;
    if !managed && to.exists() {
        require(paths::checksum(&to)? == sha, "托管文件不匹配")?
    } else {
        tmp.persist_noclobber(&to)
            .map_err(|_| "目标已存在或无法保存，不覆盖现有文件")?;
    }
    tx.commit()?;
    Ok(Value::Null)
}
pub(crate) fn local(rt: &Runtime, a: &Value) -> Result<Value> {
    let mut conn = db(&rt.home)?;
    let action = arg(a, "action")?;
    if action == "detached" {
        return detached(&conn, rt);
    }
    let lib = arg(a, "shelf")?;
    ensure_visible(rt, &conn, lib)?;
    let kind = library_kind(&conn, lib)?;
    require(
        !matches!(kind.as_str(), "book" | "index"),
        "请选择影音或漫画子库",
    )?;
    if action == "convert" {
        return convert(rt, &mut conn, lib, a);
    }
    require(
        matches!(action, "audit" | "scan" | "repair"),
        "未知文件操作",
    )?;
    let epoch = rt.access.epoch();
    let mut known = HashSet::new();
    let mut missing = HashMap::new();
    let mut errors = vec![];
    let mut managed = 0u64;
    let mut refs = 0u64;
    {
        let mut q=conn.prepare("SELECT a.id,a.sha,a.ext,a.local_path,a.bytes,w.title,c.title,w.archived FROM assets a JOIN works w ON a.work=w.id LEFT JOIN audio_chapters c ON c.id=a.chapter WHERE a.library=?")?;
        let mut r = q.query([lib])?;
        while let Some(row) = r.next()? {
            let id: String = row.get(0)?;
            let sha: String = row.get(1)?;
            let ext: String = row.get(2)?;
            let path: Option<String> = row.get(3)?;
            let bytes: u64 = row.get(4)?;
            known.insert(sha.clone());
            if let Some(p) = path {
                refs += bytes;
                let file = Path::new(&p);
                if !file
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == bytes)
                    || paths::checksum(file).ok().as_ref() != Some(&sha)
                {
                    let title = row.get::<_, Option<String>>(6)?.unwrap_or(row.get(5)?);
                    errors.push(json!({"id":id,"title":title,"path":p}));
                    missing.insert((sha, ext), (id, p));
                }
            } else {
                managed += bytes;
            }
        }
    }
    let mut add = vec![];
    let mut links = vec![];
    let mut same = 0;
    if action == "scan" {
        let path = external(rt, Path::new(arg(a, "path")?))?;
        require(
            path.is_dir() && !rt.root.starts_with(&path) && !rt.legacy.starts_with(&path),
            "请选择独立的媒体目录",
        )?;
        let files = crate::storage::expand_files(&json!([path]), Some(&kind))?;
        for v in files.as_array().ok_or("无效目录")? {
            let file = Path::new(v.as_str().ok_or("文件名无效")?);
            let sha = paths::checksum(file)?;
            let ext = file
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            if let Some((id, _)) = missing.remove(&(sha.clone(), ext)) {
                links.push(json!({"id":id,"path":file}));
            } else if known.insert(sha) {
                add.push(file.to_owned())
            } else {
                same += 1
            }
        }
    }
    if action == "repair" {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for link in a["links"].as_array().ok_or("无效匹配")? {
            let path = external(rt, Path::new(arg(link, "path")?))?;
            let ext = path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            let sha = paths::checksum(&path)?;
            let (id, old) = missing
                .remove(&(sha, ext))
                .ok_or("文件已变化，请重新扫描")?;
            require(
                link["id"] == id
                    && tx.execute(
                        "UPDATE assets SET local_path=? WHERE id=? AND library=? AND local_path=?",
                        params![path.to_str(), id, lib, old],
                    )? == 1,
                "匹配已变化，未更新",
            )?;
        }
        require(epoch == rt.access.epoch(), LOCKED)?;
        tx.commit()?;
    }
    Ok(
        json!({"missing":errors,"new":add,"links":links,"same":same,"managed":managed,"references":refs,"count":known.len()-add.len()}),
    )
}
