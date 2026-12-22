//! Public book metadata only. Local books and credentials are never part of provider queries.
mod matching;
mod providers;

use crate::{
    identity::{isbns, norm, work_title},
    Result,
};
use regex::Regex;
use reqwest::{blocking::Client, redirect::Policy, Url};
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::HashSet,
    io::Read,
    sync::{
        atomic::{AtomicUsize, Ordering},
        LazyLock,
    },
    time::Duration,
};

const COVER: &str = "Simon & Schuster";
const SOURCES: [&str; 6] = [
    COVER,
    "Open Library",
    "Google Books",
    "Apple Books",
    "ISFDB",
    "Crossref",
];
const MAX_ART: u64 = 20 * 1024 * 1024;

pub fn sources() -> Value {
    json!(SOURCES)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

struct Query<'a> {
    input: &'a Value,
    title: String,
    author: String,
    number: String,
    primary: HashSet<String>,
    codes: HashSet<String>,
}

impl<'a> Query<'a> {
    fn new(input: &'a Value) -> Self {
        let isbn = text(&input["isbn"]);
        Self {
            input,
            title: text(&input["title"]).chars().take(350).collect(),
            author: text(&input["author"]).chars().take(180).collect(),
            number: match &input["no"] {
                Value::Number(no) if no.as_i64() != Some(0) => no.to_string(),
                other => text(other).to_owned(),
            },
            primary: isbns([isbn]),
            codes: isbns([isbn, text(&input["otherISBN"])]),
        }
    }
}

fn limited(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(if limit == MAX_ART {
            "图片超过 20 MiB"
        } else {
            "response too large"
        }
        .into());
    }
    Ok(bytes)
}

fn allowed_cover(url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.domain() else {
        return false;
    };
    matches!(
        host,
        "images.penguinrandomhouse.com"
            | "d28hgpri8am2if.cloudfront.net"
            | "covers.openlibrary.org"
            | "books.google.com"
            | "books.googleusercontent.com"
            | "images.isfdb.org"
            | "www.isfdb.org"
            | "isfdb.org"
            | "images-na.ssl-images-amazon.com"
            | "cdn.shopify.com"
            | "www.startrekcomics.info"
            | "www.startrekbookclub.com"
    ) || host.ends_with(".mzstatic.com")
        || (host == "archive.org" || host.ends_with(".archive.org"))
            && (url.as_str().contains("covers_") || url.as_str().contains("olcovers"))
}

pub fn remote_art(url: &str) -> Result<Vec<u8>> {
    const BAD: &str = "请从受支持的封面源选择图片";
    let url = Url::parse(url).map_err(|_| BAD)?;
    if !allowed_cover(&url) {
        return Err(BAD.into());
    }
    let client = Client::builder()
        .user_agent("OmniLibrary/0.1")
        .timeout(Duration::from_secs(12))
        .https_only(true)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 || !allowed_cover(attempt.url()) {
                attempt.error(BAD)
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    let res = client.get(url).send()?.error_for_status()?;
    limited(res, MAX_ART)
}

fn clean(row: &mut Value) -> bool {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]*>").unwrap());
    let Some(obj) = row.as_object_mut() else {
        return false;
    };
    obj.retain(|key, value| {
        if !matches!(
            key.as_str(),
            "title"
                | "isbn"
                | "author"
                | "cover"
                | "pages"
                | "summary"
                | "year"
                | "date"
                | "pub"
                | "bytes"
        ) {
            return false;
        }
        let raw = match value {
            Value::String(s) => std::mem::take(s),
            Value::Number(n) if n.as_i64() != Some(0) => n.to_string(),
            _ => return false,
        };
        let plain = TAG.replace_all(&raw, "");
        let cleaned: String = html_escape::decode_html_entities(&plain)
            .trim()
            .chars()
            .take(12000)
            .collect();
        if cleaned.is_empty() {
            return false;
        }
        *value = Value::String(cleaned);
        true
    });
    if let Some(year) = text(&row["date"])
        .get(..4)
        .filter(|s| s.bytes().all(|c| c.is_ascii_digit()))
    {
        row["year"] = json!(year);
    }
    !text(&row["title"]).is_empty()
}

fn candidates(q: &Query<'_>, replies: Vec<(&str, Result<Vec<Value>>)>) -> Value {
    static PAGES: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[1-9][0-9]{0,5}$").unwrap());
    let mut hits = Vec::new();
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    let mut blocked = HashSet::new();
    let mut verified = q.primary.clone();
    let series = text(&q.input["series"]);
    let cat = text(&q.input["cat"]);
    for (source, reply) in replies {
        let Ok(rows) = reply else {
            errors.push(source);
            continue;
        };
        for mut fields in rows
            .into_iter()
            .filter_map(|mut row| clean(&mut row).then_some(row))
            .take(8)
        {
            let code = text(&fields["isbn"]).to_owned();
            if source == COVER {
                hits.push(json!({"source":source,"fields":fields,"strong":false,"reason":"cover","rank":5}));
                continue;
            }
            let Some(reason) = matching::identity(q, &fields) else {
                if !code.is_empty() {
                    blocked.insert(code);
                }
                continue;
            };
            if !PAGES.is_match(text(&fields["pages"])) {
                fields.as_object_mut().unwrap().remove("pages");
            }
            let title = text(&fields["title"]);
            if !seen.insert((
                source,
                code.clone(),
                norm(title),
                text(&fields["date"]).to_owned(),
            )) {
                continue;
            }
            let shared = reason == "isbn";
            let strong = shared
                && !q.title.trim().is_empty()
                && q.primary.len() == 1
                && q.primary.contains(&code)
                && (q.author.is_empty() || !text(&fields["author"]).is_empty());
            if shared {
                verified.insert(code);
            }
            let name = if !series.is_empty() && matching::agrees(q, &q.title, title, shared) {
                &q.title
            } else {
                title
            };
            fields["title"] = json!(work_title(name, series, cat));
            hits.push(json!({"source":source,"fields":fields,"strong":strong,"reason":reason,"rank":if strong{10}else{3}}));
        }
    }
    // A CDN filename cannot prove an edition. Contradiction from any provider
    // also disqualifies that ISBN from the editor's automatic missing-field fill.
    hits.retain_mut(|hit| {
        let code = text(&hit["fields"]["isbn"]);
        if hit["source"] == COVER {
            return !blocked.contains(code) && verified.contains(code);
        }
        if blocked.contains(code) {
            hit["strong"] = json!(false);
        }
        true
    });
    hits.sort_by_key(|hit| Reverse(hit["rank"].as_i64()));
    json!({"status":"ok","message":"","candidates":hits,"unavailable":errors})
}

// Never hold the database writer gate while waiting for DNS or the network.
pub(crate) fn md5_context(
    home: &std::path::Path,
    args: &Value,
) -> Result<(Option<Value>, Option<Url>)> {
    use crate::{catalog, importer, require, storage};
    let hash = text(&args["md5"]).trim().to_ascii_lowercase();
    require(
        hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "MD5 应为 32 位十六进制字符",
    )?;
    let enabled = args["sources"].as_array().ok_or("请选择刮削源")?;
    let endpoint = if enabled.iter().any(|item| item == "MD5") {
        let settings = storage::settings(home)?;
        let template = text(&settings["md5Lookup"]);
        // A shared server may have been reconfigured after the confirmation dialog.
        require(
            !template.is_empty() && args["md5Lookup"] == template,
            "MD5 服务已变更，请刷新媒体库后重新确认",
        )?;
        Some(storage::md5_endpoint(template, &hash)?)
    } else {
        None
    };
    let mut id = importer::known_id(home, &hash)?;
    let mut local_edition = None;
    let books = home.join("Books");
    if id.is_none() && crate::store::database(&books).is_file() {
        use rusqlite::OptionalExtension;
        let db = crate::ro(&crate::store::checked_database(&books)?)?;
        let cached = crate::open_db(home)?
            .query_row("SELECT sha FROM file_md5 WHERE md5=?1", [&hash], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        let entry = db
            .query_row(
                "SELECT work, json_extract(data,'$.title') FROM editions WHERE trash IS NULL
             AND (sha=?2 OR json_extract(data,'$.sourceMD5')=?1)",
                rusqlite::params![hash, cached],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((work, title)) = entry {
            id = Some(work);
            local_edition = Some(title);
        }
    }
    let local = if let Some(id) = id {
        let work = catalog::detail(home, id)?;
        let meta = &work["meta"];
        let mut fields = json!({"title":work["书名"],"author":work["作者"],"year":work["年份"],
            "isbn":meta.get("isbn13").filter(|s|!text(s).is_empty()).unwrap_or(&work["isbn"]),
            "pages":meta["页数"],"pub":meta["出版社"],"date":meta["出版日期"],"summary":meta["简介"]});
        // An edition in a translated language must not inherit the original ISBN.
        if let Some(title) = local_edition {
            fields = json!({"title":title, "author":work["作者"]});
        } else if work["md5"] != hash {
            let variants = crate::read_json(&crate::resources(home)?.join("Translations.json"))?;
            if let Some(v) = variants["variants"][id.to_string()]
                .as_object()
                .and_then(|map| {
                    map.values().find(|v| {
                        v["hashes"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|h| h == &hash))
                    })
                })
            {
                fields = json!({"title":v["title"],"isbn":v["isbn"],"author":work["作者"]});
            }
        }
        Some(fields)
    } else {
        None
    };
    Ok((local, endpoint))
}

pub(crate) fn fetch_md5(url: &Url) -> Result<Value> {
    let client = crate::transfer::pinned_client(
        url.domain().ok_or("MD5 服务地址无效")?,
        Duration::from_secs(7),
    )?;
    let response = client
        .get(url.clone())
        .header("Accept", "application/json")
        .send()?;
    crate::require(response.status().is_success(), "MD5 服务请求失败")?;
    Ok(serde_json::from_slice(&limited(response, 1_000_000)?)?)
}

fn md5_fields(mut row: Value, hash: &str) -> Result<Value> {
    // Some catalogs return a list even for an exact file lookup. Never
    // arbitrarily select the first result when more than one book matches.
    if let Some(items) = row.get_mut("items") {
        let items = items.as_array_mut().ok_or("MD5 响应格式不正确")?;
        if items.is_empty() {
            return Ok(Value::Null);
        }
        crate::require(items.len() == 1 && items[0].is_object(), "MD5 对应多个记录")?;
        row = items[0].take();
        for (field, list) in [("author", "authors"), ("pub", "publishers")] {
            if row[field].is_null() {
                if let Some(names) = row[list].as_array() {
                    row[field] = json!(names
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "));
                }
            }
        }
        if row["pages"].is_null() {
            row["pages"] = row["page_count"].take();
        }
    }
    if let Some(echo) = row.get("md5") {
        crate::require(text(echo).eq_ignore_ascii_case(hash), "MD5 不匹配")?;
    }
    if let Some(isbn) = row.get("isbn").filter(|v| !v.is_null() && *v != "") {
        let codes = isbns([text(isbn)]);
        crate::require(codes.len() == 1, "ISBN 无效")?;
        row["isbn"] = json!(codes.into_iter().next());
    }
    let has_title = clean(&mut row);
    crate::require(
        has_title || !text(&row["isbn"]).is_empty(),
        "缺少书名或 ISBN",
    )?;
    if let Some(cover) = row.get("cover") {
        if !Url::parse(text(cover)).is_ok_and(|url| allowed_cover(&url)) {
            row.as_object_mut().unwrap().remove("cover");
        }
    }
    Ok(row)
}

pub(crate) fn with_md5(
    mut args: Value,
    local: Option<Value>,
    endpoint: Option<&Url>,
    fetch: impl FnOnce(&Url) -> Result<Value>,
) -> Result<Value> {
    let hash = text(&args["md5"]).trim().to_ascii_lowercase();
    let mut resolved = Vec::new();
    let mut failed = false;
    if let Some(mut row) = local {
        if clean(&mut row) {
            resolved.push(("当前媒体库", row));
        }
    }
    if let Some(url) = endpoint {
        match fetch(url).and_then(|row| md5_fields(row, &hash)) {
            Ok(Value::Null) => {}
            Ok(row) => resolved.push(("MD5", row)),
            Err(_) => failed = true,
        }
    }
    let codes = isbns(resolved.iter().map(|(_, row)| text(&row["isbn"])));
    let selected = isbns([text(&args["isbn"])]);
    let conflict = codes.len() > 1
        || (!selected.is_empty() && !codes.is_empty() && selected.is_disjoint(&codes));
    if !conflict && text(&args["isbn"]).trim().is_empty() && codes.len() == 1 {
        args["isbn"] = json!(codes.iter().next());
    }
    // Only the opted-in endpoint receives a hash. The other providers can use
    // a resolved ISBN, but never the hash, service URL or local file path.
    args.as_object_mut().unwrap().remove("md5");
    args.as_object_mut().unwrap().remove("md5Lookup");
    let mut result = lookup(&args)?;
    if failed {
        result["unavailable"]
            .as_array_mut()
            .unwrap()
            .push(json!("MD5"));
    }
    result["identifierConflict"] = json!(conflict);
    let hits = result["candidates"].as_array_mut().unwrap();
    if conflict {
        for hit in hits.iter_mut() {
            hit["strong"] = json!(false)
        }
    }
    for (source, fields) in resolved.into_iter().rev() {
        hits.insert(
            0,
            json!({"source":source,"reason":"md5","strong":false,"fields":fields}),
        );
    }
    Ok(result)
}

pub fn lookup(args: &Value) -> Result<Value> {
    let enabled = args["sources"].as_array().ok_or("请选择刮削源")?;
    let selected: Vec<_> = SOURCES
        .into_iter()
        .filter(|&source| enabled.iter().any(|v| v == source))
        .collect();
    let q = Query::new(args);
    if selected.is_empty() || (q.title.trim().is_empty() && q.primary.is_empty()) {
        return Ok(candidates(&q, Vec::new()));
    }
    let client = Client::builder()
        .user_agent("OmniLibrary/0.1 (personal metadata lookup)")
        .timeout(Duration::from_secs(7))
        .https_only(true)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 10
                || attempt
                    .previous()
                    .first()
                    .is_none_or(|old| old.origin() != attempt.url().origin())
            {
                attempt.error("invalid provider redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    // Keep provider order deterministic even when a later source finishes first.
    let next = AtomicUsize::new(0);
    let mut replies = std::thread::scope(|scope| -> Result<_> {
        let handles: Vec<_> = (0..selected.len().min(5))
            .map(|_| {
                scope.spawn(|| {
                    let mut result = Vec::new();
                    while let Some(&source) = selected.get(next.fetch_add(1, Ordering::Relaxed)) {
                        result.push((source, providers::request(&client, source, &q)));
                    }
                    result
                })
            })
            .collect();
        let mut replies = Vec::new();
        for handle in handles {
            replies.extend(handle.join().map_err(|_| "刮削任务中断")?)
        }
        Ok(replies)
    })?;
    replies.sort_by_key(|(source, _)| SOURCES.iter().position(|s| s == source));
    Ok(candidates(&q, replies))
}

#[cfg(test)]
mod tests;
