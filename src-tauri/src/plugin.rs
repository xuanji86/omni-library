// The preview approves two exact artifacts offline. A feed, Web server or UI
// cannot select a different URL, key, archive or decoder library.
use flate2::read::GzDecoder;
use libloading::os::unix::Library;
use omni_core::Result;
use ring::{digest, signature};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tauri::Manager;

const KEY: &str = "eda76cf7ce1ebb220752ecb747d6aad4597d678d1bf24786ba0dcceb1d7792aa";
const VERSION: &str = "0.7.3";
#[cfg(target_arch = "aarch64")]
const PACKAGE:(&str,u64,&str,&str)=("arm64",10289675,"9bb168ec908b4801f4231f411e3278a0aea644a2b03ce375c880d2813ab7f949","85cb431f6b8fce615639e4b0c52d5868e2c3959c5105452547eb1820eead73295657c82b6fb06d8c8e3da3df2d1cfaf7b6197eba6e7654bd04ab833a21d7f00a");
#[cfg(target_arch = "x86_64")]
const PACKAGE:(&str,u64,&str,&str)=("amd64",10311539,"a80df4079e8a15db2237993bd4787fdd87ecb1e3c36de5dd832f4e4385f77704","dd5cfb874eddcff2540b2cea9f4eb28ff070ef92ec9d44f35f2bea294cb8126ce6bd0a76fed4c8be9402efd13e48b3b64d248f8ed1931be84dc007db4d87c601");
const LIBS: [&str; 18] = [
    "png16",
    "harfbuzz",
    "freetype",
    "fribidi",
    "ass",
    "avutil",
    "swresample",
    "dav1d",
    "avcodec",
    "avfilter",
    "xml2",
    "mbedcrypto",
    "mbedx509",
    "mbedtls",
    "avformat",
    "swscale",
    "uchardet",
    "mpv",
];
static GATE: Mutex<()> = Mutex::new(());
pub fn path(home: &Path) -> PathBuf {
    home.join("Components").join("OmniVideo.tar.gz")
}
fn verify(bytes: &[u8]) -> Result<()> {
    let (_, len, hash, sig) = PACKAGE;
    if bytes.len() as u64 != len || hex::encode(digest::digest(&digest::SHA256, bytes)) != hash {
        return Err("播放组件校验失败".into());
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, hex::decode(KEY)?)
        .verify(bytes, &hex::decode(sig)?)
        .map_err(|_| "播放组件签名无效")?;
    Ok(())
}
fn read(file: &Path) -> Result<Vec<u8>> {
    if !file.symlink_metadata()?.is_file() {
        return Err("组件路径无效".into());
    }
    let mut bytes = vec![];
    File::open(file)?
        .take(PACKAGE.1 + 1)
        .read_to_end(&mut bytes)?;
    verify(&bytes)?;
    Ok(bytes)
}

fn extract(bytes: &[u8]) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let mut expected: Vec<_> = LIBS.iter().map(|n| format!("lib{n}.dylib")).collect();
    for item in tar::Archive::new(GzDecoder::new(bytes)).entries()? {
        let mut entry = item?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        let name = entry
            .path()?
            .file_name()
            .ok_or("组件文件名无效")?
            .to_str()
            .ok_or("组件文件名无效")?
            .to_owned();
        let index = expected
            .iter()
            .position(|v| *v == name)
            .ok_or("组件包含未知文件")?;
        if !entry.header().entry_type().is_file() || entry.size() > 16 * 1024 * 1024 {
            return Err("组件条目无效".into());
        }
        let mut file = File::create_new(dir.path().join(expected.swap_remove(index)))?;
        if std::io::copy(&mut entry, &mut file)? != entry.size() {
            return Err("组件不完整".into());
        }
    }
    if !expected.is_empty() {
        return Err("组件缺少依赖".into());
    }
    Ok(dir)
}

// Preload verified @rpath dependencies in dependency order. Keep them alive
// until mpv has released its last callback. No tools or PATH lookup required.
pub struct Loaded {
    libs: Vec<Library>,
    handle: usize,
    _dir: tempfile::TempDir,
}
impl Loaded {
    pub fn handle(&self) -> *mut std::ffi::c_void {
        self.handle as *mut std::ffi::c_void
    }
}
impl Drop for Loaded {
    fn drop(&mut self) {
        while self.libs.pop().is_some() {}
    }
}
pub fn load(home: &Path) -> Result<Loaded> {
    let data = read(&path(home))?;
    let dir = extract(&data)?;
    let mut libs = vec![];
    for name in LIBS {
        let file = dir.path().join(format!("lib{name}.dylib"));
        libs.push(unsafe { Library::new(file)? });
    }
    let v = unsafe {
        libs.last()
            .unwrap()
            .get::<unsafe extern "C" fn() -> std::ffi::c_ulong>(b"mpv_client_api_version")?(
        )
    };
    if v >> 16 != 2 {
        return Err("不兼容的 libmpv".into());
    }
    let raw = libs.pop().unwrap().into_raw();
    // Reconstitute the owning handle immediately. The pointer is only
    // borrowed by the renderer, which is torn down before the libraries.
    libs.push(unsafe { Library::from_raw(raw) });
    Ok(Loaded {
        libs,
        handle: raw as usize,
        _dir: dir,
    })
}

fn install(file: &Path) -> Result<()> {
    let arch = PACKAGE.0;
    let url=format!("https://github.com/media-kit/libmpv-darwin-build/releases/download/v{VERSION}/libmpv-libs_v{VERSION}_macos-{arch}-video-full.tar.gz");
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() <= 3
                && url.scheme() == "https"
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
                && url.port().is_none()
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?;
    let resp = client.get(url).send()?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err("组件下载失败".into());
    }
    let mut bytes = Vec::new();
    resp.take(PACKAGE.1 + 1).read_to_end(&mut bytes)?;
    verify(&bytes)?;
    let _check = extract(&bytes)?;
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(&bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(file)?;
    Ok(())
}
pub(super) fn manage(home: &Path, action: &str) -> Result<Value> {
    let _lock = GATE.lock().unwrap();
    let file = path(home);
    match action {
        "install" => install(&file)?,
        "remove" if file.exists() => fs::remove_file(&file)?,
        "status" | "remove" => {}
        _ => return Err("无效组件操作".into()),
    }
    let present = file.exists();
    Ok(
        json!({"installed":present&&read(&file).is_ok(),"present":present,"version":VERSION,"bytes":PACKAGE.1}),
    )
}
#[tauri::command]
pub async fn video_plugin(
    app: tauri::AppHandle,
    action: String,
) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        manage(
            &app.state::<omni_core::locations::Locations>().primary.home,
            &action,
        )
        .map_err(|_| "视频组件操作失败，请检查 GitHub 连接、磁盘空间和组件完整性。".to_string())
    })
    .await
    .map_err(|_| "组件任务中断")?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_altered_or_oversized() {
        assert!(verify(&vec![0; PACKAGE.1 as usize]).is_err());
        assert!(verify(b"").is_err());
    }
    #[test]
    fn download_and_load() -> Result<()> {
        if std::env::var_os("OMNI_PLUGIN_SMOKE").is_none() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        assert_eq!(manage(home, "status")?["present"], false);
        assert_eq!(manage(home, "install")?["installed"], true);
        let plugin = load(home)?;
        assert!(!plugin.handle().is_null());
        drop(plugin);
        let p = path(home);
        let mut data = fs::read(&p)?;
        data[42] ^= 1;
        fs::write(p, data)?;
        assert!(load(home).is_err());
        assert_eq!(manage(home, "remove")?["present"], false);
        Ok(())
    }
}
