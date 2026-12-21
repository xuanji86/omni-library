#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
fn main() {
    #[cfg(not(target_os = "macos"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--omni-libmpv")) {
        std::process::exit(if omni_library_lib::video::worker().is_ok() {
            0
        } else {
            1
        });
    }
    omni_library_lib::run()
}
