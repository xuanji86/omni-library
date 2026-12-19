// A work is one book. Chapters order its recordings; assets with the same
// chapter ID are alternate versions. Existing file IDs and paths never change.
use super::*;
use rusqlite::{OptionalExtension, Transaction};

pub(super) fn migrate(db: &mut Connection) -> Result<()> {
    if db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? != 0 {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? != 0 {
        return Ok(());
    }
    tx.execute_batch("
        CREATE TABLE audio_chapters(
            id TEXT PRIMARY KEY, book TEXT NOT NULL REFERENCES works(id),
            title TEXT NOT NULL, number INTEGER NOT NULL, cover TEXT, star INTEGER NOT NULL DEFAULT 0, year INTEGER
        );
        CREATE INDEX chapter_order ON audio_chapters(book,number);
        ALTER TABLE assets ADD COLUMN chapter TEXT REFERENCES audio_chapters(id);
        CREATE TABLE audio_cursor(
            book TEXT PRIMARY KEY REFERENCES works(id), asset TEXT NOT NULL REFERENCES assets(id), finished INTEGER NOT NULL DEFAULT 0
        );
    ")?;
    // Only group an explicitly named book within one library and narration.
    // An unnamed single file must stay independent even for duplicate titles.
    let mut old = tx.prepare(
        "SELECT w.id,w.library,w.collection,w.creator,w.archived,w.title,w.number
        FROM works w JOIN libraries l ON l.id=w.library WHERE l.kind='audiobook'
        ORDER BY w.number IS NULL,w.number,w.rowid",
    )?;
    let mut groups = std::collections::HashMap::new();
    let mut rows = old.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let collection: String = row.get(2)?;
        let key = (
            row.get::<_, String>(1)?,
            collection.clone(),
            row.get::<_, String>(3)?,
            row.get::<_, bool>(4)?,
            collection.is_empty().then(|| id.clone()),
        );
        let (book, count) = groups.entry(key).or_insert((id.clone(), 0i64));
        *count += 1;
        let number = row.get::<_, Option<i64>>(6)?.unwrap_or(*count);
        tx.execute(
            "INSERT INTO audio_chapters(id,book,title,number,cover,star,year)
            SELECT id,?,title,?,cover,star,year FROM works WHERE id=?",
            params![book.as_str(), number, id],
        )?;
    }
    drop(rows);
    drop(old);
    tx.execute_batch("
        UPDATE assets SET chapter=work, work=(SELECT book FROM audio_chapters WHERE id=assets.work)
        WHERE work IN (SELECT id FROM audio_chapters);
        UPDATE works SET title=coalesce(nullif(collection,''),title),collection='',number=NULL,
            star=(SELECT max(c.star) FROM audio_chapters c WHERE c.book=works.id),
            cover=coalesce(cover,(SELECT c.cover FROM audio_chapters c WHERE c.book=works.id AND c.cover IS NOT NULL ORDER BY c.number LIMIT 1))
        WHERE id IN (SELECT book FROM audio_chapters);
        DELETE FROM works WHERE id IN (SELECT id FROM audio_chapters WHERE id<>book);
        INSERT OR IGNORE INTO audio_cursor(book,asset)
          SELECT a.work,a.id FROM assets a JOIN audio_chapters c ON c.id=a.chapter
          WHERE a.position>0 ORDER BY c.number DESC,a.rowid;
        PRAGMA user_version=1;")?;
    require(
        tx.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none(),
        "有声书关联校验失败",
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn add(tx: &Transaction<'_>, lib: &str, a: &Value) -> Result<(String, String)> {
    if let Some(book) = a["work"].as_str() {
        let chapter = arg(a, "chapter")?;
        require(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM audio_chapters c JOIN works w ON c.book=w.id
          WHERE w.library=? AND w.id=? AND c.id=? AND w.archived=0)",
                params![lib, book, chapter],
                |r| r.get(0),
            )?,
            "请先选择要添加版本的章节",
        )?;
        return Ok((book.into(), chapter.into()));
    }
    let w = metadata(a)?;
    let collection = w["collection"].as_str().unwrap_or_default();
    let title = arg(&w, "title")?;
    let creator = w["creator"].as_str().unwrap_or_default();
    let existing = if let Some(book) = a["appendTo"].as_str() {
        Some(
            tx.query_row(
                "SELECT id FROM works WHERE library=? AND id=? AND archived=0",
                params![lib, book],
                |r| r.get(0),
            )
            .map_err(|_| "有声书不存在")?,
        )
    } else if !collection.is_empty() {
        tx.query_row("SELECT id FROM works WHERE library=? AND title=? AND creator=? AND archived=0 ORDER BY rowid LIMIT 1",
            params![lib,collection,creator],|r|r.get::<_,String>(0)).optional()?
    } else {
        None
    };
    let book = if let Some(book) = existing {
        book
    } else {
        let id = token();
        tx.execute(
            "INSERT INTO works(id,library,title,creator,collection,year) VALUES(?,?,?,?,'',?)",
            params![
                id,
                lib,
                if collection.is_empty() {
                    title
                } else {
                    collection
                },
                creator,
                w["year"].as_i64()
            ],
        )?;
        id
    };
    let number = match w["number"].as_i64() {
        Some(v) => v,
        None => tx.query_row(
            "SELECT coalesce(max(number),0)+1 FROM audio_chapters WHERE book=?",
            [&book],
            |r| r.get(0),
        )?,
    };
    let chapter = token();
    tx.execute(
        "INSERT INTO audio_chapters(id,book,title,number) VALUES(?,?,?,?)",
        params![chapter, book, title, number],
    )?;
    Ok((book, chapter))
}

pub(super) fn progress(conn: &mut Connection, lib: &str, id: &str, a: &Value) -> Result<Value> {
    let position = a["position"]
        .as_u64()
        .filter(|v| *v <= 99_999_999)
        .ok_or("进度无效")?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let book:String=tx.query_row("SELECT a.work FROM assets a JOIN works w ON a.work=w.id WHERE a.id=? AND a.library=? AND w.archived=0 AND a.chapter IS NOT NULL",
        params![id,lib],|r|r.get(0)).map_err(|_|"未找到章节")?;
    let next = a["next"].as_str();
    let finished = a["finished"] == true;
    let target = next.unwrap_or(id);
    require(!(finished && next.is_some()), "进度状态冲突")?;
    if let Some(next) = next {
        // Move the cursor and rewind the destination together, even if the app
        // is closed before the next decoder has finished loading.
        require(
            tx.execute(
                "UPDATE assets SET position=0 WHERE id=? AND work=? AND library=?",
                params![next, book, lib],
            )? == 1,
            "下一章不属于此书",
        )?;
    }
    tx.execute(
        "UPDATE assets SET position=? WHERE id=?",
        params![position, id],
    )?;
    tx.execute("INSERT INTO audio_cursor(book,asset,finished) VALUES(?,?,?) ON CONFLICT(book) DO UPDATE SET asset=excluded.asset,finished=excluded.finished",
        params![book,target,finished])?;
    tx.commit()?;
    Ok(Value::Null)
}
