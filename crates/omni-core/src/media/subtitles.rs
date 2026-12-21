// Subtitle bindings belong to one asset/version. Referenced sidecars are
// rediscovered after a move. A managed version never retains the source path.
use super::{db, folder, local_asset};
use crate::{hex_digest, paths, require, Result, Runtime};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
const MAX: u64 = 8 * 1024 * 1024;
#[derive(Debug)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
}
fn valid(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "srt" | "ass" | "ssa" | "vtt"
        )
    }) && path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && (1..=MAX).contains(&m.len()))
}
fn sidecars(video: &Path) -> Vec<PathBuf> {
    let Some(stem) = video.file_stem().and_then(|s| s.to_str()) else {
        return vec![];
    };
    let Some(dir) = video.parent().and_then(|p| fs::read_dir(p).ok()) else {
        return vec![];
    };
    let prefix = stem.to_lowercase();
    let mut files = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let Some(s) = p.file_stem().and_then(|s| s.to_str()) else {
                return false;
            };
            let actual = s.to_lowercase();
            let Some(suffix) = actual.strip_prefix(&prefix) else {
                return false;
            };
            // Require a complete stem. Never attach Show.02 to Show or 10 to 1.
            (suffix.is_empty()
                || (suffix.starts_with(['.', '-', '_', ' ', '['])
                    && suffix.len() <= 64
                    && suffix
                        .split(['.', '-', '_', ' ', '[', ']'])
                        .filter(|v| !v.is_empty())
                        .all(|v| {
                            matches!(
                                v,
                                "zh" | "cn"
                                    | "tw"
                                    | "hk"
                                    | "chs"
                                    | "cht"
                                    | "chi"
                                    | "zho"
                                    | "hans"
                                    | "hant"
                                    | "简体"
                                    | "繁体"
                                    | "简中"
                                    | "繁中"
                                    | "中文"
                                    | "中英"
                                    | "双语"
                                    | "中日"
                                    | "简繁"
                                    | "简体中文"
                                    | "繁体中文"
                                    | "english"
                                    | "japanese"
                                    | "default"
                                    | "forced"
                                    | "sdh"
                                    | "cc"
                                    | "full"
                                    | "chseng"
                                    | "chteng"
                                    | "中文字幕"
                                    | "简英"
                                    | "繁英"
                            ) || ((2..=3).contains(&v.len())
                                && v.bytes().all(|c| c.is_ascii_alphabetic()))
                        })))
                && valid(p)
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|p| {
        let n = p.file_stem().unwrap().to_string_lossy().to_lowercase();
        let suffix = n.strip_prefix(&prefix).unwrap_or_default();
        let priority = if suffix.is_empty() {
            0
        } else if ["zh", "ch", "中文", "简", "繁", "中英"]
            .iter()
            .any(|s| suffix.contains(s))
        {
            1
        } else {
            2
        };
        (priority, n, p.clone())
    });
    files.truncate(32);
    files
}
pub(super) fn remember(
    conn: &Connection,
    rt: &Runtime,
    asset: &str,
    path: &Path,
    copy: bool,
    manual: bool,
) -> Result<Track> {
    require(
        path.is_absolute() && valid(path),
        "请选择 8 MiB 以内的 SRT、ASS、SSA 或 VTT 字幕",
    )?;
    let path = path.canonicalize()?;
    require(
        !path.starts_with(&rt.home) && !path.starts_with(&rt.legacy),
        "不能引用库内文件",
    )?;
    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("无效字幕名")?
        .to_owned();
    let key = if copy {
        let mut data = vec![];
        fs::File::open(&path)?
            .take(MAX + 1)
            .read_to_end(&mut data)?;
        require((1..=MAX).contains(&(data.len() as u64)), "字幕大小异常")?;
        let hash = hex_digest(Sha256::digest(&data));
        let key = format!(
            "{}.{}",
            hash,
            path.extension()
                .unwrap()
                .to_string_lossy()
                .to_ascii_lowercase()
        );
        let dir = folder(&rt.home)?;
        let dest = dir.join(&key);
        paths::check_link(&dest)?;
        if dest.exists() {
            require(paths::checksum(&dest)? == hash, "字幕校验失败")?
        } else {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&data)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&dest)?;
        }
        key
    } else {
        path.to_str().ok_or("无效字幕名")?.to_owned()
    };
    conn.execute("INSERT INTO subtitles(asset,file,title,manual) VALUES(?,?,?,?) ON CONFLICT(asset,file) DO UPDATE SET manual=excluded.manual,title=excluded.title",params![asset,key,title,manual])?;
    Ok(Track {
        path: if copy {
            folder(&rt.home)?.join(key)
        } else {
            path
        },
        title,
    })
}
pub(super) fn import(conn: &Connection, rt: &Runtime, asset: &str, path: &Path) -> Result<()> {
    for sub in sidecars(path) {
        remember(conn, rt, asset, &sub, true, false)?;
    }
    Ok(())
}
fn managed(conn: &Connection, asset: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT local_path IS NULL FROM assets WHERE id=?",
        [asset],
        |r| r.get(0),
    )?)
}
pub fn attach(rt: &Runtime, asset: &str, path: &Path) -> Result<Track> {
    local_asset(rt, asset)?;
    let conn = db(&rt.home)?;
    remember(&conn, rt, asset, path, managed(&conn, asset)?, true)
}
pub fn tracks(rt: &Runtime, asset: &str) -> Result<Vec<Track>> {
    let (video, _) = local_asset(rt, asset)?;
    let conn = db(&rt.home)?;
    let copy = managed(&conn, asset)?;
    let mut q =
        conn.prepare("SELECT file,title FROM subtitles WHERE asset=? ORDER BY manual DESC,rowid")?;
    let mut tracks = vec![];
    for row in q.query_map([asset], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (key, title) = row?;
        let path = if copy {
            if key.len() != 68
                || !key.as_bytes()[..64].iter().all(u8::is_ascii_hexdigit)
                || key.as_bytes()[64] != b'.'
                || !key.as_bytes()[65..].iter().all(u8::is_ascii_alphabetic)
            {
                continue;
            }
            folder(&rt.home)?.join(&key)
        } else {
            PathBuf::from(key)
        };
        if path.is_absolute() && valid(&path) && path.canonicalize().is_ok_and(|p| p == path) {
            tracks.push(Track { path, title })
        }
    }
    if !copy {
        for path in sidecars(&video) {
            if !tracks.iter().any(|t| t.path == path) {
                let title = path.file_name().unwrap().to_string_lossy().into_owned();
                tracks.push(Track { path, title });
            }
        }
    }
    Ok(tracks)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn versions_reopen_and_lock() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let new = || Runtime::new(root.join("app"), root.join("legacy"));
        let rt = new()?;
        let file = root.join("旅途.01.mkv");
        fs::write(&file, b"\x1aE\xdf\xa3demo")?;
        for sub in [
            "旅途.01.srt",
            "旅途.01.zh-Hans.ASS",
            "旅途.01.en.vtt",
            "旅途.010.srt",
            "旅途.01.02.srt",
            "另选.ssa",
        ] {
            fs::write(root.join(sub), sub.as_bytes())?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("另选.ssa"), root.join("旅途.01.ja.srt"))?;
        for copy in [false, true] {
            let lib = rt.request(
                "libraries",
                json!({"action":"create","kind":"movie","name":if copy{"copy"}else{"ref"}}),
            )?;
            let a = rt.request(
                "media_add",
                json!({"title":"影片","shelf":lib["id"],"path":file,"copy":copy,"sidecars":true}),
            )?;
            let id = a["asset"].as_str().unwrap();
            assert_eq!(tracks(&rt, id)?.len(), 3);
            assert!(attach(&rt, id, &file).is_err());
            for _ in 0..2 {
                attach(&rt, id, &root.join("另选.ssa"))?;
            }
            let entries = tracks(&new()?, id)?;
            assert_eq!(entries.len(), 4);
            assert_eq!(entries[0].title, "另选.ssa");
            assert!(entries.iter().all(|e| e.path.starts_with(&rt.home) == copy));
            if copy {
                fs::remove_file(root.join("另选.ssa"))?;
                fs::remove_file(&file)?;
                assert_eq!(tracks(&new()?, id)?.len(), 4);
            }
            rt.access.set_unlocked(true);
            rt.request(
                "libraries",
                json!({"action":"visibility","id":lib["id"],"hidden":true}),
            )?;
            rt.access.set_unlocked(false);
            assert!(tracks(&rt, id).is_err());
        }
        Ok(())
    }
}
