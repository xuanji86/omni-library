//! Stable, portable paths shared by import, migration, and recovery.
use crate::{require, Result};
use caseless::Caseless;
use md5::Md5;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

pub(crate) const INVALID: &str = "本机索引路径无效";

pub fn index_path(books: &Path) -> PathBuf {
    let current = books.join(".library/index.json");
    let legacy = books.join("index.json");
    if legacy.is_file() && !current.exists() {
        legacy
    } else {
        current
    }
}

// A destination may not exist yet. Broken symlinks still count as redirections.
pub(crate) fn check_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                // Reparse points include directory junctions, which are not symlinks.
                require(meta.file_attributes() & 0x400 == 0, INVALID)?;
            }
            require(!meta.file_type().is_symlink(), INVALID)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn component(text: &str) -> String {
    static BEFORE_PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+([,;])").unwrap());
    static RESERVED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)").unwrap());
    let normalized = text.nfc().collect::<String>();
    let stripped = BEFORE_PUNCT.replace_all(&normalized, "$1");
    let cleaned = stripped.replace(|c: char| c < ' ' || r#"/\:<>?"|*"#.contains(c), " - ");
    let words = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = words.trim_matches([' ', '.']).to_owned();
    if RESERVED.is_match(&s) {
        s.insert(0, '_')
    }
    s.truncate(s.floor_char_boundary(185));
    let short = s.trim_end_matches([' ', '.']);
    if short.is_empty() {
        "Untitled".into()
    } else {
        short.into()
    }
}

fn parts(relative: &str) -> Result<[&str; 3]> {
    let parts: [&str; 3] = relative
        .split('/')
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| INVALID)?;
    require(
        parts
            .iter()
            .all(|p| !p.is_empty() && !p.starts_with('.') && !p.contains(['\\', ':', '\0'])),
        INVALID,
    )?;
    Ok(parts)
}

pub fn book_path(books: &Path, relative: &str) -> Result<PathBuf> {
    check_link(books)?;
    let mut path = books.to_owned();
    for part in parts(relative)? {
        path.push(part);
        check_link(&path)?;
    }
    Ok(path)
}

pub fn managed_path(books: &Path, entry: &Value) -> Result<PathBuf> {
    let file = book_path(books, entry["file"].as_str().ok_or(INVALID)?)?;
    let Some(value) = entry.get("trashID") else {
        return Ok(file);
    };
    let token = value.as_str().ok_or(INVALID)?;
    require(
        token.len() == 32
            && token
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f')),
        INVALID,
    )?;
    let lib = books.join(".library");
    check_link(&lib)?;
    let trash = lib.join("Trash");
    check_link(&trash)?;
    let mut path = trash.join(token);
    if let Some(suffix) = file.extension() {
        path.set_extension(suffix);
    }
    check_link(&path)?;
    Ok(path)
}

#[allow(clippy::too_many_arguments)]
pub fn edition_path(
    entries: &[Value],
    wid: i64,
    series: &str,
    number: Option<i64>,
    work: &str,
    title: &str,
    language: &str,
    extension: &str,
    replacing: Option<&Value>,
) -> Result<(String, i64)> {
    require(
        extension
            .strip_prefix('.')
            .is_some_and(|e| !e.is_empty() && e.bytes().all(|c| c.is_ascii_alphanumeric())),
        INVALID,
    )?;
    let group = entries.iter().filter(|e| e["id"] == wid);
    let folder = if let Some(first) = group.clone().next() {
        // Changes to a display title must not split the existing editions into two directories.
        let [s, w, _] = parts(first["file"].as_str().ok_or(INVALID)?)?;
        format!("{s}/{w}")
    } else {
        let prefix = number.map(|n| format!("{n:02} - ")).unwrap_or_default();
        let mut folder = format!("{}/{}{}", component(series), prefix, component(work));
        let fold = |s: &str| s.nfc().default_case_fold().collect::<String>();
        let mut used = std::collections::HashSet::with_capacity(entries.len());
        for e in entries {
            let [s, w, _] = parts(e["file"].as_str().ok_or(INVALID)?)?;
            used.insert(fold(&format!("{s}/{w}")));
        }
        if used.contains(&fold(&folder)) {
            folder.push_str(&format!(" ({wid})"));
            require(!used.contains(&fold(&folder)), "本机文件名冲突")?;
        }
        folder
    };
    let version = if let Some(old) = replacing {
        old["version"].as_i64().ok_or(INVALID)?
    } else {
        let mut highest = 0;
        for e in group.filter(|e| e["language"] == language) {
            highest = highest.max(e["version"].as_i64().ok_or(INVALID)?);
        }
        highest.checked_add(1).ok_or(INVALID)?
    };
    require(version > 0, INVALID)?;
    let path = format!(
        "{folder}/{} [{}] v{version:02}{}",
        component(title),
        component(language),
        extension.to_ascii_lowercase()
    );
    parts(&path)?;
    Ok((path, version))
}

fn digest<D: Digest>(file: &mut fs::File) -> Result<String> {
    let mut hash = D::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(crate::hex_digest(hash.finalize()))
}

pub fn checksum(path: &Path) -> Result<String> {
    digest::<Sha256>(&mut fs::File::open(path)?)
}
pub fn md5(path: &Path) -> Result<String> {
    digest::<Md5>(&mut fs::File::open(path)?)
}

// Hash and stream the same open file, even if a later edit replaces the entry.
pub fn verified(mut file: fs::File, expected: &serde_json::Value) -> Result<fs::File> {
    use std::io::Seek;
    crate::require(digest::<Sha256>(&mut file)? == *expected, "文件校验不一致")?;
    file.rewind()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn portable_names() {
        assert_eq!(component("  CON.txt."), "_CON.txt");
        assert_eq!(component("PRN"), "_PRN");
        assert_eq!(component("cafe\u{301}   , a/b:*?"), "café, a - b - - -");
        assert_eq!(component(" . "), "Untitled");
        assert_eq!(component(&"书".repeat(100)).len(), 183);
        assert_eq!(component("COM10"), "COM10");
    }
    #[test]
    fn stable_layout_and_versions() -> Result<()> {
        let (file, v) = edition_path(
            &[],
            1,
            "abc",
            Some(2),
            "Straße",
            "新书",
            "中文",
            ".EPUB",
            None,
        )?;
        assert_eq!(file, "abc/02 - Straße/新书 [中文] v01.epub");
        let e = json!({"id":1,"file":file,"language":"中文","version":v});
        let entries = std::slice::from_ref(&e);
        assert_eq!(
            edition_path(entries, 1, "x", None, "y", "稿", "中文", ".pdf", None)?.0,
            "abc/02 - Straße/稿 [中文] v02.pdf"
        );
        assert_eq!(
            edition_path(entries, 1, "x", None, "y", "稿", "英语", ".pdf", None)?.1,
            1
        );
        assert_eq!(
            edition_path(entries, 1, "x", None, "y", "稿", "中文", ".pdf", Some(&e))?.1,
            1
        );
        assert!(edition_path(
            entries,
            5,
            "ABC",
            Some(2),
            "STRASSE",
            "稿",
            "中文",
            ".epub",
            None
        )?
        .0
        .starts_with("ABC/02 - STRASSE (5)/"));
        Ok(())
    }
    #[test]
    fn reject_escape() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let books = tmp.path();
        for bad in [
            "x", "a/b", "../x/y", "a/b/.x", "C:/x/y", "a/b/..", "a/b/a\\b", "a/b/c/d", "/b/c",
        ] {
            assert!(book_path(books, bad).is_err());
        }
        let mut trash = json!({"file":"a/b/c.epub","trashID":"../outside"});
        assert!(managed_path(books, &trash).is_err());
        let key = "d".repeat(32);
        trash["trashID"] = json!(key);
        assert_eq!(
            managed_path(books, &trash)?,
            books.join(format!(".library/Trash/{key}.epub"))
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(books.join("absent"), books.join("a"))?;
            assert!(book_path(books, "a/b/c").is_err());
        }
        Ok(())
    }
    #[test]
    fn hashes() -> Result<()> {
        let tmp = tempfile::NamedTempFile::new()?;
        fs::write(tmp.path(), b"abc")?;
        assert_eq!(
            checksum(tmp.path())?,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(md5(tmp.path())?, "900150983cd24fb0d6963f7d28e17f72");
        Ok(())
    }
}
