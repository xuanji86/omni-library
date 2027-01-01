//! Ordinary mirrors only. Checkpoints store file bytes; never persist
//! temporary redirect URLs, signed keys, cookies or HTML landing pages.
use super::*;
use std::{fs, io::ErrorKind, path::PathBuf};

const CHUNK: u64 = 1024 * 1024;

fn prefix(route: &Value, md5: &str, size: u64) -> String {
    let key = json!([
        route["_signature"],
        route["id"],
        route["url"],
        route["gateway"],
        md5,
        size
    ]);
    crate::hex_digest(Sha256::digest(key.to_string()))
}

pub(super) fn saved_bytes(dir: &Path, route: &Value, md5: &str, size: u64) -> u64 {
    if crate::paths::check_link(dir).is_err() {
        return 0;
    }
    let prefix = prefix(route, md5, size);
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|e| fs::symlink_metadata(e.path()).ok())
        .filter(|m| m.is_file() && m.len() < size)
        .map(|m| m.len())
        .max()
        .unwrap_or(0)
}

pub(super) struct Source<'a> {
    dir: &'a Path,
    prefix: String,
    stage: &'static str,
    size: u64,
    retry: bool,
}

impl<'a> Source<'a> {
    pub(super) fn new(
        dir: &'a Path,
        route: &Value,
        md5: &str,
        size: u64,
        stage: &'static str,
    ) -> Self {
        Self {
            dir,
            prefix: prefix(route, md5, size),
            stage,
            size,
            retry: route["_retry"] == true,
        }
    }

    pub(super) fn part(&self, url: &Url) -> Result<Part> {
        // Keep the landing page separate from a same-host download. A new
        // signed link to the same file can have a different path and query.
        crate::paths::check_link(self.dir)?;
        let host = url.host_str().ok_or(UNTRUSTED)?;
        let scope = crate::hex_digest(Sha256::digest(format!("{}/{host}", self.stage)));
        let path = self.dir.join(format!("{}-{scope}", self.prefix));
        crate::paths::check_link(&path)?;
        let mut bounded = self.retry;
        let offset = match fs::symlink_metadata(&path) {
            Ok(meta) => {
                require(meta.is_file(), UNTRUSTED)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    require(meta.nlink() == 1, UNTRUSTED)?;
                }
                if meta.len() >= self.size {
                    fs::remove_file(&path)?;
                    0
                } else {
                    bounded = true;
                    meta.len()
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        Ok(Part {
            path,
            offset,
            size: self.size,
            bounded,
        })
    }
}

pub(super) struct Part {
    path: PathBuf,
    offset: u64,
    size: u64,
    bounded: bool,
}

pub(super) async fn request(
    url: &Url,
    fetch: &impl AsyncFn(Url, Option<(u64, u64)>) -> Result<Response>,
    part: Option<&Part>,
) -> Result<Response> {
    let mut range = part.filter(|p| p.bounded).map(|p| (p.offset, p.end() - 1));
    loop {
        let res = tokio::time::timeout(RESPONSE_WAIT, fetch(url.clone(), range))
            .await
            .map_err(|_| NETWORK)??;
        match res.status().as_u16() {
            416 if range.is_some() => {
                // At most one full retry, even if the server rejects every Range.
                if let Some(p) = part {
                    p.remove()?;
                }
                range = None;
                continue;
            }
            206 if range.is_some() && landing_page(&res, &[]) => {
                // A static landing page can itself implement HTTP ranges.
                range = None;
                continue;
            }
            200 | 206 => {
                let mut values = res.headers().get_all(header::CONTENT_RANGE).iter();
                let first = values.next();
                let valid = if res.status() == 206 {
                    range.zip(part).is_some_and(|((start, end), p)| {
                        let expected = format!("bytes {start}-{end}/{}", p.size);
                        first
                            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(expected.as_bytes()))
                            && values.next().is_none()
                    })
                } else {
                    first.is_none()
                };
                let identity = res
                    .headers()
                    .get_all(header::CONTENT_ENCODING)
                    .iter()
                    .all(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"));
                if !valid || !identity {
                    if let Some(p) = part {
                        p.remove()?;
                    }
                    return Err(WRONG_SIZE.into());
                }
            }
            502..=504 => {
                // An empty checkpoint asks the next attempt to request finite
                // ranges even when this upstream never returned its first byte.
                if let Some(p) = part.filter(|p| !p.bounded) {
                    let dir = p.path.parent().ok_or(UNTRUSTED)?;
                    crate::paths::check_link(dir)?;
                    if let Ok(empty) = tempfile::NamedTempFile::new_in(dir) {
                        let _ = empty.persist_noclobber(&p.path);
                    }
                }
            }
            _ => {}
        }
        return Ok(res);
    }
}

impl Part {
    fn end(&self) -> u64 {
        self.offset.saturating_add(CHUNK).min(self.size)
    }

    fn remove(&self) -> Result<()> {
        crate::paths::check_link(self.path.parent().ok_or(UNTRUSTED)?)?;
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    async fn open(&self, resume: bool) -> Result<Output<Md5>> {
        let dir = self.path.parent().ok_or(UNTRUSTED)?;
        crate::paths::check_link(dir)?;
        crate::paths::check_link(&self.path)?;
        // Never truncate or append to an existing inode. Rehash the prefix
        // into a private file and atomically replace the checkpoint first.
        let mut stage = tempfile::NamedTempFile::new_in(dir)?;
        let mut hash = Md5::new();
        let mut received = 0;
        if resume && self.offset > 0 {
            let mut old = File::open(&self.path)?;
            let meta = old.metadata()?;
            require(meta.is_file() && meta.len() == self.offset, WRONG_SIZE)?;
            let mut buf = vec![0; 128 * 1024];
            while received < self.offset {
                let n = (self.offset - received).min(buf.len() as u64) as usize;
                old.read_exact(&mut buf[..n])?;
                stage.write_all(&buf[..n])?;
                hash.update(&buf[..n]);
                received += n as u64;
                tokio::task::yield_now().await;
            }
        }
        crate::paths::check_link(dir)?;
        let file = stage.persist(&self.path)?;
        Ok(Output {
            file,
            hash,
            received,
            size: self.size,
        })
    }

    pub(super) async fn receive(
        mut self,
        mut res: Response,
        mut first: &[u8],
        bytes: &Cell<u64>,
        md5: &str,
        url: &Url,
        fetch: &impl AsyncFn(Url, Option<(u64, u64)>) -> Result<Response>,
    ) -> Result<File> {
        let mut out = self.open(res.status() == 206).await?;
        loop {
            let end = if res.status() == 206 {
                self.end()
            } else {
                self.size
            };
            out = match out.read_body(res, first, bytes, self.size, end).await {
                Ok(out) if out.received == end => out,
                Ok(_) => return Err(NETWORK.into()),
                Err(e) if e.to_string() == NETWORK => return Err(e),
                Err(e) => {
                    self.remove()?;
                    return Err(e);
                }
            };
            if end == self.size {
                self.remove()?;
                return out.finish(md5, WRONG_FILE);
            }
            self.offset = end;
            first = &[];
            // Stay on the validated file URL. A changed redirect requires
            // a fresh, fully validated route on the next attempt.
            res = request(url, fetch, Some(&self)).await?;
            match res.status().as_u16() {
                206 => {}
                200 if !landing_page(&res, &[]) => out = self.open(false).await?,
                200 | 300..=399 => return Err(NETWORK.into()),
                status => return Err(format!("镜像返回 HTTP {status}").into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Response as Http;

    const MD: &str = "900150983cd24fb0d6963f7d28e17f72";

    fn route() -> Value {
        json!({"id":"source","url":"https://books.example.org/{md5}","downloadHosts":["cdn.example.org"]})
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    fn slice(range: &str, data: &'static str) -> Response {
        Http::builder()
            .status(206)
            .header(header::CONTENT_RANGE, range)
            .body(data)
            .unwrap()
            .into()
    }

    #[test]
    fn signed_link_refresh_rehashes_the_same_hosts_prefix_only() -> Result<()> {
        let dir = crate::test_home()?;
        let route = route();
        let run = |signed: &'static str, resume| {
            rt().block_on(retrieve_resumable(&route, MD, 3, &Cell::new(0), &async |url: Url, range| {
                if url.host_str() == Some("books.example.org") {
                    assert_eq!(range, None);
                    return Ok(Http::new(format!(r#"<html><a download href="https://cdn.example.org/file?key={signed}">Get</a>"#)).into());
                }
                assert_eq!(url.host_str(), Some("cdn.example.org"));
                if resume {
                    assert_eq!(range, Some((2, 2)));
                    return Ok(slice("bytes 2-2/3", "c"));
                }
                assert_eq!(range, None);
                Ok(Http::new("ab").into())
            }, Some(dir.path())))
        };
        assert_eq!(run("first-secret", false).unwrap_err().to_string(), NETWORK);
        let path = fs::read_dir(dir.path())?.next().unwrap()?.path();
        assert!(!path.to_string_lossy().contains("first-secret"));
        assert_eq!(fs::read(path)?, b"ab");
        assert_eq!(saved_bytes(dir.path(), &route, MD, 3), 2);
        let mut other = route.clone();
        other["id"] = json!("other");
        assert_eq!(saved_bytes(dir.path(), &other, MD, 3), 0);
        let mut file = run("next-secret", true)?;
        let mut all = Vec::new();
        file.read_to_end(&mut all)?;
        assert_eq!(all, b"abc");
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn gateway_failure_uses_finite_ranges_then_validates_whole_file() -> Result<()> {
        let dir = crate::test_home()?;
        let size = CHUNK + 7;
        let mut data = vec![b'X'; size as usize];
        data[CHUNK as usize..].fill(b'Y');
        let md = crate::hex_digest(Md5::digest(&data));
        let route = route();
        let path = Some(dir.path());
        let bytes = Cell::new(0);
        let err = rt()
            .block_on(retrieve_resumable(
                &route,
                &md,
                size,
                &bytes,
                &async |_, range| {
                    assert_eq!(range, None);
                    Ok(Http::builder()
                        .status(504)
                        .body("private error")
                        .unwrap()
                        .into())
                },
                path,
            ))
            .unwrap_err();
        assert_eq!(err.to_string(), "镜像返回 HTTP 504");
        assert_eq!(saved_bytes(dir.path(), &route, &md, size), 0);
        let calls = Cell::new(0);
        rt().block_on(retrieve_resumable(
            &route,
            &md,
            size,
            &bytes,
            &async |_, range| {
                let (a, b) = range.unwrap();
                assert_eq!(
                    (a, b),
                    if calls.get() == 0 {
                        (0, CHUNK - 1)
                    } else {
                        (CHUNK, size - 1)
                    }
                );
                calls.set(calls.get() + 1);
                Ok(Http::builder()
                    .status(206)
                    .header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{size}"))
                    .header(header::CONTENT_LENGTH, b - a + 1)
                    .body(data[a as usize..=b as usize].to_vec())
                    .unwrap()
                    .into())
            },
            path,
        ))?;
        assert_eq!(bytes.get(), size);
        assert_eq!(calls.get(), 2);
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn range_ignored_or_unsatisfiable_restarts_from_zero() -> Result<()> {
        let dir = crate::test_home()?;
        for status in [200, 416] {
            let route = route();
            let part = Source::new(dir.path(), &route, MD, 3, "direct")
                .part(&Url::parse("https://books.example.org/book")?)?;
            fs::write(&part.path, "x")?;
            let calls = Cell::new(0);
            rt().block_on(retrieve_resumable(
                &route,
                MD,
                3,
                &Cell::new(0),
                &async |_, range| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 1 {
                        assert_eq!(range, Some((1, 2)));
                        if status == 416 {
                            return Ok(Http::builder()
                                .status(416)
                                .body("out of range")
                                .unwrap()
                                .into());
                        }
                    } else {
                        assert_eq!(range, None);
                    }
                    Ok(Http::new("abc").into())
                },
                Some(dir.path()),
            ))?;
            assert_eq!(calls.get(), if status == 416 { 2 } else { 1 });
            assert!(!part.path.exists());
        }
        Ok(())
    }

    #[test]
    fn malformed_ranges_wrong_lengths_and_bad_digest_purge_prefix() -> Result<()> {
        let dir = crate::test_home()?;
        let mut route = route();
        route["_retry"] = json!(true);
        for (header, len, body, error) in [
            ("bytes 1-2/3", 2, "bc", WRONG_SIZE),
            ("bytes 0-2/4", 3, "abc", WRONG_SIZE),
            ("bytes 0-2/*", 3, "abc", WRONG_SIZE),
            ("bytes 0-3/3", 3, "abc", WRONG_SIZE),
            ("bytes 0-2/3", 2, "ab", WRONG_SIZE),
            ("bytes 0-2/3", 3, "bad", WRONG_FILE),
        ] {
            let err = rt()
                .block_on(retrieve_resumable(
                    &route,
                    MD,
                    3,
                    &Cell::new(0),
                    &async |_, range| {
                        assert_eq!(range, Some((0, 2)));
                        Ok(Http::builder()
                            .status(206)
                            .header(header::CONTENT_RANGE, header)
                            .header(header::CONTENT_LENGTH, len)
                            .body(body)
                            .unwrap()
                            .into())
                    },
                    Some(dir.path()),
                ))
                .unwrap_err();
            assert_eq!(err.to_string(), error);
            assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_checkpoint_never_reaches_the_network_or_mutates_another_file() -> Result<()> {
        let dir = crate::test_home()?;
        let route = route();
        let part = Source::new(dir.path(), &route, MD, 3, "direct")
            .part(&Url::parse("https://books.example.org/book")?)?;
        let innocent = dir.path().join("unrelated");
        fs::write(&innocent, "a")?;
        for symlink in [true, false] {
            if symlink {
                std::os::unix::fs::symlink(&innocent, &part.path)?;
            } else {
                fs::hard_link(&innocent, &part.path)?;
            }
            assert!(rt()
                .block_on(retrieve_resumable(
                    &route,
                    MD,
                    3,
                    &Cell::new(0),
                    &async |_, _| panic!("unexpected request"),
                    Some(dir.path())
                ))
                .is_err());
            assert_eq!(fs::read(&innocent)?, b"a");
            fs::remove_file(&part.path)?;
        }
        Ok(())
    }
    #[test]
    fn ipfs_revalidates_metadata_and_prioritizes_the_partial_lane() -> Result<()> {
        let dir = crate::test_home()?;
        let mut gateway = route();
        gateway["gateway"] = json!("gateway.example.org");
        gateway.as_object_mut().unwrap().remove("downloadHosts");
        let cid = format!("bafy{}", "a".repeat(58));
        let metadata = format!("{MD} /ipfs/{cid}");
        let attempt = |retry| {
            Job {
                md5: MD,
                size: 3,
                stop: Default::default(),
                report: std::sync::Arc::new(|_| {}),
                store: None,
            }
            .run_with(
                vec![
                    json!({"url":"https://other.example.org/file","id":"other"}),
                    gateway.clone(),
                ],
                Limits {
                    parallel: 1,
                    timeout: 2,
                },
                {
                    let metadata = metadata.clone();
                    async move |url: Url, range| match url.host_str().unwrap() {
                        "books.example.org" => {
                            assert!(range.is_none());
                            Ok(Http::new(metadata.clone()).into())
                        }
                        "gateway.example.org" if retry => {
                            assert_eq!(range, Some((2, 2)));
                            Ok(slice("bytes 2-2/3", "c"))
                        }
                        "gateway.example.org" => Ok(Http::new("ab").into()),
                        _ => {
                            assert!(!retry, "unfinished gateway should take precedence");
                            Err(NETWORK.into())
                        }
                    }
                },
                Some(dir.path()),
                |_, _| false,
            )
        };
        assert_eq!(attempt(false).unwrap_err().to_string(), NETWORK);
        assert_eq!(saved_bytes(dir.path(), &gateway, MD, 3), 2);
        assert_eq!(attempt(true)?.1, "source");
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn second_slice_interruption_survives_reopen_without_replaying_the_first() -> Result<()> {
        let dir = crate::test_home()?;
        let mut src = route();
        src["_retry"] = json!(true);
        let data = vec![b'x'; CHUNK as usize + 1];
        let digest = crate::hex_digest(Md5::digest(&data));
        let n = data.len() as u64;
        let start = Cell::new(false);
        let run = |resuming: bool| {
            rt().block_on(retrieve_resumable(
                &src,
                &digest,
                n,
                &Cell::new(0),
                &async |_, range| {
                    let (a, b) = range.unwrap();
                    if a == 0 {
                        assert!(!resuming && !start.replace(true));
                    } else {
                        assert_eq!((a, b), (CHUNK, CHUNK));
                        if !resuming {
                            return Err(NETWORK.into());
                        }
                    }
                    Ok(Http::builder()
                        .status(206)
                        .header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{n}"))
                        .body(data[a as usize..=b as usize].to_vec())
                        .unwrap()
                        .into())
                },
                Some(dir.path()),
            ))
        };
        assert_eq!(run(false).unwrap_err().to_string(), NETWORK);
        assert_eq!(saved_bytes(dir.path(), &src, &digest, n), CHUNK);
        run(true)?;
        assert_eq!(saved_bytes(dir.path(), &src, &digest, n), 0);
        Ok(())
    }
}
