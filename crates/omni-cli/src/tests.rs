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
