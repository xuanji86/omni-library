// Offline compatibility driver, excluded from the desktop bundle.
use omni_core::{Result, Runtime};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
};
fn main() -> Result<()> {
    let home = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Specify an isolated test directory")?,
    );
    let legacy = home.with_file_name("legacy-protected");
    let rt = Runtime::new(home, legacy)?;
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let (op, args): (String, Value) = serde_json::from_str(&line?)?;
        let data = match rt.request(&op, args) {
            Ok(v) => json!({"ok":v}),
            Err(e) => json!({"error":e.to_string()}),
        };
        writeln!(out, "{data}")?;
        out.flush()?;
    }
    Ok(())
}
