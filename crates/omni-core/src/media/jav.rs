//! Explicit desktop lookup only. Local sidecars are never interpreted as
//! commands or URLs. Only an explicit direct lookup may use the network.
mod covers;
mod direct;
mod people;
use super::{arg, db, ensure_visible, local_asset};
use crate::{require, storage, Result, Runtime};
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, sync::LazyLock};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Movie {
    code: String,
    title: String,
    director: String,
    studio: String,
    actors: String,
    series: String,
    year: String,
    genres: String,
    summary: String,
}
fn code(s: &str) -> String {
    extract(s, false)
}
// Automatic requests are narrower than an explicit, user-reviewed lookup.
// A year, codec, episode label or two different IDs must not trigger a search.
fn extract(s: &str, automatic: bool) -> String {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])(?:(FC2)[-_ ]?(?:PPV[-_ ]?)?([0-9]{5,9})|([0-9]{0,3}[a-z]{2,10})[-_ ]?([0-9]{2,6})|([0-9]{6}[-_][0-9]{3}))(?:[^a-z0-9]|$)").unwrap()
    });
    // IMDb identifiers, video codec tags and season numbers are not catalog codes.
    static IMDB: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])tt\d{7,10}(?:$|[^a-z0-9])").unwrap());
    if automatic && IMDB.is_match(s) {
        return String::new();
    }
    let mut selected = String::new();
    let mut start = 0;
    while let Some(caps) = PATTERN.captures_at(s, start) {
        let matched = caps.get(0).unwrap();
        start = matched.end();
        if start < s.len()
            && !matched
                .as_str()
                .ends_with(|c: char| c.is_ascii_alphanumeric())
        {
            start = s[..start].char_indices().next_back().unwrap().0;
        }
        let value = if let Some(id) = caps.get(2) {
            format!("FC2-PPV-{}", id.as_str())
        } else if let Some(date) = caps.get(5) {
            let raw = date.as_str();
            if automatic {
                let month = raw[..2].parse::<u8>().unwrap();
                let day = raw[2..4].parse::<u8>().unwrap();
                if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
                    continue;
                }
            }
            raw.to_string()
        } else {
            let prefix = caps[3].to_ascii_uppercase();
            let key = prefix.trim_start_matches(|c: char| c.is_ascii_digit());
            if matches!(
                key,
                "TT" | "TMDB"
                    | "IMDB"
                    | "TVDB"
                    | "HDCAM"
                    | "HDRIP"
                    | "WEBDL"
                    | "DOLBY"
                    | "CAMERA"
                    | "MOV"
                    | "GOPR"
                    | "PART"
                    | "CD"
                    | "DISC"
                    | "HEVC"
                    | "AVC"
                    | "MP"
                    | "AAC"
                    | "HD"
                    | "UHD"
                    | "FHD"
                    | "DVD"
                    | "BLURAY"
            ) {
                continue;
            }
            if automatic {
                let n = &caps[4];
                if n.len() < 3
                    || matches!(
                        key,
                        "MOVIE"
                            | "VIDEO"
                            | "FILM"
                            | "BLURAY"
                            | "EP"
                            | "EPISODE"
                            | "SEASON"
                            | "VOL"
                            | "TRACK"
                            | "SAMPLE"
                            | "HDR"
                            | "WEB"
                            | "H264"
                            | "CAM"
                            | "DSC"
                            | "IMG"
                            | "VID"
                            | "AV"
                            | "DTS"
                            | "XVID"
                            | "DD"
                            | "HDTV"
                            | "WEBRIP"
                            | "REMUX"
                            | "AUDIO"
                            | "CHAPTER"
                            | "FINAL"
                            | "TRAILER"
                            | "X264"
                            | "X265"
                    )
                    || matches!(n, "1080" | "2160" | "720" | "480")
                    || (n.len() == 4 && (1900..=2100).contains(&n.parse::<u32>().unwrap()))
                {
                    continue;
                }
                if matched.as_str().trim().contains(' ') {
                    continue;
                }
            }
            format!("{prefix}-{}", &caps[4])
        };
        if !automatic {
            return value;
        }
        if !selected.is_empty() && selected != value {
            return String::new();
        }
        selected = value;
    }
    selected
}
fn clean(s: &str, max: usize) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(max)
        .collect()
}
fn year(s: &str) -> String {
    s.get(..4)
        .and_then(|y| y.parse::<u16>().ok())
        .filter(|n| (1900..=2100).contains(n))
        .map(|n| n.to_string())
        .unwrap_or_default()
}
fn nfo(text: &str) -> Result<Movie> {
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 30000,
        },
    )
    .map_err(|_| "NFO 格式无效")?;
    let root = doc.root_element();
    require(
        root.has_tag_name("movie") || root.has_tag_name("episodedetails"),
        "无法识别此 NFO",
    )?;
    let field = |k: &str| {
        root.children()
            .find(|n| n.has_tag_name(k))
            .and_then(|v| v.text())
            .unwrap_or("")
            .trim()
    };
    let many = |k: &str| {
        root.children()
            .filter(|n| n.has_tag_name(k))
            .filter_map(|n| {
                if k == "actor" {
                    n.children()
                        .find(|v| v.has_tag_name("name"))
                        .and_then(|v| v.text())
                } else {
                    n.text()
                }
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(48)
            .collect::<Vec<_>>()
            .join("、")
    };
    Ok(Movie {
        code: extract(
            &[field("id"), field("uniqueid"), field("num"), field("title")].join(" "),
            true,
        ),
        title: clean(field("title"), 256),
        director: clean(&many("director"), 256),
        studio: clean(field("studio"), 256),
        series: clean(field("set"), 256),
        actors: clean(&many("actor"), 1024),
        genres: clean(&many("genre"), 1024),
        summary: clean(field("plot"), 4096),
        year: year(if field("year").is_empty() {
            field("premiered")
        } else {
            field("year")
        }),
    })
}
fn local(path: &Path, source_title: &str, referenced: bool) -> Result<Value> {
    let mut info = Movie::default();
    let mut cover = covers::Preview::default();
    let mut label = "filename";
    let mut nfo_code = String::new();
    if referenced {
        let side = path.with_extension("nfo");
        if side
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024)
        {
            info = nfo(&fs::read_to_string(side).map_err(|_| "请使用 UTF-8 编码的 NFO")?)?;
            nfo_code = info.code.clone();
            label = "NFO";
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        for suffix in [
            "-poster.jpg",
            "-poster.png",
            "-poster.webp",
            "-cover.jpg",
            "-fanart.jpg",
            ".jpg",
            ".png",
            ".jpeg",
            ".webp",
        ] {
            let art = path.with_file_name(format!("{stem}{suffix}"));
            if art.symlink_metadata().is_ok_and(|m| m.is_file()) {
                if let Ok(bytes) = storage::file_data(&art) {
                    let _ = cover.add(&bytes);
                }
                if cover.complete() {
                    break;
                }
            }
        }
        if info.code.is_empty() {
            info.code = code(stem)
        }
    }
    if info.code.is_empty() {
        info.code = code(source_title)
    }
    let mut result = json!({"movie":info,"source":label,"nfoCode":nfo_code});
    cover.attach(&mut result);
    Ok(result)
}
struct Snapshot {
    movie: Movie,
    cover: Option<String>,
    general: bool,
    paired: bool,
    revision: String,
}
fn snapshot(conn: &rusqlite::Connection, work: &str) -> Result<Snapshot> {
    let (title,director,series,year,details,cover,paired):(String,String,String,Option<i64>,Option<String>,Option<String>,bool)=conn.query_row(
        "SELECT w.title,w.creator,w.collection,w.year,m.metadata,w.cover,coalesce(w.cover IN(p.wide,p.poster),0) FROM works w LEFT JOIN movie_details m ON m.work=w.id LEFT JOIN movie_covers p ON p.work=w.id WHERE w.id=? AND NOT w.archived",[work],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
    let has_details = details.is_some();
    let mut movie: Movie = details
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default();
    let general = has_details && movie.code.is_empty();
    movie.title = title;
    movie.director = director;
    movie.series = series;
    movie.year = year.map(|v| v.to_string()).unwrap_or_default();
    let revision = crate::hex_digest(Sha256::digest(serde_json::to_vec(&(
        &movie, &cover, paired, general,
    ))?));
    Ok(Snapshot {
        general,
        movie,
        cover,
        paired,
        revision,
    })
}
fn filename_title(title: &str, stem: &str, number: &str) -> bool {
    let t = title.trim();
    t.is_empty()
        || (!stem.is_empty() && t.eq_ignore_ascii_case(stem))
        || (!number.is_empty()
            && (t.eq_ignore_ascii_case(number)
                || t.eq_ignore_ascii_case(&number.replace('-', ""))
                || t.eq_ignore_ascii_case(&number.replace('-', "_"))))
}
fn fill_blanks(movie: &mut Movie, old: Movie, stem: &str) -> Result<()> {
    require(
        old.code.is_empty() || old.code == movie.code,
        "原有番号不同，请手动核对",
    )?;
    if !filename_title(&old.title, stem, &movie.code) {
        movie.title = old.title;
    }
    for (to, from) in [
        (&mut movie.director, old.director),
        (&mut movie.series, old.series),
        (&mut movie.year, old.year),
        (&mut movie.actors, old.actors),
        (&mut movie.studio, old.studio),
        (&mut movie.genres, old.genres),
        (&mut movie.summary, old.summary),
    ] {
        if !from.trim().is_empty() {
            *to = from
        }
    }
    Ok(())
}
pub fn dispatch(rt: &Runtime, a: &Value) -> Result<Value> {
    let epoch = rt.access.0.load(std::sync::atomic::Ordering::SeqCst);
    let id = arg(a, "asset")?;
    let action = arg(a, "action")?;
    if matches!(
        action,
        "actor_read" | "actor_save" | "actor_lookup" | "actor_remove"
    ) {
        let value = people::dispatch(rt, a, action, epoch)?;
        require(
            rt.access.0.load(std::sync::atomic::Ordering::SeqCst) == epoch,
            "解锁状态已变化",
        )?;
        return Ok(value);
    }
    let (path, _) = local_asset(rt, id)?;
    let mut conn = db(&rt.home)?;
    let (work,shelf,referenced,title):(String,String,bool,String)=conn.query_row("SELECT w.id,w.library,a.local_path IS NOT NULL,w.title FROM assets a JOIN works w ON a.work=w.id JOIN libraries l ON l.id=w.library WHERE a.id=? AND l.kind IN ('movie','episode') AND NOT w.archived AND NOT l.archived",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|_|"请选择本机影片或剧集")?;
    let stem = if referenced {
        path.file_stem().and_then(|v| v.to_str()).unwrap_or("")
    } else {
        a["importStem"].as_str().unwrap_or("")
    };
    let res = match action {
        "scan" => {
            let before = snapshot(&conn, &work)?;
            let mut result = local(&path, &title, referenced)?;
            let from_file = extract(if stem.is_empty() { &title } else { stem }, true);
            let from_nfo = result["nfoCode"].as_str().unwrap_or_default();
            let id = if !before.movie.code.is_empty() {
                &before.movie.code
            } else if before.general
                || (!from_nfo.is_empty() && !from_file.is_empty() && from_nfo != from_file)
            {
                ""
            } else if from_file.is_empty()
                && !from_nfo.is_empty()
                && extract(from_nfo, true) == from_nfo
            {
                from_nfo
            } else {
                &from_file
            };
            let replace = filename_title(&title, stem, id);
            result["detected"] = json!(id);
            result["movie"]["code"] = result["detected"].clone();
            result["queryTitle"] = json!(direct::general::title(
                if !before.movie.series.is_empty()
                    && before.movie.code.is_empty()
                    && a["episode"] == true
                {
                    &before.movie.series
                } else if let Some(nfo) =
                    result["movie"]["title"].as_str().filter(|s| !s.is_empty())
                {
                    nfo
                } else {
                    &title
                }
            ));
            result["replaceTitle"] = json!(replace);
            result["before"] = json!(before.movie);
            result["revision"] = json!(before.revision);
            result["hasCover"] = json!(before.cover.is_some());
            if !before.paired && a["convert"] == true {
                if let Some(key) = before.cover {
                    if let Ok(saved) = covers::saved(&rt.home, &key) {
                        if saved["poster"].is_string() {
                            result["currentKey"] = json!(key);
                            result["existing"] = saved
                        }
                    }
                }
            }
            result
        }
        "switch" => {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            ensure_visible(rt, &tx, &shelf)?;
            let current = snapshot(&tx, &work)?.cover.ok_or("没有封面")?;
            require(a["current"] == current, "封面已变更，请刷新")?;
            covers::switch(&tx, &rt.home, &work, &current, arg(a, "orientation")?)?;
            tx.commit()?;
            Value::Null
        }
        "saved" => {
            let before = snapshot(&conn, &work)?;
            if let Some(key) = before.cover.filter(|_| !before.paired) {
                covers::saved(&rt.home, &key)?
            } else {
                Value::Null
            }
        }
        "local" => local(&path, &title, referenced)?,
        "sources" => json!(direct::SITES),
        "title_lookup" => direct::general::lookup(rt, epoch, a, false)?,
        "direct" => direct::lookup(rt, epoch, arg(a, "source")?, arg(a, "code")?)?,
        "apply" => {
            let mut movie: Movie = serde_json::from_value(a["movie"].clone())?;
            require(
                if a["ordinary"] == true {
                    movie.code.is_empty() && !movie.title.trim().is_empty() && a["fill"] != true
                } else {
                    !movie.code.is_empty() && code(&movie.code) == movie.code
                },
                "请核对番号",
            )?;
            for s in [&movie.title, &movie.director, &movie.series, &movie.studio] {
                super::clean(s)?;
            }
            require(
                movie.summary.chars().count() <= 4096
                    && movie.genres.chars().count() <= 1024
                    && movie.actors.chars().count() <= 1024,
                "元数据过长",
            )?;
            require(
                movie.year.is_empty() || year(&movie.year) == movie.year,
                "年份无效",
            )?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            ensure_visible(rt, &tx, &shelf)?;
            let before = snapshot(&tx, &work)?;
            if a["ordinary"] == true || a["fill"] == true || a.get("revision").is_some() {
                require(
                    a["revision"] == before.revision,
                    "预览后信息已变更，请重新刮削",
                )?;
            }
            let fill = a["fill"] == true;
            if fill {
                fill_blanks(&mut movie, before.movie, stem)?;
            }
            let cover = if fill && before.cover.is_some() && a["convert"] != true {
                None
            } else {
                covers::apply(&tx, &rt.home, &work, before.cover.as_deref(), a)?
            };
            let detail = json!({"code":movie.code,"studio":movie.studio,"actors":movie.actors,"genres":movie.genres,"summary":movie.summary});
            let n=tx.execute("UPDATE works SET title=coalesce(nullif(?,''),title), creator=coalesce(nullif(?,''),creator),collection=coalesce(nullif(?,''),collection),year=coalesce(?,year),cover=coalesce(?,cover) WHERE id=? AND library=? AND NOT archived",params![movie.title.trim(),movie.director.trim(),movie.series.trim(),movie.year.parse::<u32>().ok(),cover,work,shelf])?;
            require(n == 1, "媒体已变更")?;
            tx.execute("INSERT INTO movie_details(work,metadata) VALUES(?,?) ON CONFLICT(work) DO UPDATE SET metadata=excluded.metadata",params![work,detail.to_string()])?;
            require(
                rt.access.0.load(std::sync::atomic::Ordering::SeqCst) == epoch,
                "解锁状态已变化",
            )?;
            tx.commit()?;
            Value::Null
        }
        _ => return Err("未知刮削操作".into()),
    };
    require(
        rt.access.0.load(std::sync::atomic::Ordering::SeqCst) == epoch,
        "解锁状态已变化",
    )?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_and_sidecar_preview() -> Result<()> {
        assert_eq!(code("[HD] abc_001-C.mkv"), "ABC-001");
        assert_eq!(code("abc123.mp4"), "ABC-123");
        assert_eq!(code("010101_001.mp4"), "010101_001");
        assert_eq!(code("200demo-123.mkv"), "200DEMO-123");
        assert_eq!(code("FC2-PPV-1234567"), "FC2-PPV-1234567");
        assert_eq!(code("2024 1080p H264.mp4"), "");
        assert!(
            nfo("<!DOCTYPE movie [<!ENTITY a 'b'>]><movie><title>&a;</title></movie>").is_err()
        );
        let dir = tempfile::tempdir()?;
        let rt = Runtime::new(dir.path().join("data"), dir.path().join("old"))?;
        let lib = rt.request(
            "libraries",
            json!({"action":"create","kind":"movie","name":"测试影片"}),
        )?;
        let file = dir.path().join("DEMO-123.mkv");
        fs::write(&file, b"\x1aE\xdf\xa3-test")?;
        fs::write(file.with_extension("nfo"),"<movie><title>测试条目</title><year>2020</year><actor><name>示例</name></actor><genre>科幻</genre></movie>")?;
        image::RgbImage::new(32, 48).save(file.with_extension("png"))?;
        let a = rt.request(
            "media_add",
            json!({"shelf":lib["id"],"title":"原题","path":file}),
        )?;
        let req = json!({"action":"local","asset":a["asset"]});
        let v = dispatch(&rt, &req)?;
        assert_eq!(v["movie"]["code"], "DEMO-123");
        assert!(v["cover"].is_string());
        assert_eq!(v["movie"]["actors"], "示例");
        let browse = || rt.request("libraries", json!({"action":"browse"}));
        assert_eq!(browse()?["items"][0]["title"], "原题");
        let edit = |title: &str, tags: Value| {
            rt.request(
                "media",
                json!({"action":"edit","id":a["id"],"shelf":lib["id"],"title":title,"tags":tags}),
            )
        };
        edit("原题", json!(["重看", "ABC", "ＡＢＣ"]))?;
        assert!(edit("不应写入", json!(["x".repeat(65)])).is_err());
        assert_eq!(browse()?["items"][0]["title"], "原题");
        dispatch(
            &rt,
            &json!({"action":"apply","asset":a["asset"],"movie":v["movie"],"cover":v["cover"]}),
        )?;
        let item = &browse()?["items"][0];
        assert_eq!(item["details"]["genres"], "科幻");
        assert_eq!(item["tags"], json!(["重看", "ABC"]));
        assert_eq!(item["title"], "测试条目");
        let profile = json!({"name":"示例","bio":"简历","avatar":null,"source":"sample"});
        let person = |action: &str, actor: &str| {
            dispatch(
                &rt,
                &json!({"asset":a["asset"],"actor":actor,"action":action,"profile":profile}),
            )
        };
        assert!(person("actor_save", "其他演员").is_err());
        assert_eq!(person("actor_save", "示例")?, profile);
        assert_eq!(person("actor_read", "示例")?, profile);
        let scan = || dispatch(&rt, &json!({"asset":a["asset"],"action":"scan"}));
        let ordinary = json!({"asset":a["asset"],"action":"apply","ordinary":true,"revision":scan()?["revision"],"movie":{"title":"测试条目","actors":"示例"}});
        dispatch(&rt, &ordinary)?;
        assert!(dispatch(&rt, &ordinary).is_err());
        assert_eq!(scan()?["detected"], "");
        assert_eq!(person("actor_read", "示例")?, profile);
        let image_req = json!({"library":format!("media:{}",lib["id"].as_str().unwrap()),"key":item["cover"],"width":128});
        assert!(rt.request("cover", image_req.clone()).is_ok());
        assert_eq!(fs::read(file)?, b"\x1aE\xdf\xa3-test");
        rt.access.set_unlocked(true);
        rt.request(
            "libraries",
            json!({"action":"visibility","id":lib["id"],"hidden":true}),
        )?;
        rt.access.set_unlocked(false);
        assert!(dispatch(&rt, &req).is_err());
        assert!(person("actor_read", "示例").is_err());
        assert!(person("actor_save", "示例").is_err());
        assert!(rt.request("cover", image_req).is_err());
        assert!(rt
            .request("cover", json!({"key":item["cover"],"width":128}))
            .is_err());
        assert!(browse()?["items"].as_array().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn conservative_automatic_codes() {
        for text in [
            "tt1375666",
            "IMDB-123456",
            "S02E10.1080p",
            "The.Show.S01E02.2024.1080p",
            "DISC-012",
            "IMG_202512",
            "ABC-123+XYZ-001",
            "abc-123 xyz-999",
            "202412-001",
            "Episode 112",
            "Film-2023",
            "Dune-2021",
            "S01E03 - 720p",
            "audio.AAC-320",
        ] {
            assert_eq!(extract(text, true), "", "{text}");
        }
        for (text, num) in [
            ("[HD] abp-123-C", "ABP-123"),
            ("DEMO-821 S02E04", "DEMO-821"),
            ("FC2-PPV-1234567_1080p", "FC2-PPV-1234567"),
            ("200GANA-2850", "200GANA-2850"),
            ("demo_321-cd1", "DEMO-321"),
            ("010101_001", "010101_001"),
        ] {
            assert_eq!(extract(text, true), num, "{text}");
        }
    }
    #[test]
    fn protected_fill_reversible_jackets_and_late_edits() -> Result<()> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let dir = tempfile::tempdir()?;
        let rt = Runtime::new(dir.path().join("home"), dir.path().join("old"))?;
        let lib = rt.request(
            "libraries",
            json!({"action":"create","kind":"movie","name":"试映"}),
        )?;
        let file = dir.path().join("DEMO-217.mkv");
        fs::write(&file, b"\x1aE\xdf\xa3-fixture")?;
        let split = image::RgbImage::from_fn(900, 600, |x, _| {
            if x < 450 {
                image::Rgb([255, 0, 0])
            } else {
                image::Rgb([0, 0, 255])
            }
        });
        split.save(file.with_extension("png"))?;
        image::RgbImage::new(147, 200).save(dir.path().join("DEMO-217-poster.png"))?;
        let imported = rt.request(
            "media_add",
            json!({"shelf":lib["id"],"title":"DEMO-217","creator":"手动导演","path":file}),
        )?;
        let asset = &imported["asset"];
        let movie =
            json!({"title":"新标题","code":"DEMO-217","director":"其他导演","actors":"样本"});
        let scan = || dispatch(&rt, &json!({"asset":asset,"action":"scan","convert":true}));
        let current = || -> Result<Value> {
            Ok(rt.request("libraries", json!({"action":"browse"}))?["items"][0].clone())
        };
        let data = scan()?;
        assert_eq!(data["detected"], "DEMO-217");
        assert_eq!(data["replaceTitle"], true);
        let image = |k: &str| -> Result<image::RgbImage> {
            Ok(storage::decode_image(&STANDARD.decode(data[k].as_str().unwrap())?)?.to_rgb8())
        };
        assert_eq!(image("native")?.dimensions(), (147, 200));
        assert_eq!(image("cover")?.dimensions(), (900, 600));
        let poster = image("poster")?;
        assert_eq!(poster.dimensions(), (400, 600));
        assert!(poster.get_pixel(20, 20)[2] > 240);
        assert_eq!(current()?["title"], "DEMO-217");
        let req = json!({"asset":asset,"action":"apply","fill":true,"revision":data["revision"],"movie":movie,"cover":data["cover"],"poster":data["poster"]});
        dispatch(&rt, &req)?;
        assert!(dispatch(&rt, &req).is_err());
        let now = current()?;
        assert_eq!(now["creator"], "手动导演");
        assert_eq!(now["title"], "新标题");
        assert_eq!(now["orientation"], "poster");
        let switch = |key: &Value, mode: &str| {
            dispatch(
                &rt,
                &json!({"asset":asset,"action":"switch","current":key,"orientation":mode}),
            )
        };
        switch(&now["cover"], "wide")?;
        let wide = current()?;
        assert_eq!(wide["orientation"], "wide");
        assert_ne!(wide["cover"], now["cover"]);
        switch(&wide["cover"], "poster")?;
        assert_eq!(current()?["cover"], now["cover"]);
        let before = scan()?;
        rt.request(
            "media",
            json!({"action":"edit","shelf":lib["id"],"id":now["id"],"title":"人工片名"}),
        )?;
        let mut newer = req.clone();
        newer["revision"] = before["revision"].clone();
        assert!(dispatch(&rt, &newer).is_err());
        let old_key = storage::artwork(&rt.home, &fs::read(file.with_extension("png"))?)?;
        let mut fresh = json!({"asset":asset,"action":"apply","movie":movie,"fill":true});
        rt.request(
            "media",
            json!({"action":"art","shelf":lib["id"],"id":now["id"],"cover":old_key}),
        )?;
        // Replace with an independently supplied landscape so the existing
        // pair cannot satisfy this conversion via its previous key.
        image::RgbImage::new(750, 500).save(file.with_extension("jpg"))?;
        let custom = storage::artwork(&rt.home, &fs::read(file.with_extension("jpg"))?)?;
        rt.request(
            "media",
            json!({"action":"art","shelf":lib["id"],"id":now["id"],"cover":custom}),
        )?;
        let original = current()?["cover"].clone();
        let state = scan()?;
        assert!(state["existing"]["poster"].is_string());
        fresh["revision"] = state["revision"].clone();
        fresh["convert"] = json!(true);
        dispatch(&rt, &fresh)?;
        let next = current()?;
        assert_eq!(next["title"], "人工片名");
        assert_eq!(next["orientation"], "poster");
        switch(&next["cover"], "wide")?;
        assert_eq!(current()?["cover"], original);
        Ok(())
    }
}
