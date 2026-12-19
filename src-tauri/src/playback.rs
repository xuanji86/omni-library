use omni_core::{media, Result};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
use tauri::http::{header, Method, Request, Response};

pub(super) fn range(s: &str, size: u64) -> Option<(u64, u64)> {
    let (from, to) = s.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if from.is_empty() {
        (size.saturating_sub(to.parse().ok()?), size.checked_sub(1)?)
    } else {
        (
            from.parse().ok()?,
            if to.is_empty() {
                size.checked_sub(1)?
            } else {
                to.parse().ok()?
            },
        )
    };
    (start < size && start <= end).then(|| (start, end.min(size - 1)))
}

// Resolve an opaque asset ID for every seek, including after a media item
// is archived. No file path or user-provided URL is accepted by the scheme.
pub fn respond(home: &Path, req: Request<Vec<u8>>) -> Result<Response<Vec<u8>>> {
    let id = req.uri().path().trim_start_matches('/');
    if !media::valid_id(id) || !matches!(*req.method(), Method::HEAD | Method::GET) {
        return Err("无效请求".into());
    }
    let path = media::asset(home, id, true)?;
    let mime = match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "ogg" | "opus" => "audio/ogg",
        _ => return Err("不支持的播放格式".into()),
    };
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff");
    let requested = req.headers().get(header::RANGE);
    let (start, end) = match requested {
        None => (0, len - 1),
        Some(r) => match r.to_str().ok().and_then(|s| range(s, len)) {
            Some(pair) => pair,
            None => {
                return Ok(response
                    .status(416)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .body(Vec::new())?)
            }
        },
    };
    // The WebView protocol buffers one response. Bound it even for an
    // open-ended request; the media element requests subsequent ranges.
    let end = if req.method() == Method::HEAD {
        end
    } else {
        end.min(start + 2 * 1024 * 1024 - 1)
    };
    if requested.is_some() || end + 1 < len {
        response = response
            .status(206)
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"))
    }
    let mut bytes = Vec::new();
    if req.method() != Method::HEAD {
        file.seek(SeekFrom::Start(start))?;
        bytes.resize((end - start + 1) as usize, 0);
        file.read_exact(&mut bytes)?;
    }
    Ok(response
        .header(header::CONTENT_LENGTH, end - start + 1)
        .body(bytes)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_stream_is_scoped_and_bounded() -> Result<()> {
        use serde_json::json;
        let dir = tempfile::tempdir()?;
        let rt = omni_core::Runtime::new(dir.path().join("data"), dir.path().join("legacy"))?;
        let music = rt.request(
            "libraries",
            json!({"action":"create","kind":"music","name":"测试库"}),
        )?;
        let path = dir.path().join("音频.flac");
        std::fs::write(&path, b"fLaC-test")?;
        let record = rt.request(
            "media_add",
            json!({"path":path,"shelf":music["id"],"title":"演示"}),
        )?;
        let id = record["asset"].as_str().unwrap();
        let request = |r: &str| {
            Request::builder()
                .uri(format!("omnimedia://localhost/{id}"))
                .header(header::RANGE, r)
                .body(vec![])
                .unwrap()
        };
        let response = respond(&rt.home, request("bytes=0-1"))?;
        assert_eq!(response.status(), 206);
        assert_eq!(response.body(), b"fL");
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 0-1/9");
        assert_eq!(respond(&rt.home, request("bytes=10-"))?.status(), 416);
        assert!(respond(
            &rt.home,
            Request::builder().uri("/etc/passwd").body(vec![])?
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn ranges() {
        assert_eq!(range("bytes=0-1", 50), Some((0, 1)));
        assert_eq!(range("bytes=-5", 50), Some((45, 49)));
        assert_eq!(
            range("bytes=4294967300-", 4294967500),
            Some((4294967300, 4294967499))
        );
        for s in [
            "bytes=4-1",
            "bytes=-0",
            "bytes=0-3,5-10",
            "bytes=50-",
            "bytes=18446744073709551615-",
        ] {
            assert!(range(s, 50).is_none())
        }
    }
}
