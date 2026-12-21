use serde_json::json;
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Info {
    ticket: String,
    title: String,
    artist: String,
    duration: f64,
    position: f64,
    rate: f64,
    #[serde(default)]
    previous: bool,
    #[serde(default)]
    next: bool,
    #[serde(default)]
    video: bool,
}
use std::{
    ffi::{c_char, CStr, CString},
    sync::OnceLock,
};
use tauri::{AppHandle, Emitter};
static APP: OnceLock<AppHandle> = OnceLock::new();
extern "C" {
    fn omni_now(data: *const c_char, emit: extern "C" fn(*const c_char, *const c_char, f64));
}
extern "C" fn command(ticket: *const c_char, action: *const c_char, value: f64) {
    if let Some(app) = APP.get() {
        // Both NSString buffers remain alive until the command handler returns.
        let (ticket, action) = unsafe {
            (
                CStr::from_ptr(ticket).to_string_lossy(),
                CStr::from_ptr(action).to_string_lossy(),
            )
        };
        let _ = app.emit(
            "media-command",
            json!({"ticket":ticket,"action":action,"value":value}),
        );
    }
}
pub fn clear() {
    unsafe { omni_now(std::ptr::null(), command) }
}
#[tauri::command]
pub fn now_playing(app: AppHandle, info: Option<Info>) {
    APP.get_or_init(|| app);
    if let Some(data) = info.and_then(|v| CString::new(serde_json::to_vec(&v).ok()?).ok()) {
        // Synchronous Tauri commands run on the main thread. The Objective-C
        // bridge copies the metadata before this buffer goes out of scope.
        unsafe { omni_now(data.as_ptr(), command) }
    } else {
        clear()
    }
}
