use super::*;
use crate::tools::Access;
use omni_core::{LibraryAccess, Runtime};
use serde_json::Value;
use std::fs;

#[test]
fn hidden_encrypted_and_inflight_data_stay_private() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let home = base.join("home");
    let backend = Backend::local(&home, true)?;
    let rt = Runtime::existing(home.clone(), base.join("legacy"))?.view(LibraryAccess::default());
    rt.access.set_unlocked(true);
    let hidden = rt.request(
        "libraries",
        json!({"action":"create","name":"secret","kind":"movie","hidden":true}),
    )?["id"]
        .clone();
    let lib = Library {
        backend,
        read_only: false,
        mcp: true,
    };
    assert!(!lib
        .call("shelves", json!({}))?
        .to_string()
        .contains("secret"));
    for action in ["shelf_rename", "shelf_archive", "shelf_delete"] {
        let mut a = json!({"shelf":hidden});
        if action == "shelf_delete" {
            a["confirm"] = hidden.clone()
        }
        if action == "shelf_rename" {
            a["name"] = json!("renamed")
        }
        assert!(lib.call(action, a).is_err());
    }
    fs::create_dir_all(home.join("ready"))?;
    let part = home
        .join("ready")
        .join(format!("{}.temp.part", "a".repeat(32)));
    fs::write(&part, b"still downloading")?;
    lib.call("search", json!({}))?;
    assert_eq!(fs::read(part)?, b"still downloading");
    rt.request(
        "libraries",
        json!({"action":"visibility","id":"main","hidden":true}),
    )?;
    assert!(lib
        .call(
            "new_book",
            json!({"shelf":"main","title":"x","language":"英语"})
        )
        .is_err());
    assert_eq!(lib.call("shelves", json!({}))?, json!([]));
    fs::write(home.join(".paired"), b"1")?;
    assert!(Backend::local(&home, false).is_err());
    assert!(lib.call("shelves", json!({})).is_err());
    Ok(())
}

fn library(mcp: bool) -> Result<(tempfile::TempDir, Library)> {
    let tmp = tempfile::tempdir()?;
    let backend = Backend::local(&tmp.path().canonicalize()?.join("home"), true)?;
    let read_only = false;
    Ok((
        tmp,
        Library {
            backend,
            read_only,
            mcp,
        },
    ))
}

#[test]
fn annotations_match_what_each_tool_changes() {
    let names = |hint: &str, value: bool| -> Vec<&str> {
        TOOLS
            .iter()
            .filter(|t| t.schema()["annotations"][hint] == value)
            .map(|t| t.name)
            .collect()
    };
    let read = ["spaces", "shelves", "search", "detail", "trash"];
    assert_eq!(names("readOnlyHint", true), read);
    // Everything else overwrites or removes something that exists.
    let safe = names("destructiveHint", false);
    let created = ["shelf_create", "new_book", "import", "copy"];
    assert_eq!(safe, [&read[..], &created[..]].concat());
    for t in TOOLS {
        assert!(!t.title.is_empty() && t.schema()["title"] == t.title);
        // Overwriting tools must not start demanding a repeated ID.
        assert_eq!(
            t.access == Access::Delete,
            t.required.split_whitespace().any(|k| k == "confirm"),
            "{}",
            t.name
        );
    }
}

#[test]
fn ebook_edits_are_visible_under_one_id() -> Result<()> {
    let (_tmp, lib) = library(false)?;
    let new = lib.call(
        "new_book",
        json!({"shelf":"main","title":"This Gray Spirit","language":"英语"}),
    )?;
    let id = new["workID"].to_string();
    let book = |extra: Value| {
        let mut a = json!({"shelf":"main","id":id});
        a.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        a
    };
    let padded = json!({"id":format!("0{id}")});
    let with = |mut a: Value, k: &str, v: Value| {
        a[k] = v;
        a
    };
    lib.call("favorite", book(with(padded.clone(), "value", json!(true))))?;
    lib.call(
        "reading",
        book(with(padded.clone(), "state", json!("read"))),
    )?;
    for a in [json!({}), padded] {
        let d = lib.call("detail", book(a))?;
        assert_eq!(
            (&d["id"], &d["favorite"], &d["reading"]),
            (&json!(id), &json!(true), &json!("read"))
        );
    }
    assert!(lib.call("detail", book(json!({"id":"abc"}))).is_err());

    // The desktop and other clients reach the shelf table without this CLI.
    let mark = |item: &str, value: &str| {
        lib.backend.call(
            "primary",
            "mark",
            json!({"library":"main","kind":"books","item":item,"value":value}),
            None,
        )
    };
    mark(&format!("00{id}"), "")?;
    assert_eq!(lib.call("detail", book(json!({})))?["favorite"], false);
    assert!(mark("999999999", "1").is_err() && mark("abc", "1").is_err());

    lib.call("edit", book(json!({"isbn":"9780306406157"})))?;
    assert_eq!(
        lib.call("detail", book(json!({})))?["isbn"],
        "9780306406157"
    );
    assert_eq!(
        lib.call("search", json!({"query":"9780306406157"}))?["total"],
        1
    );

    lib.call(
        "edit",
        book(json!({"title":"苍老的灵魂","language":"中文"})),
    )?;
    let d = lib.call("detail", book(json!({})))?;
    assert_eq!(d["title"], "This Gray Spirit");
    assert_eq!(d["displayTitle"], "苍老的灵魂");
    assert_eq!(d["languageEdits"]["chi"]["title"], "苍老的灵魂");
    assert_eq!(
        lib.call("search", json!({"query":"苍老的灵魂"}))?["total"],
        1
    );
    // The original language still accepts work-level fields, a translation does not.
    lib.call("edit", book(json!({"year":2004,"language":"英语"})))?;
    assert_eq!(lib.call("detail", book(json!({})))?["year"], 2004);
    for bad in [
        json!({"year":2005,"language":"中文"}),
        json!({"title":"x","language":"chi"}),
    ] {
        assert!(lib.call("edit", book(bad)).is_err());
    }
    Ok(())
}

#[test]
fn import_refuses_metadata_it_would_drop() -> Result<()> {
    let (_tmp, lib) = library(false)?;
    let new = lib.call(
        "new_book",
        json!({"shelf":"main","title":"Notes","language":"英语"}),
    )?;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/note.pdf");
    let args = json!({"shelf":"main","id":new["workID"].to_string(),"path":path,"language":"中文"});
    for (key, value) in [
        ("title", json!("笔记")),
        ("creator", json!("Lin")),
        ("collection", json!("Notes")),
        ("category", json!("随笔")),
        ("year", json!(1999)),
    ] {
        let mut bad = args.clone();
        bad[key] = value;
        let e = lib.call("import", bad).unwrap_err().to_string();
        assert!(e.contains(key), "{e}");
    }
    let detail = json!({"shelf":"main","id":args["id"]});
    assert_eq!(lib.call("detail", detail.clone())?["editions"]["total"], 0);
    assert_eq!(lib.call("import", args)?["status"], "imported");
    assert_eq!(lib.call("detail", detail)?["editions"]["total"], 1);
    Ok(())
}

#[test]
fn mcp_chapter_edits_require_the_content_that_was_read() -> Result<()> {
    let (tmp, mut lib) = library(false)?;
    let shelf = lib.call("shelf_create", json!({"kind":"audiobook","name":"听书"}))?["id"].clone();
    let mut id = Value::Null;
    for n in 1..=2 {
        let path = tmp.path().join(format!("{n}.flac"));
        fs::write(&path, format!("fLaC-{n}"))?;
        id = lib.call(
            "import",
            json!({"shelf":shelf,"path":path,"collection":"书","title":format!("第{n}章"),"number":n}),
        )?["id"]
            .clone();
    }
    lib.mcp = true;
    let read = || -> Result<Vec<Value>> {
        let d = lib.call("detail", json!({"shelf":shelf,"id":id}))?;
        let rows = d["assets"]["items"].as_array().unwrap().iter();
        Ok(rows
            .map(|f| json!({"id":f["chapter"],"number":f["chapterNumber"],"title":f["chapterTitle"]}))
            .collect())
    };
    let save = |before: Value, rows: &[Value]| {
        lib.call(
            "chapters",
            json!({"shelf":shelf,"id":id,"before":before,"rows":rows}),
        )
    };
    let old = read()?;
    let (mut one, mut two) = (old.clone(), old.clone());
    one[0]["title"] = json!("甲");
    two[1]["title"] = json!("乙");
    save(json!(old), &one)?;
    assert!(save(json!(old), &two).is_err());
    let ids: Vec<_> = old.iter().map(|r| &r["id"]).collect();
    assert!(save(json!(ids), &two).is_err());
    assert!(save(json!([ids[0], old[1]]), &two).is_err());
    assert_eq!(read()?, one);
    one[1]["title"] = json!("乙");
    save(json!(read()?), &one)?;
    assert_eq!(read()?, one);
    Ok(())
}

fn pdf(dir: &std::path::Path, name: &str) -> Result<std::path::PathBuf> {
    let path = dir.join(name);
    let mut data = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/note.pdf"
    ))?;
    // Readers ignore bytes after the end marker, so every name is a distinct file.
    data.extend_from_slice(format!("\n% {name}\n").as_bytes());
    fs::write(&path, data)?;
    Ok(path)
}

#[test]
fn replace_swaps_one_edition_and_keeps_the_old_file_recoverable() -> Result<()> {
    let (tmp, lib) = library(false)?;
    let add = |name: &str, extra: Value| -> Result<Value> {
        let mut a = json!({"shelf":"main","path":pdf(tmp.path(), name)?});
        a.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        lib.call("import", a)
    };
    let first = add("en.pdf", json!({"title":"Notes","language":"英语"}))?;
    let id = first["workID"].to_string();
    assert_eq!(first["version"], 1);
    let zh = |name: &str| add(name, json!({"id":id,"language":"中文"}));
    let (one, two) = (zh("zh1.pdf")?, zh("zh2.pdf")?);
    assert_eq!((&one["version"], &two["version"]), (&json!(1), &json!(2)));
    let editions = || -> Result<Vec<(Value, Value)>> {
        let d = lib.call("detail", json!({"shelf":"main","id":id}))?;
        let rows = d["editions"]["items"].as_array().unwrap().iter();
        Ok(rows
            .filter(|e| e["language"] == "中文")
            .map(|e| (e["version"].clone(), e["sha256"].clone()))
            .collect())
    };
    let trash = || lib.call("trash", json!({"shelf":"main"}));
    let sha = |v: &Value| json!({"replace":v["sha256"]});

    // The replaced edition was the preferred one, so its successor is too.
    let three = add("zh3.pdf", sha(&one))?;
    assert_eq!(three["status"], "replaced");
    assert_eq!(three["replaced"], one["sha256"]);
    assert_eq!(
        editions()?,
        [
            (json!(3), three["sha256"].clone()),
            (json!(2), two["sha256"].clone())
        ]
    );
    // Replacing another edition leaves the preferred one alone.
    let four = add("zh4.pdf", sha(&two))?;
    assert_eq!(editions()?[0].1, three["sha256"]);
    assert_eq!(editions()?[1].1, four["sha256"]);
    let gone = trash()?;
    assert_eq!(gone["total"], 2);
    lib.call(
        "restore_edition",
        json!({"shelf":"main","trash_id":gone["items"][0]["trashID"]}),
    )?;
    assert_eq!(editions()?.len(), 3);

    // Refused before anything is imported, or without losing the old edition.
    let before = (editions()?, trash()?);
    for bad in [
        json!({"replace":"0".repeat(64)}),
        json!({"replace":four["sha256"],"language":"英语"}),
        json!({"replace":four["sha256"],"id":"900999"}),
        json!({"replace":four["sha256"],"title":"x"}),
        json!({"replace":""}),
    ] {
        assert!(add("zh5.pdf", bad).is_err());
    }
    assert!(add("zh4.pdf", sha(&four)).is_err());
    assert!(add("en.pdf", sha(&four)).is_err());
    assert_eq!((editions()?, trash()?), before);

    // The new file is already in, as after an interrupted run: only the swap is left.
    let five = zh("zh5.pdf")?;
    assert_eq!(add("zh5.pdf", sha(&four))?["status"], "replaced");
    let left = editions()?;
    assert!(left.iter().any(|e| e.1 == five["sha256"]));
    assert!(!left.iter().any(|e| e.1 == four["sha256"]));
    Ok(())
}

#[test]
fn wrong_targets_and_values_explain_themselves() -> Result<()> {
    let (_tmp, lib) = library(true)?;
    let fail = |tool: &str, a: Value| lib.call(tool, a).unwrap_err().to_string();
    assert!(lib.call("search", json!({"kind":"index"})).is_ok());
    for (tool, a, part) in [
        ("search", json!({"shelf":""}), "shelf"),
        ("search", json!({"shelf":"nope"}), "shelves"),
        ("search", json!({"kind":"ebook"}), "audiobook"),
        ("search", json!({"limit":0}), "1–100"),
        ("shelf_create", json!({"kind":"index","name":"x"}), "movie"),
        ("favorite", json!({"shelf":"main","value":true}), "id"),
        ("chapters", json!({"shelf":"main"}), "id、before、rows"),
        (
            "edit",
            json!({"shelf":"main","id":"900001","year":9999}),
            "2999",
        ),
    ] {
        let e = fail(tool, a);
        assert!(e.contains(part), "{tool}: {e}");
    }
    let year = TOOLS.iter().find(|t| t.name == "edit").unwrap();
    assert!(year.flag("year", "soon").is_err());
    let shelf = lib.call("shelf_create", json!({"kind":"music","name":"m"}))?["id"].clone();
    lib.call("shelf_archive", json!({"shelf":shelf}))?;
    assert!(fail("search", json!({"shelf":shelf})).contains("恢复"));
    Ok(())
}

#[test]
fn interrupted_replace_loses_nothing_and_can_be_repeated() -> Result<()> {
    let (tmp, lib) = library(false)?;
    let first = lib.call(
        "import",
        json!({"shelf":"main","path":pdf(tmp.path(), "a.pdf")?,"title":"Notes","language":"中文"}),
    )?;
    let books = tmp.path().join("home/Books");
    let stored = |dir: &std::path::Path| -> Result<Vec<std::path::PathBuf>> {
        let mut found = vec![];
        let mut dirs = vec![dir.to_owned()];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(d)? {
                let p = e?.path();
                if p.is_dir() && p.file_name().is_some_and(|n| n != ".library") {
                    dirs.push(p)
                } else if p.extension().is_some_and(|x| x == "pdf") {
                    found.push(p)
                }
            }
        }
        Ok(found)
    };
    let file = stored(&books)?.remove(0);
    let original = fs::read(&file)?;
    // The old file changed outside the library, so it cannot go to trash.
    fs::write(&file, b"changed elsewhere")?;
    let swap = json!({"shelf":"main","path":pdf(tmp.path(), "b.pdf")?,"replace":first["sha256"]});
    let e = lib.call("import", swap.clone()).unwrap_err().to_string();
    assert!(e.contains("重新执行"), "{e}");
    assert_eq!(fs::read(&file)?, b"changed elsewhere");
    assert_eq!(stored(&books)?.len(), 2);
    fs::write(&file, original)?;
    assert_eq!(lib.call("import", swap)?["status"], "replaced");
    assert_eq!(lib.call("trash", json!({"shelf":"main"}))?["total"], 1);
    Ok(())
}
