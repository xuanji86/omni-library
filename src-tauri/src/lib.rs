mod audio;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod bonjour;
#[cfg(target_os = "macos")]
mod cinema;
#[cfg(any(target_os = "ios", test))]
mod export;
#[cfg(target_os = "macos")]
mod lan;
#[cfg(target_os = "ios")]
mod nearby;
#[cfg(target_os = "macos")]
mod now_playing;
#[cfg(target_os = "macos")]
mod paired;
mod playback;
#[cfg(target_os = "macos")]
mod plugin;
mod remote;
mod routes;
mod stream;
#[cfg(desktop)]
mod updates;
#[cfg(target_os = "macos")]
mod vault;
#[cfg(all(desktop, not(target_os = "macos")))]
pub mod video;
use omni_core::{locations::Locations, storage, Result, Runtime};
use serde_json::Value;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::{
    fs,
    io::{BufRead, Write},
};
use tauri::Emitter;
use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
async fn server(
    app: tauri::AppHandle,
    kind: String,
    req: Value,
) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "ios")]
        let (req, export) = {
            let mut req = req;
            let export = (kind == "download")
                .then(|| export::Export::stage(&mut req["local"]))
                .transpose()?;
            (req, export)
        };
        if kind == "download" {
            app.state::<Locations>()
                .primary
                .guard_export(req["local"].as_str().unwrap_or_default())
                .map_err(|e| e.to_string())?;
        }
        if matches!(kind.as_str(), "disconnect" | "connect" | "select") {
            app.state::<audio::Engine>().stop();
            app.state::<stream::Plays>().stop();
            #[cfg(target_os = "macos")]
            let _ = app.run_on_main_thread(|| {
                cinema::close();
                now_playing::clear();
            });
        }
        let result = app.state::<remote::Remote>().run(&kind, req)?;
        #[cfg(target_os = "ios")]
        if let Some(export) = export {
            export.present(&app)?;
        }
        Ok(result)
    })
    .await
    .map_err(|_| "连接任务中断".to_owned())?
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn mcp_access(
    all: State<'_, Locations>,
    enabled: Option<bool>,
) -> std::result::Result<bool, String> {
    storage::mcp_access(&all.primary.home, enabled).map_err(|e| e.to_string())
}

#[tauri::command]
async fn locations(app: tauri::AppHandle, req: Value) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data = app
            .state::<Locations>()
            .request(&req)
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        if req["action"] == "leave" {
            app.state::<paired::Pairs>().close(req["session"].as_str());
        }
        Ok(data)
    })
    .await
    .map_err(|_| "媒体库选择中断")?
}

#[tauri::command]
async fn library(
    location: String,
    app: tauri::AppHandle,
    op: String,
    mut args: Value,
) -> std::result::Result<Value, String> {
    #[cfg(not(target_os = "ios"))]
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
        let all = app.state::<Locations>();
        if location == "remote" && matches!(op.as_str(), "busy" | "expand" | "media_expand") {
            return all.primary.request(&op, args).map_err(|e| e.to_string());
        }
        let rt = all
            .for_command(&location, &op, &args)
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let _gate = paired::SNAPSHOT.read().map_err(|_| "备份状态错误")?;
        #[cfg(target_os = "ios")]
        let export = match op.as_str() {
            "preferences_export" | "save_download" => true,
            "catalog" | "mirrors" | "media_bundle" => args["action"] == "export",
            "index" => args["action"] == "publish",
            _ => false,
        }
        .then(|| export::Export::stage(&mut args["path"]))
        .transpose()?;
        let progress = op == "media" && args["action"] == "progress";
        let value = rt.request(&op, args).map_err(|e| e.to_string())?;
        if progress {
            all.playback(&location)
        } else {
            all.resolve(&location)
        }
        .map_err(|e| e.to_string())?;
        #[cfg(target_os = "ios")]
        if let Some(export) = export {
            export.present(&app)?;
        }
        Ok(value)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn jav_metadata(
    location: String,
    app: tauri::AppHandle,
    req: Value,
) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let all = app.state::<Locations>();
        let rt = all.resolve(&location).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let _gate = paired::SNAPSHOT.read().map_err(|_| "备份状态错误")?;
        let value = omni_core::media::jav::dispatch(&rt, &req).map_err(|e| e.to_string())?;
        all.resolve(&location).map_err(|e| e.to_string())?;
        Ok(value)
    })
    .await
    .map_err(|_| "元数据任务中断")?
}

#[tauri::command]
async fn thumbnail(
    location: String,
    app: tauri::AppHandle,
    key: String,
    width: u32,
) -> std::result::Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Locations>()
            .resolve(&location)
            .map_err(|e| e.to_string())?
            .request("cover", serde_json::json!({"key":key,"width":width}))
            .map_err(|e| e.to_string())?
            .as_str()
            .map(String::from)
            .ok_or_else(|| "封面不可用".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(target_os = "macos")]
#[tauri::command]
async fn trash_managed(
    app: tauri::AppHandle,
    location: String,
    key: String,
    confirmed: bool,
) -> std::result::Result<(), String> {
    if !confirmed {
        return Err("请确认移至废纸篓".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Locations>();
        let rt = state.resolve(&location).map_err(|e| e.to_string())?;
        let _guard = paired::SNAPSHOT.read().map_err(|_| "备份状态异常")?;
        omni_core::media::trash_copy(&rt, &key, |path| {
            extern "C" {
                fn omni_trash_managed(path: *const std::ffi::c_char) -> bool;
            }
            let path = std::ffi::CString::new(path.to_str().ok_or("无效文件路径")?)?;
            // SAFETY: the temporary C string is retained through this synchronous call.
            if !unsafe { omni_trash_managed(path.as_ptr()) } {
                return Err("无法移至系统废纸篓，已保留文件".into());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "清理中断".to_owned())?
}

#[tauri::command]
fn local_file(
    app: tauri::AppHandle,
    all: State<Locations>,
    location: String,
    action: String,
    file: String,
    template: Option<String>,
    library: Option<String>,
) -> std::result::Result<(), String> {
    let res = (|| -> Result<()> {
        if action == "remote_external" {
            app.opener().open_url(
                storage::external_url(template.as_deref().unwrap_or(""), &file)?,
                None::<&str>,
            )?;
            return Ok(());
        }
        let state = all.resolve(&location)?;
        if action == "media" || action == "media_reveal" {
            let (path, _) = omni_core::media::local_asset(&state, &file)?;
            if action == "media_reveal" {
                app.opener().reveal_item_in_dir(path)?
            } else {
                app.opener()
                    .open_path(path.to_string_lossy().to_string(), None::<&str>)?
            }
            return Ok(());
        }
        let child = state.book(library.as_deref().unwrap_or("main"))?;
        let root = child.as_deref().map_or(&state.home, |rt| &rt.home);
        if action == "data" {
            app.opener()
                .open_path(root.to_string_lossy().to_string(), None::<&str>)?;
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
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "ios")]
    let builder = builder.manage(nearby::Nearby::default());
    #[cfg(desktop)]
    let builder = builder
        .manage(updates::Updates::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .menu(|app| {
            let menu = tauri::menu::Menu::default(app)?;
            let sub = tauri::menu::SubmenuBuilder::new(app, "媒体库")
                .text("omni.import", "导入图书…")
                .text("omni.folder", "导入文件夹…")
                .text("omni.manual", "手动导入…")
                .text("omni.batch", "批量刮削…")
                .separator()
                .text("omni.catalog", "书目数据包…")
                .text("omni.database", "数据库管理…")
                .text("omni.trash", "媒体库回收站")
                .separator()
                .text("omni.jobs", "下载中心")
                .text("omni.sources", "管理下载源…")
                .text("omni.zlibrary", "Z-Library 设置…")
                .text("omni.settings", "媒体库设置…")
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
        });
    builder
        .register_asynchronous_uri_scheme_protocol("omnimedia", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let result = if request.uri().path().starts_with("/remote-") {
                    app.state::<remote::Remote>().stream(
                        request,
                        &app.state::<stream::Plays>(),
                        &|link| {
                            let _ = app.emit("audio-link", link);
                        },
                    )
                } else {
                    (|| -> Result<_> {
                        let (ticket, asset) = request
                            .uri()
                            .path()
                            .trim_start_matches('/')
                            .split_once('/')
                            .ok_or("无效媒体地址")?;
                        let rt = app.state::<Locations>().playback(ticket)?;
                        let uri = format!("/{asset}").parse()?;
                        let mut request = request;
                        *request.uri_mut() = uri;
                        playback::respond(&rt.home, request)
                    })()
                };
                responder.respond(result.unwrap_or_else(|_| {
                    tauri::http::Response::builder()
                        .status(404)
                        .body(Vec::new())
                        .unwrap()
                }));
            });
        })
        .on_window_event(|window, event| {
            #[cfg(target_os = "macos")]
            if matches!(
                event,
                tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
            ) {
                // The ebook view has its own close handler, but audio can live
                // on any page. Destroying the transport here stops the decoder.
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if window.state::<audio::Engine>().has_session() {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
                vault::lock(window.app_handle(), false);
                cinema::close();
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    window.state::<audio::Engine>().stop();
                    window.state::<paired::Pairs>().close(None);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (window, event);
        })
        .manage(remote::Remote::default())
        .manage(stream::Plays::default())
        .manage(audio::Engine::default())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let home = app.path().app_data_dir()?;
            let legacy = app.path().data_dir()?.join("Star Trek Library");
            let rt = Runtime::new(home, legacy).map_err(|e| e.to_string())?;
            #[cfg(target_os = "macos")]
            app.manage(vault::Vault::for_runtime(&rt));
            let preview = app.path().data_dir()?.join("org.omnilibrary.preview.media");
            app.manage(Locations::new(rt, preview).map_err(|e| e.to_string())?);
            #[cfg(target_os = "macos")]
            {
                let share = lan::Share::new(app.handle(), &app.state::<Locations>().primary.home)?;
                let enabled = share.enabled();
                app.manage(share);
                if enabled {
                    let handle = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = handle.state::<lan::Share>().start().await;
                    });
                }
                app.manage(paired::Pairs::default());
                paired::watch(app.handle().clone());
                vault::watch(app.handle().clone());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            audio::audio,
            stream::audio_quiet,
            #[cfg(target_os = "macos")]
            now_playing::now_playing,
            #[cfg(all(desktop, not(target_os = "macos")))]
            video::play_video,
            #[cfg(target_os = "macos")]
            cinema::cinema,
            #[cfg(target_os = "macos")]
            vault::private_area,
            #[cfg(target_os = "macos")]
            paired::paired,
            #[cfg(target_os = "macos")]
            lan::share,
            #[cfg(target_os = "ios")]
            nearby::nearby,
            #[cfg(target_os = "ios")]
            nearby::nearby_scan,
            #[cfg(target_os = "macos")]
            plugin::video_plugin,
            #[cfg(target_os = "macos")]
            mcp_access,
            locations,
            library,
            jav_metadata,
            thumbnail,
            local_file,
            #[cfg(target_os = "macos")]
            trash_managed,
            quit,
            server,
            #[cfg(desktop)]
            updates::check_update,
            #[cfg(desktop)]
            updates::install_update
        ])
        .build(tauri::generate_context!())
        .expect("Omni Library failed to start")
        .run(|app, event| {
            #[cfg(mobile)]
            let _ = app;
            #[cfg(target_os = "macos")]
            if matches!(&event, tauri::RunEvent::Exit) {
                cinema::close();
                app.state::<audio::Engine>().stop();
                app.state::<paired::Pairs>().close(None);
            }
            #[cfg(target_os = "macos")]
            if matches!(
                &event,
                tauri::RunEvent::Reopen { .. } | tauri::RunEvent::Opened { .. }
            ) {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            if let tauri::RunEvent::ExitRequested {
                api, code: None, ..
            } = event
            {
                #[cfg(desktop)]
                let installing = app
                    .state::<updates::Updates>()
                    .installing
                    .load(std::sync::atomic::Ordering::SeqCst);
                #[cfg(mobile)]
                let installing = false;
                if installing {
                    api.prevent_exit();
                }
                #[cfg(target_os = "macos")]
                if !installing && app.state::<Locations>().busy() {
                    if let Some(w) = app.get_webview_window("main") {
                        api.prevent_exit();
                        let _ = w.show();
                        let _ = w.emit("omni-quit", ());
                    }
                }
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
        let home = tmp.path().join("测试 媒体库");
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
    let engine = audio::Engine::default();
    #[cfg(target_os = "macos")]
    let private = vault::Vault::for_runtime(&rt);
    let all = Locations::new(rt, d.path().join("stable"))?;
    #[cfg(target_os = "macos")]
    let pairs = paired::Pairs::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let (op, args, scope): (String, Value, Option<String>) = serde_json::from_str(&line?)?;
        let response: Result<Value> = (|| {
            #[cfg(target_os = "macos")]
            if op == "paired" {
                if !matches!(args["req"]["action"].as_str(), Some("list" | "preflight")) {
                    let allowed = std::env::var("OMNI_TEST_ORIGIN")?;
                    if !allowed.starts_with("http://127.0.0.1:")
                        || args["req"]["address"]
                            .as_str()
                            .is_some_and(|s| s != allowed)
                        || args["req"]["path"].is_string()
                    {
                        return Err("测试库仅限隔离回环地址".into());
                    }
                }
                return pairs.run(&all, &bridge, &args["req"]);
            }
            if op == "locations" {
                let out = all.request(&args["req"])?;
                #[cfg(target_os = "macos")]
                if args["req"]["action"] == "leave" {
                    pairs.close(args["req"]["session"].as_str());
                }
                return Ok(out);
            }
            let rt = match scope.as_deref() {
                Some("remote") | None => all.primary.clone(),
                Some(ticket) if op == "audio" => all.playback(ticket)?,
                Some(ticket) => all.for_command(ticket, &op, &args)?,
            };
            if op == "server" {
                bridge
                    .run(args["kind"].as_str().unwrap(), args["req"].clone())
                    .map_err(Into::into)
            } else if op == "audio" {
                let mut req = args["req"].clone();
                if req["volume"].is_number() {
                    req["volume"] = serde_json::json!(0.0);
                }
                audio::control(
                    &engine,
                    #[cfg(target_os = "macos")]
                    &private,
                    &rt,
                    &bridge,
                    args["session"].as_str().unwrap().into(),
                    serde_json::from_value(req)?,
                    |_| {},
                )
                .map_err(Into::into)
            } else if op == "thumbnail" {
                storage::thumbnail(
                    &rt.home,
                    args["key"].as_str().unwrap(),
                    args["width"].as_u64().unwrap() as u32,
                )
                .map(Value::String)
            } else {
                match op.as_str() {
                    "jav_metadata"
                        if matches!(
                            args["req"]["action"].as_str(),
                            Some(
                                "sources"
                                    | "local"
                                    | "apply"
                                    | "scan"
                                    | "switch"
                                    | "saved"
                                    | "actor_read"
                                    | "actor_save"
                                    | "actor_remove"
                            )
                        ) =>
                    {
                        omni_core::media::jav::dispatch(&rt, &args["req"])
                    }
                    #[cfg(target_os = "macos")]
                    "private_area" => {
                        vault::fixture(&private, &all.primary.home, args["req"].clone())
                    }
                    #[cfg(target_os = "macos")]
                    "mcp_access" => {
                        storage::mcp_access(&all.primary.home, args["enabled"].as_bool())
                            .map(Value::Bool)
                    }
                    #[cfg(target_os = "macos")]
                    "video_plugin" if args["action"] == "status" => {
                        plugin::manage(&all.primary.home, "status")
                    }
                    _ => rt.request(&op, args),
                }
            }
        })();
        let data = match response {
            Ok(v) => serde_json::json!({"ok":v}),
            Err(e) => serde_json::json!({"error":e.to_string()}),
        };
        writeln!(out, "OMNI:{data}")?;
        out.flush()?;
    }
    Ok(())
}
