//! Collection operations run under the same writer gate as catalog switches.
//! Input files are copied into private staging before parsing and never moved.
mod maintenance;
mod matching;

use crate::packages::DEFAULT_SERIES;
use crate::{
    ebook, identity::work_title, layout, packages, paths, require, ro, store, tempdir, Result,
};
use matching::Catalog;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const DOWNLOAD_FORMATS: &[&str] = &[
    "epub", "pdf", "mobi", "azw3", "azw", "txt", "fb2", "djvu", "cbz", "cbr", "rar", "zip", "lit",
    "pdb", "lrf", "prc", "html", "htm", "rtf", "doc", "docx", "odt", "opf", "rb", "mrc",
];

fn string<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj[key]
        .as_str()
        .ok_or_else(|| format!("缺少字段 {key}").into())
}
fn array<'a>(obj: &'a Value, key: &str) -> Result<&'a [Value]> {
    obj[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("无效索引 {key}").into())
}
fn rows<'a>(obj: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>> {
    obj[key]
        .as_array_mut()
        .ok_or_else(|| format!("无效索引 {key}").into())
}
fn ext(path: &Path) -> Result<String> {
    Ok(format!(
        ".{}",
        path.extension()
            .and_then(|s| s.to_str())
            .ok_or("文件格式无效")?
            .to_ascii_lowercase()
    ))
}
fn stage(dir: &Path, plan: &Value) -> Result<PathBuf> {
    let path = dir.join("index.json");
    fs::write(&path, serde_json::to_vec_pretty(plan)?)?;
    Ok(path)
}
pub(crate) fn known_id(home: &Path, md: &str) -> Result<Option<i64>> {
    Ok(ro(&home.join("catalog-local.sqlite"))?
        .query_row("select work_id from files where md5=?1 UNION SELECT work_id FROM work_md5 WHERE md5=?1", [md], |r| r.get(0))
        .optional()?)
}

// The private collection is authoritative. Restore the derived catalog if
// publication fails after adding a new local work.
fn publish(home: &Path, staged: &Path, plan: &Value, creating: bool) -> Result<()> {
    let books = home.join("Books");
    if creating {
        packages::rebuild(home, array(plan, "extra")?)?;
    }
    if let Err(error) = store::publish(&books, staged) {
        if creating {
            packages::rebuild(home, array(&store::read_plan(&books)?, "extra")?)?;
        }
        return Err(error);
    }
    Ok(())
}

// The process may have stopped just after linking the new bytes. Only
// adopt an exact unowned copy; an existing file never belongs to rollback.
fn link_or_recover(books: &Path, temp: &Path, dest: &Path, item: &Value) -> Result<bool> {
    match fs::hard_link(temp, dest) {
        Ok(()) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let conflict = "本机文件名冲突";
    require(
        paths::managed_path(books, item)? == dest
            && dest.is_file()
            && Some(dest.metadata()?.len()) == item["size"].as_u64()
            && paths::checksum(dest)? == item["sha256"],
        conflict,
    )?;
    let published = store::read_plan(books)?;
    for entry in array(&published, "editions")?
        .iter()
        .chain(published["trash"].as_array().into_iter().flatten())
    {
        let path = paths::managed_path(books, entry)?;
        require(
            path != dest && (!path.try_exists()? || !same_file::is_same_file(&path, dest)?),
            conflict,
        )?;
    }
    Ok(false)
}

fn commit(
    home: &Path,
    temp: &Path,
    plan: &Value,
    item: &Value,
    old: Option<&Value>,
    creating: bool,
    expected: Option<&str>,
) -> Result<()> {
    let books = home.join("Books");
    let dest = paths::book_path(&books, string(item, "file")?)?;
    let tmp = temp.parent().ok_or("暂存路径无效")?;
    let staged = stage(tmp, plan)?;
    let meta = books.join(".library");
    require(!meta.is_symlink(), "本机索引路径无效")?;
    fs::create_dir_all(&meta)?;
    fs::create_dir_all(dest.parent().ok_or("无效文件路径")?)?;
    let marker = meta.join("replace.json");
    let mut original = None;
    let mut replacing = false;
    if let Some(previous) = old {
        let src = paths::managed_path(&books, previous)?;
        let backup = store::backup(&books, "Import")?;
        if src.exists() {
            let copy = backup.join(src.file_name().ok_or("无效文件路径")?);
            fs::copy(&src, &copy)?;
            let hash = paths::checksum(&copy)?;
            require(
                Some(hash.as_str()) == expected && hash == paths::checksum(&src)?,
                "备份校验失败，原文件已变化",
            )?;
            replacing = src == dest;
            if replacing {
                let before = store::published_hash(&books)?;
                let after = paths::checksum(&staged)?;
                require(
                    before != after && paths::checksum(&paths::index_path(&books))? == before,
                    "本机索引已变化，请重新打开媒体库",
                )?;
                let journal = tmp.join("replace.json");
                let change = json!({
                    "file":item["file"],
                    "backup":backup.file_name().and_then(|n|n.to_str()).ok_or("备份路径无效")?,
                    "previous":previous["sha256"],"original":hash,"new":item["sha256"],
                    "before":before,"after":after,
                });
                fs::write(&journal, serde_json::to_vec(&change)?)?;
                fs::hard_link(journal, &marker)?;
            } else {
                original = Some((src, hash));
            }
        } else {
            require(expected == Some("missing"), "原文件已变化")?;
        }
    }
    let linked = if replacing {
        if let Err(e) = fs::rename(temp, &dest) {
            fs::remove_file(&marker)?;
            return Err(e.into());
        }
        false
    } else {
        link_or_recover(&books, temp, &dest, item)?
    };
    if let Err(err) = publish(home, &staged, plan, creating) {
        if replacing {
            layout::finish_replacement(&books)?;
        } else if linked
            && !dest.is_symlink()
            && dest.is_file()
            && same_file::is_same_file(temp, &dest)?
            && paths::checksum(&dest)? == item["sha256"]
        {
            fs::remove_file(&dest)?;
        }
        return Err(err);
    }
    if replacing {
        fs::remove_file(marker)?;
    }
    if let Some((src, hash)) = original {
        if !src.is_symlink() && paths::checksum(&src).is_ok_and(|current| current == hash) {
            let _ = fs::remove_file(src);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn new_entry(
    cat: &Catalog,
    entries: &[Value],
    wid: i64,
    label: &str,
    lang: &str,
    suffix: &str,
    new: Option<&Value>,
    old: Option<&Value>,
) -> Result<Value> {
    let (title, series, no) = if let Some(w) = new {
        (string(w, "title")?, string(w, "series")?, None)
    } else {
        let w = cat.works.get(&wid).ok_or("书目不存在")?;
        (w.title.as_str(), w.series.as_str(), w.number)
    };
    let (name, version) =
        paths::edition_path(entries, wid, series, no, title, label, lang, suffix, old)?;
    Ok(json!({"id":wid,"work":title,"language":lang,"title":label,"file":name,"version":version}))
}

fn import_file(home: &Path, a: &Value, cat: &Catalog, mut plan: Value) -> Result<Value> {
    let books = home.join("Books");
    let manual = a["manual"] == true;
    let creating = a["newTitle"].is_string();
    if manual {
        let lang = string(a, "language")?;
        cat.code(lang)?;
        if a["path"].as_str().unwrap_or_default().is_empty() {
            let new = cat.new_work(a, lang, "")?;
            let id = new["id"].clone();
            rows(&mut plan, "extra")?.push(new);
            store::ensure(&books)?;
            store::backup(&books, "BeforeCreate")?;
            let tmp = tempdir(home)?;
            publish(home, &stage(tmp.path(), &plan)?, &plan, true)?;
            return Ok(json!({"status":"imported","message":"已导入","workID":id,"language":lang}));
        }
        require(
            creating
                || a["workID"]
                    .as_i64()
                    .is_some_and(|id| cat.works.contains_key(&id)),
            "书目不存在",
        )?;
    }
    let src = Path::new(string(a, "path")?);
    let suffix = ext(src)?;
    require(
        matches!(suffix.as_str(), ".epub" | ".pdf"),
        "仅支持 EPUB 和 PDF",
    )?;
    paths::check_link(src)?;
    require(
        src.is_file() || suffix == ".epub" && src.is_dir(),
        "文件不可用",
    )?;
    let tmp = tempdir(home)?;
    let file = tmp.path().join(format!("incoming{suffix}"));
    if src.is_dir() {
        ebook::package(src, &file)?
    } else {
        require(src.metadata()?.len() <= ebook::MAX_BYTES, "文件超过 256 MB")?;
        let mut out = fs::File::create_new(&file)?;
        let n = io::copy(
            &mut fs::File::open(src)?.take(ebook::MAX_BYTES + 1),
            &mut out,
        )?;
        require(n <= ebook::MAX_BYTES, "文件超过 256 MB")?;
    }
    let raw = paths::checksum(&file)?;
    if let Some(sha) = a["sha"].as_str() {
        require(sha == raw, "来源已变化，请重新拖入")?;
    }
    let (title, author, tag, ids, body, content) = if suffix == ".epub" {
        let e = ebook::read_epub(&file)?;
        (
            e.title,
            e.author,
            e.tag,
            e.identifiers,
            e.body,
            Some(e.fingerprint),
        )
    } else {
        let p = ebook::pdf_info(&file)?;
        require(p["pdfValid"] == true, "无法打开 PDF")?;
        let field = |k: &str| p[k].as_str().unwrap_or_default().to_owned();
        (
            field("pdfTitle"),
            field("pdfAuthor"),
            String::new(),
            vec![],
            field("pdfSample"),
            p["pdfHash"].as_str().map(str::to_owned),
        )
    };
    let entries = array(&plan, "editions")?;
    let file_size = file.metadata()?.len();
    let mut same = None;
    let mut prints = store::fingerprints(&books)?;
    let mut pending = HashMap::new();
    for e in entries {
        let sha = string(e, "sha256")?;
        let existing = paths::managed_path(&books, e)?;
        if !existing.is_file() {
            continue;
        }
        // The index may be stale after an external edit. A size match is
        // enough to select candidates, but only actual equal bytes are duplicates.
        if existing.metadata()?.len() == file_size && paths::checksum(&existing)? == raw {
            return Ok(
                json!({"status":"duplicate","message":"文件已存在","workID":e["id"],"title":e["title"],"language":e["language"],"sha":raw,"version":e["version"]}),
            );
        }
        if content.is_some() && !prints.contains_key(sha) && paths::checksum(&existing)? == sha {
            if let Some(text) = maintenance::fingerprint(&existing, e) {
                pending.insert(sha.to_owned(), text.clone());
                prints.insert(sha.to_owned(), text);
            }
        }
        if content.is_some()
            && prints.get(sha) == content.as_ref()
            && paths::checksum(&existing)? == sha
        {
            same = Some(e);
        }
    }
    store::remember(&books, &pending)?;
    let md = paths::md5(&file)?;
    let known = known_id(home, &md)?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("文件名无效")?;
    let mut lang = a["language"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let code = cat.find_language(known?, &md)?;
            cat.languages[code].as_str()
        })
        .map(str::to_owned)
        .unwrap_or_else(|| ebook::language(&body, &tag, stem, &cat.languages));
    let (mut target, mut suggestion) = cat.identify(&title, stem, &ids, known, &author)?;
    if let Some(e) = same.filter(|_| !creating && a["workID"].is_null()) {
        if target.is_some() && target != e["id"].as_i64() {
            target = None;
            suggestion = e["id"].as_i64();
        } else {
            target = e["id"].as_i64();
            lang = string(e, "language")?.to_owned();
        }
    }
    let new = if creating {
        Some(cat.new_work(a, &lang, &suffix[1..])?)
    } else {
        None
    };
    let wid = if let Some(w) = &new {
        w["id"].as_i64()
    } else {
        a["workID"].as_i64().or(target)
    };
    let pick = wid.or(suggestion).and_then(|id| cat.works.get(&id));
    let (series, work, category, label, by) = if let Some(w) = &new {
        let t = string(w, "title")?;
        (
            string(w, "series")?,
            t,
            string(w, "category")?,
            t,
            string(w, "author")?,
        )
    } else {
        let work = pick.map_or("", |w| w.title.as_str());
        let series = pick.map_or(DEFAULT_SERIES, |w| w.series.as_str());
        let category = a["category"]
            .as_str()
            .or_else(|| pick.map(|w| w.category.as_str()))
            .unwrap_or("小说");
        let default = a["label"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(work);
        let label = match lang.as_str() {
            "中文" | "双语" => {
                cat.alias(work)
                    .unwrap_or(if title.chars().any(|x| ('一'..='鿿').contains(&x)) {
                        &title
                    } else {
                        default
                    })
            }
            "英语" => default,
            _ if !title.is_empty() => title.as_str(),
            _ => default,
        };
        (series, work, category, label, author.as_str())
    };
    let mut label = work_title(label, series, category);
    if label.is_empty() {
        label = if title.is_empty() {
            stem.to_owned()
        } else {
            title
        };
    }
    let mut result = json!({"sha":raw,"title":label,"author":by,"series":series,"workID":wid.or(suggestion),"language":lang});
    if wid.is_none() || cat.code(&lang).is_err() {
        result["status"] = json!("review");
        result["message"] = json!("请核对书目和语言");
        return Ok(result);
    }
    let id = wid.ok_or("书目不存在")?;
    let mut replace = entries
        .iter()
        .position(|x| x["id"] == id && x["language"] == lang);
    let expected = a["replace"].as_str().filter(|s| !s.is_empty());
    if let Some(i) = replace {
        let old = &entries[i];
        if old["title"] != work {
            label = work_title(string(old, "title")?, series, category);
            result["title"] = json!(label);
        }
        if (manual || a["keepBoth"] == true) && expected.is_none() {
            replace = None;
        } else {
            let path = paths::managed_path(&books, old)?;
            let before = if path.is_file() {
                paths::checksum(&path)?
            } else {
                "missing".to_owned()
            };
            if Some(before.as_str()) != expected {
                result["status"] = json!("conflict");
                result["previous"] = json!(before);
                result["oldFile"] = old["file"].clone();
                result["message"] = json!(if same.is_some() {
                    "正文相同，文件不同"
                } else {
                    "同语种已有不同版本"
                });
                return Ok(result);
            }
        }
    } else {
        require(expected.is_none(), "原版本已变化，请重新拖入")?;
    }
    let old = replace.map(|i| entries[i].clone());
    let mut item = new_entry(
        cat,
        entries,
        id,
        &label,
        &lang,
        &suffix,
        new.as_ref(),
        old.as_ref(),
    )?;
    result["version"] = item["version"].clone();
    item["sha256"] = json!(raw);
    item["size"] = json!(file_size);
    item["source"] = json!(src.file_name().and_then(|n| n.to_str()).unwrap_or_default());
    if suffix == ".pdf" && content.is_some() {
        item["pdfTextSHA256"] = json!(content);
    }
    if let Some(w) = new {
        rows(&mut plan, "extra")?.push(w);
    }
    if let Some(i) = replace {
        // Repairing an externally altered file can restore identical index
        // metadata. Give that publication a distinct journal commit digest.
        let previous = &plan["editions"][i];
        if previous["sha256"] == raw
            && previous["file"] == item["file"]
            && expected != Some("missing")
        {
            item["replacementID"] = json!(crate::token());
        }
        plan["editions"][i] = item.clone();
    } else {
        rows(&mut plan, "editions")?.push(item.clone());
    }
    // Keep the private export and recovery journal byte-compatible. A cached
    // hash only becomes visible when its SHA-256 has a live edition.
    crate::open_db(home)?.execute(
        "INSERT OR REPLACE INTO file_md5(sha,md5) VALUES(?1,?2)",
        [&raw, &md],
    )?;
    commit(home, &file, &plan, &item, old.as_ref(), creating, expected)?;
    if let Some(body) = content {
        store::remember(&books, &HashMap::from([(raw, body)]))?;
    }
    let _ = ebook::cache_cover(home, &mut item);
    result["status"] = json!("imported");
    result["message"] = json!(if old.is_some() {
        "已备份并替换"
    } else {
        "已导入"
    });
    Ok(result)
}

fn manage(home: &Path, a: &Value, cat: &Catalog, mut plan: Value) -> Result<Value> {
    let action = string(a, "manage")?;
    let books = home.join("Books");
    // Legacy exports contain a trash list after the first manage operation,
    // including priority changes that did not move a file to trash.
    if plan.get("trash").is_none() {
        plan["trash"] = json!([]);
    }
    let source = if action == "restore" {
        "trash"
    } else {
        "editions"
    };
    let entries = array(&plan, "editions")?;
    let candidates = array(&plan, source)?;
    let pos = candidates
        .iter()
        .position(|e| {
            e["file"] == a["editionFile"]
                && e["sha256"] == a["sha"]
                && e["trashID"] == a["trashID"]
                && e["id"] == a["sourceID"]
        })
        .ok_or("本机索引已变化，请重新打开媒体库")?;
    let old = candidates[pos].clone();
    let src = paths::managed_path(&books, &old)?;
    require(
        src.is_file() && paths::checksum(&src)? == old["sha256"],
        "本机文件不可用或已变化",
    )?;
    let mut item = old.clone();
    let mut id = old["id"].as_i64().ok_or("本机编号无效")?;
    let mut lang = string(&old, "language")?;
    let creating = action == "move" && a["newTitle"].is_string();
    match action {
        "primary" => {
            let first = entries
                .iter()
                .position(|e| e["id"] == id && e["language"] == lang)
                .ok_or("本机版本无效")?;
            // Priority is order within each language. Never renumber siblings.
            let list = rows(&mut plan, "editions")?;
            list.remove(pos);
            list.insert(first, item.clone());
        }
        "trash" => {
            rows(&mut plan, "editions")?.remove(pos);
            item["trashID"] = json!(crate::token());
            item["deletedAt"] = json!(chrono::Utc::now().timestamp());
            rows(&mut plan, "trash")?.insert(0, item.clone());
        }
        "move" | "restore" => {
            let suffix = ext(&src)?;
            let (title, new, reuse) = if action == "restore" {
                require(
                    !entries.iter().any(|e| e["sha256"] == old["sha256"]),
                    "该文件已在本机藏书中",
                )?;
                require(
                    cat.works.get(&id).is_some_and(|w| w.title == old["work"]),
                    "书目不存在",
                )?;
                let reuse = !entries.iter().any(|e| {
                    e["id"] == id && e["language"] == lang && e["version"] == old["version"]
                });
                let o = item.as_object_mut().ok_or("本机版本无效")?;
                o.remove("trashID");
                o.remove("deletedAt");
                (string(&old, "title")?.to_owned(), None, reuse)
            } else {
                lang = string(a, "language")?;
                let code = cat.code(lang)?;
                if creating {
                    let new = cat.new_work(a, lang, &suffix[1..])?;
                    id = new["id"].as_i64().ok_or("新作品无效")?;
                    (string(&new, "title")?.to_owned(), Some(new), false)
                } else {
                    id = a["workID"].as_i64().ok_or("书目不存在")?;
                    require(
                        old["id"] != id || old["language"] != lang,
                        "请选择其他书目或语言",
                    )?;
                    (cat.edition_title(entries, id, code)?, None, false)
                }
            };
            let fields = new_entry(
                cat,
                entries,
                id,
                &title,
                lang,
                &suffix,
                new.as_ref(),
                reuse.then_some(&old),
            )?;
            for (k, v) in fields.as_object().ok_or("本机版本无效")? {
                item[k] = v.clone();
            }
            if let Some(w) = new {
                rows(&mut plan, "extra")?.push(w);
            }
            rows(&mut plan, source)?.remove(pos);
            rows(&mut plan, "editions")?.push(item.clone());
        }
        _ => return Err("无效操作".into()),
    }
    let tmp = tempdir(home)?;
    let staged = stage(tmp.path(), &plan)?;
    store::backup(&books, "BeforeEdition")?;
    let mut rebuild = || packages::rebuild(home, array(&plan, "extra")?);
    if let Err(err) = layout::publish_move(
        &books,
        &old,
        &item,
        &staged,
        if creating { Some(&mut rebuild) } else { None },
    ) {
        if creating {
            packages::rebuild(home, array(&store::read_plan(&books)?, "extra")?)?;
        }
        return Err(err);
    }
    Ok(
        json!({"status":"ok","message":"","workID":id,"language":lang,
              "localFile":if action=="trash"{None}else{Some(&item["file"])}}),
    )
}

fn collect(home: &Path, a: &Value, cat: &Catalog, mut plan: Value) -> Result<Value> {
    let token = string(a, "readyToken")?;
    require(
        token.len() == 32 && token.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')),
        "无效任务编号",
    )?;
    let tmp = tempdir(home)?;
    let (input, filename, size) = crate::downloads::pickup(home, token)?;
    let suffix = ext(Path::new(&filename))?;
    require(
        DOWNLOAD_FORMATS.contains(&&suffix[1..]),
        "该格式仅保存到下载目录",
    )?;
    let file = tmp.path().join(format!("incoming{suffix}"));
    let n = io::copy(
        &mut input.take(size.saturating_add(1)),
        &mut fs::File::create_new(&file)?,
    )?;
    require(n == size && n > 0, "文件大小与媒体库不一致")?;
    let raw = paths::checksum(&file)?;
    let hash = paths::md5(&file)?;
    let expected = string(a, "expectedHash")?;
    require(expected == raw || expected == hash, "校验失败")?;
    let books = home.join("Books");
    let entries = array(&plan, "editions")?;
    for e in entries.iter().filter(|e| e["sha256"] == raw) {
        let path = paths::managed_path(&books, e)?;
        if path.is_file() && paths::checksum(&path)? == raw {
            return Ok(
                json!({"status":"duplicate","message":"已在媒体库","workID":e["id"],"title":e["title"],"language":e["language"],"localFile":e["file"]}),
            );
        }
    }
    let known = known_id(home, &hash)?;
    let id = known
        .or_else(|| a["workID"].as_i64())
        .ok_or("无法匹配书目，请手动导入")?;
    let w = cat.works.get(&id).ok_or("无法匹配书目，请手动导入")?;
    let code = cat
        .find_language(id, &hash)
        .or_else(|| {
            if known.is_some() {
                Some(w.code.as_str())
            } else {
                a["editionCode"].as_str()
            }
        })
        .ok_or("请核对书目和语言")?;
    let lang = string(&cat.languages, code)?;
    let label = cat.edition_title(entries, id, code)?;
    let mut item = new_entry(cat, entries, id, &label, lang, &suffix, None, None)?;
    item["source"] = json!(filename);
    item["sha256"] = json!(raw);
    item["size"] = json!(size);
    item["sourceMD5"] = json!(hash);
    rows(&mut plan, "editions")?.push(item.clone());
    commit(home, &file, &plan, &item, None, false, None)?;
    let _ = ebook::cache_cover(home, &mut item);
    Ok(
        json!({"status":"imported","message":"已入库","workID":id,"title":label,"language":lang,"localFile":item["file"]}),
    )
}

pub fn dispatch(home: &Path, op: &str, args: &Value) -> Result<Value> {
    let books = home.join("Books");
    paths::check_link(&books)?;
    paths::check_link(&books.join(".library"))?;
    layout::finish_replacement(&books)?;
    layout::finish_move(&books)?;
    store::synchronize(&books)?;
    let plan = store::read_plan(&books)?;
    let cat = Catalog::load(home, &plan)?;
    match op {
        "import" => {
            let result = import_file(home, args, &cat, plan)?;
            if result["status"] == "imported"
                && args["fields"].as_object().is_some_and(|f| !f.is_empty())
            {
                let edit = json!({
                    "workID":result["workID"],
                    "metadata":"edit",
                    "fields":args["fields"],
                    "editionCode":args["editionCode"],
                });
                store::metadata(home, &edit)
                    .map_err(|e| format!("已入库，但附加信息未写入，请在详情中继续编辑：{e}"))?;
            }
            Ok(result)
        }
        "manage" => manage(home, args, &cat, plan),
        "collect" => collect(home, args, &cat, plan),
        "maintenance" => maintenance::run(home, &cat, &plan, string(args, "maintenance")?),
        _ => Err("无效操作".into()),
    }
}

#[cfg(test)]
mod tests;
