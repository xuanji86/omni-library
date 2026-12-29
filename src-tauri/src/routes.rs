// A Mac's pinned certificate is its identity. Paths are only dial candidates.
use reqwest::blocking::{RequestBuilder, Response};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub struct Routes {
    alternatives: Vec<String>,
    last: Arc<Mutex<Option<(usize, Instant)>>>,
}

impl Routes {
    #[cfg(any(target_os = "ios", test))]
    pub fn new(alternatives: Vec<String>) -> Self {
        Self {
            alternatives,
            ..Self::default()
        }
    }
    #[cfg(any(target_os = "ios", all(test, target_os = "macos")))]
    pub fn prefer(&self, url: &str) {
        if let Some(i) = self.alternatives.iter().position(|u| u == url) {
            *self.last.lock().unwrap() = Some((i, Instant::now()));
        }
    }
    pub fn paired(&self) -> bool {
        !self.alternatives.is_empty()
    }

    pub fn send(
        &self,
        origin: &str,
        build: impl Fn(&str) -> Result<RequestBuilder, String>,
    ) -> Result<Response, String> {
        self.exchange(origin, build, false, false, |r| Ok(Some(r)))
    }

    // Only read-only calls can opt into retries after dispatch. None means
    // a truncated transport; protocol, permission and disk errors stop here.
    pub fn read<T>(
        &self,
        origin: &str,
        build: impl Fn(&str) -> Result<RequestBuilder, String>,
        consume: impl FnMut(Response) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        self.exchange(origin, build, true, false, consume)
    }

    /// `read` for one block of a playing stream. It starts on the route that
    /// last worked, however long ago. Away from home, trying the LAN again
    /// every 20 seconds is an audible gap.
    pub fn stream<T>(
        &self,
        origin: &str,
        build: impl Fn(&str) -> Result<RequestBuilder, String>,
        consume: impl FnMut(Response) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        self.exchange(origin, build, true, true, consume)
    }

    fn exchange<T>(
        &self,
        origin: &str,
        build: impl Fn(&str) -> Result<RequestBuilder, String>,
        retry: bool,
        sticky: bool,
        mut consume: impl FnMut(Response) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        let interrupted = "传输中断，请检查连接后重试";
        if self.alternatives.is_empty() {
            let response = build(origin)?
                .send()
                .map_err(|_| "无法连接服务端，请检查地址、网络和证书")?;
            return consume(response)?.ok_or_else(|| interrupted.into());
        }
        let last = self
            .last
            .lock()
            .unwrap()
            .filter(|(_, when)| sticky || when.elapsed() < Duration::from_secs(20))
            .map(|(i, _)| i)
            .unwrap_or(0);
        for i in std::iter::once(last).chain((0..self.alternatives.len()).filter(|i| *i != last)) {
            match build(&self.alternatives[i])?.send() {
                Ok(response) => {
                    let Some(result) = consume(response)? else {
                        continue;
                    };
                    // Continuous playback should not keep extending the fallback.
                    if last != i || i == 0 {
                        *self.last.lock().unwrap() = Some((i, Instant::now()));
                    }
                    return Ok(result);
                }
                // A request with an unknown result may already have committed.
                // Only replay explicitly read-only requests after dispatch.
                Err(e)
                    if e.is_connect()
                        || (retry && (e.is_timeout() || e.is_request() || e.is_body())) =>
                {
                    continue
                }
                Err(_) => return Err("传输中断，请检查连接后重试".into()),
            }
        }
        Err("无法连接这台 Mac，请检查共享、局域网或 Tailscale".into())
    }
}

// The caller supplies an unpublished temporary file. Always restart at
// byte zero so a short transfer cannot be spliced into a different response.
pub fn copy_body(
    mut response: Response,
    out: &mut std::fs::File,
    expected: Option<u64>,
) -> Result<Option<()>, String> {
    use std::io::{Read, Seek, Write};
    let size = response.content_length();
    if !response.status().is_success() || (expected.is_some() && expected != size) {
        return Err("文件不可用或大小已改变".into());
    }
    let disk = "写入暂存文件失败";
    out.set_len(0)
        .and_then(|_| out.rewind())
        .map_err(|_| disk)?;
    let mut buf = vec![0; 128 * 1024];
    let mut count = 0;
    loop {
        let Ok(n) = response.read(&mut buf) else {
            return Ok(None);
        };
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|_| disk)?;
        count += n as u64;
    }
    Ok((count > 0 && size.is_none_or(|v| v == count)).then_some(()))
}
pub fn json_body(r: Response) -> Result<Option<serde_json::Value>, String> {
    let Ok(bytes) = r.bytes() else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "服务端响应格式无效".into())
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
pub fn tail_host(s: &str) -> bool {
    if let Ok(ip) = s.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v) => u32::from(v) >> 22 == 0x64400000 >> 22,
            std::net::IpAddr::V6(v) => v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        };
    }
    (s.ends_with(".ts.net") || (!s.contains('.') && s.bytes().any(|c| c.is_ascii_alphabetic())))
        && matches!(url::Host::parse(s),Ok(url::Host::Domain(ref d)) if d==s)
        && s != "localhost"
        && dns(s)
}
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub fn dns(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
#[cfg(any(target_os = "ios", all(target_os = "macos", test)))]
pub fn base(host: &str, port: u16) -> String {
    // reqwest canonicalizes DNS names in response URLs; keep Bonjour's
    // mixed-case labels comparable without changing saved device names.
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.contains(':') {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    }
}

#[cfg(target_os = "macos")]
pub fn advertised() -> serde_json::Value {
    use serde_json::{json, Value};
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    let mut cached = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some((when, value)) = &*cached {
        if when.elapsed() < Duration::from_secs(60) {
            return value.clone();
        }
    }
    let lan = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| format!("{}.local", s.trim()))
        .filter(|s| dns(s));
    let mut hosts = Vec::new();
    for program in [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
    ] {
        let Ok(out) = std::process::Command::new(program)
            .env("TAILSCALE_BE_CLI", "1")
            .args(["status", "--json", "--peers=false"])
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let Ok(status) = serde_json::from_slice::<Value>(&out.stdout) else {
            continue;
        };
        if status["BackendState"] != "Running" {
            continue;
        }
        for host in status["TailscaleIPs"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(std::iter::once(&status["Self"]["DNSName"]))
            .filter_map(Value::as_str)
        {
            let h = host.trim_end_matches('.').to_ascii_lowercase();
            if tail_host(&h) && !hosts.contains(&h) {
                hosts.push(h);
            }
        }
        break;
    }
    let value = json!({"lan":lan,"hosts":hosts});
    *cached = Some((Instant::now(), value.clone()));
    value
}

#[cfg(any(target_os = "ios", all(target_os = "macos", test)))]
mod pairing {
    use super::*;
    use reqwest::blocking::Client;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    const ERROR: &str = "无法验证这台 Mac，请检查共享和 Tailscale 连接";
    pub const REVOKED: &str = "这台 Mac 已取消配对，请重新配对";

    #[derive(Clone, Serialize, Deserialize, PartialEq)]
    pub struct Pairing {
        pub fingerprint: String,
        pub name: String,
        pub cert: Vec<u8>,
        pub token: String,
        pub host: String,
        pub port: u16,
        #[serde(default)]
        pub tails: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub manual: Option<String>,
    }

    #[derive(Clone)]
    pub struct Attempt {
        pub mac: crate::bonjour::Found,
        pub cert: Vec<u8>,
        pub request: String,
        pub nonce: String,
    }
    impl Attempt {
        pub fn check(slot: &Option<Self>, reply: &Self) -> Result<(), String> {
            if slot
                .as_ref()
                .is_some_and(|a| a.request == reply.request && a.nonce == reply.nonce)
            {
                Ok(())
            } else {
                Err("配对已取消".into())
            }
        }
        pub fn cancel(slot: &mut Option<Self>, request: &Value) -> Option<Self> {
            if slot.as_ref().is_some_and(|a| a.request == *request) {
                slot.take()
            } else {
                None
            }
        }
    }
    pub fn manual(address: &str) -> Result<(String, u16), String> {
        let invalid = "请输入 Tailscale IP 或 MagicDNS 名称和端口";
        let address = address.trim();
        let (host, port) = address
            .strip_prefix("https://")
            .unwrap_or(address)
            .rsplit_once(':')
            .ok_or(invalid)?;
        let host = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host)
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if !tail_host(&host) {
            return Err(invalid.into());
        }
        Ok((
            host,
            port.parse()
                .ok()
                .filter(|p: &u16| *p >= 1024)
                .ok_or(invalid)?,
        ))
    }
    pub fn pinned(cert: &[u8]) -> Result<Client, String> {
        Client::builder()
            .no_proxy()
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_der(cert).map_err(|_| ERROR)?)
            .danger_accept_invalid_hostnames(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| ERROR.into())
    }
    impl Pairing {
        pub fn merge(&mut self, old: &Self, new: &Self, manual: bool) -> Result<bool, String> {
            if self.token != old.token
                || self.fingerprint != old.fingerprint
                || self.cert != old.cert
            {
                return Err("配对已更改，请重试".into());
            }
            if self == new || (!manual && self != old) {
                return Ok(false);
            }
            if manual && self.manual != old.manual {
                return Err("地址已被其他操作更新，请重试".into());
            }
            *self = new.clone();
            Ok(true)
        }
        pub fn routes(&self) -> Routes {
            let mut urls = vec![base(&self.host, self.port)];
            for host in self
                .manual
                .iter()
                .chain(&self.tails)
                .filter(|h| tail_host(h))
            {
                let url = base(host, self.port);
                if !urls.contains(&url) {
                    urls.push(url)
                }
            }
            // Older records contain only the Bonjour name. Its first label is
            // often also the MagicDNS short name. Trust only the saved certificate.
            if self.tails.is_empty() {
                let host = self.host.trim_end_matches('.').to_ascii_lowercase();
                if let Some(short) = host.strip_suffix(".local").filter(|s| tail_host(s)) {
                    urls.push(base(short, self.port))
                }
            }
            Routes::new(urls)
        }

        pub fn via(&self, url: &str) -> &'static str {
            if self
                .host
                .trim_end_matches('.')
                .to_ascii_lowercase()
                .ends_with(".local")
                && url == base(&self.host, self.port)
            {
                "局域网"
            } else {
                "Tailscale"
            }
        }

        pub fn probe(&self, client: &Client) -> Result<String, String> {
            let routes = self.routes();
            routes.read(
                "",
                |url| {
                    Ok(client
                        .get(format!("{url}/api/v1/info"))
                        .bearer_auth(&self.token)
                        .timeout(Duration::from_secs(6)))
                },
                |response| {
                    if response.status() == 401 {
                        return Err(REVOKED.into());
                    }
                    if !response.status().is_success() {
                        return Err(ERROR.into());
                    }
                    let url = response.url().origin().ascii_serialization();
                    let Some(data) = super::json_body(response)? else {
                        return Ok(None);
                    };
                    if data["service"] != "omni" || data["mediaApi"] != 1 {
                        return Err(ERROR.into());
                    }
                    Ok(Some(url))
                },
            )
        }

        pub fn learn(&mut self, client: &Client, url: &str) {
            let Ok(resp) = client
                .get(format!("{url}/api/v1/routes"))
                .bearer_auth(&self.token)
                .timeout(Duration::from_secs(3))
                .send()
            else {
                return;
            };
            if !resp.status().is_success() {
                return;
            }
            let Ok(data) = resp.json::<Value>() else {
                return;
            };
            let hosts: Vec<_> = data["hosts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| tail_host(s))
                .take(4)
                .map(String::from)
                .collect();
            if !hosts.is_empty() {
                self.tails = hosts
            }
            if tail_host(&self.host) {
                if !self.tails.contains(&self.host) {
                    self.tails.push(self.host.clone());
                }
                if let Some(lan) = data["lan"]
                    .as_str()
                    .filter(|s| s.ends_with(".local") && dns(s))
                {
                    self.host = lan.to_owned();
                }
            }
        }
    }
}
#[cfg(any(target_os = "ios", all(target_os = "macos", test)))]
pub use pairing::*;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        io::{Read, Write},
        net::TcpListener,
    };
    #[test]
    fn address_format_and_legacy_name() {
        for arg in [
            "https://evil.example:1234",
            "http://a:1234",
            "x@a.ts.net:5000",
            "localhost:5555",
            "x.ts.net/path:3333",
            "127.0.0.1:4444",
            "0x7f000001:1234",
            "100.128.0.1:2222",
            "100.63.255.255:2222",
        ] {
            assert!(manual(arg).is_err(), "{arg}");
        }
        for arg in [
            "100.64.0.1:1234",
            "100.127.255.254:9999",
            "example.mytail.ts.net:3333",
            "mac-studio:4567",
            "[fd7a:115c:a1e0::1]:5555",
        ] {
            assert!(manual(arg).is_ok(), "{arg}")
        }
        let p:Pairing=serde_json::from_value(serde_json::json!({"name":"A","host":"Mac-Studio.local","port":4567,"token":"dummy","cert":[],"fingerprint":"test"})).unwrap();
        assert_eq!(p.via("https://mac-studio.local:4567"), "局域网");
        assert_eq!(p.via("https://mac-studio:4567"), "Tailscale");
        assert_eq!(
            p.routes().alternatives,
            ["https://mac-studio.local:4567", "https://mac-studio:4567"]
        );
    }
    #[test]
    fn cancelled_attempt_cannot_commit_or_consume_another_attempt() {
        use crate::bonjour::Found;
        let a = Attempt {
            mac: Found {
                name: "QA".into(),
                host: "qa.local".into(),
                port: 4321,
                fingerprint: "A".into(),
            },
            cert: vec![1],
            request: "old".into(),
            nonce: "nonce".into(),
        };
        let mut slot = Some(a.clone());
        assert_eq!(
            Attempt::cancel(&mut slot, &serde_json::json!("old"))
                .unwrap()
                .mac
                .port,
            4321
        );
        assert!(Attempt::check(&slot, &a).is_err());
        let next = Attempt {
            request: "next".into(),
            ..a.clone()
        };
        slot = Some(next.clone());
        assert!(Attempt::check(&slot, &a).is_err());
        assert!(Attempt::cancel(&mut slot, &serde_json::json!("old")).is_none());
        assert!(Attempt::check(&slot, &next).is_ok());
        assert_eq!(next.cert, [1]);
    }
    #[test]
    fn manual_wins_in_both_orders_without_reviving_old_tokens() {
        let old:Pairing=serde_json::from_value(serde_json::json!({"name":"A","host":"a.local","port":4321,"token":"test","cert":[],"fingerprint":"A"})).unwrap();
        let mut auto = old.clone();
        auto.tails = vec!["100.64.0.2".into()];
        let mut chosen = old.clone();
        chosen.manual = Some("100.64.0.5".into());
        for first in [false, true] {
            let mut saved = old.clone();
            if first {
                assert!(saved.merge(&old, &auto, false).unwrap());
            }
            assert!(saved.merge(&old, &chosen, true).unwrap());
            assert!(!saved.merge(&old, &auto, false).unwrap());
            assert_eq!(saved.routes().alternatives[1], "https://100.64.0.5:4321");
            saved.token = "replacement".into();
            assert!(saved.merge(&old, &chosen, true).is_err());
        }
    }
    #[test]
    fn a_stream_stays_on_the_route_that_works() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.read(&mut [0; 1024]);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        let c = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let tried = std::cell::RefCell::new(vec![]);
        let build = |host: &str| {
            tried.borrow_mut().push(host.to_owned());
            Ok(c.get(host))
        };
        let lan = "http://127.0.0.1:0".to_owned();
        let away = Routes::new(vec![lan.clone(), url.clone()]);
        let long_ago = Instant::now() - Duration::from_secs(60);
        *away.last.lock().unwrap() = Some((1, long_ago));
        assert!(away.stream("", build, |_| Ok(Some(()))).is_ok());
        assert_eq!(tried.take(), std::slice::from_ref(&url));
        // Everything else still looks for the LAN again.
        assert!(away.read("", build, |_| Ok(Some(()))).is_ok());
        assert_eq!(tried.take(), [lan, url]);
    }
    #[test]
    fn lan_first_then_failover_no_replay_on_denial_or_lost_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            for status in ["200 OK", "401 Unauthorized", ""] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0; 1024];
                assert!(stream.read(&mut buf).unwrap() > 0);
                if !status.is_empty() {
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                }
            }
        });
        let c = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let attempts = Cell::new(0);
        let request = |host: &str| {
            attempts.set(attempts.get() + 1);
            Ok(c.post(host))
        };
        let bad = "http://127.0.0.1:0".to_owned();
        let lan = Routes::new(vec![url.clone(), bad.clone()]);
        assert_eq!(lan.send("", request).unwrap().status(), 200);
        assert_eq!(attempts.get(), 1);
        let fallback = Routes::new(vec![bad, url]);
        assert_eq!(fallback.send("", request).unwrap().status(), 401);
        assert_eq!(attempts.get(), 3);
        assert!(fallback.send("", request).is_err());
        assert_eq!(attempts.get(), 4);
        handle.join().unwrap();
    }
}
