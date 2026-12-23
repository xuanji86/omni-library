use crate::{read_json, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
pub fn defaults() -> Value {
    json!({"theme":"dark","card":158,"gap":26,"rad":10,"fit":true,"author":true,"year":true,"number":true,"counts":false,"showLang":false,"summary":true,"font":14,"spacing":170,"order":"large","external":"","md5Lookup":"","hideBad":false,"sort":"series","seriesOrder":[],"descending":false,"layout":"grid","lang":"","cat":"","series":"","canon":false,"cover":false,"parallel":3,"timeout":180,"format":"epub","mirror":"auto","autoCollect":true,"directory":"","locale":"zh","hue":38,"sat":0,"motion":false})
}
pub fn external_url(template: &str, md5: &str) -> Result<String> {
    if template.len() > 2048
        || template.matches("{md5}").count() != 1
        || !template
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .is_some_and(|(_, path)| path.contains("{md5}"))
        || md5.len() != 32
        || !md5.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("请在地址路径或查询中填写一个 {md5}".into());
    }
    let url = url::Url::parse(&template.replace("{md5}", md5))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("请使用不含凭据的 HTTPS 来源".into());
    }
    Ok(url.to_string())
}
pub(crate) fn md5_endpoint(template: &str, hash: &str) -> Result<url::Url> {
    let url = url::Url::parse(&external_url(template, hash)?)?;
    if url.port().is_some()
        || url
            .domain()
            .is_none_or(|h| !h.contains('.') || h.ends_with(".localhost"))
        || !(url.path().contains(hash) || url.query().is_some_and(|q| q.contains(hash)))
    {
        return Err("请使用公共 HTTPS 域名和默认端口，地址中需包含 {md5}".into());
    }
    Ok(url)
}
fn merge(mut original: Value, patch: &Value) -> Result<Value> {
    for (k, v) in patch.as_object().ok_or("配置必须是 JSON 对象")? {
        let Some(old) = original.get_mut(k) else {
            return Err(format!("不支持的设置 {k}").into());
        };
        let ok = match k.as_str() {
            "theme" => matches!(v.as_str(), Some("dark" | "light" | "system")),
            "locale" => matches!(v.as_str(), Some("zh" | "en" | "system")),
            "layout" => matches!(v.as_str(), Some("grid" | "list" | "compact")),
            "sort" => matches!(v.as_str(), Some("series" | "year" | "author" | "title")),
            "seriesOrder" => v.as_array().is_some_and(|names| {
                let mut seen = std::collections::HashSet::new();
                names.iter().all(|name| {
                    name.as_str()
                        .is_some_and(|s| s.len() <= 2048 && seen.insert(s))
                })
            }),
            "order" => matches!(v.as_str(), Some("large" | "small" | "new")),
            "md5Lookup" => v.as_str().is_some_and(|s| {
                s.is_empty() || md5_endpoint(s, "00000000000000000000000000000000").is_ok()
            }),
            "external" => v.as_str().is_some_and(|s| {
                s.is_empty() || external_url(s, "00000000000000000000000000000000").is_ok()
            }),
            "directory" => v
                .as_str()
                .is_some_and(|p| p.is_empty() || Path::new(p).is_absolute()),
            _ if old.is_boolean() => v.is_boolean(),
            _ if old.is_number() => {
                let (lo, hi) = match k.as_str() {
                    "card" => (96, 300),
                    "gap" => (6, 56),
                    "rad" => (0, 32),
                    "hue" => (0, 360),
                    "sat" => (0, 100),
                    "font" => (10, 32),
                    "spacing" => (100, 260),
                    "timeout" => (15, 1800),
                    "parallel" => (1, 3),
                    _ => (0, 0),
                };
                v.as_u64().is_some_and(|n| n >= lo && n <= hi)
            }
            _ => v.as_str().is_some_and(|s| s.len() <= 2048),
        };
        if !ok {
            return Err(format!("配置项 {k} 无效").into());
        }
        *old = v.clone();
    }
    Ok(original)
}
// Machine-local policy. Keep it out of per-library settings, preference imports and server RPC.
pub fn mcp_access(app_home: &Path, enabled: Option<bool>) -> Result<bool> {
    let path = app_home.join("mcp-enabled.json");
    if let Some(value) = enabled {
        save(&path, &json!(value))?;
        return Ok(value);
    }
    match fs::File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        // Existing CLI installations have no settings file.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub fn settings(home: &Path) -> Result<Value> {
    let f = home.join("preferences.json");
    if f.exists() {
        merge(defaults(), &read_json(&f)?)
    } else {
        Ok(defaults())
    }
}
pub fn save(file: &Path, v: &Value) -> Result<()> {
    let mut f = NamedTempFile::new_in(file.parent().ok_or("目标文件夹无效")?)?;
    serde_json::to_writer_pretty(&mut f, v)?;
    f.flush()?;
    f.as_file().sync_all()?;
    f.persist(file)?;
    Ok(())
}
pub fn preferences(home: &Path, op: &str, args: Value) -> Result<Value> {
    let f = home.join("downloads.json");
    if op == "history" {
        if let Some(list) = args.get("items") {
            if !list.is_array() {
                return Err("下载历史无效".into());
            }
            save(&f, list)?;
            return Ok(json!({}));
        }
        return if f.exists() {
            read_json(&f)
        } else {
            Ok(json!([]))
        };
    }
    let prev = settings(home)?;
    let val = match op {
        "settings" => merge(prev, &args)?,
        "reset_settings" => defaults(),
        "preferences_import" => {
            let path = Path::new(args["path"].as_str().ok_or("请选择配置")?);
            if fs::metadata(path)?.len() > 1_000_000 {
                return Err("配置文件过大".into());
            }
            let data = read_json(path)?;
            let mut patch = data
                .get("values")
                .unwrap_or(&data)
                .as_object()
                .ok_or("配置无效")?
                .clone();
            patch.remove("directory");
            // Series names can reveal private catalog entries. Keep them local.
            patch.remove("seriesOrder");
            patch.remove("external");
            patch.remove("md5Lookup");
            patch.remove("mobile");
            if let Some(f) = patch.get_mut("fit") {
                if f.is_string() {
                    *f = json!(f == "cover");
                }
            }
            if patch
                .get("mirror")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("http"))
            {
                patch.remove("mirror");
            }
            merge(prev, &Value::Object(patch))?
        }
        "preferences_export" => {
            let mut pack = prev.clone();
            pack.as_object_mut().unwrap().remove("directory");
            pack.as_object_mut().unwrap().remove("seriesOrder");
            pack.as_object_mut().unwrap().remove("external");
            pack.as_object_mut().unwrap().remove("md5Lookup");
            let path = Path::new(args["path"].as_str().ok_or("请选择路径")?);
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                return Err("请选择 .json 文件".into());
            }
            let mut file = fs::File::create_new(path)?;
            serde_json::to_writer_pretty(&mut file, &json!({"schema":1,"values":pack}))?;
            return Ok(prev);
        }
        _ => return Err("未知设置操作".into()),
    };
    save(&home.join("preferences.json"), &val)?;
    Ok(val)
}
pub fn confined(home: &Path, key: &str) -> Result<PathBuf> {
    if key.is_empty()
        || key.contains('\\')
        || Path::new(key)
            .components()
            .any(|x| !matches!(x, Component::Normal(_)))
    {
        return Err("无效的相对路径".into());
    }
    let path = home.join(key).canonicalize()?;
    if !path.starts_with(home.canonicalize()?) {
        return Err("文件超出媒体库范围".into());
    }
    Ok(path)
}
pub(crate) fn file_data(path: &Path) -> Result<Vec<u8>> {
    if !path.is_file() || path.metadata()?.len() > 20 * 1024 * 1024 {
        return Err("图片缺失或超过 20 MiB".into());
    }
    Ok(fs::read(path)?)
}
pub(crate) fn decode_image(data: &[u8]) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(10000);
    limits.max_image_height = Some(10000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}
pub fn encode_image(data: &[u8], width: u32) -> Result<Vec<u8>> {
    jpeg(decode_image(data)?, width)
}
pub(crate) fn jpeg(mut img: image::DynamicImage, width: u32) -> Result<Vec<u8>> {
    if img.width() > width || img.height() > width * 2 {
        img = img.thumbnail(width, width * 2);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode_image(&img.into_rgb8())?;
    Ok(out)
}
pub fn thumbnail(home: &Path, key: &str, width: u32) -> Result<String> {
    if ![
        "Books/.library/art/",
        "Books/.library/covers/",
        "EditionCovers/",
        "Covers/",
        "Catalog/",
    ]
    .iter()
    .any(|s| key.starts_with(s))
        || (key.starts_with("Catalog/") && !key.contains("/covers/"))
    {
        return Err("无效封面位置".into());
    }
    let path = confined(home, key)?;
    let data = encode_image(&file_data(&path)?, width.clamp(64, 1440))?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(data)))
}
pub(crate) fn artwork(home: &Path, data: &[u8]) -> Result<Value> {
    let jpeg = encode_image(data, 1400)?;
    let name = format!("{}.jpg", crate::hex_digest(Sha256::digest(&jpeg)));
    let root = home.join("Books/.library/art");
    fs::create_dir_all(&root)?;
    let root = confined(home, "Books/.library/art")?;
    let mut f = NamedTempFile::new_in(&root)?;
    f.write_all(&jpeg)?;
    f.persist(root.join(&name))?;
    Ok(json!(name))
}
pub fn expand(paths: &Value) -> Result<Value> {
    expand_files(paths, None)
}
pub(crate) fn expand_files(paths: &Value, kind: Option<&str>) -> Result<Value> {
    let mut result = vec![];
    let mut pending = Vec::new();
    for p in paths.as_array().ok_or("未选择文件")? {
        pending.push(PathBuf::from(p.as_str().ok_or("路径错误")?))
    }
    while let Some(p) = pending.pop() {
        let md = p.symlink_metadata()?;
        if md.is_symlink() {
            continue;
        }
        let ext = p
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let accepted = match kind {
            Some(kind) => md.is_file() && crate::media::supported(kind, &ext),
            None => {
                (md.is_file() && ext == "pdf") || ((md.is_file() || md.is_dir()) && ext == "epub")
            }
        };
        if accepted {
            result.push(p)
        } else if md.is_dir() {
            for child in fs::read_dir(p)? {
                let file = child?;
                if !file.file_name().to_string_lossy().starts_with('.') {
                    pending.push(file.path())
                }
            }
        }
    }
    result.sort();
    result.dedup();
    if result.is_empty() {
        return Err(if kind.is_some() {
            "没有找到适合当前库的媒体文件"
        } else {
            "未找到可导入的 EPUB 或 PDF 文件"
        }
        .into());
    }
    Ok(json!(result))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_switch_is_independent_of_library_preferences() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        assert!(mcp_access(home, None)?);
        for enabled in [false, false, true] {
            assert_eq!(mcp_access(home, Some(enabled))?, enabled);
            preferences(home, "settings", json!({"theme": "light"}))?;
            assert_eq!(mcp_access(home, None)?, enabled);
        }
        fs::write(home.join("mcp-enabled.json"), "invalid")?;
        assert!(mcp_access(home, None).is_err());
        Ok(())
    }
    #[test]
    fn external_template_is_https_only() {
        let md5 = "00112233445566778899aabbccddeeff";
        assert_eq!(
            external_url("https://library.example/item/{md5}", md5).unwrap(),
            format!("https://library.example/item/{md5}")
        );
        for template in [
            "file:///tmp/{md5}",
            "https://user@example.org/{md5}",
            "https://{md5}.org/x",
            "https://example.org/",
        ] {
            assert!(external_url(template, md5).is_err())
        }
    }
    #[test]
    fn series_order_is_local_and_unique() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let order = json!({"seriesOrder":["B","A"]});
        preferences(h, "settings", order.clone()).unwrap();
        for invalid in [json!(["A", "A"]), json!([1]), json!("B")] {
            assert!(preferences(h, "settings", json!({"seriesOrder":invalid})).is_err());
        }
        let file = h.join("prefs.json");
        preferences(h, "preferences_export", json!({"path":file})).unwrap();
        assert!(!fs::read_to_string(file).unwrap().contains("seriesOrder"));
        assert_eq!(settings(h).unwrap()["seriesOrder"], order["seriesOrder"]);
        preferences(h, "reset_settings", json!({})).unwrap();
        assert_eq!(settings(h).unwrap()["seriesOrder"], json!([]));
    }
    #[test]
    fn bad_patch_does_not_change_profile() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        preferences(h, "settings", json!({"theme":"light"})).unwrap();
        assert!(preferences(h, "settings", json!({"theme":"dark","parallel":0})).is_err());
        assert_eq!(settings(h).unwrap()["theme"], "light");
    }
    #[test]
    fn skip_links_and_stop_at_epub_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let h = tmp.path();
        fs::create_dir(h.join("a.epub")).unwrap();
        for file in ["B.PDF", "a.epub/example.pdf", "c.txt"] {
            fs::write(h.join(file), []).unwrap()
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(h.join("B.PDF"), h.join("loop.pdf")).unwrap();
        let list = expand(&json!([h, h])).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert!(confined(h, "../data").is_err());
    }
}
