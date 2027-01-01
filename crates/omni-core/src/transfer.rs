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
use std::path::Path;
use std::rc::Rc;
use std::sync::{atomic::Ordering, LazyLock};
use std::time::{Duration, Instant};
use tokio::task::{JoinSet, LocalSet};
use url::Url;

mod resume;

const NETWORK: &str = "镜像连接失败或超时";
const UNTRUSTED: &str = "镜像返回了未受信任的地址";
const TOO_LARGE: &str = "文件超出媒体库记录的大小";
const WRONG_SIZE: &str = "文件大小与媒体库不一致";
const WRONG_FILE: &str = "文件不完整或 MD5 与媒体库不符";
const ARCHIVE: &str = "压缩包校验失败";
const PAGE_LIMIT: usize = 400_000;
const IO_TIMEOUT: Duration = Duration::from_secs(12);
// Some mirrors take over 35 s to prepare a file before sending headers.
// Keep the shorter connection and body idle limits, and the job's total deadline.
const RESPONSE_WAIT: Duration = Duration::from_secs(90);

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

async fn get(url: Url, range: Option<(u64, u64)>) -> Result<Response> {
    let host = url.host_str().ok_or(UNTRUSTED)?;
    let answers = tokio::time::timeout(IO_TIMEOUT, tokio::net::lookup_host((host, 443)))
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
        .connect_timeout(IO_TIMEOUT)
        .build()
        .map_err(|_| NETWORK)?;
    let mut request = client
        .get(url)
        .header(header::USER_AGENT, "Mozilla/5.0")
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some((start, end)) = range {
        request = request.header(header::RANGE, format!("bytes={start}-{end}"));
    }
    Ok(request.send().await.map_err(|_| NETWORK)?)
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
    fetch: &impl AsyncFn(Url, Option<(u64, u64)>) -> Result<Response>,
    source: Option<resume::Source<'_>>,
) -> Result<(Url, Response, Option<resume::Part>)> {
    for _ in 0..5 {
        let part = source.as_ref().map(|s| s.part(&url)).transpose()?;
        let res = resume::request(&url, fetch, part.as_ref()).await?;
        match res.status().as_u16() {
            200 | 206 => return Ok((url, res, part)),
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

// reqwest's read_timeout would also interrupt the wait for response headers.
async fn read_chunk<T>(read: impl std::future::Future<Output = reqwest::Result<T>>) -> Result<T> {
    tokio::time::timeout(IO_TIMEOUT, read)
        .await
        .map_err(|_| NETWORK)?
        .map_err(|_| NETWORK.into())
}

async fn page(mut res: Response, first: &[u8]) -> Result<String> {
    let mut data = first[..first.len().min(PAGE_LIMIT)].to_vec();
    while data.len() < PAGE_LIMIT {
        let Some(bytes) = read_chunk(res.chunk()).await? else {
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
        end: u64,
    ) -> Result<Self> {
        if let Some(header) = res.headers().get(header::CONTENT_LENGTH) {
            require(
                header.to_str().ok().and_then(|s| s.parse::<u64>().ok())
                    == Some(end - self.received),
                WRONG_SIZE,
            )?;
        }
        self.push(first)?;
        loop {
            require(self.received <= end, WRONG_SIZE)?;
            let received = if self.size == total {
                self.received
            } else {
                (self.received as f64 * total as f64 / self.size as f64).round() as u64
            };
            bytes.set(received);
            let Some(chunk) = read_chunk(res.chunk()).await? else {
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
        .read_body(res, &[], bytes, size, length)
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

fn attachment(res: &Response) -> bool {
    res.headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("attachment"))
}

fn landing_page(res: &Response, first: &[u8]) -> bool {
    let prefix = first.trim_ascii_start();
    res.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("html"))
        || prefix
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"<html"))
        || prefix
            .get(..14)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"<!doctype html"))
}

#[cfg(test)]
async fn retrieve(
    route: &Value,
    md5: &str,
    size: u64,
    bytes: &Cell<u64>,
    fetch: &impl AsyncFn(Url) -> Result<Response>,
) -> Result<File> {
    retrieve_resumable(
        route,
        md5,
        size,
        bytes,
        &async |url, _| fetch(url).await,
        None,
    )
    .await
}

async fn retrieve_resumable(
    route: &Value,
    md5: &str,
    size: u64,
    bytes: &Cell<u64>,
    fetch: &impl AsyncFn(Url, Option<(u64, u64)>) -> Result<Response>,
    partial: Option<&Path>,
) -> Result<File> {
    require(size > 0, WRONG_SIZE)?;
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
    let source = |stage| partial.map(|dir| resume::Source::new(dir, route, md5, size, stage));
    let direct = if route.get("member").is_none() && route.get("gateway").is_none() {
        source("direct")
    } else {
        None
    };
    let (mut base, mut res, mut part) = response(url, &hosts, fetch, direct).await?;
    if route.get("member").is_some() {
        return member(res, route, md5, size, bytes).await;
    }
    let first = if let Some(gateway) = route["gateway"].as_str() {
        let html = page(res, &[]).await?;
        let link = format!("https://{gateway}/ipfs/{}", cid(&html, md5)?);
        let url = target(None, &link, &[gateway])?;
        (base, res, part) = response(url, &[gateway], fetch, source("ipfs")).await?;
        let first = read_chunk(res.chunk()).await?.unwrap_or_default();
        if landing_page(&res, &first) {
            // IPFS also serves genuine HTML books. Check the complete file as
            // before, but never retain an unverified web page as a prefix.
            part = None;
        }
        first
    } else {
        let mut second = false;
        loop {
            let first = read_chunk(res.chunk()).await?.unwrap_or_default();
            if !landing_page(&res, &first) {
                break first;
            }
            if second && attachment(&res) {
                part = None;
                break first;
            }
            require(!second, "镜像只返回了网页")?;
            let link = download_link(&page(res, &first).await?, md5)?;
            let url = target(Some(&base), &link, &hosts)?;
            (base, res, part) = response(url, &hosts, fetch, source("download")).await?;
            second = true;
        }
    };
    if let Some(part) = part {
        return part.receive(res, &first, bytes, md5, &base, fetch).await;
    }
    Output::<Md5>::new(size)?
        .read_body(res, &first, bytes, size, size)
        .await?
        .finish(md5, WRONG_FILE)
}

pub struct Limits {
    pub parallel: usize,
    pub timeout: u64,
}

struct Lane {
    source: usize,
    bytes: Rc<Cell<u64>>,
    last: u64,
    at: Instant,
    reason: Option<String>,
}

impl Lane {
    fn progress(&mut self, route: &Value, now: Instant) -> Value {
        let received = self.bytes.get();
        let speed = (received.saturating_sub(self.last) as f64
            / now.duration_since(self.at).as_secs_f64().max(0.001))
        .round() as u64;
        self.last = received;
        self.at = now;
        json!({"name":route["name"], "received":received, "speed":speed,
            "failed":self.reason.is_some(), "reason":self.reason})
    }
}

// An explicit shared CDN list is a scheduling hint only. Keep every route
// available for failover and never expand the per-route redirect allowlist.
fn group(route: &Value) -> Vec<&str> {
    if let Some(gateway) = route["gateway"].as_str() {
        return vec![gateway];
    }
    let mut hosts: Vec<_> = route["downloadHosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    hosts.sort_unstable();
    hosts.dedup();
    hosts
}

pub(super) fn transient(reason: &str) -> bool {
    matches!(
        reason,
        NETWORK
            | "镜像暂不可用"
            | "下载超时，请重试"
            | "镜像返回 HTTP 408"
            | "镜像返回 HTTP 429"
            | "镜像返回 HTTP 500"
            | "镜像返回 HTTP 502"
            | "镜像返回 HTTP 503"
            | "镜像返回 HTTP 504"
    )
}

pub(super) struct Job<'a> {
    pub md5: &'a str,
    pub size: u64,
    pub stop: Stop,
    pub report: Progress,
    pub store: Option<Store>,
}

impl Job<'_> {
    #[cfg(test)]
    fn run(
        self,
        sources: Vec<Value>,
        limits: Limits,
        fetch: impl AsyncFn(Url) -> Result<Response> + Clone + 'static,
    ) -> Result<(File, String)> {
        self.run_with(
            sources,
            limits,
            async move |url, _| fetch(url).await,
            None,
            |_, _| false,
        )
    }

    pub(super) fn download(
        self,
        sources: Vec<Value>,
        limits: Limits,
        partial: Option<&Path>,
        backup: impl FnMut(usize, bool) -> bool,
    ) -> Result<(File, String)> {
        self.run_with(sources, limits, get, partial, backup)
    }

    fn run_with(
        self,
        sources: Vec<Value>,
        limits: Limits,
        fetch: impl AsyncFn(Url, Option<(u64, u64)>) -> Result<Response> + Clone + 'static,
        partial: Option<&Path>,
        mut backup: impl FnMut(usize, bool) -> bool,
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
        let groups: Vec<_> = sources.iter().map(group).collect();
        let result = runtime.block_on(LocalSet::new().run_until(async {
            let mut running = JoinSet::new();
            let mut lanes: Vec<Lane> = Vec::new();
            let mut pending: Vec<_> = (0..sources.len()).collect();
            if let Some(dir) = partial {
                pending.sort_by_cached_key(|&i| {
                    std::cmp::Reverse(resume::saved_bytes(dir, &sources[i], self.md5, size))
                });
            }
            let mut error = "镜像暂不可用".to_owned();
            let mut next_report = Instant::now();
            let mut failures = 0;
            loop {
                check()?;
                // Search while other lanes are active, but never preempt a
                // running download or skip a genuinely independent destination.
                let independent = |&j: &usize| {
                    groups[j].is_empty() || !lanes.iter().any(|l| groups[l.source] == groups[j])
                };
                let exhausted = running.is_empty() && !pending.iter().any(independent);
                let switch = failures >= 2 && backup(failures, exhausted);
                while !switch && running.len() < limits.parallel.min(3) {
                    let Some(pos) = pending.iter().position(|&j| {
                        groups[j].is_empty()
                            || !lanes
                                .iter()
                                .any(|l| l.reason.is_none() && groups[l.source] == groups[j])
                    }) else {
                        break;
                    };
                    let source = pending.remove(pos);
                    let i = lanes.len();
                    let route = sources[source].clone();
                    let md5 = self.md5.to_owned();
                    let fetch = fetch.clone();
                    let check = check.clone();
                    let bytes = Rc::new(Cell::new(0));
                    let partial = partial.map(Path::to_owned);
                    lanes.push(Lane {
                        source,
                        bytes: bytes.clone(),
                        last: 0,
                        at: Instant::now(),
                        reason: None,
                    });
                    running.spawn_local(async move {
                        let _permit = SLOTS.acquire().await.expect("static download semaphore");
                        let start = Instant::now();
                        // Account for network bytes, not the locally rehashed prefix.
                        let reused = Cell::new(None);
                        let guarded = async |url, range: Option<(u64, u64)>| {
                            check()?;
                            let response = fetch(url, range).await?;
                            if response.status() == 200 {
                                reused.set(None);
                            } else if response.status() == 206 && reused.get().is_none() {
                                reused.set(range.map(|(start, _)| start));
                            }
                            Ok(response)
                        };
                        let result = retrieve_resumable(
                            &route,
                            &md5,
                            size,
                            &bytes,
                            &guarded,
                            partial.as_deref(),
                        )
                        .await;
                        (
                            i,
                            start.elapsed().as_secs_f64(),
                            reused.get().unwrap_or(0),
                            result,
                        )
                    });
                }
                let now = Instant::now();
                if now >= next_report {
                    let mirrors: Vec<_> = lanes
                        .iter_mut()
                        .map(|l| l.progress(&sources[l.source], now))
                        .collect();
                    (self.report)(json!({"total":size, "mirrors":mirrors}));
                    next_report = now + Duration::from_millis(500);
                    check()?;
                }
                if running.is_empty() {
                    return Err(error.into());
                }
                let wait = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(100));
                let Ok(Some(completed)) = tokio::time::timeout(wait, running.join_next()).await
                else {
                    continue;
                };
                check()?;
                let (i, elapsed, reused, result) = completed.map_err(|_| NETWORK)?;
                let route = &sources[lanes[i].source];
                match result {
                    Ok(file) => {
                        running.abort_all();
                        if let Some(store) = &self.store {
                            store.observe(route, true, elapsed, size.saturating_sub(reused), "");
                        }
                        return Ok((file, route["id"].as_str().unwrap_or_default().to_owned()));
                    }
                    Err(e) => {
                        let reason = e.to_string();
                        // A missing last file must not hide an earlier temporary outage.
                        if failures == 0 || transient(&reason) || !transient(&error) {
                            error = reason.clone();
                        }
                        if let Some(store) = &self.store {
                            store.observe(route, false, elapsed, size, &reason);
                        }
                        lanes[i].reason = Some(reason);
                        failures += 1;
                        next_report = Instant::now();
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
    .download(sources, limits, None, |_, _| false)
}

#[cfg(test)]
mod tests;
