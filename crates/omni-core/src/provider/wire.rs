use super::{number, text, Session, INVALID, RELOGIN};
use crate::downloads::Progress;
use crate::transfer::pinned_client;
use crate::{require, Result};
use md5::Md5;
use reqwest::header::{HeaderValue, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::time::{Duration, Instant};
use url::Url;

const NETWORK: &str = "连接来源失败";
const CHALLENGE: &str = "站点要求浏览器验证，应用内无法完成。请稍后重试或使用可信的兼容域名。";
const REDIRECT: &str = "Z-Library 接口返回了重定向，请核对服务域名";
const RATE_LIMIT: &str = "Z-Library 请求过于频繁（HTTP 429），请稍后重试";
const BAD_GATEWAY: &str = "Z-Library 服务暂时不可用（HTTP 502），请稍后重试";
const UNAVAILABLE: &str = "Z-Library 服务暂时不可用，请稍后重试";
const UNTRUSTED: &str = "镜像返回了未受信任的地址";
const FILE_ERROR: &str = "Z-Library 文件不可用";
const TIMEOUT: &str = "下载超时，请重试";
const IO_TIMEOUT: Duration = Duration::from_secs(15);

fn secret(value: &str) -> Result<HeaderValue> {
    let mut header = HeaderValue::from_str(value).map_err(|_| "登录凭据无效")?;
    header.set_sensitive(true);
    Ok(header)
}

pub(super) fn api(
    host: &str,
    path: &str,
    form: Option<&[(&str, &str)]>,
    session: Option<&Session>,
) -> Result<Value> {
    checked_api(host, path, form, session, None, || Ok(()))
}

fn api_timeout(deadline: Option<Instant>) -> Result<Duration> {
    let left = deadline.map_or(IO_TIMEOUT, |end| {
        end.saturating_duration_since(Instant::now())
    });
    require(!left.is_zero(), TIMEOUT)?;
    Ok(left.min(IO_TIMEOUT))
}

pub(super) fn checked_api(
    host: &str,
    path: &str,
    form: Option<&[(&str, &str)]>,
    session: Option<&Session>,
    deadline: Option<Instant>,
    before_send: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    let client = pinned_client(host, api_timeout(deadline)?).map_err(|_| NETWORK)?;
    let url = format!("https://{host}/eapi/{path}");
    let mut req = match form {
        Some(fields) => client.post(url).form(fields),
        None => client.get(url),
    }
    .header("accept", "application/json")
    .header("source", "android")
    .header("user-agent", "Mozilla/5.0");
    if let Some(s) = session {
        require(host == s.host, RELOGIN)?;
        req = req
            .header("remix-userid", secret(&s.uid)?)
            .header("remix-userkey", secret(&s.key)?);
    }
    // Suppress HTTP diagnostics and untrusted error bodies: both can contain secrets.
    // DNS resolution can outlast a cancellation or a change of permission.
    before_send()?;
    let resp = req.timeout(api_timeout(deadline)?).send().map_err(|e| {
        if deadline.is_some() && e.is_timeout() {
            TIMEOUT
        } else {
            NETWORK
        }
    })?;
    api_response(path, resp)
}

fn api_response(path: &str, resp: reqwest::blocking::Response) -> Result<Value> {
    let status = resp.status();
    require(!status.is_redirection(), REDIRECT)?;
    require(
        resp.headers()
            .get("cf-mitigated")
            .is_none_or(|v| v != "challenge"),
        CHALLENGE,
    )?;
    require(status != 429, RATE_LIMIT)?;
    require(status != 502, BAD_GATEWAY)?;
    let mut raw = Vec::new();
    resp.take(2_000_001)
        .read_to_end(&mut raw)
        .map_err(|_| NETWORK)?;
    require(raw.len() <= 2_000_000, INVALID)?;
    // A gateway error can also be HTML. Only identify a browser check by
    // explicit evidence, without returning any part of the remote page.
    if raw.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<') {
        let html = String::from_utf8_lossy(&raw).to_ascii_lowercase();
        require(!html.contains("<title>checking your browser"), CHALLENGE)?;
    }
    require(!status.is_server_error(), UNAVAILABLE)?;
    let obj: Value = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    require(obj.is_object(), INVALID)?;
    if status.as_u16() != 200 || !(obj["success"] == 1 || obj["success"] == true) {
        return Err(match (path, status.as_u16()) {
            ("user/login", _) => "登录失败，请检查账号或更换域名",
            (_, 400 | 401 | 403) => RELOGIN,
            _ => "Z-Library 请求失败",
        }
        .into());
    }
    Ok(obj)
}

pub(super) fn profile(session: &Session, deadline: Option<Instant>) -> Result<Value> {
    let user = &checked_api(
        &session.host,
        "user/profile",
        None,
        Some(session),
        deadline,
        || Ok(()),
    )?["user"];
    require(text(&user["id"]) == session.uid, RELOGIN)?;
    let field = |key: &str, alt: &str| number(user.get(key).unwrap_or(&user[alt]));
    Ok(json!({
        "used": field("downloads_today", "dailyDownloadsCount"),
        "limit": field("downloads_limit", "dailyDownloadLimit"),
    }))
}

pub(super) fn progress(total: u64, received: u64, elapsed: f64) -> Value {
    let speed = (received as f64 / elapsed.max(0.001)).round() as u64;
    json!({"total": total, "mirrors":[{"name":"Z-Library","received":received,"speed":speed,"failed":false}]})
}

fn link(base: &Url, raw: &str) -> Result<Url> {
    require(
        !raw.is_empty() && !raw.chars().any(|c| c.is_control() || c == '\\') && raw.trim() == raw,
        UNTRUSTED,
    )?;
    // Inspect the raw authority first. URL normalization would silently erase
    // an explicit :443 or an empty userinfo segment such as https://@host/.
    let rest = if raw
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("https:"))
    {
        require(raw[6..].starts_with("//"), UNTRUSTED)?;
        &raw[6..]
    } else {
        raw
    };
    if let Some(authority) = rest.strip_prefix("//") {
        let host = authority.split(['/', '?', '#']).next().unwrap_or("");
        require(
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
            UNTRUSTED,
        )?;
    }
    let url = base.join(raw).map_err(|_| UNTRUSTED)?;
    require(
        url.scheme() == "https"
            && url.domain().is_some()
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        UNTRUSTED,
    )?;
    Ok(url)
}

fn cookie(session: &Session, url: &Url) -> Result<Option<HeaderValue>> {
    if url.domain() != Some(session.host.as_str()) {
        return Ok(None);
    }
    Ok(Some(secret(&format!(
        "remix_userid={}; remix_userkey={}",
        session.uid, session.key
    ))?))
}

fn io_timeout(total: Duration, elapsed: Duration) -> Result<Duration> {
    require(elapsed < total, TIMEOUT)?;
    Ok((total - elapsed).min(IO_TIMEOUT))
}

fn receive(
    mut input: impl Read,
    hit: &Value,
    stop: &dyn Fn() -> bool,
    report: &Progress,
    started: Instant,
    timeout: Duration,
) -> Result<File> {
    let size = hit["size"].as_u64().ok_or(INVALID)?;
    let expected_md5 = hit["md5"].as_str();
    let expected_sha = hit["sha256"].as_str();
    require(expected_md5.is_some() || expected_sha.is_some(), INVALID)?;
    let mut md5 = expected_md5.map(|_| Md5::new());
    let mut sha = expected_sha.map(|_| Sha256::new());
    let mut output = tempfile::tempfile()?;
    let mut received = 0;
    let mut next_report = started;
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        require(!stop(), "已取消")?;
        require(started.elapsed() < timeout, TIMEOUT)?;
        let max = (size - received + 1).min(buf.len() as u64) as usize;
        let read = input.read(&mut buf[..max]);
        require(!stop(), "已取消")?;
        require(started.elapsed() < timeout, TIMEOUT)?;
        let n = read.map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        received += n as u64;
        require(received <= size, "文件超出媒体库记录的大小")?;
        output.write_all(&buf[..n])?;
        if let Some(hash) = &mut md5 {
            hash.update(&buf[..n]);
        }
        if let Some(hash) = &mut sha {
            hash.update(&buf[..n]);
        }
        let now = Instant::now();
        if now >= next_report {
            report(progress(
                size,
                received,
                now.duration_since(started).as_secs_f64(),
            ));
            next_report = now + Duration::from_millis(300);
        }
    }
    require(
        received == size
            && md5.map(|h| crate::hex_digest(h.finalize())).as_deref() == expected_md5
            && sha.map(|h| crate::hex_digest(h.finalize())).as_deref() == expected_sha,
        "校验失败",
    )?;
    output.rewind()?;
    Ok(output)
}

pub(super) fn claim(
    session: &Session,
    hit: &Value,
    stop: &dyn Fn() -> bool,
    report: &Progress,
    deadline: Instant,
    before_charge: impl FnOnce() -> Result<()>,
) -> Result<File> {
    // The file endpoint can debit quota even if the response is lost. Its
    // pinned client has no redirects or retries; only the blob can redirect.
    let id = hit["id"].as_str().ok_or(INVALID)?.replace(':', "/");
    let data = checked_api(
        &session.host,
        &format!("book/{id}/file"),
        None,
        Some(session),
        Some(deadline),
        before_charge,
    )?;
    let raw = [
        &data["file"]["downloadLink"],
        &data["downloadLink"],
        &data["url"],
        &data["link"],
    ]
    .into_iter()
    .find_map(|value| value.as_str().filter(|s| !s.is_empty()))
    .ok_or(FILE_ERROR)?;
    let mut url = link(
        &Url::parse(&format!("https://{}/", session.host)).map_err(|_| UNTRUSTED)?,
        raw,
    )?;
    let started = Instant::now();
    // The quota check and link resolution spent part of the same job budget.
    let timeout = deadline.saturating_duration_since(started);
    for _ in 0..5 {
        require(!stop(), "已取消")?;
        // reqwest 0.12 blocking ClientBuilder::timeout bounds each Read call.
        // RequestBuilder::timeout would cut off healthy long-running transfers.
        let idle = io_timeout(timeout, started.elapsed())?;
        let client = pinned_client(url.domain().ok_or(UNTRUSTED)?, idle).map_err(|_| NETWORK)?;
        let mut request = client
            .get(url.clone())
            .header("user-agent", "Mozilla/5.0")
            .header("accept-encoding", "identity");
        if let Some(value) = cookie(session, &url)? {
            request = request.header(COOKIE, value);
        }
        require(!stop(), "已取消")?;
        let left = io_timeout(timeout, started.elapsed())?;
        if left < IO_TIMEOUT {
            request = request.timeout(left);
        }
        let response = request
            .send()
            .map_err(|e| if e.is_timeout() { TIMEOUT } else { NETWORK })?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(FILE_ERROR)?;
            url = link(&url, location)?;
            continue;
        }
        let html = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("html"));
        require(response.status().as_u16() == 200 && !html, FILE_ERROR)?;
        if let Some(len) = response.headers().get(CONTENT_LENGTH) {
            let len = len.to_str().ok().and_then(|s| s.parse::<u64>().ok());
            require(len == hit["size"].as_u64(), "文件大小与媒体库不一致")?;
        }
        return receive(response, hit, stop, report, started, timeout);
    }
    Err("镜像重定向次数过多".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn api_errors_distinguish_gateway_redirect_and_browser_check() -> Result<()> {
        for (status, body, expected) in [
            (502, "<title>502 Bad Gateway</title>", BAD_GATEWAY),
            (503, "<title>Service Unavailable</title>", UNAVAILABLE),
            (503, "<title>Checking your browser ...</title>", CHALLENGE),
            (429, "slow down", RATE_LIMIT),
            (302, "", REDIRECT),
            (200, "<html>secret</html>", INVALID),
            (200, "{", INVALID),
            (401, r#"{"success":false}"#, RELOGIN),
        ] {
            let resp = http::Response::builder().status(status).body(body)?;
            let err = api_response("user/profile", resp.into()).unwrap_err();
            assert_eq!(err.to_string(), expected, "HTTP {status}");
        }
        let challenge = http::Response::builder()
            .status(403)
            .header("cf-mitigated", "challenge")
            .body("private")?;
        assert_eq!(
            api_response("book/search", challenge.into())
                .unwrap_err()
                .to_string(),
            CHALLENGE
        );
        let ok = http::Response::new(r#"{"success":1,"title":"<title>Checking your browser"}"#);
        assert_eq!(api_response("book/search", ok.into())?["success"], 1);
        Ok(())
    }

    #[test]
    fn expired_budget_stops_profile_and_link_before_network_or_charge() {
        let session = Session {
            host: "sample".into(),
            uid: "17".into(),
            key: "example-session".into(),
        };
        assert_eq!(api_timeout(None).unwrap(), IO_TIMEOUT);
        assert!(
            api_timeout(Some(Instant::now() + Duration::from_secs(3))).unwrap()
                <= Duration::from_secs(3)
        );
        let expired = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            profile(&session, Some(expired)).unwrap_err().to_string(),
            TIMEOUT
        );
        let report: Progress = Arc::new(|_| panic!("expired transfer started"));
        let err = claim(
            &session,
            &json!({"id":"1:hash"}),
            &|| false,
            &report,
            expired,
            || panic!("expired claim reached the charging gate"),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), TIMEOUT);
    }

    #[test]
    fn idle_bound_is_separate_from_the_file_deadline() -> Result<()> {
        let total = Duration::from_secs(1800);
        assert_eq!(io_timeout(total, Duration::ZERO)?, Duration::from_secs(15));
        assert_eq!(
            io_timeout(total, Duration::from_secs(1798))?,
            Duration::from_secs(2)
        );
        assert!(io_timeout(total, total).is_err());

        let hit = json!({"size":3,"md5":"900150983cd24fb0d6963f7d28e17f72"});
        let progress: Progress = Arc::new(|_| {});
        let started = Instant::now() - Duration::from_secs(30);
        let bytes = b"abc".as_slice();
        receive(bytes, &hit, &|| false, &progress, started, total)?;
        let error = receive(
            bytes,
            &hit,
            &|| false,
            &progress,
            started,
            Duration::from_secs(20),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), TIMEOUT);
        Ok(())
    }

    #[test]
    fn origin_cookie_never_reaches_cdn() -> Result<()> {
        let session = Session {
            host: "books.example.org".into(),
            uid: "12".into(),
            key: "example-key".into(),
        };
        let base = Url::parse("https://books.example.org/x")?;
        assert!(cookie(&session, &link(&base, "/books")?)?
            .unwrap()
            .is_sensitive());
        assert!(cookie(&session, &link(&base, "//cdn.example.org/file")?)?.is_none());
        for url in [
            "http://books.example.org/",
            "https://u:p@books.example.org/",
            "//@books.example.org/",
            "https://books.example.org:443/path",
            "//127.0.0.1/path",
            "/\\evil",
            "//[::1]/",
        ] {
            assert!(link(&base, url).is_err());
        }
        Ok(())
    }

    #[test]
    fn verify_all_present_digests_and_exact_size() -> Result<()> {
        let mut hit = json!({"size":3,"md5":"900150983cd24fb0d6963f7d28e17f72",
            "sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"});
        let progress: Progress = Arc::new(|_| {});
        let run = |bytes: &[u8], hit: &Value, cancelled| {
            receive(
                bytes,
                hit,
                &|| cancelled,
                &progress,
                Instant::now(),
                Duration::from_secs(2),
            )
        };
        let mut content = String::new();
        run(b"abc", &hit, false)?.read_to_string(&mut content)?;
        assert_eq!(content, "abc");
        assert!(run(b"abc", &hit, true).is_err());
        assert!(run(b"abcd", &hit, false).is_err());
        assert!(run(b"ab", &hit, false).is_err());
        hit["sha256"] = json!("0".repeat(64));
        assert!(run(b"abc", &hit, false).is_err());
        Ok(())
    }
}
