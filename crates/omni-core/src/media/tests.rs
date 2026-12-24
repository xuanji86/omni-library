use super::*;
fn fixture() -> Result<(tempfile::TempDir, Runtime)> {
    let tmp = crate::test_home()?;
    let rt = Runtime::new(tmp.path().join("库 040"), tmp.path().join("legacy"))?;
    Ok((tmp, rt))
}
fn create(rt: &Runtime, kind: &str, name: &str) -> Result<String> {
    Ok(rt.request(
        "libraries",
        json!({"action":"create","name":name,"kind":kind}),
    )?["id"]
        .as_str()
        .unwrap()
        .into())
}

#[test]
fn identical_book_ids_do_not_share_records_or_files() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let lib = create(&rt, "book", "第二书库")?;
    let src = tmp.path().join("test.epub");
    fs::write(
        &src,
        include_bytes!("../../../../tests/fixtures/example.epub"),
    )?;
    for s in ["main", &lib] {
        let r=rt.request("import",json!({"library":s,"manual":true,"path":src,"newTitle":"同名作品","series":"系列","language":"英语","category":"小说"}))?;
        assert_eq!(r["workID"], 900001);
    }
    rt.request(
        "mark",
        json!({"library":lib,"kind":"books","item":900001,"value":"1"}),
    )?;
    rt.request(
        "mark",
        json!({"library":lib,"kind":"reading","item":900001,"value":"reading"}),
    )?;
    let main = rt.request("bootstrap", json!({}))?;
    assert_eq!(main["shelf"]["books"], json!({}));
    assert_eq!(main["shelf"]["reading"], json!({}));
    let snap = rt.request("libraries", json!({"action":"browse"}))?;
    assert_eq!(snap["items"].as_array().unwrap().len(), 2);
    assert_eq!(snap["items"][1]["star"], true);
    let file = main["works"][0]["local"][0]["file"].as_str().unwrap();
    assert!(rt.edition(file).is_ok());
    assert!(rt.book(&lib)?.unwrap().edition(file).is_ok());
    for bad in ["../main", "../../tmp", "not-a-library", ""] {
        assert!(rt.request("bootstrap", json!({"library":bad})).is_err())
    }
    assert!(rt
        .request("provider", json!({"library":lib,"action":"restore"}))
        .is_err());
    drop(rt);
    let rt = Runtime::new(tmp.path().join("库 040"), tmp.path().join("legacy"))?;
    assert_eq!(
        rt.request("bootstrap", json!({"library":lib}))?["shelf"]["reading"]["900001"],
        "reading"
    );
    Ok(())
}

#[test]
fn managed_and_referenced_versions_are_independent() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let music = create(&rt, "music", "本机音乐")?;
    let other = create(&rt, "music", "独立专辑")?;
    let src = tmp.path().join("test 01.flac");
    fs::write(&src, b"fLaC-test")?;
    let mut args =
        json!({"shelf":music,"path":src,"title":"曲目","collection":"夜航","creator":"样本"});
    let one = rt.request("media_add", args.clone())?;
    let id = one["asset"].as_str().unwrap();
    assert_eq!(asset(&rt.home, id, true)?, src);
    assert!(asset(&rt.home, id, false).is_err());
    assert_eq!(
        rt.request("media_add", args.clone())?["status"],
        "duplicate"
    );
    args["shelf"] = json!(other);
    args["copy"] = json!(true);
    let copy = rt.request("media_add", args.clone())?;
    assert_ne!(copy["id"], one["id"]);
    let dest = asset(&rt.home, copy["asset"].as_str().unwrap(), false)?;
    fs::write(&src, b"fLaC-alternate")?;
    assert!(asset(&rt.home, id, true).is_err());
    args["work"] = one["id"].clone();
    assert!(rt.request("media_add", args.clone()).is_err());
    args["shelf"] = json!(music);
    let two = rt.request("media_add", args.clone())?;
    assert_eq!(two["id"], one["id"]);
    rt.request(
        "media",
        json!({"action":"progress","shelf":music,"id":two["asset"],"position":42}),
    )?;
    let snapshot = rt.request("libraries", json!({"action":"browse"}))?;
    assert!(!snapshot.to_string().contains("test 01.flac"));
    let assets = &snapshot["items"][0]["assets"];
    assert_eq!(assets[0]["position"], 0);
    assert_eq!(assets[1]["position"], 42);
    rt.request(
        "media",
        json!({"action":"archive","id":one["id"],"shelf":music}),
    )?;
    assert!(asset(&rt.home, two["asset"].as_str().unwrap(), true).is_err());
    assert!(src.exists());
    fs::remove_file(&src)?;
    assert_eq!(fs::read(&dest)?, b"fLaC-test");
    let fake = tmp.path().join("fake.mp3");
    fs::write(&fake, b"MZ-exe")?;
    args["path"] = json!(fake);
    assert!(rt.request("media_add", args).is_err());
    Ok(())
}

#[test]
fn pinned_index_sequence_and_public_export() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let sample = tmp.path().join("demo.omniindex");
    fs::write(
        &sample,
        include_bytes!("../../../../tests/fixtures/sample.omniindex"),
    )?;
    let read = |p: &Path| rt.request("index", json!({"action":"preview","path":p}));
    let accept = |p: &Path, v: &Value| {
        rt.request("index",json!({"action":"accept","pin":v["id"],"digest":v["digest"],"previous":v["previous"],"path":p}))
    };
    let v = read(&sample)?;
    assert_eq!(
        v["id"],
        "81035e742fbfff0005255926c16273110f20c12a26c30ec99104bb80ce71e309"
    );
    assert_eq!(v["count"], 2);
    assert!(accept(&sample, &json!({"id":"bad","digest":v["digest"]})).is_err());
    accept(&sample, &v)?;
    let again = read(&sample)?;
    assert_eq!(again["added"], 0);
    let mut bytes = fs::read(&sample)?;
    bytes[16] ^= 1;
    fs::write(&sample, bytes)?;
    assert!(read(&sample).is_err());
    let src = tmp.path().join("private-filename.epub");
    fs::write(
        &src,
        include_bytes!("../../../../tests/fixtures/example.epub"),
    )?;
    rt.request("import",json!({"manual":true,"path":src,"newTitle":"测试","language":"英语","series":"题材","category":"小说"}))?;
    let hash = paths::checksum(&src)?;
    let mut first = PathBuf::new();
    for seq in [1, 2] {
        let path = tmp.path().join(format!("sample-{seq}.omniindex"));
        rt.request(
            "index",
            json!({"action":"publish","shelf":"main","files":[hash],"name":"共享书目","path":path}),
        )?;
        let preview = read(&path)?;
        assert_eq!(preview["seq"], seq);
        accept(&path, &preview)?;
        if seq == 1 {
            first = path;
        }
    }
    assert!(read(&first).is_err());
    let view = rt.request("libraries", json!({"action":"browse"}))?;
    let matched = view["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sha"] == hash)
        .unwrap();
    assert_eq!(matched["matches"][0]["library"], "main");
    let pin = matched["library"].clone();
    rt.request("index", json!({"action":"unsubscribe","id":pin}))?;
    assert!(read(&first).is_err());
    let restored = tmp.path().join("sample-2.omniindex");
    accept(&restored, &read(&restored)?)?;
    assert!(rt
        .request(
            "index",
            json!({"action":"preview","url":"http://127.0.0.1:8080/data"})
        )
        .is_err());
    assert_eq!(
        rt.request("libraries", json!({"action":"browse"}))?["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    Ok(())
}

#[test]
fn folder_filter_relink_and_kinds() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let input = tmp.path().join("上传 示例");
    fs::create_dir_all(input.join("分组"))?;
    let old = input.join("分组/音轨.OGG");
    fs::write(&old, b"OggS-a")?;
    fs::write(input.join("ignore.txt"), b"not media")?;
    let kind = create(&rt, "music", "工作室")?;
    let found = rt.request("media_expand", json!({"paths":[input],"kind":"music"}))?;
    assert_eq!(found, json!([old]));
    let result = rt.request("media_add", json!({"shelf":kind,"title":"音轨","path":old}))?;
    let id = arg(&result, "asset")?;
    let moved = input.join("moved.ogg");
    fs::rename(&old, &moved)?;
    assert!(asset(&rt.home, id, true).is_err());
    let wrong = input.join("wrong.ogg");
    fs::write(&wrong, b"OggS-b")?;
    assert!(rt
        .request("media_add", json!({"shelf":kind,"relink":id,"path":wrong}))
        .is_err());
    rt.request("media_add", json!({"shelf":kind,"relink":id,"path":moved}))?;
    assert_eq!(asset(&rt.home, id, true)?, moved);
    for (name, ext, bytes) in [
        ("movie", "mp4", b"\0\0\0 ftypisom" as &[u8]),
        ("episode", "mkv", b"\x1aE\xdf\xa3"),
        ("comic", "pdf", b"%PDF-1.7"),
        ("audiobook", "m4b", b"\0\0\0 ftypM4B "),
    ] {
        let library = create(&rt, name, name)?;
        let path = input.join(format!("示例.{ext}"));
        fs::write(&path, bytes)?;
        let record = rt.request(
            "media_add",
            json!({"shelf":library,"path":path,"title":name,"copy":true,"season":1,"number":2}),
        )?;
        let file = arg(&record, "asset")?;
        assert_eq!(fs::read(asset(&rt.home, file, false)?)?, bytes);
        rt.request("libraries", json!({"action":"archive","id":library}))?;
        assert!(asset(&rt.home, file, true).is_err());
        rt.request("libraries", json!({"action":"restore","id":library}))?;
        assert!(asset(&rt.home, file, true).is_ok());
    }
    Ok(())
}

#[test]
fn audiobook_upgrade_keeps_files_positions_and_shelf_boundaries() -> Result<()> {
    let (_dir, rt) = fixture()?;
    let shelf = create(&rt, "audiobook", "书架")?;
    let other = create(&rt, "audiobook", "另一个书架")?;
    let conn = db(&rt.home)?;
    conn.execute_batch("DROP TABLE audio_cursor; ALTER TABLE assets DROP COLUMN chapter; DROP TABLE audio_chapters; PRAGMA user_version=0;")?;
    for (i, library, reader, n) in [
        (1, &shelf, "r", 2),
        (2, &shelf, "r", 1),
        (3, &other, "r", 3),
        (4, &shelf, "different", 4),
    ] {
        let work = format!("work{i}");
        conn.execute("INSERT INTO works(id,library,title,collection,creator,number,star) VALUES (?,?,?,'book',?,?,?)",params![work,library,format!("part {n}"),reader,n,i==1])?;
        conn.execute("INSERT INTO assets(id,work,library,label,ext,bytes,sha,position) VALUES(?,?,?,'','mp3',100,?,?)",params![format!("file{i}"),work,library,format!("sha{i}"),if i==1{21}else{0}])?;
    }
    drop(conn);
    let snapshot = || rt.request("libraries", json!({"action":"browse"}));
    for _ in 0..2 {
        let v = snapshot()?;
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        let book = items.iter().find(|i| i["resume"] == "file1").unwrap();
        assert_eq!(book["title"], "book");
        assert_eq!(book["star"], true);
        assert_eq!(book["assets"][0]["chapterNumber"], 1);
        assert_eq!(book["assets"][1]["position"], 21);
        assert_eq!(book["assets"][1]["id"], "file1");
    }
    let advance = |to: &str| {
        rt.request(
            "media",
            json!({"shelf":shelf,"id":"file1","action":"progress","position":0,"next":to}),
        )
    };
    assert!(advance("file3").is_err());
    assert!(advance("file4").is_err());
    let conn = db(&rt.home)?;
    assert_eq!(
        conn.query_row("SELECT position FROM assets WHERE id='file1'", [], |r| r
            .get::<_, i64>(0))?,
        21
    );
    advance("file2")?;
    let v = snapshot()?;
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["resume"] == "file2" && i["assets"][1]["position"] == 0));
    Ok(())
}

#[test]
fn visibility_enforced_on_catalog_assets_and_cached_books() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let music = create(&rt, "music", "试音室")?;
    let src = tmp.path().join("demo.flac");
    fs::write(&src, b"fLaC-synthetic")?;
    let add = json!({"shelf":music,"title":"试音文件","path":src});
    let id = rt.request("media_add", add.clone())?["asset"]
        .as_str()
        .unwrap()
        .to_owned();
    let create_hidden = json!({"action":"create","name":"书库二","kind":"book","hidden":true});
    let toggle = |lib: &str, flag: bool| {
        rt.request(
            "libraries",
            json!({"action":"visibility","id":lib,"hidden":flag}),
        )
    };
    assert!(toggle(&music, true).is_err());
    assert!(rt.request("libraries", create_hidden.clone()).is_err());
    rt.access.set_unlocked(true);
    let second = rt.request("libraries", create_hidden)?["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cached = rt.book(&second)?.unwrap();
    toggle(&music, true)?;
    toggle("main", true)?;
    let record = json!({"action":"progress","shelf":music,"id":id,"position":13});
    rt.request("media", record.clone())?;
    assert_eq!(local_asset(&rt, &id)?, (src.clone(), true));
    rt.access.set_unlocked(false);
    let locked = rt.request("libraries", json!({"action":"browse","unlocked":true}))?;
    assert_eq!(locked, json!({"libraries":[],"items":[]}));
    assert!(rt.request("bootstrap", json!({})).is_err());
    assert!(rt.request("bootstrap", json!({"library":second})).is_err());
    assert!(cached.request("bootstrap", json!({})).is_err());
    assert!(rt.request("media", record).is_err());
    assert!(rt.request("media_add", add).is_err());
    assert!(local_asset(&rt, &id).is_err());
    assert!(asset(&rt.home, &id, true).is_err());
    assert!(rt
        .request("libraries", json!({"action":"archive","id":music}))
        .is_err());
    let reopened = Runtime::new(rt.home.clone(), tmp.path().join("legacy"))?;
    assert!(reopened
        .request("libraries", json!({"action":"list"}))?
        .as_array()
        .unwrap()
        .is_empty());
    rt.access.set_unlocked(true);
    let unlocked = rt.request("libraries", json!({"action":"browse"}))?;
    assert_eq!(unlocked["libraries"].as_array().unwrap().len(), 3);
    assert_eq!(unlocked["items"][0]["assets"][0]["position"], 13);
    toggle(&music, false)?;
    rt.access.set_unlocked(false);
    assert_eq!(local_asset(&rt, &id)?, (src, false));
    assert_eq!(
        rt.request("libraries", json!({"action":"list"}))?
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}

#[test]
fn cast_pages_track_edits_and_visibility() -> Result<()> {
    let (_tmp, rt) = fixture()?;
    let film = create(&rt, "movie", "影片")?;
    let show = create(&rt, "episode", "剧集")?;
    let db = db(&rt.home)?;
    let query = |offset| {
        rt.request(
            "libraries",
            json!({"action":"actor","actor":"Ada Lee","offset":offset}),
        )
    };
    assert_eq!(query(0)?["total"], 0);
    for id in 0..102 {
        let lib = if id == 0 { &film } else { &show };
        db.execute(
            "INSERT INTO works(id,library,title,creator,collection) VALUES(?,?,'sample','','')",
            params![id.to_string(), lib],
        )?;
        db.execute(
            "INSERT INTO movie_details(work,metadata) VALUES(?,?)",
            params![
                id.to_string(),
                json!({"actors":"Ａda   Lee、Ada Lee,Bo"}).to_string()
            ],
        )?;
    }
    let page = query(0)?;
    assert_eq!(page["total"], 102);
    assert_eq!(page["items"].as_array().unwrap().len(), 100);
    assert_eq!(query(100)?["items"].as_array().unwrap().len(), 2);
    db.execute(
        "UPDATE movie_details SET metadata=? WHERE work='1'",
        [json!({"actors":"Ada Lee Junior"}).to_string()],
    )?;
    assert_eq!(query(0)?["total"], 101);
    rt.access.set_unlocked(true);
    rt.request(
        "libraries",
        json!({"action":"visibility","id":show,"hidden":true}),
    )?;
    rt.access.set_unlocked(false);
    assert_eq!(query(0)?["total"], 1);
    assert!(!query(0)?.to_string().contains(&show));
    Ok(())
}

#[test]
fn management_audiobooks() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let shelf = create(&rt, "audiobook", "音频")?;
    let dest = create(&rt, "audiobook", "目标")?;
    let other = create(&rt, "music", "曲目")?;
    let paths = (0..4)
        .map(|n| tmp.path().join(format!("{n}.flac")))
        .collect::<Vec<_>>();
    for (n, p) in paths.iter().enumerate() {
        fs::write(p, format!("fLaC-{n}"))?;
    }
    let one = rt.request(
        "media_add",
        json!({"shelf":shelf,"title":"第一章","collection":"合成书","path":paths[0]}),
    )?;
    let id = &one["id"];
    let add = json!({"shelf":shelf,"title":"第二章","appendTo":id,"path":paths[1]});
    assert_eq!(rt.request("media_add", add.clone())?["id"], *id);
    let view = || rt.request("libraries", json!({"action":"browse"}));
    let data = view()?;
    let files = &data["items"][0]["assets"];
    let a = &files[0]["chapter"];
    let b = &files[1]["chapter"];
    let v = rt.request(
        "media_add",
        json!({"shelf":shelf,"title":"副本","work":id,"chapter":a,"path":paths[2]}),
    )?;
    let act = |cmd: &str, mut args: Value| {
        args["action"] = json!("manage");
        args["shelf"] = json!(shelf);
        args["cmd"] = json!(cmd);
        if args["ids"].is_null() {
            args["ids"] = json!([id]);
        }
        rt.request("media", args)
    };
    act("preferred", json!({"asset":v["asset"]}))?;
    assert_eq!(view()?["items"][0]["assets"][0]["id"], v["asset"]);
    act("removeVersion", json!({"asset":v["asset"]}))?;
    let reorder = json!({"chapters":[b,a],"before":[a,b],"rows":[{"number":1,"title":"改名"},{"number":2,"title":"末尾"}]});
    act("chapters", reorder.clone())?;
    assert!(act("chapters", reorder).is_err());
    assert_eq!(view()?["items"][0]["assets"][0]["chapterTitle"], "改名");
    // Two clients edit different chapters from one snapshot. Whoever saves
    // second must be refused, in either order, instead of undoing the first.
    for order in [[0, 1], [1, 0]] {
        let files = view()?["items"][0]["assets"].clone();
        let read: Vec<_> = files
            .as_array()
            .unwrap()
            .iter()
            .map(|f| json!({"id":f["chapter"],"number":f["chapterNumber"],"title":f["chapterTitle"]}))
            .collect();
        let ids: Vec<_> = read.iter().map(|r| r["id"].clone()).collect();
        let save = |n: usize| {
            let mut rows = read.clone();
            rows[n]["title"] = json!(format!("客户端 {n}{order:?}"));
            act(
                "chapters",
                json!({"before":ids,"expected":read,"chapters":ids,"rows":rows}),
            )
        };
        save(order[0])?;
        assert!(save(order[1]).is_err());
        let kept = view()?["items"][0]["assets"].clone();
        assert_eq!(
            kept[order[0]]["chapterTitle"],
            format!("客户端 {}{order:?}", order[0])
        );
        assert_eq!(kept[order[1]]["chapterTitle"], read[order[1]]["title"]);
    }
    act("finish", json!({}))?;
    assert_eq!(view()?["items"][0]["finished"], true);
    act("reset", json!({}))?;
    act("split", json!({"chapters":[b],"title":"拆分"}))?;
    let split = view()?;
    let second = &split["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] != *id)
        .unwrap()["id"];
    act("copy", json!({"target":dest}))?;
    assert!(act("move", json!({"ids":[second,id],"target":dest})).is_err());
    assert!(act("move", json!({"target":other})).is_err());
    act("merge", json!({"ids":[id,second]}))?;
    act("removeChapters", json!({"chapters":[a]}))?;
    act("move", json!({"target":dest}))?;
    rt.request(
        "media",
        json!({"action":"manage","shelf":dest,"cmd":"remove","ids":[id]}),
    )?;
    assert_eq!(view()?["items"].as_array().unwrap().len(), 1);
    rt.request("libraries", json!({"action":"archive","id":dest}))?;
    rt.request(
        "media",
        json!({"action":"manage","shelf":dest,"cmd":"deleteShelf","confirm":true}),
    )?;
    assert!(paths.iter().all(|p| p.exists()));
    assert!(view()?["items"].as_array().unwrap().is_empty());
    Ok(())
}

#[test]
fn management_repair_convert_and_cleanup() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let shelf = create(&rt, "music", "样本")?;
    let dest = create(&rt, "music", "副库")?;
    let path = tmp.path().join("1.flac");
    fs::write(&path, b"fLaC-test")?;
    let args = json!({"shelf":shelf,"title":"样本","path":path});
    let item = rt.request("media_add", args.clone())?;
    let id = &item["asset"];
    let dir = tmp.path().join("audio");
    fs::create_dir(&dir)?;
    let moved = dir.join("moved.flac");
    fs::rename(&path, &moved)?;
    fs::write(dir.join("2.flac"), b"fLaC-next")?;
    let scan = rt.request(
        "media_files",
        json!({"action":"scan","path":dir,"shelf":shelf}),
    )?;
    assert_eq!(scan["new"].as_array().unwrap().len(), 1);
    assert_eq!(scan["links"][0]["id"], *id);
    rt.request(
        "media_files",
        json!({"action":"repair","links":scan["links"],"shelf":shelf}),
    )?;
    let convert = |copy: bool| {
        rt.request(
            "media_files",
            json!({"action":"convert","shelf":shelf,"asset":id,"copy":copy,"path":path}),
        )
    };
    convert(true)?;
    convert(false)?;
    convert(true)?;
    let managed = asset(&rt.home, id.as_str().unwrap(), true)?;
    let key = managed.file_name().unwrap().to_str().unwrap();
    let operate = |lib: &str, cmd: &str, w: &Value| {
        rt.request(
            "media",
            json!({"action":"manage","shelf":lib,"ids":[w],"cmd":cmd,"target":dest}),
        )
    };
    let clone = operate(&shelf, "copy", &item["id"])?;
    operate(&shelf, "remove", &item["id"])?;
    assert!(trash_copy(&rt, key, |_| panic!()).is_err());
    operate(&dest, "remove", &clone["created"][0])?;
    assert!(managed.exists());
    trash_copy(&rt, key, |p| Ok(fs::rename(p, tmp.path().join("trash"))?))?;
    assert!(!managed.exists() && path.exists() && moved.exists());
    assert_ne!(rt.request("media_add", args)?["status"], "duplicate");
    Ok(())
}

#[test]
fn management_large_book_preserves_originals() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let shelf = create(&rt, "audiobook", "长篇测试")?;
    let mut sources = vec![];
    for n in 1..=1491 {
        let path = tmp.path().join(format!("chapter-{n}.flac"));
        let bytes = format!("fLaC-{n}");
        fs::write(&path, &bytes)?;
        rt.request("media_add",json!({"shelf":shelf,"title":format!("合成章节{n}"),"collection":"测试长篇","number":n,"path":path}))?;
        sources.push((path, bytes));
    }
    let view = || rt.request("libraries", json!({"action":"browse"}));
    let data = view()?;
    let works = data["items"].as_array().unwrap();
    assert_eq!(works.len(), 1);
    assert_eq!(works[0]["assets"].as_array().unwrap().len(), 1491);
    let now = std::time::Instant::now();
    rt.request(
        "media",
        json!({"action":"manage","cmd":"remove","shelf":shelf,"ids":[works[0]["id"]]}),
    )?;
    eprintln!("1491 chapters removed in {:?}", now.elapsed());
    assert!(view()?["items"].as_array().unwrap().is_empty());
    for (p, expected) in sources {
        assert_eq!(fs::read_to_string(p)?, expected);
    }
    Ok(())
}

#[test]
fn old_default_label_does_not_rename_or_mask_custom_media() -> Result<()> {
    let (_tmp, rt) = fixture()?;
    let db = db(&rt.home)?;
    db.execute("UPDATE libraries SET name='我的书库' WHERE id='main'", [])?;
    assert_eq!(list(&db, false)?[0]["name"], "我的媒体库");
    assert_eq!(
        db.query_row("SELECT name FROM libraries WHERE id='main'", [], |r| r
            .get::<_, String>(
            0
        ))?,
        "我的书库"
    );
    create(&rt, "music", "我的媒体库")?;
    assert_eq!(list(&db, false)?[0]["name"], "我的书库");
    db.execute("UPDATE libraries SET name='私人收藏' WHERE id='main'", [])?;
    assert_eq!(list(&db, false)?[0]["name"], "私人收藏");
    Ok(())
}

#[test]
fn film_package_roundtrip_updates_and_rollback() -> Result<()> {
    let (dir, src) = fixture()?;
    let (_other, dst) = fixture()?;
    let movie = create(&src, "movie", "放映室")?;
    let episode = create(&src, "episode", "剧场")?;
    let path = dir.path().join("private-source.mkv");
    let add = |lib: &str, title: &str, byte: u8| -> Result<Value> {
        fs::write(&path, [26, 69, 223, 163, byte])?;
        src.request("media_add",json!({"shelf":lib,"title":title,"path":path,"tags":["剧情"],"collection":"远行","season":1,"number":byte}))
    };
    let one = add(&movie, "启航", 1)?;
    let two = add(&episode, "启航", 2)?;
    let raw = include_bytes!("../../../../src-tauri/icons/128x128.png");
    let art = crate::storage::artwork(&src.home, raw)?;
    src.request(
        "media",
        json!({"action":"art","shelf":movie,"id":one["id"],"cover":art}),
    )?;
    src.request(
        "media",
        json!({"action":"star","value":true,"shelf":movie,"id":one["id"]}),
    )?;
    db(&src.home)?.execute(
        "INSERT INTO movie_details VALUES(?,?)",
        params![
            one["id"].as_str(),
            json!({"actors":"甲","code":"A","genres":"Drama","studio":"Test","summary":"第一部"})
                .to_string()
        ],
    )?;
    let pack = |file: &str| -> Result<PathBuf> {
        let p = dir.path().join(file);
        src.request(
            "media_bundle",
            json!({"action":"export","shelves":[movie,episode],"path":p}),
        )?;
        Ok(p)
    };
    let preview = |p: &Path| dst.request("media_bundle", json!({"action":"preview","path":p}));
    let install = |p: &Path, stamp: &Value, take: Value| {
        dst.request(
            "media_bundle",
            json!({"action":"install","path":p,"stamp":stamp,"take":take}),
        )
    };
    let browse = || dst.request("libraries", json!({"action":"browse"}));
    fs::write(src.home.join(".paired"), b"test")?;
    assert!(pack("encrypted.omnimedia").is_err());
    fs::remove_file(src.home.join(".paired"))?;
    let first = pack("电影 一.omnimedia")?;
    assert!(pack("电影 一.omnimedia").is_err());
    let mut zip = crate::ebook::open_zip(&first)?;
    assert_eq!(zip.len(), 4);
    let mut record = String::new();
    zip.by_name(&format!("records/{movie}.json"))?
        .read_to_string(&mut record)?;
    for forbidden in [
        "private-source",
        "local_path",
        "position",
        "star",
        "Books/",
        "file://",
    ] {
        assert!(!record.contains(forbidden));
    }
    let initial = preview(&first)?;
    assert_eq!(initial["shelves"][0]["added"], 1);
    assert_eq!(browse()?["items"], json!([]));
    let result = install(&first, &initial["stamp"], json!({}))?;
    let id = &result["ids"][0];
    let data = browse()?;
    assert_eq!(data["items"].as_array().unwrap().len(), 2);
    let work = &data["items"][0];
    assert_eq!(work["assets"], json!([]));
    assert_eq!(work["catalogVersions"][0]["bytes"], 5);
    assert_eq!(work["details"]["actors"], "甲");
    assert_eq!(work["star"], false);
    assert_eq!(data["items"][1]["number"], 2);
    assert!(
        crate::storage::thumbnail(&dst.home, arg(work, "cover")?, 80)?
            .starts_with("data:image/jpeg")
    );
    let again = preview(&first)?;
    assert_eq!(
        install(&first, &again["stamp"], json!({}))?["ids"],
        result["ids"]
    );
    assert!(dst
        .request("media_add", json!({"shelf":id,"title":"X","path":path}))
        .is_err());
    src.request(
        "media",
        json!({"action":"edit","shelf":movie,"id":one["id"],"title":"新版"}),
    )?;
    src.request(
        "media",
        json!({"action":"archive","shelf":episode,"id":two["id"]}),
    )?;
    add(&movie, "新片", 3)?;
    let second = pack("二.omnimedia")?;
    let stale = preview(&second)?;
    dst.request(
        "media",
        json!({"action":"edit","shelf":id,"id":work["id"],"title":"我的修改"}),
    )?;
    dst.request(
        "media",
        json!({"action":"star","shelf":id,"id":work["id"],"value":true}),
    )?;
    assert!(install(&second, &stale["stamp"], json!({})).is_err());
    assert_eq!(browse()?["items"].as_array().unwrap().len(), 2);
    let change = preview(&second)?;
    assert_eq!(
        change["shelves"][0]["conflicts"].as_array().unwrap().len(),
        1
    );
    assert_eq!(change["shelves"][1]["missing"], 1);
    install(&second, &change["stamp"], json!({}))?;
    let data = browse()?;
    assert!(data["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["title"] == "我的修改" && w["star"] == true));
    assert!(data["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["sourceMissing"] == true));
    let added = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "新片")
        .unwrap();
    dst.request("media",json!({"action":"edit","shelf":id,"id":added["id"],"title":"新版手动片名","tags":["保留标签"]}))?;
    dst.request(
        "media",
        json!({"action":"star","shelf":id,"id":added["id"],"value":true}),
    )?;
    let rollback = || dst.request("media_bundle", json!({"action":"rollback","shelf":id}));
    rollback()?;
    assert!(rollback().is_err());
    let restored = browse()?;
    assert_eq!(restored["items"][0]["title"], "我的修改");
    assert_eq!(restored["items"][0]["star"], true);
    let change = preview(&second)?;
    install(
        &second,
        &change["stamp"],
        json!({movie.clone():[one["id"]]}),
    )?;
    assert!(browse()?["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["title"] == "新版" && w["star"] == true));
    let latest = browse()?;
    let reappeared = latest["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == added["id"])
        .unwrap();
    assert_eq!(
        reappeared["title"], "新版手动片名",
        "回滚再导入必须保留新增条目的个人编辑"
    );
    assert_eq!(reappeared["tags"], json!(["保留标签"]));
    assert_eq!(reappeared["star"], true);
    db(&src.home)?.execute("INSERT INTO hidden_libraries VALUES(?)", [&movie])?;
    src.access.set_unlocked(true);
    assert!(pack("hidden.omnimedia").is_err());
    // A valid ZIP with modified metadata is still invalid. Unexpected entries
    // must also fail without ever extracting a member-supplied path.
    for extra in [false, true] {
        let mut bad = zip::ZipWriter::new(fs::File::create(&second)?);
        let opts = zip::write::SimpleFileOptions::default();
        for i in 0..zip.len() {
            let mut src = zip.by_index(i)?;
            bad.start_file(src.name(), opts)?;
            if !extra && src.name().starts_with("records/") {
                bad.write_all(b"[] ")?;
            } else {
                std::io::copy(&mut src, &mut bad)?;
            }
        }
        if extra {
            bad.start_file("../outside", opts)?;
            bad.write_all(b"unexpected")?;
        }
        bad.finish()?;
        assert!(preview(&second).is_err());
        assert!(!dir.path().join("outside").exists());
    }
    fs::write(&second, b"not a package")?;
    assert!(preview(&second).is_err());
    Ok(())
}

#[test]
fn stale_media_patch_preserves_newer_metadata() -> Result<()> {
    let (tmp, rt) = fixture()?;
    let shelf = create(&rt, "music", "音乐")?;
    let file = tmp.path().join("track.flac");
    fs::write(&file, b"fLaC-demo")?;
    let song = rt.request(
        "media_add",
        json!({"shelf":shelf,"title":"Initial","path":file}),
    )?;
    let mut edit = json!({"action":"edit","shelf":shelf,"id":song["id"],"title":"New"});
    rt.request("media", edit.clone())?;
    edit["expected"] = json!({"title":"Initial","creator":"","collection":"","year":null,"season":null,"number":null});
    edit["title"] = json!("Stale");
    assert!(rt.request("media", edit).is_err());
    assert_eq!(
        rt.request("libraries", json!({"action":"browse"}))?["items"][0]["title"],
        "New"
    );
    Ok(())
}
