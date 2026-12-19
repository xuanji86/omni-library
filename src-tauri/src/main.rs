#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod remote;
mod updates;
use omni_core::{storage, Result, Runtime};
use serde_json::Value;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::{
    fs,
    io::{BufRead, Write},
};
use tauri::{Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
async fn server(
    app: tauri::AppHandle,
    kind: String,
    req: Value,
) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if kind == "download" {
            app.state::<Runtime>()
                .guard_export(req["local"].as_str().unwrap_or_default())
                .map_err(|e| e.to_string())?;
        }
        app.state::<remote::Remote>().run(&kind, req)
    })
    .await
    .map_err(|_| "连接任务中断".to_owned())?
}

#[tauri::command]
async fn library(
    app: tauri::AppHandle,
    op: String,
    mut args: Value,
) -> std::result::Result<Value, String> {
    if op == "save_download"
        && args.is_object()
        && !args["path"].is_string()
        && args["directory"].as_str().unwrap_or("").is_empty()
    {
        if let Ok(dir) = app.path().download_dir() {
            args["directory"] = Value::String(dir.to_string_lossy().into_owned());
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>()
            .request(&op, args)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn thumbnail(
    app: tauri::AppHandle,
    key: String,
    width: u32,
) -> std::result::Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        storage::thumbnail(&app.state::<Runtime>().home, &key, width).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
fn local_file(
    app: tauri::AppHandle,
    state: State<Runtime>,
    action: String,
    file: String,
    template: Option<String>,
) -> std::result::Result<(), String> {
    let res = (|| -> Result<()> {
        let root = &state.home;
        if action == "data" {
            app.opener()
                .open_path(root.to_string_lossy().to_string(), None::<&str>)?;
            return Ok(());
        }
        if action == "remote_external" {
            app.opener().open_url(
                storage::external_url(template.as_deref().unwrap_or(""), &file)?,
                None::<&str>,
            )?;
            return Ok(());
        }
        if action == "external" {
            let cfg = storage::settings(root)?;
            let url =
                storage::external_url(cfg["external"].as_str().ok_or("外部链接无效")?, &file)?;
            app.opener().open_url(url, None::<&str>)?;
            return Ok(());
        }
        let file = if Path::new(&file).is_absolute() && action == "reveal" {
            PathBuf::from(&file).canonicalize()?
        } else {
            storage::confined(&root.join("Books"), &file)?
        };
        if action == "reveal" {
            app.opener().reveal_item_in_dir(file)?;
        } else if action == "open"
            && file.is_file()
            && matches!(
                file.extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "epub"
                    | "pdf"
                    | "azw3"
                    | "mobi"
                    | "txt"
                    | "cbz"
                    | "fb2"
                    | "azw"
                    | "djvu"
                    | "cbr"
                    | "rtf"
                    | "odt"
                    | "docx"
            )
        {
            app.opener()
                .open_path(file.to_string_lossy().to_string(), None::<&str>)?;
        } else {
            return Err("此格式仅支持在文件夹中查看".into());
        }
        Ok(())
    })();
    res.map_err(|e| e.to_string())
}
#[tauri::command]
fn quit(app: tauri::AppHandle) {
    app.exit(0)
}
fn main() {
    tauri::Builder::default()
        .manage(remote::Remote::default())
        .manage(updates::Updates::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .menu(|app| {
            let menu = tauri::menu::Menu::default(app)?;
            let sub = tauri::menu::SubmenuBuilder::new(app, "书库")
                .text("omni.import", "导入图书…")
                .text("omni.folder", "导入文件夹…")
                .text("omni.manual", "手动导入…")
                .text("omni.batch", "批量刮削…")
                .separator()
                .text("omni.catalog", "书目数据包…")
                .text("omni.database", "数据库管理…")
                .text("omni.trash", "书库回收站")
                .separator()
                .text("omni.jobs", "下载中心")
                .text("omni.sources", "管理下载源…")
                .text("omni.zlibrary", "Z-Library 设置…")
                .text("omni.settings", "书库设置…")
                .build()?;
            menu.append(&sub)?;
            Ok(menu)
        })
        .on_menu_event(|app, event| {
            if let Some(panel) = event.id().as_ref().strip_prefix("omni.") {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                    let _ = w.emit("omni-panel", panel);
                }
            }
        })
        .setup(|app| {
            let home = app.path().app_data_dir()?;
            let legacy = app.path().data_dir()?.join("Star Trek Library");
            app.manage(Runtime::new(home, legacy).map_err(|e| e.to_string())?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            library,
            thumbnail,
            local_file,
            quit,
            server,
            updates::check_update,
            updates::install_update
        ])
        .build(tauri::generate_context!())
        .expect("Omni Library failed to start")
        .run(|_app, _event| {
            if let tauri::RunEvent::ExitRequested {
                api, code: None, ..
            } = &_event
            {
                if _app
                    .state::<updates::Updates>()
                    .installing
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    api.prevent_exit();
                    return;
                }
            }
            #[cfg(target_os = "macos")]
            match _event {
                tauri::RunEvent::Reopen { .. } | tauri::RunEvent::Opened { .. } => {
                    if let Some(w) = _app.get_webview_window("main") {
                        let _ = w.show();
                        let _ = w.set_focus();
                    }
                }
                tauri::RunEvent::ExitRequested {
                    api, code: None, ..
                } => {
                    if let Some(w) = _app.get_webview_window("main") {
                        if _app
                            .state::<Runtime>()
                            .busy
                            .load(std::sync::atomic::Ordering::SeqCst)
                        {
                            api.prevent_exit();
                            let _ = w.show();
                            let _ = w.emit("omni-quit", ());
                        }
                    }
                }
                _ => {}
            }
        });
}
#[cfg(test)]
mod integration {
    use super::*;
    use serde_json::json;

    #[test]
    fn portable_library_path() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("测试 书库");
        let legacy = tmp.path().join("old");
        let source = tmp.path().join("中文 版本.epub");
        let bytes = include_bytes!("../../tests/fixtures/example.epub");
        fs::write(&source, bytes)?;
        let rt = Runtime::new(home.clone(), legacy.clone())?;
        rt.request("bootstrap", json!({}))?;
        let imported = rt.request("import",json!({
            "path":source, "manual":true,"language":"中文","newTitle":"山河 手记","series":"CON","category":"随笔"
        }))?;
        assert_eq!(imported["status"], "imported");
        let export = tmp.path().join("导出 目录.omnicatalog");
        rt.request("catalog", json!({"action":"export","path":export}))?;
        assert!(export.is_file());
        drop(rt);
        fs::remove_file(source)?;
        let reopened = Runtime::new(home, legacy)?;
        let data = reopened.request("bootstrap", json!({}))?;
        let key = data["works"][0]["local"][0]["file"].as_str().unwrap();
        assert_eq!(key, "_CON/山河 手记/山河 手记 [中文] v01.epub");
        assert_eq!(fs::read(reopened.home.join("Books").join(key))?, bytes);
        assert!(reopened.edition(key).is_ok());
        Ok(())
    }

    #[test]
    fn empty_private_round_trip() -> Result<()> {
        let d = tempfile::tempdir()?;
        let h = d.path().join("home");
        let legacy = d.path().join("old");
        fs::create_dir(&legacy)?;
        let runtime = Runtime::new(h.clone(), legacy.clone())?;
        let call = |op, args| runtime.request(op, args);
        assert_eq!(call("bootstrap", json!({}))?["works"], json!([]));
        assert_eq!(call("mirrors", json!({}))?["mirrors"], json!([]));
        assert!(call(
            "catalog",
            json!({"action":"export","path":legacy.join("bad.omnicatalog")})
        )
        .is_err());
        let entry = call(
            "import",
            json!({"manual":true,"newTitle":"苔藓观察","language":"中文","category":"自然","series":"户外","author":"林","path":"","year":2025}),
        )?;
        assert_eq!(entry["status"], "imported");
        let id = &entry["workID"];
        call(
            "metadata",
            json!({"metadata":"edit","workID":id,"fields":{"title":"苔藓观察日记","pages":"33"}}),
        )?;
        call(
            "metadata",
            json!({"metadata":"edit","workID":id,"editionCode":"eng","fields":{"title":"Moss Notes"}}),
        )?;
        call("mark", json!({"kind":"reading","item":id,"value":"read"}))?;
        call("mark", json!({"kind":"books","item":id,"value":"1"}))?;
        assert!(call("mark", json!({"kind":"books","item":0,"value":"1"})).is_err());
        drop(runtime);
        let restart = Runtime::new(h, legacy)?;
        let s = restart.request("bootstrap", json!({}))?;
        assert_eq!(s["shelf"]["reading"][id.to_string()], "read");
        let w = &s["works"][0];
        assert_eq!(w["title"], "苔藓观察日记");
        assert_eq!(w["pages"], 33);
        assert!(w["searchable"].as_str().unwrap().contains("moss notes"));
        assert_eq!(w["codes"], json!(["chi", "eng"]));
        Ok(())
    }
    #[test]
    fn real_catalog_when_supplied() -> Result<()> {
        let Ok(path) = std::env::var("OMNI_TEST_CATALOG") else {
            return Ok(());
        };
        let d = tempfile::tempdir()?;
        let rt = Runtime::new(d.path().join("new"), d.path().join("legacy"))?;
        let call = |op, args| rt.request(op, args);
        call("catalog", json!({"action":"install","path":path}))?;
        let now = std::time::Instant::now();
        let s = call("bootstrap", json!({}))?;
        let works = s["works"].as_array().unwrap();
        let n = works
            .iter()
            .map(|w| w["nfiles"].as_u64().unwrap())
            .sum::<u64>();
        let covers = works
            .iter()
            .filter_map(|w| w["cover"].as_str())
            .collect::<Vec<_>>();
        println!(
            "{} works, {n} files, {} covers, snapshot {:?}",
            works.len(),
            covers.len(),
            now.elapsed()
        );
        assert!(works.len() > 1000 && n > 18000 && covers.len() > 850);
        for k in covers.iter().take(5) {
            assert!(storage::thumbnail(&rt.home, k, 180)?.starts_with("data:image/jpeg;base64,"))
        }
        let v = works
            .iter()
            .find(|w| w["codes"].as_array().unwrap().len() > 1)
            .unwrap();
        let detail = call("detail", json!({"id":v["id"]}))?;
        assert_eq!(
            detail["files"].as_array().unwrap().len(),
            v["nfiles"].as_u64().unwrap() as usize
        );
        call("catalog", json!({"action":"rollback"}))?;
        assert_eq!(call("bootstrap", json!({}))?["empty"], true);
        Ok(())
    }
}

// This pipe exists only in the Rust test executable. The UI regression suite
// exercises the same Rust commands as the desktop, with a temporary data root.
#[cfg(test)]
#[test]
fn browser_fixture() -> Result<()> {
    if std::env::var_os("OMNI_BROWSER_TEST").is_none() {
        return Ok(());
    }
    let d = tempfile::tempdir()?;
    let rt = Runtime::new(d.path().join("library"), d.path().join("legacy"))?;
    let bridge = remote::Remote::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let (op, args): (String, Value) = serde_json::from_str(&line?)?;
        let response: Result<Value> = if op == "server" {
            bridge
                .run(args["kind"].as_str().unwrap(), args["req"].clone())
                .map_err(Into::into)
        } else if op == "thumbnail" {
            storage::thumbnail(
                &rt.home,
                args["key"].as_str().unwrap(),
                args["width"].as_u64().unwrap() as u32,
            )
            .map(Value::String)
        } else {
            rt.request(&op, args)
        };
        let data = match response {
            Ok(v) => serde_json::json!({"ok":v}),
            Err(e) => serde_json::json!({"error":e.to_string()}),
        };
        writeln!(out, "OMNI:{data}")?;
        out.flush()?;
    }
    Ok(())
}
