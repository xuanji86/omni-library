use super::*;
use std::io::Write;
use zip::{write::SimpleFileOptions, ZipWriter};

fn sample(path: &Path, body: &str, extra: bool) -> Result<()> {
    let mut z = ZipWriter::new(fs::File::create(path)?);
    for (name, value) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><metadata><title>Stone Roads</title><creator>F. Lin</creator><language>en</language></metadata><manifest><item id="a" href="a.html"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.html", body),
    ] {
        z.start_file(name, SimpleFileOptions::default())?;
        z.write_all(value.as_bytes())?;
    }
    if extra {
        z.start_file("extras", SimpleFileOptions::default())?;
    }
    z.finish()?;
    Ok(())
}

fn change(home: &Path, entry: &Value, action: &str) -> Result<Value> {
    dispatch(
        home,
        "manage",
        &json!({"manage":action,"sourceID":entry["id"],"editionFile":entry["file"],"sha":entry["sha256"],"trashID":entry["trashID"]}),
    )
}

#[test]
fn versions_and_maintenance() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let books = h.join("Books");
    let src = h.join("book.epub");
    sample(&src, "chapter 1", false)?;
    let mut req = json!({"path":src});
    let review = dispatch(h, "import", &req)?;
    assert_eq!(review["status"], "review");
    assert_eq!(review["language"], "英语");
    assert_eq!(review["title"], "Stone Roads");
    req["sha"] = review["sha"].clone();
    req["newTitle"] = review["title"].clone();
    req["series"] = json!("测试系列");
    let created = dispatch(h, "import", &req)?;
    assert_eq!(created["status"], "imported");
    assert_eq!(dispatch(h, "import", &req)?["status"], "duplicate");
    sample(&src, "chapter 1", true)?;
    assert!(dispatch(h, "import", &req).is_err());
    let conflict = dispatch(h, "import", &json!({"path":src}))?;
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["message"], "正文相同，文件不同");
    assert_eq!(
        dispatch(h, "import", &json!({"path":src,"keepBoth":true}))?["status"],
        "imported"
    );
    let previous = store::read_plan(&books)?;
    let v1 = &previous["editions"][0];
    let v2 = &previous["editions"][1];
    assert_eq!(v2["version"], 2);
    change(h, v2, "primary")?;
    assert_eq!(store::read_plan(&books)?["trash"], json!([]));
    assert_eq!(store::read_plan(&books)?["editions"], json!([v2, v1]));
    change(h, v2, "trash")?;
    assert!(change(h, v2, "trash").is_err());
    let deleted = store::read_plan(&books)?;
    assert_eq!(deleted["editions"], json!([v1]));
    change(h, &deleted["trash"][0], "restore")?;
    assert_eq!(store::read_plan(&books)?["editions"], json!([v1, v2]));
    dispatch(
        h,
        "manage",
        &json!({"manage":"move","sourceID":v1["id"],"editionFile":v1["file"],
        "sha":v1["sha256"],"newTitle":"石路","language":"中文","series":"手稿","category":"漫画"}),
    )?;
    let moved = store::read_plan(&books)?;
    assert_eq!(moved["editions"][1]["language"], "中文");
    assert!(src.exists());
    let health = dispatch(h, "maintenance", &json!({"maintenance":"reindex"}))?;
    assert_eq!(health["issues"], json!([]));
    assert_eq!(health["counts"], json!([2, 0, 2, store::VERSION]));
    fs::write(paths::managed_path(&books, v2)?, b"external change")?;
    let health = dispatch(h, "maintenance", &json!({"maintenance":"check"}))?;
    assert_eq!(array(&health, "issues")?.len(), 1);
    assert!(change(h, v2, "trash").is_err());
    Ok(())
}

#[test]
fn failed_commit_restores_previous_bytes() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let books = h.join("Books");
    let src = h.join("original.epub");
    sample(&src, "original", false)?;
    dispatch(
        h,
        "import",
        &json!({"path":src,"newTitle":"Stone Roads","language":"英语"}),
    )?;
    let old = store::read_plan(&books)?;
    let edition = &old["editions"][0];
    let original = paths::managed_path(&books, edition)?;
    sample(&src, "revision", false)?;
    let req = json!({"path":src,"replace":edition["sha256"]});
    let db = store::connect(&store::database(&books), true)?;
    db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON editions BEGIN SELECT RAISE(ABORT,'forced error'); END;")?;
    assert!(dispatch(h, "import", &req).is_err());
    assert_eq!(store::read_plan(&books)?, old);
    assert_eq!(paths::checksum(&original)?, edition["sha256"]);
    assert!(!books.join(".library/replace.json").exists());
    db.execute_batch("DROP TRIGGER fail")?;
    drop(db);
    assert_eq!(dispatch(h, "import", &req)?["status"], "imported");
    assert_eq!(paths::checksum(&original)?, paths::checksum(&src)?);
    Ok(())
}

#[test]
fn verified_download_keeps_primary_and_checks_sha() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let id = dispatch(
        h,
        "import",
        &json!({"manual":true,"newTitle":"观察","language":"中文"}),
    )?["workID"]
        .clone();
    let token = crate::token();
    fs::create_dir_all(h.join("ready"))?;
    let src = h.join("ready").join(&token);
    sample(&src, "chapter", false)?;
    let len = src.metadata()?.len();
    crate::open_db(h)?.execute(
        "INSERT INTO ready (token,filename,size,expires) VALUES (?1,'source.epub',?2,?3)",
        rusqlite::params![token, len, chrono::Utc::now().timestamp() + 120],
    )?;
    let mut args = json!({"readyToken":token,"workID":id,"editionCode":"chi","expectedHash":"bad"});
    assert!(dispatch(h, "collect", &args).is_err());
    args["expectedHash"] = json!(paths::checksum(&src)?);
    let first = dispatch(h, "collect", &args)?;
    assert_eq!(first["status"], "imported");
    let repeated = dispatch(h, "collect", &args)?;
    assert_eq!(repeated["status"], "duplicate");
    assert_eq!(first["localFile"], repeated["localFile"]);
    assert_eq!(
        array(&store::read_plan(&h.join("Books"))?, "editions")?.len(),
        1
    );
    Ok(())
}

#[test]
fn orphan_retry_preserves_existing_bytes_even_if_publish_fails() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let books = h.join("Books");
    store::ensure(&books)?;
    let input = h.join("input.epub");
    sample(&input, "new chapter", false)?;
    let request = json!({"path":input,"manual":true,"newTitle":"Stone Roads","series":"Travel","language":"英语"});
    let (relative, _) = paths::edition_path(
        &[],
        900001,
        "Travel",
        None,
        "Stone Roads",
        "Stone Roads",
        "英语",
        ".epub",
        None,
    )?;
    let orphan = paths::book_path(&books, &relative)?;
    fs::create_dir_all(orphan.parent().unwrap())?;
    let expected = fs::read(&input)?;
    // Even a same-sized collision must fail closed.
    fs::write(&orphan, vec![0; expected.len()])?;
    assert!(dispatch(h, "import", &request).is_err());
    assert_eq!(fs::read(&orphan)?, vec![0; expected.len()]);
    fs::write(&orphan, &expected)?;
    let db = store::connect(&store::database(&books), true)?;
    db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON editions BEGIN SELECT RAISE(ABORT,'forced error'); END;")?;
    assert!(dispatch(h, "import", &request).is_err());
    assert_eq!(fs::read(&orphan)?, expected);
    assert_eq!(store::read_plan(&books)?["extra"], json!([]));
    db.execute_batch("DROP TRIGGER fail")?;
    drop(db);
    assert_eq!(dispatch(h, "import", &request)?["status"], "imported");
    assert_eq!(dispatch(h, "import", &request)?["status"], "duplicate");
    let plan = store::read_plan(&books)?;
    let registered = &plan["editions"][0];
    assert_eq!(registered["file"], relative);
    assert!(link_or_recover(&books, &input, &orphan, registered).is_err());
    // A differently named hard link can point at another registered file.
    let other = orphan.with_file_name("another.epub");
    fs::hard_link(&orphan, &other)?;
    let mut alias = registered.clone();
    alias["file"] = json!(other
        .strip_prefix(&books)?
        .to_string_lossy()
        .replace('\\', "/"));
    assert!(link_or_recover(&books, &input, &other, &alias).is_err());
    Ok(())
}

#[test]
fn collect_and_cross_format_replace_can_adopt_orphans() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let books = h.join("Books");
    let id = dispatch(
        h,
        "import",
        &json!({"newTitle":"Stone Roads","series":"Travel","manual":true,"language":"英语"}),
    )?["workID"]
        .as_i64()
        .unwrap();
    let token = crate::token();
    fs::create_dir_all(h.join("ready"))?;
    let source = h.join("ready").join(&token);
    fs::write(&source, b"original")?;
    let hash = paths::checksum(&source)?;
    crate::open_db(h)?.execute(
        "INSERT INTO ready (token,filename,size,expires,seconds) VALUES (?1,'original.txt',8,?2,0)",
        rusqlite::params![token, chrono::Utc::now().timestamp() + 120],
    )?;
    let (relative, _) = paths::edition_path(
        &[],
        id,
        "Travel",
        None,
        "Stone Roads",
        "Stone Roads",
        "英语",
        ".txt",
        None,
    )?;
    let old = paths::book_path(&books, &relative)?;
    fs::create_dir_all(old.parent().unwrap())?;
    fs::copy(&source, &old)?;
    let req = json!({"readyToken":token,"workID":id,"expectedHash":hash,"editionCode":"eng"});
    assert_eq!(dispatch(h, "collect", &req)?["status"], "imported");
    assert_eq!(dispatch(h, "collect", &req)?["status"], "duplicate");
    let file = h.join("book.epub");
    sample(&file, "revised", false)?;
    let new = old.with_extension("epub");
    fs::copy(&file, &new)?;
    let replace = json!({"path":file,"workID":id,"language":"英语","replace":hash});
    assert_eq!(dispatch(h, "import", &replace)?["status"], "imported");
    let plan = store::read_plan(&books)?;
    assert_eq!(plan["editions"][0]["version"], 1);
    assert_eq!(paths::managed_path(&books, &plan["editions"][0])?, new);
    assert_eq!(paths::checksum(&new)?, paths::checksum(&file)?);
    assert!(!old.exists());
    Ok(())
}

#[test]
fn repairing_same_registered_hash_creates_a_distinct_commit() -> Result<()> {
    let tmp = crate::test_home()?;
    let h = tmp.path();
    packages::open(h)?;
    let books = h.join("Books");
    let input = h.join("original.epub");
    sample(&input, "first", false)?;
    let req = json!({"path":input,"newTitle":"Stone Roads","language":"英语"});
    let created = dispatch(h, "import", &req)?;
    let before = store::published_hash(&books)?;
    let edition = store::read_plan(&books)?["editions"][0].clone();
    let managed = paths::managed_path(&books, &edition)?;
    fs::write(&managed, b"external edit")?;
    let replace = json!({"path":input,"workID":created["workID"],"language":"英语","replace":paths::checksum(&managed)?});
    let db = store::connect(&store::database(&books), true)?;
    db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON editions BEGIN SELECT RAISE(ABORT,'forced error'); END;")?;
    assert!(dispatch(h, "import", &replace).is_err());
    assert_eq!(fs::read(&managed)?, b"external edit");
    assert_eq!(store::published_hash(&books)?, before);
    db.execute_batch("DROP TRIGGER fail")?;
    drop(db);
    assert_eq!(dispatch(h, "import", &replace)?["status"], "imported");
    assert_eq!(fs::read(&managed)?, fs::read(&input)?);
    assert_ne!(store::published_hash(&books)?, before);
    assert_ne!(
        store::read_plan(&books)?["editions"][0]["replacementID"],
        Value::Null
    );
    Ok(())
}
