//! The surface and player live only on AppKit's main thread. libmpv receives
//! a seekable, opaque stream, never a private path, password, or remote URL.
use crate::{plugin, vault};
use omni_core::media::subtitles;
use omni_core::{locations::Locations, media, Result};
use serde::Deserialize;
use serde_json::Value;
use std::{
    cell::RefCell,
    ffi::{c_char, c_int, c_void, CStr, CString},
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::Mutex,
};
use tauri::{Manager, WebviewWindow};

trait Input: Read + Seek + Send {}
impl<T: Read + Seek + Send> Input for T {}
struct Source {
    input: Mutex<Box<dyn Input>>,
    len: u64,
}
#[repr(C)]
struct Stream {
    cookie: *mut c_void,
    read: extern "C" fn(*mut c_void, *mut u8, u64) -> i64,
    seek: extern "C" fn(*mut c_void, i64) -> i64,
    size: extern "C" fn(*mut c_void) -> i64,
    close: extern "C" fn(*mut c_void),
    cancel: Option<extern "C" fn(*mut c_void)>,
}
struct Cursor {
    source: *const Source,
    pos: u64,
}
// libmpv calls these in order per stream. Source is boxed until
// mpv_terminate_destroy has joined the decoder and closed every cursor.
extern "C" fn read(cookie: *mut c_void, out: *mut u8, len: u64) -> i64 {
    if len == 0 {
        return 0;
    }
    let c = unsafe { &mut *cookie.cast::<Cursor>() };
    let src = unsafe { &*c.source };
    let Ok(mut file) = src.input.lock() else {
        return -1;
    };
    let buf = unsafe { std::slice::from_raw_parts_mut(out, len.min(1024 * 1024) as usize) };
    match file
        .seek(SeekFrom::Start(c.pos))
        .and_then(|_| file.read(buf))
    {
        Ok(n) => {
            c.pos += n as u64;
            n as i64
        }
        Err(_) => -1,
    }
}
extern "C" fn seek(cookie: *mut c_void, pos: i64) -> i64 {
    if pos < 0 {
        return -1;
    }
    unsafe { (*cookie.cast::<Cursor>()).pos = pos as u64 };
    pos
}
extern "C" fn size(cookie: *mut c_void) -> i64 {
    unsafe { (*(*cookie.cast::<Cursor>()).source).len as i64 }
}
extern "C" fn release(cookie: *mut c_void) {
    unsafe { drop(Box::from_raw(cookie.cast::<Cursor>())) }
}
extern "C" fn open(source: *mut c_void, uri: *const c_char, out: *mut Stream) -> c_int {
    if unsafe { CStr::from_ptr(uri) }.to_bytes() != b"omnistream://media" {
        return -1;
    }
    let cookie = Box::into_raw(Box::new(Cursor {
        source: source.cast(),
        pos: 0,
    }))
    .cast();
    unsafe {
        out.write(Stream {
            cookie,
            read,
            seek,
            size,
            close: release,
            cancel: None,
        })
    };
    0
}
extern "C" {
    fn omni_video_open_window(
        win: *mut c_void,
        lib: *mut c_void,
        source: *mut c_void,
        callback: extern "C" fn(*mut c_void, *const c_char, *mut Stream) -> c_int,
        x: f64,
        bottom: f64,
        w: f64,
        h: f64,
        start: f64,
        status: *mut c_int,
    );
    fn omni_video_resize(x: f64, y: f64, w: f64, h: f64);
    fn omni_video_command(cmd: *const c_char, key: *const c_char, value: *const c_char) -> c_int;
    fn omni_subtitle(path: *const c_char, title: *const c_char, select: bool) -> c_int;
    fn omni_video_info() -> *mut c_char;
    fn omni_release_string(value: *mut c_char);
    fn omni_video_close();
    fn omni_is_playing() -> bool;
}
struct Player {
    session: String,
    private: bool,
    file: String,
    sidecars: Vec<subtitles::Track>,
    attached: Vec<std::path::PathBuf>,
    protected: bool,
    source: Box<Source>,
    lib: plugin::Loaded,
}
impl Player {
    fn add_subtitle(&mut self, sub: subtitles::Track, select: bool) -> Result<()> {
        if self.attached.contains(&sub.path) {
            return Err("该字幕已在字幕列表中".into());
        }
        let path = CString::new(sub.path.to_str().ok_or("无效字幕路径")?)?;
        let label = CString::new(sub.title)?;
        if unsafe { omni_subtitle(path.as_ptr(), label.as_ptr(), select) } < 0 {
            return Err("字幕加载失败".into());
        }
        self.attached.push(sub.path);
        Ok(())
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        unsafe { omni_video_close() }
    }
}
thread_local! {static PLAYER:RefCell<Option<Player>>=const{RefCell::new(None)};}
pub fn playing() -> bool {
    PLAYER.with_borrow(|p| p.is_some() && unsafe { omni_is_playing() })
}
pub fn private_playing() -> bool {
    PLAYER.with_borrow(|p| {
        p.as_ref()
            .is_some_and(|p| p.protected && unsafe { omni_is_playing() })
    })
}
pub fn close_private() {
    PLAYER.with_borrow_mut(|p| {
        if p.as_ref().is_some_and(|p| p.protected) {
            p.take();
        }
    });
}
pub fn close() {
    PLAYER.with_borrow_mut(|p| {
        p.take();
    });
}

#[derive(Deserialize)]
pub struct Rect {
    x: f64,
    bottom: f64,
    w: f64,
    h: f64,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Action {
    Open {
        file: String,
        private: bool,
        rect: Rect,
        start: f64,
    },
    Resize {
        rect: Rect,
    },
    Poll,
    Close,
    Fullscreen,
    Pause,
    Seek {
        value: f64,
    },
    Volume {
        value: f64,
    },
    Speed {
        value: f64,
    },
    Track {
        kind: String,
        id: String,
    },
    Delay {
        value: f64,
    },
    Subtitle {
        file: std::path::PathBuf,
    },
}
fn cmd(args: &[&str]) -> Result<Value> {
    let mut ptrs = [std::ptr::null(); 3];
    let strings = args
        .iter()
        .map(|a| CString::new(*a))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (dest, s) in ptrs.iter_mut().zip(&strings) {
        *dest = s.as_ptr()
    }
    if unsafe { omni_video_command(ptrs[0], ptrs[1], ptrs[2]) } < 0 {
        return Err("播放命令失败".into());
    }
    Ok(Value::Null)
}
fn dispatch(
    location: &str,
    win: &WebviewWindow,
    session: String,
    req: Action,
    loaded: Option<(plugin::Loaded, Vec<subtitles::Track>)>,
) -> Result<Value> {
    if let Action::Open {
        file,
        private,
        rect: r,
        start,
    } = req
    {
        if !media::valid_id(&file) || !(0.0..=1e9).contains(&start) {
            return Err("视频参数无效".into());
        }
        let all = win.state::<Locations>();
        let rt = all.resolve(location)?;
        let home = &rt.home;
        if private && *home != all.primary.home {
            return Err("请返回原媒体库打开加密文件".into());
        }
        let mut protected = private;
        let mut input: Box<dyn Input> = if private {
            Box::new(
                win.state::<vault::Vault>()
                    .reader(&vault::root(home), &file, "video")?,
            )
        } else {
            let (path, hidden) = media::local_asset(&rt, &file)?;
            protected = hidden;
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !media::supported("movie", &ext) {
                return Err("请选择本机视频".into());
            }
            Box::new(File::open(path)?)
        };
        let len = input.seek(SeekFrom::End(0))?;
        close();
        let (lib, sidecars) = loaded.ok_or("视频组件未安装")?;
        let mut player = Player {
            session,
            private,
            protected,
            lib,
            file,
            sidecars,
            attached: vec![],
            source: Box::new(Source {
                len,
                input: Mutex::new(input),
            }),
        };
        let mut status = 0;
        unsafe {
            omni_video_open_window(
                win.ns_window()?,
                player.lib.handle(),
                std::ptr::from_mut(&mut *player.source).cast(),
                open,
                r.x,
                r.bottom,
                r.w,
                r.h,
                start,
                &mut status,
            )
        };
        if status != 0 {
            return Err(format!("无法初始化视频画面 ({status})").into());
        }
        PLAYER.with_borrow_mut(|p| *p = Some(player));
        return Ok(Value::Null);
    }
    PLAYER.with_borrow_mut(|slot| {
        let Some(p) = slot.as_mut().filter(|p| p.session == session) else {
            return Ok(Value::Null);
        };
        match req {
            Action::Poll => {
                let raw = unsafe { omni_video_info() };
                if raw.is_null() {
                    return Err("播放器已关闭".into());
                }
                let result =
                    serde_json::from_slice::<Value>(unsafe { CStr::from_ptr(raw).to_bytes() });
                unsafe { omni_release_string(raw) };
                let info = result?;
                // sub-add before FILE_LOADED may be discarded by libmpv.
                if info["ready"] == true && !p.sidecars.is_empty() {
                    for (index, sub) in std::mem::take(&mut p.sidecars).into_iter().enumerate() {
                        let _ = p.add_subtitle(sub, index == 0);
                    }
                }
                if p.protected
                    && info["ready"] == true
                    && info["paused"] == false
                    && info["error"] == false
                    && info["ended"] != 1
                {
                    win.state::<vault::Vault>().touch();
                }
                Ok(info)
            }
            Action::Close => {
                slot.take();
                Ok(Value::Null)
            }
            Action::Resize { rect: r } => {
                unsafe { omni_video_resize(r.x, r.bottom, r.w, r.h) };
                Ok(Value::Null)
            }
            Action::Fullscreen => {
                win.set_fullscreen(!win.is_fullscreen()?)?;
                Ok(Value::Null)
            }
            Action::Pause => cmd(&["cycle", "pause"]),
            Action::Seek { value } if (0.0..=1e9).contains(&value) => {
                cmd(&["seek", &value.to_string(), "absolute+exact"])
            }
            Action::Volume { value } if (0.0..=100.).contains(&value) => {
                cmd(&["set", "volume", &value.to_string()])
            }
            Action::Speed { value } if (0.25..=4.).contains(&value) => {
                cmd(&["set", "speed", &value.to_string()])
            }
            Action::Track { kind, id }
                if matches!(kind.as_str(), "aid" | "sid")
                    && (id == "no" || id.parse::<u32>().is_ok()) =>
            {
                cmd(&["set", &kind, &id])
            }
            Action::Delay { value } if (-30.0..=30.0).contains(&value) => {
                cmd(&["set", "sub-delay", &value.to_string()])
            }
            Action::Subtitle { file } if !p.private => {
                let rt = win.state::<Locations>().resolve(location)?;
                let sub = subtitles::attach(&rt, &p.file, &file)?;
                p.add_subtitle(sub, true)?;
                Ok(Value::Null)
            }
            _ => Err("视频操作无效".into()),
        }
    })
}
#[tauri::command]
pub async fn cinema(
    location: String,
    window: WebviewWindow,
    session: String,
    req: Action,
) -> std::result::Result<Value, String> {
    let loaded = if let Action::Open { file, private, .. } = &req {
        let all = window.state::<Locations>();
        let home = all.primary.home.clone();
        let rt = all.resolve(&location).map_err(|e| e.to_string())?;
        let local = (!private).then(|| file.clone());
        Some(
            tauri::async_runtime::spawn_blocking(move || {
                let tracks = local
                    .and_then(|id| subtitles::tracks(&rt, &id).ok())
                    .unwrap_or_default();
                plugin::load(&home).map(|p| (p, tracks))
            })
            .await
            .map_err(|_| "组件加载中断")?
            .map_err(|_| "请安装或修复视频组件")?,
        )
    } else {
        None
    };
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let win = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = tx.try_send(
                dispatch(&location, &win, session, req, loaded).map_err(|e| e.to_string()),
            );
        })
        .map_err(|_| "无法连接播放窗口")?;
    rx.recv().await.ok_or("播放器已退出")?
}
