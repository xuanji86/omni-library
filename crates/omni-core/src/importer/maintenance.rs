use super::{array, string, Catalog};
use crate::{ebook, paths, require, ro, store, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub(super) fn fingerprint(path: &Path, entry: &Value) -> Option<String> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("epub") {
        ebook::read_epub(path).ok().map(|e| e.fingerprint)
    } else if ext.eq_ignore_ascii_case("pdf") {
        entry["pdfTextSHA256"].as_str().map(str::to_owned)
    } else {
        None
    }
}

fn orphans(books: &Path, tracked: &HashSet<PathBuf>, issues: &mut Vec<String>) -> Result<()> {
    let mut dirs = vec![books.to_owned()];
    while let Some(dir) = dirs.pop() {
        for f in fs::read_dir(&dir)? {
            let f = f?;
            let path = f.path();
            let name = f.file_name();
            if name == ".DS_Store" || (dir == books && name.to_string_lossy().starts_with('.')) {
                if name == ".library" {
                    let trash = path.join("Trash");
                    if trash.is_dir() && !trash.is_symlink() {
                        dirs.push(trash)
                    }
                }
                continue;
            }
            let ty = f.file_type()?;
            if ty.is_dir() {
                dirs.push(path);
            } else if ty.is_file() && !tracked.contains(&path) {
                issues.push(format!("orphan · {}", path.strip_prefix(books)?.display()));
            }
        }
    }
    Ok(())
}

pub(super) fn run(home: &Path, cat: &Catalog, plan: &Value, action: &str) -> Result<Value> {
    let books = home.join("Books");
    store::ensure(&books)?;
    if action == "backup" {
        let path = store::backup(&books, "Manual")?;
        return Ok(json!({"status":"ok","message":"数据库备份已保存","pathName":path}));
    }
    require(matches!(action, "check" | "reindex"), "无效操作")?;
    let rebuild = action == "reindex";
    let mut issues = Vec::new();
    let db_path = store::database(&books);
    if rebuild {
        store::backup(&books, "BeforeReindex")?;
        let db = store::connect(&db_path, true)?;
        db.execute_batch("REINDEX")?;
    }
    for path in [
        &db_path,
        &home.join("catalog-local.sqlite"),
        &home.join("library.sqlite"),
    ] {
        if !path.is_file() {
            continue;
        }
        let db = ro(path)?;
        if db.query_row("pragma integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
            || db.prepare("pragma foreign_key_check")?.exists([])?
        {
            issues.push(format!(
                "SQLite · {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    let entries = array(plan, "editions")?;
    let trash = plan["trash"].as_array().map_or(&[][..], Vec::as_slice);
    let mut tracked = HashSet::new();
    let mut hashes = HashMap::new();
    let mut prints = HashMap::new();
    for e in entries.iter().chain(trash) {
        let path = paths::managed_path(&books, e)?;
        tracked.insert(path.clone());
        let file = string(e, "file")?;
        if e["id"]
            .as_i64()
            .and_then(|id| cat.works.get(&id))
            .is_none_or(|w| w.title != e["work"])
        {
            issues.push(format!("work · {file}"));
        }
        if !path.is_file() {
            issues.push(format!(
                "missing · {}",
                path.strip_prefix(&books)?.display()
            ));
            continue;
        }
        let raw = paths::checksum(&path)?;
        if raw != e["sha256"] {
            issues.push(format!("SHA-256 · {file}"));
        }
        if e["trashID"].is_null() {
            if let Some(prev) = hashes.insert(raw.clone(), file) {
                issues.push(format!("duplicate · {file} / {prev}"));
            }
            if rebuild && raw == e["sha256"] {
                if let Some(body) = fingerprint(&path, e) {
                    prints.insert(raw, body);
                }
            }
        }
    }
    orphans(&books, &tracked, &mut issues)?;
    if rebuild {
        store::write_fingerprints(&books, &prints, true)?;
    }
    let count = store::fingerprints(&books)?.len();
    Ok(
        json!({"status":"ok","message":"检查完成","issues":issues,"counts":[entries.len(),trash.len(),count,store::VERSION]}),
    )
}
