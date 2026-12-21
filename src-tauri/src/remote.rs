//! The desktop keeps the bearer token in the Rust process only. No remote
//! page is loaded into the privileged WebView and we never follow redirects.
use reqwest::blocking::{multipart, Client, Response};
use serde_json::{json, Value};
use std::{io::Write, path::Path, sync::Mutex, time::Duration};
use url::Url;

#[derive(Clone)]
struct Connection {
    space: String,
    origin: String,
    client: Client,
    token: String,
}
#[derive(Default)]
pub struct Remote(Mutex<Option<Connection>>);

pub(super) fn origin(address: &str) -> Result<String, String> {
    let u = Url::parse(address.trim()).map_err(|_| "服务端地址无效")?;
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
        || u.host().is_none()
    {
        return Err("请填写服务端根地址，不含用户名、路径或参数".into());
    }
    if u.scheme() != "https"
        && !(u.scheme() == "http"
            && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    {
        return Err("远程连接需要 HTTPS，仅本机允许 HTTP".into());
    }
    Ok(u.origin().ascii_serialization())
}

fn checked(resp: Response) -> Result<Response, String> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let code = resp.status().as_u16();
    if code == 401 {
        return Err("访问令牌无效".into());
    }
    let msg = resp
        .json::<Value>()
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from));
    Err(msg.unwrap_or_else(|| format!("远程服务请求失败 ({code})")))
}
const ERROR: &str = "无法连接服务端，请检查地址、网络和证书";
impl Remote {
    #[cfg(target_os = "macos")]
    pub fn pair_credentials(&self, address: &str) -> Result<(String, String), String> {
        let guard = self.0.lock().map_err(|_| ERROR)?;
        let c = guard
            .as_ref()
            .filter(|c| c.origin == address)
            .ok_or(ERROR)?;
        Ok((c.origin.clone(), c.token.clone()))
    }

    /// A connection made elsewhere, such as to a paired Mac with a pinned
    /// certificate. Replaces any current connection.
    #[cfg(target_os = "ios")]
    pub fn install(&self, origin: String, token: String, client: Client) -> Result<(), String> {
        *self.0.lock().map_err(|_| ERROR)? = Some(Connection {
            space: "primary".into(),
            origin,
            token,
            client,
        });
        Ok(())
    }

    // Pin a playing stream to the authenticated connection it started on.
    pub fn snapshot(&self, origin: &str) -> Result<Self, String> {
        let conn = self
            .0
            .lock()
            .map_err(|_| ERROR)?
            .clone()
            .filter(|c| c.origin == origin)
            .ok_or(ERROR)?;
        Ok(Self(Mutex::new(Some(conn))))
    }

    // The WebView gets only the selected track's opaque ID and size. The
    // bearer never goes in a media URL or through the JS audio element.
    pub fn audio(
        &self,
        req: tauri::http::Request<Vec<u8>>,
    ) -> omni_core::Result<tauri::http::Response<Vec<u8>>> {
        use std::io::Read;
        use tauri::http::{header, Method, Response};
        let (id, len) = req
            .uri()
            .path()
            .strip_prefix("/remote-")
            .and_then(|x| x.split_once('-'))
            .ok_or(ERROR)?;
        let size = len.parse::<u64>()?;
        if !omni_core::media::valid_id(id)
            || !(1..=16_u64 << 30).contains(&size)
            || !matches!(*req.method(), Method::GET | Method::HEAD)
        {
            return Err(ERROR.into());
        }
        let client = self.0.lock().map_err(|_| ERROR)?.clone().ok_or(ERROR)?;
        let (start, end) = match req.headers().get(header::RANGE) {
            Some(v) => crate::playback::range(v.to_str()?, size).ok_or(ERROR)?,
            None => (0, size - 1),
        };
        let end = end.min(start + 2 * 1024 * 1024 - 1);
        let res = client
            .client
            .get(format!("{}/api/v1/media/{id}", client.origin))
            .bearer_auth(client.token)
            .header("x-omni-space", &client.space)
            .header(header::RANGE, format!("bytes={start}-{end}"))
            .timeout(Duration::from_secs(20))
            .send()?;
        let range = format!("bytes {start}-{end}/{size}");
        if res.status().as_u16() != 206
            || res
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|s| s.to_str().ok())
                != Some(&range)
        {
            return Err(ERROR.into());
        }
        let mime = res
            .headers()
            .get(header::CONTENT_TYPE)
            .ok_or(ERROR)?
            .clone();
        let kind = mime.to_str()?;
        if !kind.starts_with("audio/") && !kind.starts_with("video/") {
            return Err(ERROR.into());
        }
        let mut body = vec![];
        let head = req.method() == Method::HEAD;
        if !head {
            res.take(end - start + 2).read_to_end(&mut body)?;
            if body.len() as u64 != end - start + 1 {
                return Err(ERROR.into());
            }
        }
        let mut builder = Response::builder()
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "no-store");
        if head && req.headers().get(header::RANGE).is_none() {
            return Ok(builder.header(header::CONTENT_LENGTH, size).body(body)?);
        }
        if end + 1 != size || start != 0 || req.headers().contains_key(header::RANGE) {
            builder = builder.status(206).header(header::CONTENT_RANGE, range)
        }
        Ok(builder
            .header(header::CONTENT_LENGTH, end - start + 1)
            .body(body)?)
    }

    pub fn run(&self, kind: &str, mut req: Value) -> Result<Value, String> {
        match kind {
            "status" => {
                return Ok(json!(self
                    .0
                    .lock()
                    .map_err(|_| ERROR)?
                    .as_ref()
                    .map(|c| &c.origin)))
            }
            "disconnect" => {
                self.0.lock().map_err(|_| ERROR)?.take();
                return Ok(Value::Null);
            }
            "connect" => {
                let origin = origin(req["address"].as_str().ok_or(ERROR)?)?;
                let token = req["token"].as_str().ok_or(ERROR)?.to_string();
                if !(32..=256).contains(&token.len())
                    || !token.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err("访问令牌格式无效".into());
                }
                let client = Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(Duration::from_secs(300))
                    .build()
                    .map_err(|_| ERROR)?;
                let response = client
                    .get(format!("{origin}/api/v1/info"))
                    .bearer_auth(&token)
                    .timeout(Duration::from_secs(15))
                    .send()
                    .map_err(|_| ERROR)?;
                let info = checked(response)?.json::<Value>().map_err(|_| ERROR)?;
                if info["service"] != "omni" || info["mediaApi"] != 1 {
                    return Err("请将自部署服务端更新到 0.4 或更高版本".into());
                }
                *self.0.lock().map_err(|_| ERROR)? = Some(Connection {
                    space: "primary".into(),
                    origin: origin.clone(),
                    token,
                    client,
                });
                return Ok(json!(origin));
            }
            "select" => {
                let mut c = self.0.lock().map_err(|_| ERROR)?;
                let current = c.as_mut().ok_or(ERROR)?;
                let id = req["space"].as_str().ok_or(ERROR)?;
                if req["address"] != current.origin
                    || (id != "primary" && !omni_core::media::valid_id(id))
                {
                    return Err(ERROR.into());
                }
                current.space = id.into();
                return Ok(Value::Null);
            }
            "spaces" | "rpc" | "upload" | "download" | "privacy" => {}
            _ => return Err("无效操作".into()),
        }
        let c = self
            .0
            .lock()
            .map_err(|_| ERROR)?
            .clone()
            .ok_or("服务已断开，请重新连接")?;
        if req["address"] != c.origin
            || (!matches!(kind, "spaces" | "privacy")
                && req["space"].as_str().unwrap_or("primary") != c.space)
        {
            return Err("服务端已切换，请重新打开".into());
        }
        let call = req["call"].take();
        let post = c
            .client
            .post(format!("{}/api/v1/{kind}", c.origin))
            .header("x-omni-space", &c.space)
            .bearer_auth(&c.token);
        if kind == "upload" {
            let src = Path::new(req["local"].as_str().ok_or(ERROR)?);
            if !src.is_absolute() || !src.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("请选择可读的普通文件".into());
            }
            let form = multipart::Form::new()
                .text("request", call.to_string())
                .file("file", src)
                .map_err(|_| "无法读取所选文件")?;
            return checked(post.multipart(form).send().map_err(|_| ERROR)?)?
                .json()
                .map_err(|_| ERROR.to_owned());
        }
        let mut response = checked(post.json(&call).send().map_err(|_| ERROR)?)?;
        if kind == "download" {
            let dest = Path::new(req["local"].as_str().ok_or(ERROR)?);
            if !dest.is_absolute() {
                return Err("保存路径无效".into());
            }
            let parent = dest
                .parent()
                .ok_or(ERROR)?
                .canonicalize()
                .map_err(|_| "保存目录不可用")?;
            let mut tmp =
                tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法创建暂存文件")?;
            let size = response.content_length();
            let n = std::io::copy(&mut response, &mut tmp).map_err(|_| "传输中断")?;
            if n == 0 || size.is_some_and(|s| s != n) {
                return Err("传输不完整".into());
            }
            tmp.flush()
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| "写入失败")?;
            tmp.persist_noclobber(dest)
                .map_err(|_| "无法保存，请选择未使用的文件名")?;
            Ok(Value::Null)
        } else {
            response.json().map_err(|_| ERROR.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_never_travel_to_unapproved_origins() {
        for url in [
            "http://example.org",
            "http://localhost.example.org",
            "file:///",
            "https://u:p@example.org",
            "https://example.org/#a",
            "https://example.org/p",
            "https://example.org/?token=x",
        ] {
            assert!(origin(url).is_err())
        }
        assert_eq!(
            origin("http://127.0.0.1:8787/").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            origin("https://example.org").unwrap(),
            "https://example.org"
        );
    }
}
