//! Fixed public metadata endpoints. Every hop, including artwork, is checked
//! against this provider's hosts. A search hit alone is not proof of identity.
pub(super) mod general;
use super::{clean, code, year, Movie};
use crate::{require, Result, Runtime};
use regex::Regex;
use reqwest::blocking::Client;
use scraper::{Html, Selector};
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{atomic::Ordering, LazyLock},
    time::{Duration, Instant},
};
use url::Url;

pub(super) const SITES: &[&str] = &[
    "LibreDMM",
    "R18.dev",
    "JavDB",
    "JAVDatabase",
    "JAV321",
    "JavBus",
    "JAVLibrary",
    "AV-Channel",
    "MGStage",
    "FC2",
    "1Pondo",
    "Caribbeancom",
];
const MISS: &str = "未找到匹配番号";
const BLOCK: &str = "来源要求验证或限制访问";
const BAD: &str = "来源返回的数据无法识别";
const UNTRUSTED: &str = "来源返回了不受信任的地址";

struct Lookup<'a> {
    rt: &'a Runtime,
    epoch: u64,
    client: Client,
    deadline: Instant,
}
impl Lookup<'_> {
    fn fetch(
        &self,
        mut url: Url,
        hosts: &[&str],
        picture: bool,
        form: Option<&str>,
    ) -> Result<(Url, Vec<u8>)> {
        let max = if picture { 10 << 20 } else { 3 << 20 };
        for hop in 0..=2 {
            require(trusted(&url, hosts), UNTRUSTED)?;
            require(
                self.rt.access.0.load(Ordering::SeqCst) == self.epoch,
                "解锁状态已变化",
            )?;
            let remaining = self
                .deadline
                .checked_duration_since(Instant::now())
                .ok_or("查询超时")?;
            let req = match (hop, form) {
                (0, Some(id)) => self.client.post(url.clone()).form(&[("sn", id)]),
                _ => self.client.get(url.clone()),
            };
            let response = req.timeout(remaining).send().map_err(|e| {
                if e.is_timeout() {
                    "查询超时"
                } else {
                    "无法连接来源"
                }
            })?;
            match response.status().as_u16() {
                200 => {}
                301 | 302 | 303 | 307 | 308 => {
                    let target = response
                        .headers()
                        .get("location")
                        .and_then(|h| h.to_str().ok())
                        .ok_or(BAD)?;
                    url = url.join(target).map_err(|_| UNTRUSTED)?;
                    require(
                        ![
                            "verify",
                            "agecheck",
                            "age_check",
                            "login",
                            "captcha",
                            "challenge",
                        ]
                        .iter()
                        .any(|s| url.path().to_ascii_lowercase().contains(s)),
                        BLOCK,
                    )?;
                    continue;
                }
                401 | 403 | 451 => return Err(BLOCK.into()),
                404 | 410 => return Err(MISS.into()),
                429 => return Err("来源限流，请稍后再试".into()),
                _ => return Err("来源服务不可用".into()),
            }
            let mime = response
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .unwrap_or("");
            if picture {
                require(
                    mime.starts_with("image/") || mime.starts_with("application/octet-stream"),
                    "封面类型不正确",
                )?;
            }
            require(
                response.content_length().unwrap_or_default() <= max,
                "来源响应过大",
            )?;
            let mut bytes = vec![];
            response
                .take(max + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "读取来源失败")?;
            require(bytes.len() as u64 <= max, "来源响应过大")?;
            return Ok((url, bytes));
        }
        Err("跳转次数过多".into())
    }
    fn page(&self, url: String, host: &str, form: Option<&str>) -> Result<(Url, Html)> {
        let (url, body) = self.fetch(Url::parse(&url)?, &[host], false, form)?;
        let html = Html::parse_document(&String::from_utf8_lossy(&body));
        let title = text(&html, "title").to_lowercase();
        require(
            ![
                "just a moment",
                "attention required",
                "age verification",
                "年齢認証",
                "年齢確認",
                "access denied",
                "verify you are",
            ]
            .iter()
            .any(|s| title.contains(s)),
            BLOCK,
        )?;
        Ok((url, html))
    }
    fn json(&self, url: String, host: &str) -> Result<Value> {
        let (_, data) = self.fetch(Url::parse(&url)?, &[host], false, None)?;
        serde_json::from_slice(&data).map_err(|_| BAD.into())
    }
}
fn trusted(u: &Url, hosts: &[&str]) -> bool {
    u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.host_str().is_some_and(|h| hosts.contains(&h))
}
fn strval<'a>(v: &'a Value, fields: &[&str]) -> &'a str {
    fields
        .iter()
        .find_map(|k| v[*k].as_str().map(str::trim).filter(|v| !v.is_empty()))
        .unwrap_or("")
}
fn names(v: &Value) -> String {
    let mut values = vec![];
    for n in v
        .as_array()
        .map_or_else(|| std::slice::from_ref(v), |a| a.as_slice())
        .iter()
        .take(48)
    {
        let s = n
            .as_str()
            .unwrap_or_else(|| {
                strval(
                    n,
                    &["name_kanji", "name_ja", "name", "name_romaji", "name_en"],
                )
            })
            .trim();
        if !s.is_empty() && !values.contains(&s) {
            values.push(s)
        }
    }
    values.join("、")
}
fn item_from_json(site: &str, id: &str, v: &Value) -> Result<(Movie, String)> {
    let mut m = Movie {
        code: id.to_string(),
        ..Default::default()
    };
    let pic = match site {
        "LibreDMM" => {
            let data = &v["movie"];
            require(strval(data, &["code"]).eq_ignore_ascii_case(id), MISS)?;
            m.title = strval(data, &["title"]).into();
            m.year = year(strval(data, &["release_date"]));
            m.actors = names(&data["actresses"]);
            m.director = names(&data["directors"]);
            m.series = names(&data["series"]);
            m.studio = names(&data["makers"]);
            m.genres = names(&data["genres"]);
            m.summary = strval(data, &["description"]).into();
            strval(&data["cover"], &["url", "thumb_url"])
        }
        "R18.dev" => {
            require(strval(v, &["dvd_id"]).eq_ignore_ascii_case(id), MISS)?;
            m.title = strval(v, &["title_ja", "title_en", "title"]).into();
            m.year = year(strval(v, &["release_date"]));
            m.actors = names(&v["actresses"]);
            m.director = names(&v["directors"]);
            m.series = strval(v, &["series_name_ja", "series_name_en", "series_name"]).into();
            m.studio = strval(v, &["maker_name_ja", "maker_name_en"]).into();
            m.summary = strval(v, &["description", "description_en", "comment_en"]).into();
            m.genres = names(&v["categories"]);
            strval(v, &["jacket_full_url", "jacket_thumb_url"])
        }
        "1Pondo" | "Caribbeancom" => {
            require(strval(v, &["MovieID"]) == id, MISS)?;
            m.title = strval(v, &["Title", "TitleEn"]).into();
            m.year = year(strval(v, &["Release", "Year"]));
            m.studio = site.into();
            m.actors = strval(v, &["Actor"]).into();
            m.series = strval(v, &["Series", "SeriesEn"]).into();
            m.summary = strval(v, &["Desc", "DescEn"]).into();
            m.genres = names(&v["UCNAME"]);
            strval(v, &["ThumbUltra", "ThumbHigh", "MovieThumb", "ThumbMed"])
        }
        _ => return Err(BAD.into()),
    };
    Ok((m, pic.into()))
}
fn json_source(cx: &Lookup, site: &str, id: &str) -> Result<(Movie, String, String)> {
    let data = match site {
        "LibreDMM" => cx.json(
            format!("https://www.libredmm.com/api/v1/movies/{id}"),
            "www.libredmm.com",
        )?,
        "R18.dev" => {
            let base = "https://r18.dev/videos/vod/movies/detail/-";
            let found = cx.json(format!("{base}/dvd_id={id}/json"), "r18.dev")?;
            let cid = strval(&found, &["content_id"]);
            require(
                !cid.is_empty()
                    && cid.len() <= 64
                    && cid
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
                MISS,
            )?;
            let detail = cx.json(format!("{base}/combined={cid}/json"), "r18.dev")?;
            require(strval(&detail, &["content_id"]) == cid, MISS)?;
            detail
        }
        "1Pondo" | "Caribbeancom" => {
            let host = if site == "1Pondo" {
                "www.1pondo.tv"
            } else {
                "www.caribbeancom.com"
            };
            cx.json(
                format!("https://{host}/dyn/phpauto/movie_details/movie_id/{id}.json"),
                host,
            )?
        }
        _ => return Err(BAD.into()),
    };
    let (m, pic) = item_from_json(site, id, &data)?;
    let front = match site {
        "LibreDMM" => strval(&data["movie"]["cover"], &["thumb_url"]),
        "R18.dev" => strval(&data, &["jacket_thumb_url"]),
        _ => "",
    };
    Ok((m, pic, front.to_string()))
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("fixed metadata selector")
}
fn plain(el: scraper::ElementRef<'_>) -> String {
    el.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}
fn text(doc: &Html, css: &str) -> String {
    doc.select(&selector(css))
        .next()
        .map(plain)
        .unwrap_or_default()
}
fn attr(doc: &Html, css: &str, key: &str) -> String {
    doc.select(&selector(css))
        .find_map(|e| e.attr(key))
        .unwrap_or("")
        .trim()
        .into()
}
fn links(doc: &Html, css: &str) -> String {
    let mut values = vec![];
    for el in doc.select(&selector(css)).take(48) {
        let value = plain(el);
        if !value.is_empty() && !values.contains(&value) {
            values.push(value)
        }
    }
    values.join("、")
}
fn search_link(doc: &Html, site: &str, id: &str, base: &Url) -> Result<String> {
    let (css, child, prefix) = match site {
        "JavDB" => (".movie-list .item a[href]", ".video-title strong", "/v/"),
        "JAVLibrary" => (".videos .video a[href], .video a[href]", ".id", "/en/"),
        "AV-Channel" => ("a[href^='/c/']", "span", "/c/"),
        _ => return Err(MISS.into()),
    };
    for el in doc.select(&selector(css)) {
        let Some(link) = el.attr("href").and_then(|s| base.join(s).ok()) else {
            continue;
        };
        if link.origin() != base.origin() || !link.path().starts_with(prefix) {
            continue;
        }
        let key = if site == "AV-Channel" {
            link.path()
                .trim_end_matches('/')
                .trim_start_matches(prefix)
                .to_uppercase()
        } else {
            el.select(&selector(child))
                .next()
                .map(plain)
                .unwrap_or_default()
                .to_uppercase()
        };
        if key == id {
            return Ok(link.to_string());
        }
    }
    Err(MISS.into())
}
fn date_from(s: &str) -> String {
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:19|20)[0-9]{2}[-/年.][0-9]{1,2}").unwrap());
    DATE.find(s).map_or_else(String::new, |m| year(m.as_str()))
}
fn html_item(site: &str, id: &str, url: &Url, doc: &Html) -> Result<(Movie, String)> {
    let mut m = Movie {
        code: id.to_string(),
        ..Default::default()
    };
    let mut pic: String;
    let mut proof = String::new();
    let scope = match site {
        "JavDB" => {
            proof = text(doc, "h2.title strong");
            m.title = text(doc, "h2.title .current-title");
            if m.title.is_empty() {
                m.title = text(doc, "h2.title")
            }
            m.director = links(doc, ".movie-panel-info a[href*='/directors/']");
            m.studio = links(doc, ".movie-panel-info a[href*='/makers/']");
            m.actors = links(doc, ".movie-panel-info a[href*='/actors/']");
            m.genres = links(doc, ".movie-panel-info a[href*='/tags']");
            m.series = links(doc, ".movie-panel-info a[href*='/series/']");
            m.summary = text(doc, ".movie-description");
            pic = attr(doc, "img.video-cover", "src");
            ".movie-panel-info"
        }
        "JAVDatabase" => {
            m.title = text(doc, "h1");
            m.actors = links(doc, ".movietable a[href*='/idols/']");
            m.series = links(doc, ".movietable a[href*='/series/']");
            m.studio = links(doc, ".movietable a[href*='/studios/']");
            m.director = links(doc, ".movietable a[href*='/directors/']");
            m.genres = links(doc, ".movietable a[href*='/genres/']");
            pic = attr(doc, "#poster-container img", "src");
            ".movietable"
        }
        "JAV321" => {
            proof = text(doc, ".panel-heading h3 small");
            m.title = text(doc, ".panel-heading h3");
            m.actors = links(doc, ".panel-body .col-md-9 a[href*='/star/']");
            m.genres = links(doc, ".panel-body .col-md-9 a[href*='/genre/']");
            m.studio = links(doc, ".panel-body .col-md-9 a[href*='/company/']");
            pic = attr(doc, "video#vjs_sample_player[poster]", "poster");
            if pic.is_empty() {
                pic = attr(doc, ".panel-body .col-md-3 img", "src");
            }
            if !proof.is_empty() {
                m.title = m.title.trim_end_matches(&proof).trim_end().to_owned();
            }
            ".panel-body .col-md-9"
        }
        "JavBus" => {
            m.title = text(doc, "h3");
            m.actors = links(doc, ".info a[href*='/star/'], #star-div .star-name a");
            m.director = links(doc, ".info a[href*='/director/']");
            m.studio = links(doc, ".info a[href*='/studio/']");
            m.series = links(doc, ".info a[href*='/series/']");
            m.genres = links(doc, ".info a[href*='/genre/']");
            pic = attr(doc, "a.bigImage", "href");
            ".info"
        }
        "JAVLibrary" => {
            proof = text(doc, "#video_id .text");
            m.title = text(doc, "#video_title");
            m.actors = links(doc, "#video_cast .star a");
            m.studio = text(doc, "#video_maker .text");
            m.director = text(doc, "#video_director .text");
            m.genres = links(doc, "#video_genres .genre");
            pic = attr(doc, "#video_jacket_img", "src");
            "#video_date"
        }
        "MGStage" => {
            m.title = text(doc, ".common_detail_cover h1, .detail_data h1, h1");
            pic = attr(doc, "a#EnlargeImage", "href");
            for row in doc.select(&selector(".detail_data tr")) {
                let Some(th) = row.select(&selector("th")).next() else {
                    continue;
                };
                let val = row
                    .select(&selector("td"))
                    .next()
                    .map(plain)
                    .unwrap_or_default();
                match plain(th).trim_end_matches([':', '：']) {
                    "品番" => proof = val,
                    "出演" | "出演者" => m.actors = val,
                    "メーカー" => m.studio = val,
                    "監督" => m.director = val,
                    "シリーズ" => m.series = val,
                    "ジャンル" => m.genres = val,
                    _ => {}
                }
            }
            ".detail_data"
        }
        "FC2" => {
            let number = id.strip_prefix("FC2-PPV-").ok_or(MISS)?;
            require(
                url.path() == format!("/article/{number}/")
                    && !text(
                        doc,
                        ".items_article_Mainitem h3, .items_article_headerInfo h3",
                    )
                    .is_empty(),
                MISS,
            )?;
            proof = id.to_string();
            m.title = text(
                doc,
                ".items_article_Mainitem h3, .items_article_headerInfo h3",
            );
            m.studio = links(doc, "a[href*='/users/']");
            m.genres = links(doc, ".items_article_TagArea a");
            pic = attr(doc, ".items_article_MainitemThumb img", "src");
            ".items_article_Mainitem"
        }
        "AV-Channel" => {
            require(
                url.path()
                    .trim_end_matches('/')
                    .trim_start_matches("/c/")
                    .eq_ignore_ascii_case(id),
                MISS,
            )?;
            proof = text(doc, ".content-detail");
            m.title = text(doc, ".content-title");
            m.studio = links(doc, ".content-detail a[href^='/maker/']");
            m.actors = links(doc, ".content-detail a[href^='/act/']");
            m.director = links(doc, ".content-detail a[href^='/director/']");
            m.genres = links(doc, ".content-detail a[href^='/cat/']");
            pic = format!(
                "https://img2.av-channel.com/pict/{}/{id}/P/pac_a.jpg",
                &id[..1]
            );
            ".content-detail"
        }
        _ => return Err(BAD.into()),
    };
    if m.title.is_empty() {
        m.title = attr(doc, "meta[property='og:title']", "content")
    }
    if proof.is_empty() {
        proof = m.title.clone()
    }
    require(code(&proof) == id, MISS)?;
    m.title = m
        .title
        .trim_start_matches(id)
        .trim_matches([' ', '-', '|', '：'])
        .to_string();
    if m.summary.is_empty() {
        m.summary = attr(doc, "meta[property='og:description']", "content")
    }
    m.year = date_from(&text(doc, scope));
    if pic.is_empty() {
        pic = attr(doc, "meta[property='og:image']", "content")
    }
    Ok((
        m,
        if pic.is_empty() {
            String::new()
        } else {
            url.join(&pic).map(|v| v.to_string()).unwrap_or_default()
        },
    ))
}

fn html_source(cx: &Lookup, site: &str, id: &str) -> Result<(Movie, String)> {
    let (host, path) = match site {
        "JavDB" => ("javdb.com", format!("/search?q={id}&f=all")),
        "JAVDatabase" => (
            "www.javdatabase.com",
            format!("/movies/{}/", id.to_ascii_lowercase()),
        ),
        "JAV321" => ("jp.jav321.com", "/search".into()),
        "JavBus" => ("www.javbus.com", format!("/{id}")),
        "JAVLibrary" => (
            "www.javlibrary.com",
            format!("/en/vl_searchbyid.php?keyword={id}"),
        ),
        "AV-Channel" => (
            "www.av-channel.com",
            format!("/keyword/?searchKeyword={id}"),
        ),
        "MGStage" => ("www.mgstage.com", format!("/product/product_detail/{id}/")),
        "FC2" => (
            "adult.contents.fc2.com",
            format!("/article/{}/", id.strip_prefix("FC2-PPV-").ok_or(MISS)?),
        ),
        _ => return Err(BAD.into()),
    };
    let (mut url, mut doc) = cx.page(
        format!("https://{host}{path}"),
        host,
        (site == "JAV321").then_some(id),
    )?;
    if matches!(site, "JavDB" | "AV-Channel")
        || (site == "JAVLibrary" && text(&doc, "#video_id .text").is_empty())
    {
        let detail = search_link(&doc, site, id, &url)?;
        (url, doc) = cx.page(detail, host, None)?;
    }
    html_item(site, id, &url, &doc)
}
fn art_hosts(site: &str) -> &'static [&'static str] {
    match site {
        "LibreDMM" | "R18.dev" => &[
            "pics.dmm.co.jp",
            "pics.dmm.com",
            "www.libredmm.com",
            "r18.dev",
            "image.mgstage.com",
        ],
        "JavDB" => &[
            "c0.jdbstatic.com",
            "c1.jdbstatic.com",
            "c2.jdbstatic.com",
            "javdb.com",
        ],
        "JAV321" => &["www.jav321.com", "jp.jav321.com", "pics.dmm.co.jp"],
        "JAVDatabase" => &["www.javdatabase.com", "pics.dmm.co.jp"],
        "JavBus" => &["www.javbus.com", "www.javbus.org", "pics.dmm.co.jp"],
        "JAVLibrary" => &["www.javlibrary.com", "pics.dmm.co.jp", "c.impact.jp"],
        "MGStage" => &["image.mgstage.com", "www.mgstage.com"],
        "AV-Channel" => &["img2.av-channel.com"],
        "FC2" => &[
            "adult.contents.fc2.com",
            "contents-thumbnail2.fc2.com",
            "contents-thumbnail.fc2.com",
            "contents-thumbnail3.fc2.com",
        ],
        "1Pondo" => &["www.1pondo.tv"],
        "Caribbeancom" => &["www.caribbeancom.com", "b.caribbeancom.com"],
        _ => &[],
    }
}
fn client(rt: &Runtime, epoch: u64) -> Result<Lookup<'_>> {
    Ok(Lookup {
        rt,
        epoch,
        client: Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("OmniLibrary/0.4 (metadata lookup)")
            .connect_timeout(Duration::from_secs(4))
            .build()?,
        deadline: Instant::now() + Duration::from_secs(10),
    })
}

pub(super) fn lookup(rt: &Runtime, epoch: u64, site: &str, raw: &str) -> Result<Value> {
    require(SITES.contains(&site), "未知来源")?;
    let raw = raw.trim().to_ascii_uppercase();
    let id = code(&raw);
    require(
        !id.is_empty() && (id == raw || id.replace('-', "") == raw || id.replace('-', "_") == raw),
        "请核对番号",
    )?;
    if site == "1Pondo" || site == "Caribbeancom" {
        let sep = if site == "1Pondo" { '_' } else { '-' };
        require(
            id.len() == 10
                && id.chars().nth(6) == Some(sep)
                && id.starts_with(|c: char| c.is_ascii_digit()),
            "此来源仅接受日期式番号",
        )?;
    }
    let cx = client(rt, epoch)?;
    let (mut m, pic, front) = if matches!(site, "R18.dev" | "LibreDMM" | "1Pondo" | "Caribbeancom")
    {
        json_source(&cx, site, &id)?
    } else {
        let (m, pic) = html_source(&cx, site, &id)?;
        (m, pic, String::new())
    };
    require(!m.title.trim().is_empty(), BAD)?;
    for f in [&mut m.title, &mut m.studio, &mut m.director, &mut m.series] {
        *f = clean(f, 256)
    }
    m.actors = clean(&m.actors, 1024);
    m.genres = clean(&m.genres, 1024);
    m.summary = clean(&m.summary, 4096);
    let fetch_art = |s: &str| -> Option<Vec<u8>> {
        let mut url = Url::parse(s).ok()?;
        if url.scheme() == "http" {
            url.set_scheme("https").ok()?;
        }
        let (_, bytes) = cx.fetch(url, art_hosts(site), true, None).ok()?;
        Some(bytes)
    };
    let mut result = json!({"movie":m,"source":site});
    let mut art = super::covers::Preview::default();
    if let Some(bytes) = fetch_art(&pic) {
        let _ = art.add(&bytes);
    }
    if front != pic && !front.is_empty() && art.needs_front() {
        if let Some(bytes) = fetch_art(&front) {
            let _ = art.add(&bytes);
        }
    }
    art.attach(&mut result);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_sources_require_exact_identity() -> Result<()> {
        let first = json!({"movie":{"code":"DEMO-123","title":"Fixture","directors":[{"name":"A"}],"cover":{"url":"https://pics.dmm.co.jp/cover.jpg"}}});
        let (m, art) = item_from_json("LibreDMM", "DEMO-123", &first)?;
        assert_eq!(m.director, "A");
        assert!(art.ends_with("/cover.jpg"));
        assert!(item_from_json("LibreDMM", "DEMO-124", &first).is_err());
        let second = json!({"dvd_id":"DEMO-123","title_ja":"Fixture","actresses":[{"name_kanji":"样本"}],"categories":[{"name_ja":"测试"}]});
        let (m, _) = item_from_json("R18.dev", "DEMO-123", &second)?;
        assert_eq!(m.actors, "样本");
        assert_eq!(m.genres, "测试");
        assert!(item_from_json("R18.dev", "DEMO-123", &json!({"content_id":"demo00123"})).is_err());
        for (site, id) in [("1Pondo", "010101_001"), ("Caribbeancom", "010101-001")] {
            let data =
                json!({"MovieID":id,"Title":"Fixture","Year":"2020","ThumbHigh":"sample.jpg"});
            let (m, pic) = item_from_json(site, id, &data)?;
            assert_eq!(m.year, "2020");
            assert_eq!(pic, "sample.jpg");
            assert!(item_from_json(site, "010101_002", &data).is_err())
        }
        Ok(())
    }
    #[test]
    fn html_sources_and_near_matches() -> Result<()> {
        let root = Url::parse("https://javdb.com/search?q=DEMO-123")?;
        let results = Html::parse_document(
            r#"<div class="movie-list"><div class="item">
         <a href="/v/wrong"><span class="video-title"><strong>DEMO-124</strong></span></a>
         <a href="//example.org/a"><span class="video-title"><strong>DEMO-123</strong></span></a>
         <a href="/v/correct"><span class="video-title"><strong>DEMO-123</strong></span></a></div></div>"#,
        );
        assert_eq!(
            search_link(&results, "JavDB", "DEMO-123", &root)?,
            "https://javdb.com/v/correct"
        );
        assert!(search_link(&results, "JavDB", "DEMO-100", &root).is_err());
        for (site,html) in [
        ("JavDB","<h2 class='title'><strong>DEMO-123</strong><span class='current-title'>Fixture</span></h2>"),
        ("JAVDatabase","<h1>DEMO-123 Fixture</h1>"),
        ("JAV321","<div class='panel-heading'><h3>Fixture<small>DEMO-123</small></h3></div>"),
        ("JavBus","<h3>DEMO-123 Fixture</h3>"),
        ("JAVLibrary","<div id='video_id'><span class='text'>DEMO-123</span></div><h3 id='video_title'>Fixture</h3>"),
        ("AV-Channel","<h2 class='content-title'>Fixture</h2><div class='content-detail'>DEMO-123</div>"),
        ("MGStage","<h1>Fixture</h1><div class='detail_data'><table><tr><th>品番：</th><td>DEMO-123</td></tr></table></div>"),
        ("FC2","<div class='items_article_headerInfo'><h3>Fixture</h3></div>")]{
            let (path,id)=if site=="FC2"{("/article/1234567/","FC2-PPV-1234567")}else{("/c/DEMO-123/","DEMO-123")};
            let url=root.join(path)?;
            let doc=Html::parse_document(html);
            let (m,_)=html_item(site,id,&url,&doc)?;
            assert_eq!(m.title,"Fixture","{site}");
            assert!(html_item(site,"DEMO-124",&url,&doc).is_err(),"{site}");
        }
        Ok(())
    }
    #[test]
    fn reject_untrusted_urls_and_non_codes() -> Result<()> {
        for s in [
            "http://pics.dmm.co.jp/1",
            "https://pics.dmm.co.jp.attacker.invalid/1",
            "https://pics.dmm.co.jp:8443/1",
            "https://127.0.0.1/",
            "file:///tmp/1",
        ] {
            assert!(!trusted(&Url::parse(s)?, art_hosts("LibreDMM")))
        }
        let mut url = Url::parse("https://pics.dmm.co.jp/1")?;
        assert!(trusted(&url, art_hosts("LibreDMM")));
        url.set_username("user").unwrap();
        assert!(!trusted(&url, art_hosts("LibreDMM")));
        let tmp = tempfile::tempdir()?;
        let rt = Runtime::new(tmp.path().join("db"), tmp.path().join("old"))?;
        assert!(lookup(&rt, 0, "https://example.org", "DEMO-123").is_err());
        for v in [
            "",
            "DEMO-123.mkv",
            "file:///DEMO-123",
            "DEMO-123?x=secret",
            "DEMO-123 local name",
        ] {
            assert!(lookup(&rt, 0, "LibreDMM", v).is_err())
        }
        rt.access.set_unlocked(false);
        assert_eq!(
            lookup(&rt, 0, "LibreDMM", "DEMO-123")
                .unwrap_err()
                .to_string(),
            "解锁状态已变化"
        );
        Ok(())
    }
    #[test]
    fn public_metadata_smoke() -> Result<()> {
        let Some(cases) = std::env::var_os("OMNI_SOURCE_SMOKE") else {
            return Ok(());
        };
        let tmp = tempfile::tempdir()?;
        let rt = Runtime::new(tmp.path().join("empty"), tmp.path().join("legacy"))?;
        for pair in cases.to_string_lossy().split(',') {
            let (site, id) = pair.split_once(':').unwrap();
            match lookup(&rt, 0, site, id) {
                Ok(v) => {
                    assert_eq!(v["movie"]["code"], id);
                    let populated = [
                        "title", "year", "actors", "director", "studio", "series", "genres",
                        "summary",
                    ]
                    .into_iter()
                    .filter(|k| v["movie"][k].as_str().is_some_and(|s| !s.is_empty()))
                    .collect::<Vec<_>>();
                    println!(
                        "{} exact, fields={:?}, cover={}, poster={}, native={}",
                        site,
                        populated,
                        v["cover"].as_str().map_or(0, str::len),
                        v["poster"].as_str().map_or(0, str::len),
                        v["native"].as_str().map_or(0, str::len)
                    )
                }
                Err(e) => println!("{site} unavailable: {e}"),
            }
        }
        Ok(())
    }
}
