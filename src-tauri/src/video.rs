//! Only explicit local playback uses libmpv. Keep the optional native library
//! and its decoder dependencies out of the library process and app bundle.
use omni_core::{media, Result};
use std::{
    ffi::{c_char, c_int, c_ulong, c_void, CString},
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

#[cfg(target_os = "windows")]
const LIBS: &[&str] = &[
    r"C:\Program Files\mpv\mpv-2.dll",
    r"C:\Program Files\mpv\libmpv-2.dll",
];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const LIBS: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/libmpv.so.2",
    "/usr/lib/aarch64-linux-gnu/libmpv.so.2",
    "/usr/lib64/libmpv.so.2",
    "/usr/lib/libmpv.so.2",
    "/usr/local/lib/libmpv.so.2",
];

fn library() -> Option<&'static str> {
    LIBS.iter().copied().find(|name| Path::new(name).is_file())
}
fn check(path: &Path) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !path.is_absolute() || !path.is_file() || !media::supported("movie", &ext) {
        return Err("仅支持本机视频文件".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn play_video(
    state: tauri::State<'_, omni_core::locations::Locations>,
    location: String,
    file: String,
) -> std::result::Result<(), String> {
    let home = state
        .resolve(&location)
        .map_err(|e| e.to_string())?
        .home
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        let path = media::asset(&home, &file, true).map_err(|e| e.to_string())?;
        launch(&path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "无法启动视频播放器")?
}

fn launch(path: &Path) -> Result<()> {
    check(path)?;
    library().ok_or("未找到本机 libmpv 2，请使用系统应用打开。")?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--omni-libmpv")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut b = [0];
        let _ = tx.send(out.read_exact(&mut b).is_ok() && b == [1]);
    });
    let sent = serde_json::to_writer(child.stdin.take().unwrap(), path);
    if sent.is_err() || rx.recv_timeout(Duration::from_secs(15)) != Ok(true) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("libmpv 未能打开视频，请使用系统应用打开。".into());
    }
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn worker() -> Result<()> {
    let path: std::path::PathBuf = serde_json::from_reader(std::io::stdin().take(65536))?;
    check(&path)?;
    let path = CString::new(path.to_str().ok_or("路径编码无效")?)?;
    let name = library().ok_or("libmpv 2")?;
    type Handle = *mut c_void;
    // mpv/client.h v2. Resolve every symbol before allocating the handle.
    // All strings live through their synchronous calls, and the event's
    // leading int is read before another call invalidates the event.
    unsafe {
        #[cfg(target_os = "windows")]
        let lib: libloading::Library =
            libloading::os::windows::Library::load_with_flags(name, 0x100 | 0x800)?.into();
        #[cfg(not(target_os = "windows"))]
        let lib = libloading::Library::new(name)?;
        let version = lib.get::<unsafe extern "C" fn() -> c_ulong>(b"mpv_client_api_version")?;
        if version() >> 16 != 2 {
            return Err("libmpv ABI".into());
        }
        let create = lib.get::<unsafe extern "C" fn() -> Handle>(b"mpv_create")?;
        let set = lib.get::<unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int>(
            b"mpv_set_option_string",
        )?;
        let init = lib.get::<unsafe extern "C" fn(Handle) -> c_int>(b"mpv_initialize")?;
        let cmd =
            lib.get::<unsafe extern "C" fn(Handle, *const *const c_char) -> c_int>(b"mpv_command")?;
        let wait =
            lib.get::<unsafe extern "C" fn(Handle, f64) -> *const c_int>(b"mpv_wait_event")?;
        let destroy = lib.get::<unsafe extern "C" fn(Handle)>(b"mpv_terminate_destroy")?;
        let h = create();
        if h.is_null() {
            return Err("mpv_create".into());
        }
        let result = (|| -> Result<()> {
            for (key, value) in [
                (c"config", c"no"),
                (c"load-scripts", c"no"),
                (c"ytdl", c"no"),
                (c"hwdec", c"auto"),
                (c"osc", c"yes"),
                (c"input-default-bindings", c"yes"),
                (c"input-vo-keyboard", c"yes"),
                (c"vo", c"gpu-next,gpu"),
            ] {
                if set(h, key.as_ptr(), value.as_ptr()) < 0 {
                    return Err("mpv options".into());
                }
            }
            let args = [c"loadfile".as_ptr(), path.as_ptr(), std::ptr::null()];
            if init(h) < 0 || cmd(h, args.as_ptr()) < 0 {
                return Err("mpv loadfile".into());
            }
            let mut playing = false;
            loop {
                let event = wait(h, -1.);
                if event.is_null() {
                    return Err("mpv event".into());
                }
                match *event {
                    1 | 7 => {
                        return if playing {
                            Ok(())
                        } else {
                            Err("mpv playback".into())
                        }
                    }
                    21 if !playing => {
                        std::io::stdout().write_all(&[1])?;
                        std::io::stdout().flush()?;
                        playing = true;
                    }
                    _ => {}
                }
            }
        })();
        destroy(h);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_non_video_and_untrusted_paths() {
        assert!(check(Path::new("https://example.org/video.mp4")).is_err());
        assert!(check(Path::new("relative.mkv")).is_err());
        let files = tempfile::tempdir().unwrap();
        let f = files.path().join("测试.mp3");
        std::fs::write(&f, []).unwrap();
        assert!(check(&f).is_err());
        assert!(LIBS.iter().all(|p| Path::new(p).is_absolute()));
    }
}
