// Only transfer completion is supplied by a fixture. Exercise the real queue,
// cancellation identity, SQLite transactions, restart and filesystem paths.
use super::*;
use std::sync::mpsc;

const A: &str = "aabbccddaabbccddaabbccddaabbccdd";
const B: &str = "33333333333333333333333333333333";
const WAIT: Duration = Duration::from_secs(5);

fn complete(data: &[u8]) -> Result<Outcome> {
    let mut file = tempfile::tempfile()?;
    file.write_all(data)?;
    Ok(Outcome::Ready {
        started: Instant::now(),
        file,
        name: "book.epub".into(),
        size: data.len() as u64,
        source: "local".into(),
    })
}

pub(super) fn finished(queue: &Queue, id: &str) -> Result<Value> {
    let guard = queue.pool.lock().unwrap();
    let (pool, elapsed) = queue
        .wake
        .wait_timeout_while(guard, WAIT, |pool| {
            pool.jobs.get(id).is_some_and(|job| {
                matches!(job.status["state"].as_str(), Some("queued" | "running"))
            })
        })
        .unwrap();
    assert!(!elapsed.timed_out(), "offline job did not complete");
    drop(pool);
    Ok(queue.jobs(&json!({"tokens":[id]}))?["jobs"][id].clone())
}

#[test]
fn account_configuration_persists_without_activating_a_session() -> Result<()> {
    let tmp = crate::test_home()?;
    let home = tmp.path();
    crate::packages::open(home)?;
    let mut service = Downloads::new(home)?;
    assert_eq!(service.dispatch("provider", &json!({}))?["enabled"], false);
    let mirrors = service.dispatch("mirrors", &json!({}))?;
    service.dispatch("mirrors", &json!({
        "action":"add", "revision":mirrors["revision"], "name":"Offline fixture", "url":"https://files.example.org/{md5}"
    }))?;
    let before = crate::read_json(&home.join("Mirrors/sources.json"))?;
    service.dispatch(
        "provider",
        &json!({
            "action":"configure","host":"account.example.org","enabled":true,"fallback":false
        }),
    )?;
    drop(service);
    let mut reopened = Downloads::new(home)?;
    let status = reopened.dispatch("provider", &json!({}))?;
    assert_eq!(status["host"], "account.example.org");
    assert_eq!(status["enabled"], true);
    assert_eq!(status["fallback"], false);
    assert_eq!(status["connected"], false);
    assert_eq!(status["remembered"], false);
    let after = crate::read_json(&home.join("Mirrors/sources.json"))?;
    assert_eq!(before["sources"], after["sources"]);
    Ok(())
}

#[test]
fn ready_survives_restart_and_verified_save_never_clobbers() -> Result<()> {
    let home = crate::test_home()?;
    let queue = Queue::start(home.path())?;
    queue.submit(A, 30, Box::new(|_, _, _| complete(b"book")));
    let status = finished(&queue, A)?;
    assert_eq!(status["state"], "ready");
    assert!((status["expires"].as_f64().unwrap() - now() - TTL).abs() < 5.);
    assert!(queue.check_slot(A).is_err());
    queue.close();
    let dir = home.path().join("ready");
    let part = dir.join(format!("{B}.unfinished.part"));
    fs::write(&part, b"half a book")?;
    fs::write(dir.join(B), b"orphan")?;
    fs::write(dir.join("unmanaged"), b"leave me")?;
    let reopened = Queue::start(home.path())?;
    assert!(!part.exists() && !dir.join(B).exists() && dir.join("unmanaged").exists());
    let (mut stream, name, size) = pickup(home.path(), A)?;
    let mut bytes = vec![];
    stream.read_to_end(&mut bytes)?;
    assert_eq!((bytes.as_slice(), size), (b"book".as_slice(), 4));
    drop(stream);
    let export = crate::test_home()?;
    let target = export.path().join(name);
    fs::write(&target, b"mine")?;
    let args = json!({"token":A,"directory":export.path()});
    let saved = save(home.path(), &args)?;
    assert_eq!(save(home.path(), &args)?, saved);
    assert_eq!(saved["sha256"], status["sha256"]);
    assert_eq!(fs::read(target)?, b"mine");
    assert_eq!(fs::read(export.path().join("book (1).epub"))?, b"book");
    assert_eq!(fs::read_dir(export.path())?.count(), 2);
    assert!(save(
        home.path(),
        &json!({"token":A,"path":export.path().join("book.exe")})
    )
    .is_err());
    let rt = crate::Runtime::new(home.path().to_path_buf(), export.path().to_path_buf())?;
    let mut served = Vec::new();
    rt.ready_file(A)?.read_to_end(&mut served)?;
    assert_eq!(served, b"book");
    fs::write(dir.join(A), b"oops")?;
    assert!(rt.ready_file(A).is_err());
    assert!(save(home.path(), &args).is_err());
    open_db(home.path())?.execute("update ready set expires=0", [])?;
    assert!(pickup(home.path(), A).is_err());
    reopened.clean(&mut reopened.pool.lock().unwrap(), false)?;
    assert!(!dir.join(A).exists());
    assert_eq!(
        open_db(home.path())?.query_row("select count(*) from ready_hash", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    reopened.close();
    Ok(())
}

#[test]
fn cancelled_worker_cannot_publish_over_retry() -> Result<()> {
    let home = crate::test_home()?;
    let q = Queue::start(home.path())?;
    let (started, waiting) = mpsc::channel();
    let (release, pause) = mpsc::channel();
    let (old_done, done) = mpsc::channel();
    q.submit(
        A,
        30,
        Box::new(move |stop, report, _| {
            report(json!({"total":5,"mirrors":[]}));
            started.send(())?;
            pause.recv_timeout(WAIT)?;
            assert!(stop.load(Ordering::Acquire));
            report(json!({"total":999,"mirrors":[]}));
            old_done.send(())?;
            complete(b"stale")
        }),
    );
    waiting.recv_timeout(WAIT)?;
    assert_eq!(
        q.jobs(&json!({"tokens":[A]}))?["jobs"][A]["progress"]["total"],
        5
    );
    let cancel = json!({"tokens":[A],"cancel":true});
    assert_eq!(q.jobs(&cancel)?["jobs"][A]["state"], "expired");
    q.check_slot(A)?;
    q.submit(A, 30, Box::new(|_, _, _| complete(b"fresh")));
    assert_eq!(finished(&q, A)?["state"], "ready");
    release.send(())?;
    done.recv_timeout(WAIT)?;
    assert_eq!(fs::read(home.path().join("ready").join(A))?, b"fresh");
    q.jobs(&cancel)?;
    assert!(pickup(home.path(), A).is_err());
    q.close();
    Ok(())
}

#[test]
fn confirmation_and_error_do_not_create_ready_files() -> Result<()> {
    let home = crate::test_home()?;
    let q = Queue::start(home.path())?;
    q.submit(
        A,
        30,
        Box::new(|_, _, _| Ok(Outcome::Review(vec![json!({"ticket":B})]))),
    );
    let answer = finished(&q, A)?;
    assert_eq!(answer["state"], "review");
    assert_eq!(answer["candidates"][0]["ticket"], B);
    assert!((answer["expires"].as_f64().unwrap() - now() - 900.).abs() < 5.);
    q.submit(B, 30, Box::new(|_, _, _| Err("测试错误".into())));
    assert_eq!(finished(&q, B)?["error"], "测试错误");
    assert!(pickup(home.path(), B).is_err());
    assert!(q
        .jobs(&json!({"tokens":[A,"../unsafe"],"cancel":true}))
        .is_err());
    assert_eq!(finished(&q, A)?["state"], "review");
    q.pool.lock().unwrap().jobs.get_mut(A).unwrap().status["expires"] = json!(0);
    assert_eq!(
        q.jobs(&json!({"tokens":[A]}))?["jobs"][A]["state"],
        "expired"
    );
    q.check_slot(A)?;
    q.close();
    Ok(())
}

#[test]
fn clean_filename_has_a_bounded_utf8_prefix() {
    assert_eq!(
        filename(".. /\\ \u{202e} test  文", A, "epub"),
        "test 文 - aabbccdd.epub"
    );
    let name = filename(&"书".repeat(90), B, "txt");
    assert_eq!(name, format!("{} - 33333333.txt", "书".repeat(58)));
    assert_eq!(filename(" . ", A, "pdf"), "Book - aabbccdd.pdf");
}

#[test]
fn offline_dispatch_blocks_unknown_sources_and_invalid_requests() -> Result<()> {
    let home = crate::test_home()?;
    crate::packages::open(home.path())?;
    let mut api = Downloads::new(home.path())?;
    assert_eq!(api.dispatch("mirrors", &json!({}))?["mirrors"], json!([]));
    assert_eq!(api.dispatch("provider", &json!({}))?["enabled"], false);
    for args in [
        json!({"md5":A}),
        json!({"token":"../bad","md5":A}),
        json!({"ticket":"?"}),
        json!({"md5":A,"parallel":4}),
        json!({"md5":B,"timeout":2}),
    ] {
        assert!(api.dispatch("enqueue", &args).is_err());
    }
    let resp = api.dispatch(
        "provider",
        &json!({"action":"configure","host":"example.org","enabled":false}),
    )?;
    assert_eq!(resp["host"], "example.org");
    assert_eq!(resp["connected"], false);
    assert_eq!(
        api.dispatch("jobs", &json!({"tokens":[A]}))?["jobs"][A]["state"],
        "expired"
    );
    Ok(())
}
