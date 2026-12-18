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

pub fn lookup(args: &Value) -> Result<Value> {
    let enabled = args["sources"].as_array().ok_or("请选择刮削源")?;
    let selected: Vec<_> = SOURCES
        .into_iter()
        .filter(|&source| enabled.iter().any(|v| v == source))
        .collect();
    let q = Query::new(args);
    if selected.is_empty() {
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
