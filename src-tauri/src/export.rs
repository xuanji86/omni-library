// iOS exports an existing file. Never pass the picker URL to a filesystem
// writer or write through a path supplied by the sender.
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct Export {
    _dir: tempfile::TempDir,
    path: PathBuf,
}
impl Export {
    pub fn stage(name: &mut Value) -> Result<Self, String> {
        let file = name.as_str().ok_or("缺少文件名")?;
        if Path::new(file).file_name().and_then(|s| s.to_str()) != Some(file)
            || file.contains(['\\', ':'])
            || file.chars().any(char::is_control)
        {
            return Err("无效文件名".into());
        }
        let dir = tempfile::tempdir().map_err(|_| "无法创建导出目录")?;
        let path = dir.path().join(file);
        *name = Value::String(path.to_str().ok_or("路径无效")?.into());
        Ok(Self { _dir: dir, path })
    }

    #[cfg(target_os = "ios")]
    pub fn present(self, app: &tauri::AppHandle) -> Result<(), String> {
        use std::{
            ffi::{c_char, c_void, CString},
            sync::mpsc,
        };
        use tauri::Manager;
        extern "C" {
            fn omni_export(
                controller: *mut c_void,
                path: *const c_char,
                context: *mut c_void,
                done: extern "C" fn(*mut c_void, i32),
            );
        }
        extern "C" fn done(context: *mut c_void, result: i32) {
            // UIKit calls back once and returns ownership of the sender.
            let tx = unsafe { Box::from_raw(context.cast::<mpsc::Sender<i32>>()) };
            let _ = tx.send(result);
        }
        if !self.path.is_file() {
            return Err("未生成导出文件".into());
        }
        let path = CString::new(self.path.to_str().ok_or("路径无效")?).map_err(|_| "文件名无效")?;
        let (tx, rx) = mpsc::channel::<i32>();
        app.get_webview_window("main")
            .ok_or("窗口已关闭")?
            .with_webview(move |web| unsafe {
                omni_export(
                    web.view_controller(),
                    path.as_ptr(),
                    Box::into_raw(Box::new(tx)).cast(),
                    done,
                );
            })
            .map_err(|_| "无法显示保存窗口")?;
        match rx.recv() {
            Ok(1) => Ok(()),
            Ok(0) => Err("已取消保存".into()),
            _ => Err("无法显示保存窗口，请关闭其他窗口后重试".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn export_uses_a_fresh_destination_and_cleans_up() {
        for name in [
            "",
            ".",
            "..",
            "../book",
            "/book",
            "file:///book",
            "x\\y",
            "a\0b",
        ] {
            assert!(Export::stage(&mut json!(name)).is_err());
        }
        let mut arg = json!("书 名 100%.epub");
        let export = Export::stage(&mut arg).unwrap();
        let path = export.path.clone();
        assert!(path.is_absolute() && !path.exists());
        assert_eq!(arg, json!(path));
        std::fs::write(&path, b"test").unwrap();
        let other = Export::stage(&mut json!("书 名 100%.epub")).unwrap();
        assert_ne!(other.path, path);
        drop(export);
        assert!(!path.exists());
    }
}
