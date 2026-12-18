use super::{text, Query, COVER, MAX_ART};
use crate::{identity::isbns, Result};
use regex::Regex;
use reqwest::{blocking::Client, header::CONTENT_LENGTH, StatusCode};
use serde_json::{json, Value};
use std::{sync::LazyLock, time::Duration};

fn market(language: &str) -> &'static str {
    match language {
        "chi" => "CN",
        "ger" => "DE",
        "fre" => "FR",
        "spa" => "ES",
        "jpn" => "JP",
        "ita" => "IT",
        "cze" => "CZ",
        "dut" => "NL",
        "por" => "PT",
        "pol" => "PL",
        "hun" => "HU",
        "nor" => "NO",
        "rum" => "RO",
        "slo" => "SK",
        "kor" => "KR",
        _ => "US",
    }
}

fn authors(rows: &Value, key: &str) -> String {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            if key.is_empty() {
                row.as_str()
            } else {
                row[key].as_str()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn publication_xml(bytes: &[u8]) -> Result<Vec<Value>> {
    let raw = std::str::from_utf8(bytes)?;
    let (_, end) = raw.split_once("</ISFDB>").ok_or("invalid XML")?;
    let xml = &raw[..raw.len() - end.len()];
    // ISFDB may append a non-XML footer. Keep DTDs disabled and forbid custom entities.
    if xml.contains("<!ENTITY") {
        return Err("invalid XML".into());
    }
    let doc = roxmltree::Document::parse(xml)?;
    let publications = doc.descendants().filter(|n| n.has_tag_name("Publication"));
    let mut rows = Vec::new();
    for row in publications {
        let field = |key: &str| {
            row.children()
                .find(|n| n.has_tag_name(key))
                .and_then(|n| n.text())
        };
        let by = row
            .descendants()
            .filter(|n| n.has_tag_name("Author"))
            .map(|n| n.text().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(", ");
        rows.push(json!({
            "title": field("Title"), "author": by, "date": field("Year"),
            "pub": field("Publisher"), "isbn": field("Isbn"), "pages": field("Pages"),
            "cover": field("Image")
        }));
    }
    Ok(rows)
}

// Source-specific allowlists keep transport fields and unrelated edition data out of the editor.
pub(super) fn records(
    source: &str,
    q: &Query<'_>,
    fetch: impl Fn(&str, &[(&str, &str)]) -> Result<Vec<u8>>,
) -> Result<Vec<Value>> {
    let title = q.title.as_str();
    let author = q.author.as_str();
    let lang = text(&q.input["language"]);
    let isbn = q
        .primary
        .iter()
        .min()
        .map(String::as_str)
        .unwrap_or_default();
    let get = |url: &str, params: &[(&str, &str)]| -> Result<Value> {
        Ok(serde_json::from_slice(&fetch(url, params)?)?)
    };
    let mut rows = Vec::new();
    match source {
        "Open Library" if !isbn.is_empty() => {
            let key = format!("ISBN:{isbn}");
            let data = get(
                "https://openlibrary.org/api/books",
                &[("bibkeys", &key), ("format", "json"), ("jscmd", "data")],
            )?;
            if let Some(x) = data.get(&key) {
                rows.push(json!({
                    "title":x["title"], "author":authors(&x["authors"],"name"),
                    "date":x["publish_date"], "pub":x["publishers"][0]["name"],
                    "isbn":isbn, "pages":x["number_of_pages"], "cover":x["cover"]["large"]
                }));
            }
        }
        "Open Library" => {
            let fields = "title,author_name,first_publish_year,cover_i,isbn,publisher,number_of_pages_median";
            let data = get(
                "https://openlibrary.org/search.json",
                &[
                    ("title", title),
                    ("author", author),
                    ("limit", "4"),
                    ("fields", fields),
                ],
            )?;
            for x in data["docs"].as_array().ok_or("missing docs")? {
                // Search combines editions. Page counts and ISBNs do not identify this particular title.
                let publisher = x["publisher"]
                    .as_array()
                    .filter(|a| a.len() == 1)
                    .map(|a| &a[0]);
                let cover = x["cover_i"].as_u64().filter(|id| *id > 0).map(|id| {
                    format!("https://covers.openlibrary.org/b/id/{id}-L.jpg?default=false")
                });
                rows.push(
                    json!({"title":x["title"],"author":authors(&x["author_name"],""),
                    "date":x["first_publish_year"], "pub":publisher, "cover":cover}),
                );
            }
        }
        "Google Books" => {
            let query = if !isbn.is_empty() {
                format!("isbn:{isbn}")
            } else if author.is_empty() {
                format!("intitle:{title}")
            } else {
                format!("intitle:{title} inauthor:{author}")
            };
            let data = get(
                "https://www.googleapis.com/books/v1/volumes",
                &[("q", &query), ("maxResults", "4")],
            )?;
            for item in data["items"].as_array().into_iter().flatten() {
                let x = item.get("volumeInfo").ok_or("missing volumeInfo")?;
                let codes = isbns(
                    x["industryIdentifiers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id["identifier"].as_str()),
                );
                rows.push(
                    json!({"title":x["title"], "author":authors(&x["authors"],""),
                    "date":x["publishedDate"], "pub":x["publisher"], "isbn":codes.iter().min(),
                    "pages":x["pageCount"], "summary":x["description"],
                    "cover":text(&x["imageLinks"]["thumbnail"]).replace("http://","https://")}),
                );
            }
        }
        "Apple Books" => {
            let country = market(lang);
            let mut data = if isbn.is_empty() {
                json!({"results":[]})
            } else {
                get(
                    "https://itunes.apple.com/lookup",
                    &[("isbn", isbn), ("country", country)],
                )?
            };
            let exact = !data["results"]
                .as_array()
                .ok_or("missing results")?
                .is_empty();
            if !exact {
                data = get(
                    "https://itunes.apple.com/search",
                    &[
                        ("term", &format!("{title} {author}")),
                        ("media", "ebook"),
                        ("entity", "ebook"),
                        ("country", country),
                        ("limit", "8"),
                    ],
                )?;
            }
            for x in data["results"].as_array().ok_or("missing results")? {
                if x["kind"] != "ebook" {
                    continue;
                }
                rows.push(json!({"title":x["trackName"], "author":x["artistName"],
                    "date":text(&x["releaseDate"]).chars().take(10).collect::<String>(),
                    "isbn":if exact {isbn} else {""}, "summary":x["description"],
                    "cover":text(&x["artworkUrl100"]).replace("100x100","2400x2400")}));
            }
        }
        "ISFDB" => {
            if !isbn.is_empty() {
                return publication_xml(&fetch(
                    &format!("https://www.isfdb.org/cgi-bin/rest/getpub.cgi?{isbn}"),
                    &[],
                )?);
            }
        }
        "Crossref" => {
            if lang != "eng" && isbn.is_empty() {
                return Ok(rows);
            }
            let data = if isbn.is_empty() {
                get(
                    "https://api.crossref.org/works",
                    &[
                        ("query.title", title),
                        ("query.author", author),
                        ("rows", "4"),
                    ],
                )?
            } else {
                get(
                    "https://api.crossref.org/works",
                    &[("filter", &format!("isbn:{isbn}")), ("rows", "4")],
                )?
            };
            for x in data["message"]["items"].as_array().ok_or("missing items")? {
                let by = x["author"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| {
                        format!("{} {}", text(&a["given"]), text(&a["family"]))
                            .trim()
                            .to_owned()
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                rows.push(json!({"title":x["title"][0], "author":by, "date":x["published"]["date-parts"][0][0],
                    "pub":x["publisher"], "isbn":x["ISBN"][0], "summary":x["abstract"]}));
            }
        }
        _ => return Err("不支持的刮削源".into()),
    }
    Ok(rows)
}

pub(super) fn publisher_covers(q: &Query<'_>, head: impl Fn(&str) -> Option<u64>) -> Vec<Value> {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").unwrap());
    if q.input["language"] != "eng" {
        return Vec::new();
    }
    let title = q.title.to_lowercase().replace(['\'', '’'], "");
    let slug = BREAK.replace_all(&title, "-");
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return Vec::new();
    }
    let mut codes: Vec<_> = q.codes.iter().collect();
    codes.sort();
    let mut covers = Vec::new();
    for code in codes.into_iter().take(6) {
        let url = format!(
            "https://d28hgpri8am2if.cloudfront.net/book_images/onix/cvr{code}/{slug}-{code}_hr.jpg"
        );
        if let Some(size) = head(&url).filter(|v| (1..=MAX_ART).contains(v)) {
            covers.push(json!({
                "cover": url, "title": q.title, "isbn": code, "bytes": size.to_string()
            }));
        }
    }
    covers
}

pub(super) fn request(client: &Client, source: &str, q: &Query<'_>) -> Result<Vec<Value>> {
    if source == COVER {
        return Ok(publisher_covers(q, |url| {
            let response = client
                .head(url)
                .timeout(Duration::from_secs(4))
                .send()
                .ok()?;
            if response.status() != StatusCode::OK || response.url().as_str() != url {
                return None;
            }
            response
                .headers()
                .get(CONTENT_LENGTH)?
                .to_str()
                .ok()?
                .parse()
                .ok()
        }));
    }
    records(source, q, |url, params| {
        let res = client.get(url).query(params).send()?.error_for_status()?;
        super::limited(res, 3_000_000)
    })
}
