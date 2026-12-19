//! Only application changes the active cover. Preview never writes a file.
use crate::{require, storage, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Default)]
pub(super) struct Preview {
    wide: Option<String>,
    native: Option<String>,
    cropped: Option<String>,
    single: Option<String>,
}
impl Preview {
    pub fn add(&mut self, data: &[u8]) -> Result<()> {
        let img = storage::decode_image(data)?;
        let (w, h) = (img.width(), img.height());
        if w * 10 >= h * 12 {
            if self.wide.is_none() {
                // Full jackets normally have the front on the right. Retain
                // the whole jacket as well, including for nonstandard layouts.
                let width = (h * 2 / 3).max(1);
                let crop = img.crop_imm(w - width, 0, width, h);
                self.cropped = Some(STANDARD.encode(storage::jpeg(crop, 1000)?));
                self.wide = Some(STANDARD.encode(storage::jpeg(img, 1400)?));
            }
        } else if h > w && self.native.is_none() {
            self.native = Some(STANDARD.encode(storage::jpeg(img, 1000)?));
        } else if self.single.is_none() {
            self.single = Some(STANDARD.encode(storage::jpeg(img, 1000)?));
        }
        Ok(())
    }
    pub fn needs_front(&self) -> bool {
        self.native.is_none()
    }
    pub fn complete(&self) -> bool {
        self.native.is_some() && self.wide.is_some()
    }
    pub fn attach(self, result: &mut Value) {
        result["cover"] = json!(self.wide.or(self.native.clone()).or(self.single));
        if let Some(cropped) = self.cropped {
            result["poster"] = json!(cropped);
            result["native"] = json!(self.native);
        }
    }
}

pub fn saved(home: &Path, key: &str) -> Result<Value> {
    require(key.starts_with("Books/.library/art/"), "无效封面")?;
    let mut preview = Preview::default();
    preview.add(&storage::file_data(&storage::confined(home, key)?)?)?;
    let mut result = Value::Null;
    preview.attach(&mut result);
    Ok(result)
}

fn store(home: &Path, data: &str) -> Result<String> {
    require(data.len() < 12 * 1024 * 1024, "封面过大")?;
    let key = storage::artwork(home, &STANDARD.decode(data)?)?;
    Ok(format!(
        "Books/.library/art/{}",
        key.as_str().ok_or("封面无效")?
    ))
}

// Keep both content-addressed keys in the same transaction as the work.
// A conversion must reuse the original bytes, not a re-encoded preview.
pub fn apply(
    conn: &Connection,
    home: &Path,
    work: &str,
    current: Option<&str>,
    args: &Value,
) -> Result<Option<String>> {
    let wide = if args["convert"] == true {
        let original = current.ok_or("没有可转换的封面")?;
        let parsed = saved(home, original)?;
        let crop = parsed["poster"].as_str().ok_or("当前封面不是横版")?;
        (original.to_owned(), Some(store(home, crop)?))
    } else if let Some(data) = args["cover"].as_str() {
        let full = store(home, data)?;
        let portrait = args["poster"]
            .as_str()
            .map(|s| store(home, s))
            .transpose()?;
        (full, portrait)
    } else {
        return Ok(None);
    };
    if let (full, Some(poster)) = wide {
        conn.execute("INSERT INTO movie_covers(work,wide,poster) VALUES(?,?,?) ON CONFLICT(work) DO UPDATE SET wide=excluded.wide,poster=excluded.poster",params![work,full,poster])?;
        Ok(Some(if args["orientation"] == "wide" {
            full
        } else {
            poster
        }))
    } else {
        conn.execute("DELETE FROM movie_covers WHERE work=?", [work])?;
        Ok(Some(wide.0))
    }
}

pub fn switch(
    conn: &Connection,
    home: &Path,
    work: &str,
    original: &str,
    mode: &str,
) -> Result<()> {
    require(matches!(mode, "wide" | "poster"), "无效封面类型")?;
    let pair = conn
        .query_row(
            "SELECT wide,poster FROM movie_covers WHERE work=? AND ? IN (wide,poster)",
            params![work, original],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let next = if let Some((wide, poster)) = pair {
        if mode == "wide" {
            wide
        } else {
            poster
        }
    } else {
        require(mode == "poster", "没有横版封套")?;
        apply(conn, home, work, Some(original), &json!({"convert":true}))?.ok_or("无法生成竖版")?
    };
    require(
        conn.execute(
            "UPDATE works SET cover=? WHERE id=? AND cover=? AND NOT archived",
            params![next, work, original],
        )? == 1,
        "封面已变更，请刷新",
    )?;
    Ok(())
}
