//! The desktop keeps the bearer token in the Rust process only. No remote
//! page is loaded into the privileged WebView and we never follow redirects.
use crate::stream::{Block, Failure, Fetch, Link, Plays, Span, Want, PATIENCE};
pub(super) use omni_core::server_origin as origin;
use reqwest::blocking::{multipart, Client, Response};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

// WebKit probes bytes 0-1, 0-7, then 0-65535 and re-reads tags inside
// the same block. Keep only that authenticated block for this playback.
const PREFIX_BYTES: u64 = 64 * 1024;
struct Prefix {
    uri: tauri::http::Uri,
    received: Instant,
    mime: tauri::http::HeaderValue,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct Connection {
    prefix: Arc<Mutex<Option<Prefix>>>,
    space: String,
    origin: String,
    client: Client,
    routes: crate::routes::Routes,
    token: String,
}
#[derive(Default)]
pub struct Remote(Mutex<Option<Connection>>);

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
impl Connection {
    fn fetch(&self, id: &str, size: u64, span: Span) -> Result<Block, String> {
        self.attempt(id, size, span, Duration::from_secs(20), false)
            .map_err(|e| match e {
                Failure::Refused(e) | Failure::Link(e) => e,
            })
    }

    fn attempt(
        &self,
        id: &str,
        size: u64,
        Span { start, end, head }: Span,
        limit: Duration,
        stream: bool,
    ) -> Result<Block, Failure> {
        use std::io::Read;
        use tauri::http::header;
        let range = format!("bytes {start}-{end}/{size}");
        let refused = std::cell::Cell::new(false);
        let build = |origin: &str| {
            Ok(self
                .client
                .get(format!("{origin}/api/v1/media/{id}"))
                .bearer_auth(&self.token)
                .header("x-omni-space", &self.space)
                .header(header::RANGE, format!("bytes={start}-{end}"))
                .timeout(limit))
        };
        let consume = |res: Response| {
            // A gateway in front of a sleeping server answers 5xx.
            refused.set(!res.status().is_server_error());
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
            let kind = mime.to_str().map_err(|_| ERROR)?;
            if !kind.starts_with("audio/") && !kind.starts_with("video/") {
                return Err(ERROR.into());
            }
            let mut body = vec![];
            if !head
                && (res.take(end - start + 2).read_to_end(&mut body).is_err()
                    || body.len() as u64 != end - start + 1)
            {
                refused.set(false);
                return Ok(None);
            }
            Ok(Some((mime, body)))
        };
        let result = if stream {
            self.routes.stream(&self.origin, build, consume)
        } else {
            self.routes.read(&self.origin, build, consume)
        };
        result.map_err(|e| {
            if refused.get() {
                Failure::Refused(e)
            } else {
                Failure::Link(e)
            }
        })
    }
}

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
    #[cfg(any(target_os = "ios", all(test, target_os = "macos")))]
    pub fn install(
        &self,
        origin: String,
        token: String,
        client: Client,
        routes: crate::routes::Routes,
    ) -> Result<(), String> {
        routes.prefer(&origin);
        *self.0.lock().map_err(|_| ERROR)? = Some(Connection {
            prefix: Default::default(),
            space: "primary".into(),
            origin,
            routes,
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
        self.serve(req, 2 * 1024 * 1024, &|conn, id, size, span| {
            conn.fetch(id, size, span)
        })
    }

    /// `audio` for the WebView player, which cannot cope with a late block.
    pub fn stream(
        &self,
        req: tauri::http::Request<Vec<u8>>,
        plays: &Plays,
        notify: &dyn Fn(Link),
    ) -> omni_core::Result<tauri::http::Response<Vec<u8>>> {
        let Some(play) = play_id(req.uri()).map(str::to_owned) else {
            return self.audio(req);
        };
        let keep = keeps(req.uri());
        // Smaller blocks than the desktop decoder's still finish on a weak signal.
        self.serve(req, 512 * 1024, &|conn, id, size, span| {
            let (conn, id) = (conn.clone(), id.to_owned());
            let fetch: Fetch =
                Arc::new(move |span, limit| conn.attempt(&id, size, span, limit, true));
            let want = Want {
                play: &play,
                size,
                span,
                keep,
                notify,
            };
            plays.read(want, &fetch, PATIENCE)
        })
    }

    fn serve(
        &self,
        req: tauri::http::Request<Vec<u8>>,
        block: u64,
        fetch: &Fetcher,
    ) -> omni_core::Result<tauri::http::Response<Vec<u8>>> {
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
        let end = end.min(start + block - 1);
        let head = req.method() == Method::HEAD;
        let range = format!("bytes {start}-{end}/{size}");
        // The play ID is never sent to the server. Only play= and clip= may keep
        // a block in memory. Hidden libraries use watch= or no ID and always fetch.
        let startup = !head && keeps(req.uri());
        let cached = if startup {
            let mut slot = client.prefix.lock().map_err(|_| ERROR)?;
            let hit = slot
                .as_ref()
                .filter(|p| p.uri == *req.uri())
                .filter(|p| p.received.elapsed() < Duration::from_secs(3))
                .and_then(|p| {
                    p.bytes
                        .get(start as usize..=end as usize)
                        .map(|bytes| (p.mime.clone(), bytes.to_vec()))
                });
            if hit.is_none() {
                *slot = None;
            }
            hit
        } else {
            None
        };
        let (mime, body) = if let Some(hit) = cached {
            hit
        } else if startup && start == 0 && end == 1 && size > 2 {
            let (mime, bytes) = {
                let span = Span {
                    start: 0,
                    end: size.min(PREFIX_BYTES) - 1,
                    head: false,
                };
                fetch(&client, id, size, span)?
            };
            let probe = bytes[..2].to_vec();
            *client.prefix.lock().map_err(|_| ERROR)? = Some(Prefix {
                uri: req.uri().clone(),
                received: Instant::now(),
                mime: mime.clone(),
                bytes,
            });
            (mime, probe)
        } else {
            fetch(&client, id, size, Span { start, end, head })?
        };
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
            "paired_status" => {
                return Ok(json!(self
                    .0
                    .lock()
                    .map_err(|_| ERROR)?
                    .as_ref()
                    .is_some_and(|c| c.routes.paired())))
            }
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
                    prefix: Default::default(),
                    space: "primary".into(),
                    routes: Default::default(),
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
                current.prefix = Default::default();
                current.space = id.into();
                return Ok(Value::Null);
            }
            "spaces" | "rpc" | "upload" | "download" | "privacy" => {}
            _ => return Err("无效操作".into()),
        }
        let c = {
            let mut guard = self.0.lock().map_err(|_| ERROR)?;
            let current = guard.as_mut().ok_or("服务已断开，请重新连接")?;
            if kind == "privacy" && req["call"]["action"] == "lock" {
                current.prefix = Default::default();
            }
            current.clone()
        };
        if req["address"] != c.origin
            || (!matches!(kind, "spaces" | "privacy")
                && req["space"].as_str().unwrap_or("primary") != c.space)
        {
            return Err("服务端已切换，请重新打开".into());
        }
        let call = req["call"].take();
        let post = |origin: &str| {
            c.client
                .post(format!("{origin}/api/v1/{kind}"))
                .header("x-omni-space", &c.space)
                .bearer_auth(&c.token)
        };
        if kind == "upload" {
            let src = Path::new(req["local"].as_str().ok_or(ERROR)?);
            if !src.is_absolute() || !src.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("请选择可读的普通文件".into());
            }
            return checked(c.routes.send(&c.origin, |url| {
                let form = multipart::Form::new()
                    .text("request", call.to_string())
                    .file("file", src)
                    .map_err(|_| "无法读取所选文件")?;
                Ok(post(url).multipart(form))
            })?)?
            .json()
            .map_err(|_| ERROR.to_owned());
        }
        // A position is written every few seconds and only the last one counts.
        // Do not let one that hangs on a dead tunnel hold back the next.
        let position = call["op"] == "media" && call["args"]["action"] == "progress";
        let build = |url: &str| {
            let request = post(url).json(&call);
            Ok(if position {
                request.timeout(Duration::from_secs(15))
            } else {
                request
            })
        };
        let readonly = match kind {
            "spaces" => call["action"] == "list",
            "privacy" => call["action"] == "status",
            "rpc" => match call["op"].as_str() {
                Some("detail" | "cover" | "thumbnail") => true,
                Some("libraries") => matches!(
                    call["args"]["action"].as_str(),
                    Some("list" | "overview" | "browse")
                ),
                _ => false,
            },
            _ => false,
        };
        if readonly {
            return c
                .routes
                .read(&c.origin, build, |r| crate::routes::json_body(checked(r)?));
        }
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
            let mut copy = |r| crate::routes::copy_body(checked(r)?, tmp.as_file_mut(), None);
            if matches!(
                call["op"].as_str(),
                Some("media" | "book" | "ready" | "catalog" | "preferences_export" | "mirrors")
            ) {
                c.routes.read(&c.origin, build, copy)?;
            } else {
                // Publishing an index advances its sequence, even through /download.
                copy(c.routes.send(&c.origin, build)?)?.ok_or("传输不完整")?;
            }
            tmp.flush()
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| "写入失败")?;
            tmp.persist_noclobber(dest)
                .map_err(|_| "无法保存，请选择未使用的文件名")?;
            Ok(Value::Null)
        } else {
            checked(c.routes.send(&c.origin, build)?)?
                .json()
                .map_err(|_| ERROR.to_owned())
        }
    }
}

type Fetcher<'a> = dyn Fn(&Connection, &str, u64, Span) -> Result<Block, String> + 'a;

/// An audiobook, whose player listens to reports about the link.
fn play_id(uri: &tauri::http::Uri) -> Option<&str> {
    let query = uri.query()?;
    query
        .strip_prefix("play=")
        .or_else(|| query.strip_prefix("watch="))
        .filter(|v| (1..=43).contains(&v.len()))
}

fn keeps(uri: &tauri::http::Uri) -> bool {
    uri.query().is_some_and(|q| {
        q.strip_prefix("play=")
            .or_else(|| q.strip_prefix("clip="))
            .is_some_and(|v| (1..=43).contains(&v.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // A listener that answers, hangs or refuses per connection, in order.
    fn flaky(script: &'static [&'static str]) -> std::io::Result<Connection> {
        use std::{io::Read, net::TcpListener};
        let server = TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", server.local_addr()?);
        std::thread::spawn(move || {
            let mut hung = vec![];
            for step in script {
                let (mut stream, _) = server.accept().unwrap();
                let _ = stream.read(&mut [0; 2048]);
                match *step {
                    "hang" => hung.push(stream),
                    "" => {}
                    "good" => write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/12\r\nContent-Type: audio/mpeg\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngood").unwrap(),
                    code => write!(stream, "HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        });
        Ok(Connection {
            prefix: Default::default(),
            space: "primary".into(),
            origin,
            client: Client::builder().no_proxy().build().unwrap(),
            token: "testing".into(),
            routes: Default::default(),
        })
    }
    #[test]
    fn only_audiobooks_are_read_ahead_and_only_open_libraries_are_kept() {
        for (query, book, kept) in [
            ("?play=1", true, true),
            ("?watch=1", true, false),
            ("?clip=1", false, true),
            ("?clip=", false, false),
            ("", false, false),
        ] {
            let uri = format!("/remote-a-1{query}").parse().unwrap();
            assert_eq!(
                (play_id(&uri).is_some(), keeps(&uri)),
                (book, kept),
                "{query}"
            );
        }
    }
    #[test]
    fn only_a_real_answer_ends_the_retries() -> omni_core::Result<()> {
        let conn = flaky(&["good", "404", "502", "hang", ""])?;
        let attempt = || {
            let span = Span {
                start: 0,
                end: 3,
                head: false,
            };
            let id = "a".repeat(32);
            match conn.attempt(&id, 12, span, Duration::from_millis(200), true) {
                Ok((_, body)) => String::from_utf8(body).unwrap(),
                Err(Failure::Refused(_)) => "refused".into(),
                Err(Failure::Link(_)) => "link".into(),
            }
        };
        // A sleeping Mac behind a gateway answers 502.
        for expected in ["good", "refused", "link", "link", "link"] {
            assert_eq!(attempt(), expected);
        }
        Ok(())
    }
    #[test]
    fn truncated_read_retries_same_range_or_restarts_unpublished_file() -> omni_core::Result<()> {
        use std::{io::Read, net::TcpListener};
        let server = TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", server.local_addr()?);
        let worker = std::thread::spawn(move || {
            for (range, bytes) in [
                (true, "xx"),
                (true, "good"),
                (false, "old"),
                (false, "file"),
            ] {
                let (mut stream, _) = server.accept().unwrap();
                let mut data = Vec::new();
                let mut byte = [0; 1];
                while !data.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    data.push(byte[0]);
                }
                let request = String::from_utf8(data).unwrap().to_lowercase();
                let n = request
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap_or("0")
                    .parse()
                    .unwrap();
                stream.read_exact(&mut vec![0; n]).unwrap();
                let status = if range {
                    assert!(request.contains("range: bytes=4-7"));
                    "206 Partial Content\r\nContent-Range: bytes 4-7/12\r\nContent-Type: audio/flac"
                } else {
                    assert!(request.contains("/api/v1/download"));
                    "200 OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{bytes}"
                )
                .unwrap();
            }
        });
        let remote = Remote::default();
        let token = "a".repeat(64);
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        let other = origin.replace("127.0.0.1", "localhost");
        let routes = crate::routes::Routes::new(vec![origin.clone(), other]);
        *remote.0.lock().unwrap() = Some(Connection {
            prefix: Default::default(),
            space: "primary".into(),
            origin: origin.clone(),
            token,
            client,
            routes,
        });
        let id = "b".repeat(32);
        let audio = remote.audio(
            tauri::http::Request::builder()
                .uri(format!("/remote-{id}-12"))
                .header("Range", "bytes=4-7")
                .body(vec![])?,
        )?;
        assert_eq!(audio.body(), b"good");
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("测试.flac");
        remote.run(
            "download",
            json!({"address":origin,"call":{"op":"media","args":{"id":id}},"local":file}),
        )?;
        assert_eq!(std::fs::read(file)?, b"file");
        worker.join().unwrap();
        Ok(())
    }
    #[test]
    fn webkit_probes_only_reuse_the_same_authenticated_play() -> omni_core::Result<()> {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
        };
        use tauri::http::{header, Request};
        let server = TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", server.local_addr()?);
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let headers = BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase();
            assert!(headers.contains("authorization: bearer testing"));
            assert!(headers.contains("range: bytes=0-65535"));
            assert!(!headers.contains("play="));
            write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-65535/70000\r\nContent-Type: audio/mpeg\r\nContent-Length: 65536\r\nConnection: close\r\n\r\n").unwrap();
            stream
                .write_all(&[0, 1, 2, 3, 4, 5, 6, 7].repeat(8192))
                .unwrap();
        });
        let remote = Remote(Mutex::new(Some(Connection {
            prefix: Default::default(),
            space: "primary".into(),
            origin: origin.clone(),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()?,
            token: "testing".into(),
            routes: Default::default(),
        })));
        let request = |key: &str, range: &str| {
            Request::builder()
                .uri(format!("/remote-{}-70000{key}", "a".repeat(32)))
                .header(header::RANGE, range)
                .body(vec![])
                .unwrap()
        };
        let read = |key: &str, range: &str| remote.audio(request(key, range));
        let probe = read("?play=1", "bytes=0-1")?;
        assert_eq!(probe.status(), 206);
        assert_eq!(probe.headers()[header::CONTENT_RANGE], "bytes 0-1/70000");
        assert_eq!(probe.headers()[header::CONTENT_LENGTH], "2");
        assert_eq!(probe.body(), &[0, 1]);
        // The server is now gone. Only probes fully inside this play can succeed.
        worker.join().unwrap();
        assert_eq!(read("?play=1", "bytes=0-65535")?.body().len(), 65536);
        let tag = read("?play=1", "bytes=10-13")?;
        assert_eq!(tag.headers()[header::CONTENT_RANGE], "bytes 10-13/70000");
        assert_eq!(tag.body(), &[2, 3, 4, 5]);
        assert!(read("", "bytes=0-7").is_err());
        let original = remote.snapshot(&origin)?;
        remote.run("select", json!({"address":origin,"space":"b".repeat(32)}))?;
        assert!(read("?play=1", "bytes=0-7").is_err());
        assert!(original.audio(request("?play=1", "bytes=0-7")).is_ok());
        assert!(original.audio(request("?play=2", "bytes=0-7")).is_err());
        Ok(())
    }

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
