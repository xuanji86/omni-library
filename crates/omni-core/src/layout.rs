//! Recoverable book moves, replacements, and the one-time flat-folder migration.
use crate::{
    paths::{book_path, check_link, checksum, edition_path, index_path, managed_path, INVALID},
    read_json, require, storage, store, tempdir, Result,
};
use chrono::Local;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tempfile::NamedTempFile;

const CHANGED: &str = "本机文件不可用或已变化";

fn journal(marker: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(marker.parent().ok_or(INVALID)?)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(marker)?;
    Ok(())
}

fn backup_path(home: &Path, name: &str, prefix: &str) -> Result<PathBuf> {
    static STAMP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]{8}-[0-9]{6}-[0-9]{6}$").unwrap());
    require(
        name.strip_prefix(prefix)
            .is_some_and(|suffix| STAMP.is_match(suffix)),
        INVALID,
    )?;
    let root = home.join("Backups");
    check_link(&root)?;
    let path = root.join(name);
    check_link(&path)?;
    Ok(path)
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir(target)?;
    for item in fs::read_dir(source)? {
        let item = item?;
        let path = item.path();
        let copy = target.join(item.file_name());
        check_link(&path)?;
        if item.file_type()?.is_dir() {
            copy_tree(&path, &copy)?;
        } else {
            require(item.file_type()?.is_file(), INVALID)?;
            fs::copy(path, copy)?;
        }
    }
    Ok(())
}

pub fn organize(home: &Path, db: &Connection) -> Result<()> {
    let books = home.join("Books");
    let legacy = books.join("index.json");
    check_link(&books)?;
    check_link(&legacy)?;
    if !legacy.is_file() {
        return Ok(());
    }
    let lib = books.join(".library");
    check_link(&lib)?;
    require(!lib.try_exists()?, INVALID)?;
    let mut plan = read_json(&legacy)?;
    let mut titles = HashMap::new();
    let mut stmt = db.prepare("select work_id,书名,系列,编号 from v_works")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        titles.insert(
            r.get::<_, i64>(0)?,
            (
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ),
        );
    }
    for w in plan["extra"].as_array().ok_or(INVALID)? {
        titles.insert(
            w["id"].as_i64().ok_or(INVALID)?,
            (
                w["title"].as_str().ok_or(INVALID)?.to_owned(),
                w["series"].as_str().ok_or(INVALID)?.to_owned(),
                None,
            ),
        );
    }
    let mut moves = BTreeMap::new();
    let entries = plan["editions"].as_array_mut().ok_or(INVALID)?;
    for i in 0..entries.len() {
        let (earlier, pending) = entries.split_at_mut(i);
        let entry = &mut pending[0];
        let id = entry["id"].as_i64().ok_or(INVALID)?;
        let (work, series, no) = titles.get(&id).ok_or("书目不存在")?;
        let old = entry["file"].as_str().ok_or(INVALID)?;
        require(
            !old.is_empty()
                && !old.starts_with('.')
                && !old.contains(['/', '\\', ':', '\0'])
                && old != "index.json"
                && !moves.contains_key(old)
                && entry["work"].as_str() == Some(work.as_str()),
            INVALID,
        )?;
        let source = books.join(old);
        check_link(&source)?;
        require(
            source.is_file() && entry["sha256"] == checksum(&source)?,
            &format!("本机文件校验失败：{old}"),
        )?;
        let ext = &old[old.rfind('.').ok_or(INVALID)?..];
        let (relative, version) = edition_path(
            earlier,
            id,
            series,
            *no,
            work,
            entry["title"].as_str().ok_or(INVALID)?,
            entry["language"].as_str().ok_or(INVALID)?,
            ext,
            None,
        )?;
        moves.insert(old.to_owned(), relative.clone());
        entry["file"] = json!(relative);
        entry["version"] = json!(version);
        let name = format!("{id}.jpg");
        if books.join(&name).is_file() {
            moves.insert(name.clone(), format!(".library/covers/{name}"));
        }
    }
    plan["layout"] = json!(2);

    // Duplicate even unindexed files into the staging tree, and keep the entire
    // original as the backup. Only a verified complete tree may go live.
    let tmp = tempdir(home)?;
    let stage = tmp.path().join("Books");
    copy_tree(&books, &stage)?;
    fs::create_dir_all(stage.join(".library/covers"))?;
    for (old, new) in &moves {
        let dest = if new.starts_with(".library/covers/") {
            stage.join(new)
        } else {
            book_path(&stage, new)?
        };
        fs::create_dir_all(dest.parent().ok_or(INVALID)?)?;
        require(!dest.try_exists()?, &format!("本机文件名冲突：{new}"))?;
        fs::rename(stage.join(old), &dest)?;
        require(
            checksum(&dest)? == checksum(&books.join(old))?,
            &format!("本机文件校验失败：{old}"),
        )?;
    }
    fs::remove_file(stage.join("index.json"))?;
    storage::save(&stage.join(".library/index.json"), &plan)?;
    let name = format!("Books-{}", Local::now().format("%Y%m%d-%H%M%S-%6f"));
    let backup = backup_path(home, &name, "Books-")?;
    fs::create_dir_all(backup.parent().ok_or(INVALID)?)?;
    fs::create_dir(&backup)?;
    let mut map = fs::File::create(backup.join("路径对照.csv"))?;
    map.write_all(b"\xef\xbb\xbf")?;
    let mut csv = csv::Writer::from_writer(map);
    csv.write_record(["原路径", "新路径"])?;
    for (old, new) in &moves {
        csv.write_record([old, new])?;
    }
    csv.flush()?;
    let history = home.join("downloads.json");
    check_link(&history)?;
    let updated = tmp.path().join("downloads.json");
    if history.try_exists()? {
        fs::copy(&history, backup.join("downloads.json"))?;
        let mut jobs = read_json(&history)?;
        for job in jobs.as_array_mut().ok_or(INVALID)? {
            if let Some(path) = job["localFile"].as_str().and_then(|file| moves.get(file)) {
                job["localFile"] = json!(path);
            }
        }
        storage::save(&updated, &jobs)?;
    }
    let marker = home.join(".books-migration");
    journal(&marker, name.as_bytes())?;
    let result = (|| -> Result<()> {
        fs::rename(&books, backup.join("Books"))?;
        fs::rename(&stage, &books)?;
        if updated.exists() {
            fs::rename(&updated, &history)?;
        }
        fs::remove_file(marker)?;
        Ok(())
    })();
    if result.is_err() {
        recover(home)?;
    }
    result
}

pub fn recover(home: &Path) -> Result<()> {
    let books = home.join("Books");
    finish_replacement(&books)?;
    finish_move(&books)?;
    let marker = home.join(".books-migration");
    check_link(&marker)?;
    if !marker.try_exists()? {
        return Ok(());
    }
    let backup = backup_path(home, &fs::read_to_string(&marker)?, "Books-")?;
    let original = backup.join("Books");
    check_link(&original)?;
    if original.is_dir() {
        // Publish history first. If interrupted again, original still exists and
        // the next launch can repeat both restoration steps.
        let old_history = backup.join("downloads.json");
        check_link(&old_history)?;
        if old_history.try_exists()? {
            let history = home.join("downloads.json");
            check_link(&history)?;
            let stage = tempdir(home)?;
            let file = stage.path().join("downloads.json");
            fs::copy(old_history, &file)?;
            fs::rename(file, history)?;
        }
        if books.try_exists()? {
            let interrupted = backup.join("interrupted");
            check_link(&interrupted)?;
            require(!interrupted.try_exists()?, "中断的媒体库副本已存在")?;
            fs::rename(&books, interrupted)?;
        }
        fs::rename(original, books)?;
    }
    fs::remove_file(marker)?;
    Ok(())
}

fn marker_path(books: &Path, name: &str) -> Result<PathBuf> {
    let lib = books.join(".library");
    let marker = lib.join(name);
    for path in [books, &lib, &marker] {
        check_link(path)?;
    }
    Ok(marker)
}

pub fn finish_replacement(books: &Path) -> Result<()> {
    let marker = marker_path(books, "replace.json")?;
    if !marker.try_exists()? {
        return Ok(());
    }
    let change = read_json(&marker)?;
    let dest = book_path(books, change["file"].as_str().ok_or(INVALID)?)?;
    let active = if store::checked_database(books)?.try_exists()? {
        Some(store::published_hash(books)?)
    } else {
        None
    };
    let plan = store::read_plan(books)?;
    let current = plan["editions"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .find(|e| e["file"] == change["file"])
        .and_then(|e| e["sha256"].as_str())
        .ok_or(CHANGED)?;
    let actual = checksum(&dest)?;
    let previous = change["previous"].as_str().ok_or(INVALID)?;
    let original = change["original"].as_str().ok_or(INVALID)?;
    let new = change["new"].as_str().ok_or(INVALID)?;
    // Repairing an externally changed file B back to its indexed digest A
    // leaves previous == new == A. Only the committed index distinguishes
    // an interrupted swap from a successfully published repair.
    let committed = match (change.get("before"), change.get("after")) {
        (Some(Value::String(before)), Some(Value::String(after))) => {
            require(
                before != after
                    && [before, after].iter().all(|h| {
                        h.len() == 64
                            && h.bytes()
                                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                    }),
                INVALID,
            )?;
            let active = active.ok_or("本机数据库缺失，无法确认替换状态")?;
            require(
                &active == before || &active == after,
                "本机索引已变化，请重新打开媒体库",
            )?;
            &active == after
        }
        (None, None) => {
            // Old journals identify commits by the edition digest. Ambiguous
            // repairs need manual inspection rather than overwriting the file.
            require(
                previous != new || actual != new || original == new,
                "旧版替换记录无法判断提交状态，请检查文件和备份",
            )?;
            current == new && previous != new
        }
        _ => return Err(INVALID.into()),
    };
    if committed {
        require(current == new && actual == new, CHANGED)?;
    } else if current == previous && actual == original {
        // Before the swap, or after rollback but before removing the marker.
    } else {
        require(current == previous && actual == new, CHANGED)?;
        // Restore only our own partial write; preserve external edits.
        let backup = backup_path(
            books.parent().ok_or(INVALID)?,
            change["backup"].as_str().ok_or(INVALID)?,
            "Import-",
        )?
        .join(dest.file_name().ok_or(INVALID)?);
        check_link(&backup)?;
        let tmp = tempdir(marker.parent().ok_or(INVALID)?)?;
        let restored = tmp.path().join("original");
        fs::copy(&backup, &restored)?;
        require(checksum(&restored)? == original, "备份校验失败")?;
        fs::rename(restored, dest)?;
    }
    fs::remove_file(marker)?;
    Ok(())
}

pub fn finish_move(books: &Path) -> Result<()> {
    let marker = marker_path(books, "move.json")?;
    if !marker.try_exists()? {
        return Ok(());
    }
    let change = read_json(&marker)?;
    let active = if store::checked_database(books)?.try_exists()? {
        store::published_hash(books)?
    } else {
        let path = index_path(books);
        check_link(&path)?;
        checksum(&path)?
    };
    require(
        change["before"] == active || change["after"] == active,
        "本机索引已变化，请重新打开媒体库",
    )?;
    let mut keep = managed_path(books, &change["old"])?;
    let mut remove = managed_path(books, &change["new"])?;
    if change["after"] == active {
        std::mem::swap(&mut keep, &mut remove);
    }
    require(keep.is_file(), CHANGED)?;
    // Only discard a redundant hard link; a different file at the old path
    // can be an external edit, including one made after a crash.
    if keep != remove && remove.try_exists()? && same_file::is_same_file(&keep, &remove)? {
        fs::remove_file(&remove)?;
        for dir in remove.ancestors().skip(1).take(2) {
            if dir
                .file_name()
                .is_none_or(|s| s.to_string_lossy().starts_with('.'))
                || fs::remove_dir(dir).is_err()
            {
                break;
            }
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

pub fn publish_move(
    books: &Path,
    old: &Value,
    new: &Value,
    staged: &Path,
    rebuild: Option<&mut dyn FnMut() -> Result<()>>,
) -> Result<()> {
    let src = managed_path(books, old)?;
    let dst = managed_path(books, new)?;
    if src == dst {
        return store::publish(books, staged);
    }
    require(!dst.try_exists()?, "本机文件名冲突")?;
    fs::create_dir_all(dst.parent().ok_or(INVALID)?)?;
    let marker = marker_path(books, "move.json")?;
    let index = index_path(books);
    check_link(&index)?;
    check_link(staged)?;
    let before = checksum(&index)?;
    // A stale export is not a usable rollback point. Refuse before creating
    // a move journal that neither published digest could resolve on restart.
    if store::checked_database(books)?.try_exists()? {
        require(
            store::published_hash(books)? == before,
            "本机索引已变化，请重新打开媒体库",
        )?;
    }
    let after = checksum(staged)?;
    require(before != after, "本机索引没有记录版本移动")?;
    let record = json!({"before":before,"after":after,"old":old,"new":new});
    journal(&marker, &serde_json::to_vec(&record)?)?;
    let saved = (|| -> Result<()> {
        fs::hard_link(src, dst)?;
        if let Some(rebuild) = rebuild {
            rebuild()?;
        }
        store::publish(books, staged)
    })();
    finish_move(books)?;
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(home: &Path) -> Result<(PathBuf, Connection)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "create table v_works(work_id,书名,系列,编号);
                          insert into v_works values(1,'Rain','Travel',3)",
        )?;
        let books = home.join("Books");
        fs::create_dir(&books)?;
        let source = books.join("rain.epub");
        fs::write(&source, b"book")?;
        fs::write(books.join("1.jpg"), b"cover")?;
        fs::write(books.join("other.txt"), b"not tracked")?;
        let entry = json!({"id":1,"work":"Rain","language":"英语","title":"Rain","file":"rain.epub","sha256":checksum(&source)?});
        storage::save(
            &books.join("index.json"),
            &json!({"extra":[],"editions":[entry]}),
        )?;
        storage::save(
            &home.join("downloads.json"),
            &json!([{"localFile":"rain.epub"},{"other":true}]),
        )?;
        Ok((books, db))
    }

    #[test]
    fn migrate_then_recover_before_marker_removal() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, db) = legacy(home)?;
        organize(home, &db)?;
        organize(home, &db)?;
        let mapped = "Travel/03 - Rain/Rain [英语] v01.epub";
        assert_eq!(
            read_json(&index_path(&books))?["editions"][0]["file"],
            mapped
        );
        assert_eq!(fs::read(books.join(mapped))?, b"book");
        assert_eq!(fs::read(books.join(".library/covers/1.jpg"))?, b"cover");
        assert_eq!(fs::read(books.join("other.txt"))?, b"not tracked");
        assert_eq!(
            read_json(&home.join("downloads.json"))?[0]["localFile"],
            mapped
        );
        let backup = fs::read_dir(home.join("Backups"))?.next().unwrap()?.path();
        assert!(backup.join("路径对照.csv").is_file());
        assert!(backup.join("Books/rain.epub").is_file());
        fs::write(
            home.join(".books-migration"),
            backup.file_name().unwrap().to_str().unwrap(),
        )?;
        recover(home)?;
        recover(home)?;
        assert!(books.join("rain.epub").is_file());
        assert_eq!(
            read_json(&home.join("downloads.json"))?[0]["localFile"],
            "rain.epub"
        );
        assert!(backup.join("interrupted").join(mapped).is_file());
        Ok(())
    }

    #[test]
    fn never_move_a_modified_legacy_book() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, db) = legacy(home)?;
        fs::write(books.join("rain.epub"), b"modified")?;
        assert!(organize(home, &db).is_err());
        assert!(books.join("index.json").is_file());
        assert!(!home.join(".books-migration").exists());
        fs::write(home.join(".books-migration"), "../outside")?;
        assert!(recover(home).is_err());
        Ok(())
    }

    fn collection(home: &Path) -> Result<(PathBuf, Value)> {
        let books = home.join("Books");
        let path = books.join("A/B/1.epub");
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, b"old")?;
        let old = json!({"id":1,"language":"英语","version":1,"sha256":checksum(&path)?,"file":"A/B/1.epub"});
        fs::create_dir(books.join(".library"))?;
        storage::save(&index_path(&books), &json!({"extra":[],"editions":[old]}))?;
        store::initialize(&books, &fs::read(index_path(&books))?)?;
        Ok((books, old))
    }

    #[test]
    fn failed_rebuild_keeps_original_and_later_move_succeeds() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, old) = collection(home)?;
        let mut new = old.clone();
        new["file"] = json!("A/C/2.epub");
        let staged = home.join("staged.json");
        storage::save(&staged, &json!({"extra":[],"editions":[new]}))?;
        assert!(publish_move(
            &books,
            &old,
            &new,
            &staged,
            Some(&mut || Err("rebuild failed".into()))
        )
        .is_err());
        assert!(managed_path(&books, &old)?.exists());
        assert!(!managed_path(&books, &new)?.exists());
        assert_eq!(store::read_plan(&books)?["editions"][0], old);
        publish_move(&books, &old, &new, &staged, None)?;
        assert!(!managed_path(&books, &old)?.exists());
        assert!(managed_path(&books, &new)?.exists());
        assert_eq!(store::read_plan(&books)?["editions"][0], new);
        Ok(())
    }

    #[test]
    fn stale_export_cannot_leave_a_move_journal() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, old) = collection(home)?;
        let mut new = old.clone();
        new["file"] = json!("A/C/2.epub");
        let staged = home.join("staged.json");
        storage::save(&staged, &json!({"extra":[],"editions":[new]}))?;
        fs::write(index_path(&books), b"changed")?;
        assert!(publish_move(&books, &old, &new, &staged, None).is_err());
        assert!(!books.join(".library/move.json").exists());
        assert!(managed_path(&books, &old)?.is_file());
        assert!(!managed_path(&books, &new)?.exists());
        Ok(())
    }

    #[test]
    fn move_uses_sqlite_not_uncommitted_export() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, old) = collection(home)?;
        let mut new = old.clone();
        new["trashID"] = json!("a".repeat(32));
        let marker = books.join(".library/move.json");
        let src = managed_path(&books, &old)?;
        let dst = managed_path(&books, &new)?;
        fs::create_dir_all(dst.parent().unwrap())?;
        let before = store::published_hash(&books)?;
        let index = index_path(&books);
        storage::save(&index, &json!({"extra":[],"editions":[],"trash":[new]}))?;
        let record = json!({"before":before,"after":checksum(&index)?,"old":old,"new":new});
        storage::save(&marker, &record)?;
        fs::hard_link(&src, &dst)?;
        recover(home)?;
        assert!(src.is_file() && !dst.exists());
        // The first recovery prunes the now-empty Trash folder. Recreate it
        // for the second interruption, as publish_move would before linking.
        assert!(!dst.parent().unwrap().exists());
        fs::create_dir_all(dst.parent().unwrap())?;
        storage::save(&marker, &record)?;
        fs::write(&dst, b"unrelated")?;
        recover(home)?;
        assert_eq!(fs::read(dst)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn rollback_verifies_backup_and_preserves_external_edits() -> Result<()> {
        let temp = crate::test_home()?;
        let home = temp.path();
        let (books, old) = collection(home)?;
        let backup = store::backup(&books, "Import")?;
        let path = managed_path(&books, &old)?;
        let saved = backup.join("1.epub");
        fs::write(&path, b"new")?;
        let marker = books.join(".library/replace.json");
        let change = json!({"file":old["file"],"previous":old["sha256"],"original":old["sha256"],
            "new":checksum(&path)?,"backup":backup.file_name().unwrap().to_str().unwrap()});
        storage::save(&marker, &change)?;
        fs::write(&saved, b"corrupt")?;
        assert!(finish_replacement(&books).is_err());
        assert_eq!(fs::read(&path)?, b"new");
        fs::write(&saved, b"old")?;
        recover(home)?;
        assert_eq!(fs::read(&path)?, b"old");
        assert!(!marker.exists());
        storage::save(&marker, &change)?;
        fs::write(&path, b"external")?;
        assert!(finish_replacement(&books).is_err());
        assert_eq!(fs::read(&path)?, b"external");
        assert!(marker.is_file());
        Ok(())
    }

    #[test]
    fn same_digest_repair_distinguishes_commit_and_rollback() -> Result<()> {
        for committed in [false, true] {
            let tmp = crate::test_home()?;
            let home = tmp.path();
            let (books, old) = collection(home)?;
            let dest = managed_path(&books, &old)?;
            fs::write(&dest, b"external edit")?;
            let backup = store::backup(&books, "Import")?;
            fs::copy(&dest, backup.join("1.epub"))?;
            let mut next = old.clone();
            next["replacementID"] = json!(crate::token());
            let staged = home.join("staged.json");
            storage::save(&staged, &json!({"extra":[],"editions":[next]}))?;
            let marker = books.join(".library/replace.json");
            let record = json!({
                "file":old["file"],"backup":backup.file_name().unwrap().to_str().unwrap(),
                "previous":old["sha256"],"original":checksum(&dest)?,"new":old["sha256"],
                "before":store::published_hash(&books)?,"after":checksum(&staged)?});
            assert_ne!(record["before"], record["after"]);
            storage::save(&marker, &record)?;
            fs::write(&dest, b"old")?;
            if committed {
                store::publish(&books, &staged)?;
            } else {
                // The JSON export was replaced but SQLite did not commit.
                fs::copy(&staged, index_path(&books))?;
            }
            recover(home)?;
            assert!(!marker.exists());
            if committed {
                assert_eq!(fs::read(&dest)?, b"old");
                assert_eq!(store::read_plan(&books)?["editions"][0], next);
            } else {
                assert_eq!(fs::read(&dest)?, b"external edit");
                assert_eq!(store::read_plan(&books)?["editions"][0], old);
                // Retry while the original bytes are already in place.
                storage::save(&marker, &record)?;
                fs::remove_file(backup.join("1.epub"))?;
                recover(home)?;
                assert_eq!(fs::read(&dest)?, b"external edit");
                assert!(!marker.exists());
            }
        }
        Ok(())
    }

    #[test]
    fn reject_ambiguous_or_stale_replacement_without_writing() -> Result<()> {
        let tmp = crate::test_home()?;
        let home = tmp.path();
        let (books, old) = collection(home)?;
        let dest = managed_path(&books, &old)?;
        let backup = store::backup(&books, "Import")?;
        let saved = backup.join("1.epub");
        fs::write(&saved, b"external edit")?;
        let marker = books.join(".library/replace.json");
        let mut record = json!({"file":old["file"],"original":checksum(&saved)?,
            "previous":old["sha256"], "new":old["sha256"],
            "backup":backup.file_name().unwrap().to_str().unwrap()});
        let active = store::published_hash(&books)?;
        for patch in [
            json!({}),
            json!({"before":active}),
            json!({"before":active,"after":active}),
            json!({"before":"a".repeat(64),"after":"b".repeat(64)}),
        ] {
            record
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            storage::save(&marker, &record)?;
            assert!(recover(home).is_err());
            assert_eq!(fs::read(&dest)?, b"old");
            assert!(marker.is_file());
        }
        Ok(())
    }
}
