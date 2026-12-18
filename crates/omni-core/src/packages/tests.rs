use super::*;

// Synthetic legacy format. Its bundled SQL view deliberately disagrees with the
// real rows, so a successful import also tests that our trusted view is used.
fn fixture(path: &Path, title: &str, triggers: bool) -> Result<String> {
    let tmp = crate::test_home()?;
    let dir = tmp.path();
    initialize(dir)?;
    let mut manifest = validation::manifest(&fs::read(dir.join(MANIFEST))?)?;
    let file_hash = "a".repeat(32);
    {
        let db = Connection::open(dir.join(DB))?;
        db.execute_batch(
            "DROP VIEW v_works; CREATE VIEW v_works AS SELECT 'wrong' AS 书名;
            DROP TABLE lookup_sources; DROP TABLE book_links; DROP TABLE reviewed_local;",
        )?;
        db.execute(
            "INSERT INTO works(work_id,书名,语言,series_id,文件数) VALUES (28,?,'eng',1,1)",
            [title],
        )?;
        db.execute(
            "INSERT INTO files(work_id,格式,大小,md5) VALUES(28,'pdf',3,?)",
            [&file_hash],
        )?;
        db.execute(
            "INSERT INTO metadata(work_id,页数,封面) VALUES(28,75,'covers/ab.jpg')",
            [],
        )?;
        if triggers {
            db.execute_batch("CREATE TRIGGER blocked AFTER INSERT ON works BEGIN SELECT 1; END;")?;
        }
    }
    fs::rename(dir.join(DB), dir.join(LEGACY_DB))?;
    fs::write(dir.join("covers/ab.jpg"), b"\xff\xd8jpeg")?;
    storage::save(
        &dir.join("Translations.json"),
        &json!({"links":{"82":28},"variants":{"28":{
        "fre":{"title":"Passage","cover":"","isbn":"","hashes":[file_hash]}}}}),
    )?;
    manifest.works = 1;
    manifest.files.remove(DB);
    manifest.files.insert(LEGACY_DB.to_owned(), String::new());
    manifest
        .files
        .insert("covers/ab.jpg".to_owned(), String::new());
    let mut zip = ZipWriter::new(File::create_new(path)?);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, hash) in &mut manifest.files {
        let bytes = fs::read(dir.join(name.as_str()))?;
        *hash = digest(&bytes);
        zip.start_file(name.as_str(), opts)?;
        zip.write_all(&bytes)?;
    }
    let raw = serde_json::to_vec_pretty(&manifest)?;
    zip.start_file(MANIFEST, opts)?;
    zip.write_all(&raw)?;
    zip.finish()?;
    Ok(digest(&raw))
}

fn titles(home: &Path) -> Result<Vec<String>> {
    let db = crate::ro(&home.join("catalog-local.sqlite"))?;
    let mut stmt = db.prepare("SELECT 书名 FROM v_works ORDER BY work_id")?;
    let list = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(list)
}

#[test]
fn legacy_to_public_and_back() -> Result<()> {
    let tmp = crate::test_home()?;
    let home = tmp.path().join("书库 % #");
    open(&home)?;
    let initial = current(&home)?;
    assert!(titles(&home)?.is_empty());
    let local = json!({"id":900001,"series":"园艺","title":"手册","category":"资料","lang":"chi","year":2025,"author":""});
    store::initialize(
        &home.join("Books"),
        &serde_json::to_vec(&json!({"extra":[local],"editions":[]}))?,
    )?;
    let package = tmp.path().join("sample.stcatalog");
    let rev = fixture(&package, "Stone Roads", false)?;
    let install = json!({"action":"install","path":package});
    switch(&home, &install)?;
    switch(&home, &install)?;
    open(&home)?;
    assert_eq!(
        current(&home)?,
        json!({"active":rev,"previous":initial["active"]})
    );
    assert_eq!(titles(&home)?, ["Stone Roads", "手册"]);

    let out = tmp.path().join("public.omnicatalog");
    let args = json!({"action":"export","path":out});
    switch(&home, &args)?;
    assert!(switch(&home, &args).is_err());
    let zip = crate::ebook::open_zip(&out)?;
    assert!(zip.index_for_name(DB).is_some() && zip.index_for_name(LEGACY_DB).is_none());
    let other = tmp.path().join("other");
    open(&other)?;
    switch(&other, &json!({"action":"install","path":out}))?;
    assert_eq!(titles(&other)?, ["Stone Roads"]);

    switch(&home, &json!({"action":"rollback"}))?;
    assert_eq!(titles(&home)?, ["手册"]);
    assert_eq!(current(&home)?["active"], initial["active"]);
    fs::write(home.join("catalog-local.sqlite"), b"torn")?;
    open(&home)?;
    assert_eq!(titles(&home)?, ["手册"]);
    Ok(())
}

#[test]
fn rejects_untrusted_catalog_and_conflicting_trash() -> Result<()> {
    let tmp = crate::test_home()?;
    let home = tmp.path();
    open(home)?;
    let initial = current(home)?;
    let bad = home.join("bad.stcatalog");
    fixture(&bad, "Unsafe", true)?;
    assert!(switch(home, &json!({"action":"install","path":bad})).is_err());
    let data = home.join("private");
    fs::create_dir(&data)?;
    initialize(&data)?;
    let mut m = read_json(&data.join(MANIFEST))?;
    m["files"]["../escape"] = json!("a".repeat(64));
    assert!(validation::manifest(&serde_json::to_vec(&m)?).is_err());
    assert_eq!(current(home)?, initial);
    assert!(titles(home)?.is_empty());

    let valid = home.join("valid.stcatalog");
    fixture(&valid, "Stone Roads", false)?;
    switch(home, &json!({"action":"install","path":valid}))?;
    let prior = current(home)?;
    let plan = json!({"extra":[],"editions":[],"trash":[{"id":28,"title":"Stone Roads","work":"Stone Roads",
        "language":"英语","file":"x/y/z.pdf","sha256":"b".repeat(64),"version":1,"trashID":"t"}]});
    store::initialize(&home.join("Books"), &serde_json::to_vec(&plan)?)?;
    assert!(switch(home, &json!({"action":"rollback"})).is_err());
    assert_eq!(current(home)?, prior);
    assert_eq!(titles(home)?, ["Stone Roads"]);
    Ok(())
}

#[test]
fn failed_state_publish_restores_projection() -> Result<()> {
    let tmp = crate::test_home()?;
    let home = tmp.path();
    open(home)?;
    let initial = current(home)?;
    let rev = initial["active"].as_str().unwrap();
    let pointer = home.join("Catalog/state.json");
    fs::rename(&pointer, home.join("prior.json"))?;
    fs::create_dir(&pointer)?; // Atomic replacement must fail even on a privileged test runner.
    let extra = json!({"id":900001,"series":"园艺","title":"手册"});
    let error = project(home, rev, &[extra], false, Some(&initial));
    assert!(error.is_err());
    assert!(titles(home)?.is_empty());
    fs::remove_dir(pointer)?;
    fs::rename(home.join("prior.json"), home.join("Catalog/state.json"))?;
    open(home)?;
    assert!(titles(home)?.is_empty());
    Ok(())
}

#[test]
fn legacy_null_category_can_be_indexed_and_edited() -> Result<()> {
    let home = crate::test_home()?;
    let root = home.path();
    open(root)?;
    let path = root.join("legacy.stcatalog");
    fixture(&path, "Stone Roads", false)?;
    switch(root, &json!({"action":"install","path":path}))?;
    let m = crate::importer::dispatch(root, "maintenance", &json!({"maintenance":"check"}))?;
    assert_eq!(m["issues"], json!([]));
    store::metadata(
        root,
        &json!({"metadata":"edit","workID":28,"fields":{"title":"Stone Paths"}}),
    )?;
    let s = crate::catalog::snapshot(
        root,
        json!({"active":current(root)?["active"],"languages":crate::languages(root)?}),
        storage::defaults(),
    )?;
    assert_eq!(s["works"][0]["title"], "Stone Paths");
    Ok(())
}
