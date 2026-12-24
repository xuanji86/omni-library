// Runtime serializes writes. Hold that same gate while joining the two
// read-only snapshots, so an edition never lands on a different catalog.
use crate::{open_db, read_json, ro as db, Result};
use rusqlite::{params, types::ValueRef, Row};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
type Map = HashMap<i64, Value>;

fn attach(home: &Path, works: &mut Map, languages: &Value) -> Result<Vec<Value>> {
    let mut trash = vec![];
    let path = home.join("Books/.library/collection.sqlite");
    if !path.is_file() {
        return Ok(trash);
    }
    let paired = home.join(".paired").is_file()
        || home
            .parent()
            .filter(|p| p.ends_with("Libraries"))
            .and_then(Path::parent)
            .is_some_and(|p| p.join(".paired").is_file());
    let c = db(&path)?;
    let cache = open_db(home)?;
    let hashes = cache
        .prepare("SELECT sha,md5 FROM file_md5")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut q = c.prepare("SELECT data FROM editions ORDER BY position")?;
    for raw in q.query_map([], |r| r.get::<_, String>(0))? {
        let mut e: Value = serde_json::from_str(&raw?)?;
        let code = languages
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, label)| **label == e["language"])
            .map(|(k, _)| k.clone())
            .ok_or("版本语言无法识别")?;
        e["code"] = json!(code);
        let obj = e.as_object_mut().unwrap();
        obj.remove("source");
        obj.remove("coverEntry");
        obj.remove("replacementID");
        if !e["trashID"].is_null() {
            trash.push(e);
            continue;
        }
        if let Some(hash) = hashes.get(e["sha256"].as_str().unwrap_or_default()) {
            e["md5"] = json!(hash);
        }
        let w = works
            .get_mut(&e["id"].as_i64().ok_or("缺少作品编号")?)
            .ok_or("本机藏书的作品已失效")?;
        if e["work"] != w["title"] {
            return Err("本机藏书与目录题名不一致".into());
        }
        if paired {
            e["cloudOnly"] = json!(!crate::paths::managed_path(&home.join("Books"), &e)?.is_file());
        }
        let key = format!(
            "EditionCovers/{}",
            e["sha256"].as_str().ok_or("缺少文件摘要")?
        );
        if home.join(&key).is_file() {
            e["cover"] = json!(key);
        }
        w["local"].as_array_mut().unwrap().push(e);
    }
    let mut q = c.prepare("SELECT work,base,layer,field,value FROM overrides ORDER BY layer")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let Some(w) = works.get_mut(&r.get::<_, i64>(0)?) else {
            continue;
        };
        if w["title"] != r.get::<_, String>(1)? {
            continue;
        }
        let manual = r.get::<_, String>(2)? == "manual";
        let field: String = r.get(3)?;
        let value: String = r.get(4)?;
        if let Some((lang, key)) = field.split_once(':') {
            if languages.get(lang).is_none() {
                continue;
            }
            w["languageEdits"][lang][key] = json!(value);
            if manual {
                if w["languageLocks"][lang].is_null() {
                    w["languageLocks"][lang] = json!([])
                }
                w["languageLocks"][lang]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(key));
            }
        } else {
            if manual {
                w["lockedFields"].as_array_mut().unwrap().push(json!(field));
            } else if matches!(field.as_str(), "author" | "year" | "pub" | "cover")
                && !w[&field].is_null()
            {
                continue;
            }
            w["edits"][field] = json!(value);
        }
    }
    Ok(trash)
}
pub fn snapshot(home: &Path, mut state: Value, settings: Value) -> Result<Value> {
    let rev = state["active"].as_str().ok_or("书目快照无效")?;
    let base = format!("Catalog/{rev}");
    let dir = home.join(&base);
    let mut translations = read_json(&dir.join("Translations.json"))?;
    let mut aliases = read_json(&dir.join("TitleAliases.json"))?;
    // 0.1.2 iterated JSON keys alphabetically when composing alias IDs,
    // multilingual search text and the language menu.
    translations.sort_all_objects();
    aliases.sort_all_objects();
    state["languages"].sort_all_objects();
    let mut preferred = HashSet::new();
    for x in translations["publisherCovers"]
        .as_array()
        .into_iter()
        .flatten()
    {
        preferred.insert(x.as_str().unwrap_or(""));
    }
    let c = db(&home.join("catalog-local.sqlite"))?;
    let mut q=c.prepare("SELECT w.work_id,w.书名,w.类别,w.语言,s.名称,s.类型,s.排序,w.编号,w.子系列,w.作者,w.年份,w.规范书目,w.文件数,w.格式,m.封面,m.出版社,m.页数,w.isbn,h.md5 FROM works w JOIN series s USING(series_id) LEFT JOIN metadata m USING(work_id) LEFT JOIN work_md5 h USING(work_id) ORDER BY w.work_id")?;
    let mut rows = q.query([])?;
    let mut works = Map::new();
    let mut order = vec![];
    let mut ranks = HashMap::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let t = |n: usize| r.get::<_, Option<String>>(n);
        let i = |n: usize| r.get::<_, Option<i64>>(n);
        let series: String = r.get(4)?;
        ranks.insert(series.clone(), (t(5)?, i(6)?));
        let mut w = json!({"id":id,"title":t(1)?,"cat":t(2)?,"lang":t(3)?,"series":series,"stype":t(5)?,"sord":i(6)?,"no":i(7)?,"sub":t(8)?,"author":t(9)?,"year":i(10)?,"canon":t(11)?.as_deref()==Some("Y"),"nfiles":i(12)?,"fmts":t(13)?,"pub":t(15)?,"pages":i(16)?,"isbn":t(17)?,"local":[],"edits":{},"languageEdits":{},"lockedFields":[],"languageLocks":{},"aliases":[],"legacy":[],"withdrawnChoices":[],"variants":{}});
        if let Some(md5) = t(18)? {
            w["md5"] = json!(md5);
        }
        if let Some(f) = t(14)?.filter(|s| !s.is_empty()) {
            w["cover"] = json!(format!("{base}/{f}"))
        }
        if let Some(v) = translations["variants"].get(id.to_string()) {
            w["variants"] = v.clone();
            for variant in w["variants"]
                .as_object_mut()
                .ok_or("译本无效")?
                .values_mut()
            {
                if let Some(f) = variant["cover"].as_str().filter(|s| !s.is_empty()) {
                    variant["cover"] = json!(format!("{base}/{f}"))
                }
            }
        }
        order.push(id);
        works.insert(id, w);
    }
    let mut links = c.prepare("select kind,old_id,work_id from book_links")?;
    let mut rows = links.query([])?;
    while let Some(r) = rows.next()? {
        let kind: String = r.get(0)?;
        let old: i64 = r.get(1)?;
        if let Some(w) = works.get_mut(&r.get(2)?) {
            w[if kind == "book" { "aliases" } else { "legacy" }]
                .as_array_mut()
                .unwrap()
                .push(json!(old));
            if kind == "partial" {
                w["withdrawnChoices"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(old))
            }
        }
    }
    for (k, id) in translations["links"].as_object().into_iter().flatten() {
        if let (Some(w), Ok(old)) = (
            id.as_i64().and_then(|id| works.get_mut(&id)),
            k.parse::<i64>(),
        ) {
            w["aliases"].as_array_mut().unwrap().push(json!(old))
        }
    }
    for e in read_json(&home.join("Covers/index.json"))
        .ok()
        .as_ref()
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(w) = e["id"].as_i64().and_then(|id| works.get_mut(&id)) {
            if w["title"] == e["title"]
                && (!preferred.contains(w["id"].to_string().as_str()) || w["cover"].is_null())
            {
                if let Some(f) = e["file"].as_str() {
                    let key = format!("Covers/{f}");
                    if home.join(&key).is_file() {
                        w["cover"] = json!(key)
                    }
                }
            }
        }
    }
    state["trash"] = json!(attach(home, &mut works, &state["languages"])?);
    let mut list = Vec::with_capacity(order.len());
    for id in order {
        let mut w = works.remove(&id).unwrap();
        w["publisherPreferred"] = json!(preferred.contains(id.to_string().as_str()));
        let mut terms = vec![];
        let orig = w["title"].as_str().ok_or("作品缺少书名")?.to_owned();
        for (alias, t) in aliases.as_object().into_iter().flatten() {
            if *t == orig {
                terms.push(alias.clone())
            }
        }
        terms.push(orig);
        let primary = w["lang"].as_str().unwrap_or("eng").to_string();
        for (k, v) in w["edits"].as_object().unwrap().clone() {
            match k.as_str() {
                "year" | "pages" | "no" => {
                    if let Some(n) = v.as_str().and_then(|x| x.parse::<i64>().ok()) {
                        w[k] = json!(n)
                    }
                }
                "title" | "author" | "cat" | "pub" | "series" | "isbn" => w[k] = v,
                "cover" => w[k] = json!(format!("Books/.library/art/{}", v.as_str().unwrap_or(""))),
                _ => {}
            }
        }
        if let Some((kind, rank)) = w["series"].as_str().and_then(|s| ranks.get(s)) {
            w["stype"] = json!(kind);
            w["sord"] = json!(rank)
        }
        if w["cover"].is_null() {
            let key = format!("Books/.library/covers/{id}.jpg");
            if home.join(&key).is_file() {
                w["cover"] = json!(key)
            } else if let Some(f) = w["local"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|e| e["cover"].as_str())
            {
                w["cover"] = json!(f)
            }
        }
        let mut codes = vec![primary.clone()];
        for e in w["local"].as_array().unwrap() {
            codes.push(e["code"].as_str().unwrap().to_owned());
            terms.push(e["title"].as_str().unwrap_or_default().to_string());
            if let Some(hash) = e["md5"].as_str().or_else(|| e["sourceMD5"].as_str()) {
                terms.push(hash.to_string());
            }
        }
        for k in ["variants", "languageEdits"] {
            for (code, v) in w[k].as_object().unwrap() {
                codes.push(code.clone());
                for f in ["title", "isbn", "author"] {
                    if let Some(t) = v[f].as_str() {
                        terms.push(t.to_owned())
                    }
                }
            }
        }
        codes.sort();
        codes.dedup();
        codes.sort_by_key(|s| match s.as_str() {
            "chi" => 0,
            "both" => 1,
            "eng" => 2,
            _ => 3,
        });
        let zh = ["chi", "both"].into_iter().find_map(|code| {
            w["languageEdits"][code]["title"]
                .as_str()
                .or_else(|| {
                    w["local"].as_array()?.iter().find(|e| e["code"] == code)?["title"].as_str()
                })
                .or_else(|| w["variants"][code]["title"].as_str())
        });
        w["displayTitle"] = if primary != "chi" && settings["locale"] != "en" && zh.is_some() {
            json!(zh)
        } else {
            w["title"].clone()
        };
        for k in ["author", "title", "series", "pub", "sub", "isbn", "md5"] {
            if let Some(v) = w[k].as_str() {
                terms.push(v.to_owned())
            }
        }
        w["searchable"] = json!(terms.join(" ").to_lowercase());
        w["codes"] = json!(codes);
        list.push(w)
    }
    state["empty"] = json!(list.is_empty());
    state["works"] = Value::Array(list);
    state["settings"] = settings;
    Ok(state)
}

pub fn shelf(home: &Path, mark: Option<&Value>) -> Result<Value> {
    let mut conn = open_db(home)?;
    let tx = conn.transaction()?;
    if let Some(mark) = mark {
        let kind = mark["kind"].as_str().ok_or("无效书架操作")?;
        let value = mark["value"].as_str().ok_or("无效书架操作")?;
        let valid = match kind {
            "books" | "series" => matches!(value, "" | "1"),
            "reading" => matches!(value, "" | "want" | "reading" | "read"),
            _ => false,
        };
        crate::require(valid, "无效书架操作")?;
        let item = match &mark["item"] {
            // SQLite matches 0900001 to work 900001, but the shelf key is text.
            Value::String(s) if kind != "series" => {
                s.parse::<i64>().map_err(|_| "作品已不存在")?.to_string()
            }
            Value::String(s) => s.clone(),
            Value::Number(n) if n.is_i64() => n.to_string(),
            _ => return Err("无效书架操作".into()),
        };
        if kind != "series" {
            let catalog = db(&home.join("catalog-local.sqlite"))?;
            let exists = catalog.query_row(
                "SELECT EXISTS(SELECT 1 FROM works WHERE work_id=?1)",
                [&item],
                |r| r.get::<_, bool>(0),
            )?;
            crate::require(exists, "作品已不存在")?;
        }
        if value.is_empty() {
            tx.execute(
                "DELETE FROM shelf WHERE kind=?1 AND item=?2",
                params![kind, item],
            )?;
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO shelf VALUES(?1,?2,?3)",
                params![kind, item, value],
            )?;
        }
    }
    let mut result = json!({"books":{},"series":{},"reading":{}});
    {
        let mut stmt = tx.prepare("SELECT kind,item,value FROM shelf")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let kind: String = r.get(0)?;
            let key: String = r.get(1)?;
            result[kind][key] = json!(r.get::<_, String>(2)?);
        }
    }
    tx.commit()?;
    Ok(result)
}

fn record(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut fields = serde_json::Map::new();
    for (i, name) in row.as_ref().column_names().iter().enumerate() {
        let value = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(x) => json!(x),
            _ => json!(row.get::<_, String>(i)?),
        };
        fields.insert((*name).to_owned(), value);
    }
    Ok(Value::Object(fields))
}

pub fn detail(home: &Path, id: i64) -> Result<Value> {
    use rusqlite::OptionalExtension;
    let conn = db(&home.join("catalog-local.sqlite"))?;
    let mut work = conn
        .query_row("SELECT v_works.*,work_md5.md5 FROM v_works LEFT JOIN work_md5 USING(work_id) WHERE work_id=?1", [id], record)
        .optional()?
        .ok_or("作品不存在")?;
    if work["md5"].is_null() {
        work.as_object_mut().unwrap().remove("md5");
    }
    if let Some(mut meta)=conn.query_row("SELECT isbn13,出版社,出版日期,页数,装帧,封面画师,简介,封面,来源 FROM metadata WHERE work_id=?1",[id],record).optional()? {
        if let Some(file)=meta["封面"].as_str().filter(|s|!s.is_empty()){
            meta["封面"]=json!(format!("/covers/{}",file.rsplit('/').next().unwrap_or_default()));
        }
        work["meta"]=meta;
    }
    let mut files=conn.prepare("SELECT 格式,大小,md5,损坏,下架,收录时间 FROM files WHERE work_id=?1 ORDER BY 格式,大小 DESC")?;
    work["files"] = Value::Array(
        files
            .query_map([id], record)?
            .collect::<rusqlite::Result<Vec<_>>>()?,
    );
    let mut hits = conn.prepare("SELECT lang,payload FROM lookup_sources WHERE work_id=?1")?;
    let mut saved = serde_json::Map::new();
    let mut rows = hits.query([id])?;
    while let Some(row) = rows.next()? {
        saved.insert(
            row.get(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        );
    }
    work["savedHits"] = Value::Object(saved);
    Ok(work)
}
