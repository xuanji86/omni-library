// All requests here are initiated by a user pressing Search. Automatic import
// only calls the code-based providers, never these title or person endpoints.
use super::{clean, client, names, strval, year, Lookup, Movie, BAD};
use crate::{
    media::{arg, name},
    require, storage, Result, Runtime,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use url::Url;

pub(in crate::media::jav) fn title(input: &str) -> String {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[ ._\-(\[]+(?:s\d{1,3}e\d+|(?:19|20)\d{2}|(?:480|720|1080|2160)p|web[- .]?dl|bluray|x26[45]|h26[45])\b").unwrap()
    });
    let s = input
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .replace(['.', '_'], " ");
    SUFFIX
        .split(&s)
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn get(cx: &Lookup, host: &str, path: &str, params: &[(&str, &str)]) -> Result<Value> {
    let mut url = Url::parse(&format!("https://{host}{path}"))?;
    if !params.is_empty() {
        url.query_pairs_mut().extend_pairs(params);
    }
    cx.json(url.to_string(), host)
}
fn rows<'a>(d: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    d[key].as_array().into_iter().flatten().take(3)
}
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default().trim()
}
fn image(cx: &Lookup, raw: &str, hosts: &[&str], width: u32) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    // Bangumi still returns HTTP artwork links. Only the HTTPS CDN is allowed.
    if url.scheme() == "http" && url.host_str() == Some("lain.bgm.tv") {
        url.set_scheme("https").ok()?;
    }
    let (_, b) = cx.fetch(url, hosts, true, None).ok()?;
    let data = storage::jpeg(storage::decode_image(&b).ok()?, width).ok()?;
    Some(STANDARD.encode(data))
}
fn actor(name: &str, bio: &str, avatar: Option<String>, site: &str) -> Value {
    json!({"name":clean(name,128),"bio":clean(bio,2400),"avatar":avatar,"source":site})
}
fn movie(mut m: Movie, cover: Option<String>, site: &str, n: usize) -> Value {
    for s in [&mut m.title, &mut m.director, &mut m.studio, &mut m.series] {
        *s = clean(&s.replace(['\n', '\r'], " "), 256)
    }
    m.actors = clean(&m.actors, 1024);
    m.genres = clean(&m.genres, 1024);
    m.summary = clean(&m.summary, 4096);
    json!({"movie":m,"cover":cover,"source":format!("{site} · {}",n+1)})
}
fn imdb(s: &str) -> bool {
    s.strip_prefix("tt")
        .is_some_and(|d| (7..=10).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}
fn cinemeta(cx: &Lookup, q: &str, series: bool) -> Result<Vec<Value>> {
    let host = "v3-cinemeta.strem.io";
    let kind = if series { "series" } else { "movie" };
    let ids = if imdb(q) {
        vec![q.to_string()]
    } else {
        let mut url = Url::parse(&format!("https://{host}/catalog/{kind}/top/"))?;
        url.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push(&format!("search={q}.json"));
        let d = cx.json(url.to_string(), host)?;
        rows(&d, "metas")
            .map(|r| string(&r["id"]))
            .filter(|s| imdb(s))
            .map(str::to_string)
            .collect()
    };
    let mut out = vec![];
    for id in ids {
        let Ok(d) = get(cx, host, &format!("/meta/{kind}/{id}.json"), &[]) else {
            continue;
        };
        let v = &d["meta"];
        if v["id"] != id || v["type"] != kind || string(&v["name"]).is_empty() {
            continue;
        }
        let m = Movie {
            title: string(&v["name"]).into(),
            year: year(string(&v["releaseInfo"])),
            director: names(&v["director"]),
            actors: names(&v["cast"]),
            genres: names(&v["genres"]),
            summary: string(&v["description"]).into(),
            ..Default::default()
        };
        let art = image(
            cx,
            string(&v["poster"]),
            &["images.metahub.space", "image.tmdb.org"],
            640,
        );
        out.push(movie(m, art, "Cinemeta", out.len()))
    }
    Ok(out)
}
fn tvmaze(cx: &Lookup, q: &str, people: bool) -> Result<Vec<Value>> {
    let host = "api.tvmaze.com";
    let path = if people {
        "/search/people"
    } else {
        "/search/shows"
    };
    let d = get(cx, host, path, &[("q", q)])?;
    let mut out = vec![];
    for hit in d.as_array().ok_or(BAD)?.iter().take(3) {
        let v = &hit[if people { "person" } else { "show" }];
        let name = string(&v["name"]);
        if name.is_empty() {
            continue;
        }
        let art = image(
            cx,
            string(&v["image"]["medium"]),
            &["static.tvmaze.com"],
            480,
        );
        if people {
            let bio = [string(&v["country"]["name"]), string(&v["birthday"])]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            out.push(actor(name, &bio, art, "TVmaze"));
            continue;
        }
        let mut m = Movie {
            title: name.into(),
            series: name.into(),
            year: year(string(&v["premiered"])),
            genres: names(&v["genres"]),
            summary: scraper::Html::parse_fragment(string(&v["summary"]))
                .root_element()
                .text()
                .collect::<Vec<_>>()
                .join(" "),
            ..Default::default()
        };
        if let Some(id) = v["id"].as_u64() {
            if let Ok(cast) = get(cx, host, &format!("/shows/{id}/cast"), &[]) {
                m.actors = names(&Value::Array(
                    cast.as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| c["person"]["name"].clone())
                        .collect(),
                ));
            }
        }
        out.push(movie(m, art, "TVmaze", out.len()))
    }
    Ok(out)
}
fn bangumi(cx: &Lookup, q: &str) -> Result<Vec<Value>> {
    let host = "api.bgm.tv";
    let mut u = Url::parse("https://api.bgm.tv/search/subject")?;
    u.path_segments_mut().unwrap().push(q);
    u.query_pairs_mut().extend_pairs([
        ("type", "2"),
        ("responseGroup", "large"),
        ("max_results", "3"),
    ]);
    let d = cx.json(u.to_string(), host)?;
    let mut out = vec![];
    for v in rows(&d, "list") {
        let m = Movie {
            title: strval(v, &["name_cn", "name"]).into(),
            year: year(string(&v["air_date"])),
            summary: string(&v["summary"]).into(),
            ..Default::default()
        };
        let art = image(
            cx,
            strval(&v["images"], &["large", "common"]),
            &["lain.bgm.tv"],
            640,
        );
        out.push(movie(m, art, "Bangumi", out.len()))
    }
    Ok(out)
}
fn entity_id(id: &str) -> bool {
    id.strip_prefix('Q')
        .is_some_and(|n| !n.is_empty() && n.len() <= 11 && n.bytes().all(|b| b.is_ascii_digit()))
}
// Only request structured credits for the first matched article. Labels are
// fetched in a single batch, not one HTTP request per cast member.
fn credits(cx: &Lookup, id: &str, lang: &str, m: &mut Movie) -> Result<()> {
    require(entity_id(id), BAD)?;
    let host = "www.wikidata.org";
    let entities = |ids: &str, prop: &str| {
        get(
            cx,
            host,
            "/w/api.php",
            &[
                ("action", "wbgetentities"),
                ("format", "json"),
                ("ids", ids),
                ("props", prop),
                ("languages", lang),
                ("languagefallback", "1"),
            ],
        )
    };
    let result = entities(id, "claims")?;
    let claims = &result["entities"][id]["claims"];
    if let Some(date) = claims["P577"][0]["mainsnak"]["datavalue"]["value"]["time"].as_str() {
        m.year = year(date.trim_start_matches('+'))
    }
    let parts = ["P57", "P136", "P272", "P161"].map(|key| {
        claims[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["mainsnak"]["datavalue"]["value"]["id"].as_str())
            .filter(|v| entity_id(v))
            .take(if key == "P161" { 32 } else { 6 })
            .collect::<Vec<_>>()
    });
    let ids = parts
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join("|");
    if !ids.is_empty() {
        let labels = entities(&ids, "labels")?;
        [m.director, m.genres, m.studio, m.actors] = parts.map(|keys| {
            keys.iter()
                .filter_map(|key| labels["entities"][*key]["labels"][lang]["value"].as_str())
                .collect::<Vec<_>>()
                .join("、")
        });
    }
    Ok(())
}
fn wiki(cx: &Lookup, q: &str, site: &str, people: bool, series: bool) -> Result<Vec<Value>> {
    let (lang, keyword) = match site {
        "Wikipedia · 中文" => (
            "zh",
            if people {
                "演员"
            } else if series {
                "电视剧"
            } else {
                "电影"
            },
        ),
        "Wikipedia · 日本語" => (
            "ja",
            if people {
                "俳優"
            } else if series {
                "ドラマ"
            } else {
                "映画"
            },
        ),
        "Wikipedia · English" => (
            "en",
            if people {
                "actor"
            } else if series {
                "TV series"
            } else {
                "film"
            },
        ),
        _ => return Err("未知来源".into()),
    };
    let d = get(
        cx,
        &format!("{lang}.wikipedia.org"),
        "/w/api.php",
        &[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("generator", "search"),
            ("gsrsearch", &format!("{q} {keyword}")),
            ("gsrlimit", "3"),
            ("prop", "extracts|pageimages|pageprops"),
            ("exintro", "1"),
            ("explaintext", "1"),
            ("exlimit", "max"),
            ("piprop", "thumbnail"),
            ("pithumbsize", "500"),
            ("pilicense", "any"),
        ],
    )?;
    let mut pages = rows(&d["query"], "pages").collect::<Vec<_>>();
    pages.sort_by_key(|v| v["index"].as_u64());
    let mut out = vec![];
    for v in pages {
        let title = string(&v["title"]);
        let bio = string(&v["extract"]);
        if title.is_empty() || v["pageprops"].get("disambiguation").is_some() {
            continue;
        }
        let art = image(
            cx,
            string(&v["thumbnail"]["source"]),
            &["upload.wikimedia.org"],
            if people { 320 } else { 640 },
        );
        let src = format!("{site} · {}", v["pageid"].as_u64().unwrap_or(0));
        if people {
            out.push(actor(title, bio, art, &src))
        } else {
            let mut m = Movie {
                title: title.into(),
                summary: bio.into(),
                ..Default::default()
            };
            if out.is_empty() {
                let _ = credits(cx, string(&v["pageprops"]["wikibase_item"]), lang, &mut m);
            }
            out.push(movie(m, art, &src, out.len()))
        }
    }
    Ok(out)
}
pub(in crate::media::jav) fn lookup(
    rt: &Runtime,
    epoch: u64,
    a: &Value,
    people: bool,
) -> Result<Value> {
    let cx = client(rt, epoch)?;
    let q = name(arg(a, "query")?)?;
    require(
        !q.contains(['/', '\\']) && q.chars().count() <= 128,
        "请只输入片名或艺名",
    )?;
    let site = arg(a, "source")?;
    let series = a["episode"] == true;
    let out = match site {
        "LibreDMM" if people => {
            let v = get(&cx, "www.libredmm.com", "/api/v1/actresses", &[("q", q)])?;
            rows(&v, "items")
                .map(|p| {
                    let pic = image(
                        &cx,
                        string(&p["image_url"]),
                        &["pics.dmm.co.jp", "pics.dmm.com", "www.libredmm.com"],
                        320,
                    );
                    actor(string(&p["name"]), string(&p["ruby"]), pic, site)
                })
                .collect()
        }
        "Cinemeta" if !people => cinemeta(&cx, q, series)?,
        "TVmaze" if people || series => tvmaze(&cx, q, people)?,
        "Bangumi" if !people => bangumi(&cx, q)?,
        _ => wiki(&cx, q, site, people, series)?,
    };
    Ok(json!(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_cleanup() {
        assert_eq!(title("Sherlock.S01E04.1080p"), "Sherlock");
        assert_eq!(title("Inception (2010) [1080p]"), "Inception");
        assert_eq!(title("2001 A Space Odyssey"), "2001 A Space Odyssey");
        assert!(imdb("tt1375666"));
        assert!(!imdb("tt1234/other"));
    }
    #[test]
    fn public_metadata_smoke() -> Result<()> {
        if std::env::var_os("OMNI_GENERAL_SMOKE").is_none() {
            return Ok(());
        }
        let p = tempfile::tempdir()?;
        let rt = Runtime::new(p.path().join("db"), p.path().join("legacy"))?;
        let mut missing = vec![];
        for (site, q, people, series) in [
            ("Cinemeta", "Inception", false, false),
            ("TVmaze", "Sherlock", false, true),
            ("Bangumi", "千与千寻", false, false),
            ("Wikipedia · 中文", "盗梦空间", false, false),
            ("Wikipedia · English", "Inception", false, false),
            ("Wikipedia · 日本語", "千と千尋の神隠し", false, false),
            ("TVmaze", "Keanu Reeves", true, false),
            ("Wikipedia · English", "Keanu Reeves", true, false),
            ("LibreDMM", "三上悠亜", true, false),
        ] {
            let v = lookup(
                &rt,
                0,
                &json!({"query":q,"source":site,"episode":series}),
                people,
            );
            match v {
                Ok(rows) if rows[0].is_object() => println!(
                    "SOURCE {site} person={people} hits={} image={} credits={} bio={}",
                    rows.as_array().unwrap().len(),
                    rows[0][if people { "avatar" } else { "cover" }].is_string(),
                    string(&rows[0]["movie"]["actors"]).chars().count(),
                    string(&rows[0]["bio"]).chars().count()
                ),
                e => {
                    eprintln!("MISS {site} {:?}", e.err());
                    missing.push(site)
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
        Ok(())
    }
}
