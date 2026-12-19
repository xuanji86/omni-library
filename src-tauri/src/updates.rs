// Only the bundled desktop UI can request an update. A Web library never supplies
// a URL, verification key or package. Install exactly the version the user saw.
use omni_core::locations::Locations;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct Updates {
    pending: Mutex<Option<Update>>,
    pub installing: AtomicBool,
}

const RETRY: &str = "更新状态已变更，请重新检查";
const BUSY: &str = "请先完成当前操作再安装更新";

fn trusted(version: &str, url: &url::Url) -> bool {
    url.origin().ascii_serialization() == "https://github.com"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().starts_with(&format!(
            "/xuanji86/omni-library/releases/download/v{version}/Omni-Library-"
        ))
}

#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    state: State<'_, Updates>,
) -> Result<Option<String>, String> {
    if app
        .config()
        .identifier
        .starts_with("org.omnilibrary.preview.")
    {
        return Ok(None);
    }
    if state.installing.load(Ordering::SeqCst) {
        return Err(BUSY.into());
    }
    let update = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "更新配置不可用")?
        .check()
        .await
        .map_err(|_| "检查更新失败，请稍后重试")?;
    let version = update.as_ref().map(|u| u.version.clone());
    if let Some(u) = &update {
        if !trusted(&u.version, &u.download_url) {
            return Err("更新来源不符合预期".into());
        }
    }
    let mut slot = state.pending.lock().map_err(|_| RETRY)?;
    if state.installing.load(Ordering::SeqCst) {
        return Err(BUSY.into());
    }
    *slot = update;
    Ok(version)
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, Updates>,
    version: String,
) -> Result<(), String> {
    if state.installing.swap(true, Ordering::SeqCst) {
        return Err(BUSY.into());
    }
    let result = install(&app, &state, &version).await;
    state.installing.store(false, Ordering::SeqCst);
    result?;
    app.request_restart();
    Ok(())
}

async fn install(app: &AppHandle, state: &Updates, version: &str) -> Result<(), String> {
    let busy = || {
        app.state::<Locations>().busy()
            || app.state::<Locations>().primary.busy.load(Ordering::SeqCst)
    };
    if busy() {
        return Err(BUSY.into());
    }
    let mut update = state
        .pending
        .lock()
        .map_err(|_| RETRY)?
        .take()
        .filter(|u| u.version == version)
        .ok_or(RETRY)?;
    update.timeout = Some(Duration::from_secs(300));
    // The plugin verifies the package and signed version before installation.
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| "更新包下载或签名验证失败")?;
    if busy() {
        return Err(BUSY.into());
    }
    update
        .install(bytes)
        .map_err(|_| "安装失败，请检查应用目录权限或手动更新".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_versioned_release_urls() {
        let url="https://github.com/xuanji86/omni-library/releases/download/v0.3.2/Omni-Library-macOS-arm64.app.tar.gz";
        assert!(trusted("0.3.2", &url.parse().unwrap()));
        assert!(!trusted("0.3.3", &url.parse().unwrap()));
        for bad in [
            url.replace("https", "http"),
            url.replace("github.com", "github.com.example.org"),
            url.replace("omni-library", "other"),
            format!("{url}?token=test"),
        ] {
            assert!(!trusted("0.3.2", &bad.parse().unwrap()));
        }
    }

    #[test]
    fn updater_rejects_invalid_signed_packages() -> omni_core::Result<()> {
        use serde_json::{json, Value};
        use tauri::test::{mock_builder, mock_context, noop_assets};
        let cfg: Value = serde_json::from_str(include_str!("../tauri.conf.json"))?;
        let mut config = cfg["plugins"]["updater"].clone();
        assert_eq!(config["requireSignedVersion"], true);
        let mut ctx = mock_context(noop_assets());
        let path = std::env::var_os("OMNI_SIGNED_FIXTURE").map(std::path::PathBuf::from);
        if let Some(key) = std::env::var_os("OMNI_FIXTURE_PUBKEY") {
            config["pubkey"] = json!(std::fs::read_to_string(key)?.trim());
        }
        ctx.config_mut().plugins.0.insert("updater".into(), config);
        let app = mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(ctx)?;
        let updater = app.updater_builder().target("darwin-aarch64").build()?;
        let mut manifest = json!({"version":"1.2.3","platforms":{"darwin-aarch64":{
            "url":"https://example.org/test","signature":"bad"}}});
        let invalid = updater.restore_update(manifest.clone())?.unwrap();
        assert!(invalid.verify(b"broken").is_err());
        manifest["version"] = json!("0.0.1");
        assert!(updater.restore_update(manifest)?.is_none());
        if let Some(dir) = path {
            let data: Value = serde_json::from_slice(&std::fs::read(dir.join("latest.json"))?)?;
            let platforms = data["platforms"].as_object().unwrap();
            assert_eq!(platforms.len(), 7);
            for target in platforms.keys() {
                let client = app.updater_builder().target(target).build()?;
                let update = client.restore_update(data.clone())?.unwrap();
                assert!(trusted(&update.version, &update.download_url));
                let name = update
                    .download_url
                    .path_segments()
                    .unwrap()
                    .next_back()
                    .unwrap();
                let mut bytes = std::fs::read(dir.join(name))?;
                update.verify(&bytes)?;
                let mut forged = data.clone();
                forged["version"] = json!("99.0.0");
                assert!(client
                    .restore_update(forged)?
                    .unwrap()
                    .verify(&bytes)
                    .is_err());
                bytes[0] ^= 1;
                assert!(update.verify(&bytes).is_err());
                println!("verified signed package and rejected altered bytes/version: {target}");
            }
        }
        Ok(())
    }
}
