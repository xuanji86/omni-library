use super::*;
use http::Response as Http;
use std::io::Cursor;
use std::sync::{atomic::AtomicBool, Arc, Mutex};

const MD5: &str = "900150983cd24fb0d6963f7d28e17f72";
const LIMITS: Limits = Limits {
    parallel: 3,
    timeout: 10,
};

fn job() -> Job<'static> {
    Job {
        md5: MD5,
        size: 3,
        stop: Arc::new(AtomicBool::new(false)),
        report: Arc::new(|_| {}),
        store: None,
    }
}

fn route(id: &str) -> Value {
    json!({"id": id, "name": id, "url": format!("https://example.org/{id}/{{md5}}")})
}

fn bytes(data: impl AsRef<[u8]>) -> Response {
    Http::new(data.as_ref().to_vec()).into()
}

fn redirect(link: &str) -> Response {
    Http::builder()
        .status(302)
        .header(header::LOCATION, link)
        .body(Vec::new())
        .unwrap()
        .into()
}

fn verify(mut file: File) {
    let mut data = Vec::new();
    file.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"abc");
}

#[test]
fn slow_cdn_headers_allow_a_verified_file_but_body_stalls_still_time_out() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()?
        .block_on(async {
            let mut src = route("book");
            src["downloadHosts"] = json!(["cdn.example.org"]);
            let delayed = async |url: Url| {
                if url.host_str() == Some("example.org") {
                    return Ok(redirect("https://cdn.example.org/file"));
                }
                tokio::time::sleep(Duration::from_secs(36)).await;
                Ok(bytes(b"abc"))
            };
            verify(retrieve(&src, MD5, 3, &Cell::new(0), &delayed).await?);

            let stalled = async |_| std::future::pending().await;
            let err = retrieve(&src, MD5, 3, &Cell::new(0), &stalled)
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), NETWORK);
            let start = tokio::time::Instant::now();
            let err = read_chunk::<()>(std::future::pending()).await.unwrap_err();
            assert_eq!(err.to_string(), NETWORK);
            assert_eq!(start.elapsed(), Duration::from_secs(12));
            Ok(())
        })
}

#[test]
fn pin_only_public_addresses_and_recheck_redirects() {
    let public = "1.1.1.1:443".parse().unwrap();
    let v6 = "[2606:4700:4700::1111]:443".parse().unwrap();
    assert!(checked_addrs([public, v6].into_iter()).is_ok());
    assert!(checked_addrs(std::iter::empty()).is_err());
    for ip in [
        "0.0.0.0",
        "10.1.1.1",
        "127.0.0.1",
        "100.64.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "224.0.1.1",
        "172.31.1.1",
        "198.19.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "fc00::1",
        "fe80::1",
        "ff01::1",
        "2001:db8::1",
        "2002:7f00:1::",
    ] {
        let bad = SocketAddr::new(ip.parse().unwrap(), 443);
        assert!(checked_addrs([public, bad].into_iter()).is_err(), "{ip}");
    }
    let hosts = ["example.org", "cdn.example.org"];
    let base = Url::parse("https://example.org/dir/start").unwrap();
    for link in [
        "http://example.org",
        "//example.org.evil.test/",
        "https://@example.org/",
        "https://example.org:443/",
        "https://example.org:8080/",
        "//user@example.org",
        "//127.0.0.1/",
        "/\\example.org",
    ] {
        assert!(target(Some(&base), link, &hosts).is_err(), "{link}");
    }
    assert_eq!(
        target(Some(&base), "next", &hosts).unwrap().path(),
        "/dir/next"
    );
    let failure = job().run(vec![route("book")], LIMITS, async |_| {
        Ok(redirect("https://other.test/a"))
    });
    assert_eq!(failure.unwrap_err().to_string(), UNTRUSTED);
    let loops = job().run(vec![route("book")], LIMITS, async |_| Ok(redirect("/a")));
    assert_eq!(loops.unwrap_err().to_string(), "镜像重定向次数过多");
}

#[test]
fn reject_wrong_bytes_before_delivery() {
    for (data, reason) in [("ab", WRONG_FILE), ("abc!", TOO_LARGE), ("xyz", WRONG_FILE)] {
        let e = job()
            .run(vec![route("book")], LIMITS, async move |_| Ok(bytes(data)))
            .unwrap_err();
        assert_eq!(e.to_string(), reason);
    }
    let bad = job().run(vec![route("book")], LIMITS, async |_| {
        Ok(Http::builder()
            .header(header::CONTENT_LENGTH, "5")
            .body(b"abc".to_vec())
            .unwrap()
            .into())
    });
    assert_eq!(bad.unwrap_err().to_string(), WRONG_SIZE);
}

#[test]
fn html_requires_explicit_link_matching_hash_and_configured_cdn() {
    let mut src = route("book");
    src["downloadHosts"] = json!(["cdn.example.org"]);
    let (file, _) = job()
        .run(vec![src], LIMITS, async |url: Url| {
            if url.path() == "/get.php" {
                assert_eq!(url.query(), Some(format!("md5={MD5}&n=2").as_str()));
                return Ok(redirect("//cdn.example.org/file"));
            }
            if url.host_str() == Some("cdn.example.org") {
                assert_eq!(url.path(), "/file");
                return Ok(bytes(b"abc"));
            }
            Ok(bytes(format!(
                r#"<html><a download href="/wrong?md5=no">wrong</a>
            <a href="/ignore">x</a><a href="/get.php?md5={MD5}&amp;n=2">ok</a></html>"#
            )))
        })
        .unwrap();
    verify(file);
    assert!(download_link("<a download href='/x?md5=x&md5=y'>x</a>", MD5).is_err());
}

#[test]
fn ipfs_requires_single_distinct_id_and_expected_md5() {
    let mut gateway = route("gw");
    gateway["gateway"] = json!("cdn.example.org");
    let id = format!("bafy{}", "a".repeat(58));
    assert!(cid(&format!("/ipfs/{id}"), MD5).is_err());
    assert!(cid(
        &format!("{MD5} /ipfs/{id} /ipfs/{}", id.replace("aa", "bb")),
        MD5
    )
    .is_err());
    let (file, _) = job()
        .run(vec![gateway], LIMITS, async move |url: Url| {
            if url.host_str() == Some("cdn.example.org") {
                assert_eq!(url.path(), format!("/ipfs/{id}"));
                return Ok(bytes(b"abc"));
            }
            Ok(bytes(format!("{MD5} /ipfs/{id} /ipfs/{id}")))
        })
        .unwrap();
    verify(file);
}

#[test]
fn archive_requires_both_container_and_member_integrity() {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("docs/file.pdf", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"abc").unwrap();
    let data = writer.finish().unwrap().into_inner();
    let mut src = route("archive");
    src["size"] = json!(data.len());
    src["member"] = json!("docs/file.pdf");
    src["sha256"] = json!(crate::hex_digest(Sha256::digest(&data)));
    let download = async move |_| Ok(bytes(&data));
    verify(
        job()
            .run(vec![src.clone()], LIMITS, download.clone())
            .unwrap()
            .0,
    );
    let wrong = Job {
        md5: "00000000000000000000000000000000",
        ..job()
    };
    assert_eq!(
        wrong
            .run(vec![src.clone()], LIMITS, download.clone())
            .unwrap_err()
            .to_string(),
        WRONG_FILE
    );
    src["sha256"] = json!("0".repeat(64));
    assert_eq!(
        job()
            .run(vec![src], LIMITS, download)
            .unwrap_err()
            .to_string(),
        ARCHIVE
    );
}

#[test]
fn race_replaces_failed_lane_and_drops_stalled_peers_without_penalty() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path()).unwrap();
    let routes: Vec<_> = ["bad", "slow", "stalled", "winner"]
        .map(route)
        .into_iter()
        .collect();
    crate::storage::save(
        &home.path().join("Mirrors/sources.json"),
        &json!({"schema":1,"sources":routes}),
    )
    .unwrap();
    let sources = store.sources("auto", MD5).unwrap();
    let progress = Arc::new(Mutex::new(Value::Null));
    let record = progress.clone();
    let task = Job {
        store: Some(store.clone()),
        report: Arc::new(move |v| *record.lock().unwrap() = v),
        ..job()
    };
    let stop = task.stop.clone();
    let (file, source) = task
        .run(sources, LIMITS, async |url: Url| {
            match url.path_segments().unwrap().next().unwrap() {
                "bad" => Ok(bytes(b"bad")),
                "winner" => Ok(bytes(b"abc")),
                _ => std::future::pending().await,
            }
        })
        .unwrap();
    assert_eq!(source, "winner");
    verify(file);
    assert!(!stop.load(Ordering::Acquire));
    let snapshot = progress.lock().unwrap();
    assert_eq!(snapshot["total"], 3);
    let first = &snapshot["mirrors"][0];
    assert_eq!(first["name"], "bad");
    assert!(
        first["received"].is_number() && first["speed"].is_number() && first["failed"].is_boolean()
    );
    let view = store.dispatch(&json!({})).unwrap();
    let mirrors = &view["mirrors"];
    assert_eq!(mirrors[0]["reason"], WRONG_FILE);
    assert!(mirrors[1]["ok"].is_null() && mirrors[2]["ok"].is_null());
    assert_eq!(mirrors[3]["ok"], true);
}

#[test]
fn cancellation_interrupts_blocked_fetch_and_timeout_prevents_start() {
    let task = job();
    let stop = task.stop.clone();
    let interrupted = task.run(vec![route("cancel")], LIMITS, async move |_| {
        stop.store(true, Ordering::Release);
        std::future::pending().await
    });
    assert_eq!(interrupted.unwrap_err().to_string(), "已取消");
    let task = job();
    let stop = task.stop.clone();
    let requests = Rc::new(Cell::new(0));
    let count = requests.clone();
    let cancelled = task.run(vec![route("redirect")], LIMITS, async move |_| {
        count.set(count.get() + 1);
        stop.store(true, Ordering::Release);
        Ok(redirect("/blocked"))
    });
    assert_eq!(cancelled.unwrap_err().to_string(), "已取消");
    assert_eq!(requests.get(), 1);
    let timeout = race(
        vec![route("none")],
        MD5,
        3,
        Limits {
            timeout: 0,
            ..LIMITS
        },
        job().stop,
        job().report,
        None,
    );
    assert_eq!(timeout.unwrap_err().to_string(), "下载超时，请重试");
}

#[test]
fn shared_cdn_yields_a_slot_to_independent_routes_then_fails_over() {
    let mut a = route("a");
    let mut b = route("b");
    a["downloadHosts"] = json!(["cdn.example.org", "static.example.org"]);
    b["downloadHosts"] = json!(["static.example.org", "cdn.example.org"]);
    let order = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = order.clone();
    let (file, winner) = job()
        .run(
            vec![a, b, route("c")],
            Limits {
                parallel: 2,
                ..LIMITS
            },
            async move |url: Url| {
                let name = url.path_segments().unwrap().next().unwrap().to_owned();
                seen.borrow_mut().push(name.clone());
                match name.as_str() {
                    "a" => {
                        tokio::task::yield_now().await;
                        Err("镜像返回 HTTP 504".into())
                    }
                    "c" => std::future::pending().await,
                    "b" => Ok(bytes(b"abc")),
                    _ => unreachable!(),
                }
            },
        )
        .unwrap();
    verify(file);
    assert_eq!(winner, "b");
    assert_eq!(order.borrow().as_slice(), ["a", "c", "b"]);
}

#[test]
fn prepare_after_two_errors_does_not_abort_an_independent_winner() {
    let started = Rc::new(Cell::new(false));
    let check = started.clone();
    let (file, winner) = job()
        .run_with(
            vec![route("bad"), route("missing"), route("winner")],
            LIMITS,
            async move |url: Url, _| match url.path_segments().unwrap().next().unwrap() {
                "winner" => {
                    while !check.get() {
                        tokio::task::yield_now().await;
                    }
                    Ok(bytes(b"abc"))
                }
                "missing" => Err("镜像返回 HTTP 404".into()),
                _ => Err("镜像返回 HTTP 504".into()),
            },
            None,
            |failures, exhausted| {
                assert_eq!(failures, 2);
                started.set(true);
                exhausted
            },
        )
        .unwrap();
    assert!(started.get());
    assert_eq!(winner, "winner");
    verify(file);
}
