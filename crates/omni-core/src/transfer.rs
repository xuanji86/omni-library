//! Only configured HTTPS sources can supply bytes. The first verified file wins.
use crate::downloads::{Progress, Stop};
use crate::mirror::Store;
use crate::{require, Result};
use md5::Md5;
use regex::Regex;
use reqwest::{header, Response};
use scraper::{Html, Selector};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::rc::Rc;
use std::sync::{atomic::Ordering, LazyLock};
use std::time::{Duration, Instant};
use tokio::task::{JoinSet, LocalSet};
use url::Url;

const NETWORK: &str = "镜像连接失败或超时";
const UNTRUSTED: &str = "镜像返回了未受信任的地址";
const TOO_LARGE: &str = "文件超出媒体库记录的大小";
const WRONG_SIZE: &str = "文件大小与媒体库不一致";
const WRONG_FILE: &str = "文件不完整或 MD5 与媒体库不符";
const ARCHIVE: &str = "压缩包校验失败";
const PAGE_LIMIT: usize = 400_000;

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !matches!(
            v4.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0, 0..=8 | 11..=255]
                | [192, 0, 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(v6) => {
            // Only global unicast. Exclude special-purpose, documentation and
            // 6to4 ranges, including IPv4 addresses reached via transition ranges.
            let [a, b, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

fn validate_host(host: &str) -> Result<()> {
    static HOST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*\.[a-zA-Z]{2,}$").unwrap());
    require(HOST.is_match(host), UNTRUSTED)
}

fn checked_addrs(addrs: impl Iterator<Item = SocketAddr>) -> Result<Vec<SocketAddr>> {
    let addrs: Vec<_> = addrs.collect();
    require(
        !addrs.is_empty() && addrs.iter().all(|a| public_ip(a.ip())),
        "镜像地址异常",
    )?;
    Ok(addrs)
}

// Pin the validated answers, retaining the hostname for TLS. A second DNS
// lookup or an automatic redirect could otherwise reach a private address.
pub fn pinned_client(host: &str, timeout: Duration) -> Result<reqwest::blocking::Client> {
    validate_host(host)?;
    let addrs = checked_addrs((host, 443).to_socket_addrs().map_err(|_| NETWORK)?)?;
    Ok(reqwest::blocking::Client::builder()
        .resolve_to_addrs(host, &addrs)
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .timeout(timeout)
        .build()
        .map_err(|_| NETWORK)?)
}

async fn get(url: Url) -> Result<Response> {
    let host = url.host_str().ok_or(UNTRUSTED)?;
    let timeout = Duration::from_secs(12);
    let answers = tokio::time::timeout(timeout, tokio::net::lookup_host((host, 443)))
        .await
        .map_err(|_| NETWORK)?
        .map_err(|_| NETWORK)?;
    let addrs = checked_addrs(answers)?;
    let client = reqwest::Client::builder()
        .resolve_to_addrs(host, &addrs)
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .build()
        .map_err(|_| NETWORK)?;
    Ok(client
        .get(url)
        .header(header::USER_AGENT, "Mozilla/5.0")
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| NETWORK)?)
}

fn target(base: Option<&Url>, link: &str, hosts: &[&str]) -> Result<Url> {
    require(
        !link.is_empty() && !link.chars().any(|c| c.is_control() || c == '\\'),
        UNTRUSTED,
    )?;
    // URL parsing normalizes away :443 and empty userinfo. Check the raw
    // authority too, so neither is accepted from a redirect or HTML link.
    let raw = link.trim();
    let rest = raw.strip_prefix("//").or_else(|| {
        raw.split_once("://")
            .and_then(|(prefix, value)| (!prefix.contains(['/', '?', '#'])).then_some(value))
    });
    if let Some(rest) = rest {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        validate_host(authority)?;
    }
    let url = Url::options()
        .base_url(base)
        .parse(link)
        .map_err(|_| UNTRUSTED)?;
    let host = url.host_str().ok_or(UNTRUSTED)?;
    validate_host(host)?;
    require(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && hosts.contains(&host),
        UNTRUSTED,
    )?;
    Ok(url)
}

async fn response(
    mut url: Url,
    hosts: &[&str],
    fetch: &impl AsyncFn(Url) -> Result<Response>,
) -> Result<(Url, Response)> {
    for _ in 0..5 {
        let res = fetch(url.clone()).await?;
        match res.status().as_u16() {
            200 => return Ok((url, res)),
            301 | 302 | 303 | 307 | 308 if res.headers().contains_key(header::LOCATION) => {
                let link = res.headers()[header::LOCATION]
                    .to_str()
                    .map_err(|_| UNTRUSTED)?;
                url = target(Some(&url), link, hosts)?;
            }
            status => return Err(format!("镜像返回 HTTP {status}").into()),
        }
    }
    Err("镜像重定向次数过多".into())
}

async fn page(mut res: Response, first: &[u8]) -> Result<String> {
    let mut data = first[..first.len().min(PAGE_LIMIT)].to_vec();
    while data.len() < PAGE_LIMIT {
        let Some(bytes) = res.chunk().await.map_err(|_| NETWORK)? else {
            break;
        };
        data.extend_from_slice(&bytes[..bytes.len().min(PAGE_LIMIT - data.len())]);
    }
    let text = String::from_utf8_lossy(&data);
    require(
        !text.to_ascii_lowercase().contains("welcome to nginx"),
        "镜像返回 nginx 欢迎页",
    )?;
    Ok(text.into_owned())
}

fn download_link(html: &str, md5: &str) -> Result<String> {
    let doc = Html::parse_document(html);
    for node in doc.select(&Selector::parse("a[href]").unwrap()) {
        let href = node.attr("href").unwrap_or_default();
        if href.is_empty() {
            continue;
        }
        let raw = href.split('#').next().unwrap_or_default();
        let (path, query) = raw.split_once('?').unwrap_or((raw, ""));
        let mut ids = url::form_urlencoded::parse(query.as_bytes())
            .filter(|(key, value)| key == "md5" && !value.is_empty());
        let id = ids.next();
        if id.as_ref().is_some_and(|(_, value)| value != md5) || ids.next().is_some() {
            continue;
        }
        if node.attr("download").is_some()
            || (path.rsplit('/').next() == Some("get.php") && id.is_some())
        {
            return Ok(href.to_owned());
        }
    }
    Err("此镜像未提供可直接下载的文件".into())
}

fn cid<'a>(html: &'a str, md5: &str) -> Result<&'a str> {
    static CID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"/ipfs/(baf[a-z2-7]{55,60}|Qm[1-9A-HJ-NP-Za-km-z]{44})\b").unwrap()
    });
    let mut ids = CID
        .captures_iter(html)
        .filter_map(|c| c.get(1).map(|m| m.as_str()));
    let error = "该文件没有可核对的 IPFS 标识";
    let id = ids.next().ok_or(error)?;
    require(
        html.to_ascii_lowercase().contains(md5) && ids.all(|other| other == id),
        error,
    )?;
    Ok(id)
}

struct Output<D> {
    file: File,
    size: u64,
    received: u64,
    hash: D,
}

impl<D: Digest> Output<D> {
    fn new(size: u64) -> Result<Self> {
        Ok(Self {
            file: tempfile::tempfile()?,
            size,
            received: 0,
            hash: D::new(),
        })
    }

    fn push(&mut self, bytes: &[u8]) -> Result<()> {
        require(bytes.len() as u64 <= self.size - self.received, TOO_LARGE)?;
        self.file.write_all(bytes)?;
        self.hash.update(bytes);
        self.received += bytes.len() as u64;
        Ok(())
    }

    fn finish(mut self, digest: &str, error: &str) -> Result<File> {
        require(
            self.received == self.size && crate::hex_digest(self.hash.finalize()) == digest,
            error,
        )?;
        self.file.rewind()?;
        Ok(self.file)
    }

    async fn read_body(
        mut self,
        mut res: Response,
        first: &[u8],
        bytes: &Cell<u64>,
        total: u64,
    ) -> Result<Self> {
        if let Some(header) = res.headers().get(header::CONTENT_LENGTH) {
            require(
                header.to_str().ok().and_then(|s| s.parse::<u64>().ok()) == Some(self.size),
                WRONG_SIZE,
            )?;
        }
        self.push(first)?;
        loop {
            let received = if self.size == total {
                self.received
            } else {
                (self.received as f64 * total as f64 / self.size as f64).round() as u64
            };
            bytes.set(received);
            let Some(chunk) = res.chunk().await.map_err(|_| NETWORK)? else {
                break;
            };
            self.push(&chunk)?;
            tokio::task::yield_now().await;
        }
        Ok(self)
    }
}

// Never extract paths from an archive. Verify the complete container before
// selecting one entry, then limit actual output even if the ZIP header lies.
async fn member(
    res: Response,
    route: &Value,
    md5: &str,
    size: u64,
    bytes: &Cell<u64>,
) -> Result<File> {
    let length = route["size"].as_u64().filter(|v| *v > 0).ok_or(ARCHIVE)?;
    let file = Output::<Sha256>::new(length)?
        .read_body(res, &[], bytes, size)
        .await?
        .finish(route["sha256"].as_str().ok_or(ARCHIVE)?, ARCHIVE)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| ARCHIVE)?;
    let mut entry = archive
        .by_name(route["member"].as_str().ok_or(ARCHIVE)?)
        .map_err(|_| ARCHIVE)?;
    require(entry.size() == size && !entry.encrypted(), WRONG_SIZE)?;
    let mut out = Output::<Md5>::new(size)?;
    let mut chunk = vec![0; 128 * 1024];
    loop {
        let n = entry.read(&mut chunk).map_err(|_| ARCHIVE)?;
        if n == 0 {
            break;
        }
        out.push(&chunk[..n])?;
        tokio::task::yield_now().await;
    }
    out.finish(md5, WRONG_FILE)
}

async fn retrieve(
    route: &Value,
    md5: &str,
    size: u64,
    bytes: &Cell<u64>,
    fetch: &impl AsyncFn(Url) -> Result<Response>,
) -> Result<File> {
    let raw = route["url"]
        .as_str()
        .ok_or(UNTRUSTED)?
        .replace("{md5}", md5);
    let initial = Url::parse(&raw).map_err(|_| UNTRUSTED)?;
    let mut hosts = vec![initial.host_str().ok_or(UNTRUSTED)?];
    if let Some(extra) = route["downloadHosts"].as_array() {
        hosts.extend(extra.iter().filter_map(Value::as_str));
    }
    let url = target(None, &raw, &hosts)?;
    let (base, mut res) = response(url, &hosts, fetch).await?;
    if route.get("member").is_some() {
        return member(res, route, md5, size, bytes).await;
    }
    let first = if let Some(gateway) = route["gateway"].as_str() {
        let html = page(res, &[]).await?;
        let link = format!("https://{gateway}/ipfs/{}", cid(&html, md5)?);
        let url = target(None, &link, &[gateway])?;
        (_, res) = response(url, &[gateway], fetch).await?;
        Default::default()
    } else {
        let mut second = false;
        loop {
            let first = res.chunk().await.map_err(|_| NETWORK)?.unwrap_or_default();
            let prefix = first.trim_ascii_start();
            let has = |key, value: &str| {
                res.headers()
                    .get(key)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| s.to_ascii_lowercase().contains(value))
            };
            let html = has(header::CONTENT_TYPE, "html")
                || prefix
                    .get(..5)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"<html"))
                || prefix
                    .get(..14)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"<!doctype html"));
            if !html || (second && has(header::CONTENT_DISPOSITION, "attachment")) {
                break first;
            }
            require(!second, "镜像只返回了网页")?;
            let link = download_link(&page(res, &first).await?, md5)?;
            let url = target(Some(&base), &link, &hosts)?;
            (_, res) = response(url, &hosts, fetch).await?;
            second = true;
        }
    };
    Output::<Md5>::new(size)?
        .read_body(res, &first, bytes, size)
        .await?
        .finish(md5, WRONG_FILE)
}

pub struct Limits {
    pub parallel: usize,
    pub timeout: u64,
}

struct Lane {
    bytes: Rc<Cell<u64>>,
    last: u64,
    at: Instant,
    failed: bool,
}

impl Lane {
    fn progress(&mut self, route: &Value, now: Instant) -> Value {
        let received = self.bytes.get();
        let speed = ((received - self.last) as f64
            / now.duration_since(self.at).as_secs_f64().max(0.001))
        .round() as u64;
        self.last = received;
        self.at = now;
        json!({"name":route["name"], "received":received, "speed":speed, "failed":self.failed})
    }
}

struct Job<'a> {
    md5: &'a str,
    size: u64,
    stop: Stop,
    report: Progress,
    store: Option<Store>,
}

impl Job<'_> {
    fn run(
        self,
        sources: Vec<Value>,
        limits: Limits,
        fetch: impl AsyncFn(Url) -> Result<Response> + Clone + 'static,
    ) -> Result<(File, String)> {
        // # lazy: 每项最多三路，含测速共九路。提限前核对出口带宽和临时盘空间。
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(9);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let deadline = Instant::now() + Duration::from_secs(limits.timeout);
        let check = move || -> Result<()> {
            require(!self.stop.load(Ordering::Acquire), "已取消")?;
            require(Instant::now() < deadline, "下载超时，请重试")
        };
        let size = self.size;
        let result = runtime.block_on(LocalSet::new().run_until(async {
            let mut running = JoinSet::new();
            let mut lanes = Vec::new();
            let mut error = "镜像暂不可用".to_owned();
            let mut next_report = Instant::now();
            loop {
                check()?;
                while running.len() < limits.parallel.min(3) && lanes.len() < sources.len() {
                    let i = lanes.len();
                    let route = sources[i].clone();
                    let md5 = self.md5.to_owned();
                    let fetch = fetch.clone();
                    let check = check.clone();
                    let bytes = Rc::new(Cell::new(0));
                    lanes.push(Lane {
                        bytes: bytes.clone(),
                        last: 0,
                        at: Instant::now(),
                        failed: false,
                    });
                    running.spawn_local(async move {
                        let _permit = SLOTS.acquire().await.expect("static download semaphore");
                        let start = Instant::now();
                        let guarded = async |url| {
                            check()?;
                            fetch(url).await
                        };
                        let result = retrieve(&route, &md5, size, &bytes, &guarded).await;
                        (i, start.elapsed().as_secs_f64(), result)
                    });
                }
                if running.is_empty() {
                    return Err(error.into());
                }
                let now = Instant::now();
                if now >= next_report {
                    let mirrors: Vec<_> = lanes
                        .iter_mut()
                        .zip(&sources)
                        .map(|(l, r)| l.progress(r, now))
                        .collect();
                    (self.report)(json!({"total":size, "mirrors":mirrors}));
                    next_report = now + Duration::from_millis(500);
                    check()?;
                }
                let wait = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(100));
                let Ok(Some(completed)) = tokio::time::timeout(wait, running.join_next()).await
                else {
                    continue;
                };
                // Dropping the set on cancellation or success aborts all other
                // transfers. A stopped lane must not affect reliability metrics.
                check()?;
                let (i, elapsed, result) = completed.map_err(|_| NETWORK)?;
                let route = &sources[i];
                match result {
                    Ok(file) => {
                        running.abort_all();
                        if let Some(store) = &self.store {
                            store.observe(route, true, elapsed, size, "");
                        }
                        return Ok((file, route["id"].as_str().unwrap_or_default().to_owned()));
                    }
                    Err(e) => {
                        lanes[i].failed = true;
                        error = e.to_string();
                        if let Some(store) = &self.store {
                            store.observe(route, false, elapsed, size, &error);
                        }
                    }
                }
            }
        }));
        // A platform DNS lookup can outlive its future. Never hold the queue
        // slot waiting for getaddrinfo when the user has already cancelled.
        runtime.shutdown_background();
        result
    }
}

pub fn race(
    sources: Vec<Value>,
    md5: &str,
    size: u64,
    limits: Limits,
    stop: Stop,
    report: Progress,
    store: Option<Store>,
) -> Result<(File, String)> {
    Job {
        md5,
        size,
        stop,
        report,
        store,
    }
    .run(sources, limits, get)
}

#[cfg(test)]
mod tests;
