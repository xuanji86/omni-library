use super::*;
use omni_core::{LibraryAccess, Runtime};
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
