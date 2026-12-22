//! Desktop download jobs. A live task owns a single cancellation identity. Completed
//! files move to the restart-safe SQLite pickup table only after verification.
use crate::{
    importer::DOWNLOAD_FORMATS, mirror::Store, open_db, provider::Provider, require, ro, transfer,
    Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

pub type Progress = Arc<dyn Fn(Value) + Send + Sync>;
pub type Stop = Arc<AtomicBool>;
#[derive(Debug)]
pub enum Outcome {
    Ready {
        // Elapsed time belongs to the winning source, excluding any failed mirror race.
        started: Instant,
        file: File,
        name: String,
        size: u64,
        source: String,
    },
    Review(Vec<Value>),
}
pub type Fallback = Box<dyn FnOnce(Stop, Progress, u64) -> Result<Outcome> + Send>;

const TTL: f64 = 24. * 3600.;
// lazy: 3 active transfers, 32 jobs in flight. Recheck disk and lane budgets before increasing.
const WORKERS: usize = 3;
const LIMIT: usize = 32;
const INVALID: &str = "下载参数无效";
const EXPIRED: &str = "文件已过期，请重新下载";

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn is_token(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn filename(title: &str, hash: &str, ext: &str) -> String {
    let mut title = title
        .split(|c: char| {
            c.is_whitespace()
                || c.is_control()
                || "/\\:*?\"<>|".contains(c)
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    title.truncate(title.floor_char_boundary(175));
    let base = title.trim_matches([' ', '.']);
    let base = if base.is_empty() { "Book" } else { base };
    format!(
        "{base} - {}.{ext}",
        hash.chars().take(8).collect::<String>()
    )
}

pub struct Downloads {
    queue: Arc<Queue>,
    store: Store,
    provider: Provider,
}

impl Downloads {
    pub(super) fn transferring(&self) -> bool {
        self.queue.pool.lock().map_or(true, |pool| {
            pool.jobs
                .values()
                .any(|job| matches!(job.status["state"].as_str(), Some("queued" | "running")))
        })
    }

    pub fn new(home: &Path) -> Result<Self> {
        let store = Store::new(home)?;
        let provider = Provider::new(home, &store.provider())?;
        Ok(Self {
            store,
            provider,
            queue: Queue::start(home)?,
        })
    }

    pub fn catalog_changed(&mut self) -> Result<()> {
        self.provider.catalog_changed()
    }

    pub fn dispatch(&mut self, op: &str, args: &Value) -> Result<Value> {
        require(args.is_object(), INVALID)?;
        match op {
            "mirrors" => {
                let view = self.store.dispatch(args)?;
                self.provider.sync(&self.store.provider())?;
                Ok(view)
            }
            "provider" => {
                if args["action"] == "configure" {
                    self.store.set_provider(&json!({
                        "host":args["host"],
                        "enabled":args["enabled"],
                        "fallback":args.get("fallback").unwrap_or(&Value::Bool(false))
                    }))?;
                    self.provider.sync(&self.store.provider())?;
                    self.provider.dispatch(&json!({}))
                } else {
                    self.provider.sync(&self.store.provider())?;
                    self.provider.dispatch(args)
                }
            }
            "enqueue" => self.enqueue(args),
            "jobs" => self.queue.jobs(args),
            "save_download" => save(&self.queue.home, args),
            _ => Err("未知下载操作".into()),
        }
    }

    fn enqueue(&mut self, args: &Value) -> Result<Value> {
        let id = match args.get("token") {
            Some(v) => v.as_str().ok_or(INVALID)?.to_owned(),
            None => crate::token(),
        };
        let timeout = args
            .get("timeout")
            .map_or(Some(180), Value::as_u64)
            .ok_or(INVALID)?;
        let parallel = args
            .get("parallel")
            .map_or(Some(3), Value::as_u64)
            .ok_or(INVALID)?;
        require(
            is_token(&id) && (1..=3).contains(&parallel) && (15..=1800).contains(&timeout),
            INVALID,
        )?;
        // Dispatch is serial; reserve capacity before consuming a one-shot provider ticket.
        self.queue.check_slot(&id)?;
        let run: Fallback = if let Some(ticket) = args.get("ticket") {
            let ticket = ticket.as_str().ok_or(INVALID)?;
            require(is_token(ticket) && args.get("md5").is_none(), INVALID)?;
            self.provider.manual(ticket)?
        } else {
            let md5 = args["md5"]
                .as_str()
                .filter(|v| is_token(v))
                .ok_or(INVALID)?
                .to_owned();
            let requested = args
                .get("mirror")
                .map_or(Some("auto"), Value::as_str)
                .ok_or(INVALID)?;
            let (title,ext,size) = ro(&self.queue.home.join("catalog-local.sqlite"))?
                .query_row("select w.书名,f.格式,f.大小 from files f join works w using(work_id)
                    where md5=?1 and coalesce(f.损坏,'')!='Y' and coalesce(f.下架,'') not in ('no','del') and f.大小>0",
                    [&md5],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,u64>(2)?)))
                .optional()?.ok_or("媒体库中没有此文件或该版本不可下载")?;
            require(DOWNLOAD_FORMATS.contains(&ext.as_str()), "该版本不可下载")?;
            let name = filename(&title, &md5, &ext);
            let store = self.store.clone();
            let (sources, reason) = store.select(requested, &md5)?;
            let config = store.provider();
            self.provider.sync(&config)?;
            let fallback =
                if requested == "auto" && config["enabled"] == true && config["fallback"] == true {
                    self.provider.fallback(&md5)
                } else {
                    None
                };
            require(!sources.is_empty() || fallback.is_some(), reason)?;
            Box::new(move |stop, progress, timeout| {
                if !sources.is_empty() {
                    let started = Instant::now();
                    match transfer::race(
                        sources,
                        &md5,
                        size,
                        transfer::Limits {
                            parallel: parallel as usize,
                            timeout,
                        },
                        stop.clone(),
                        progress.clone(),
                        Some(store),
                    ) {
                        Ok((file, source)) => {
                            return Ok(Outcome::Ready {
                                started,
                                file,
                                name,
                                size,
                                source,
                            })
                        }
                        Err(e) if fallback.is_none() || stop.load(Ordering::Acquire) => {
                            return Err(e)
                        }
                        Err(_) => {}
                    }
                }
                require(!stop.load(Ordering::Acquire), "已取消")?;
                fallback.ok_or("镜像暂不可用")?(stop, progress, timeout)
            })
        };
        self.queue.submit(&id, timeout, run);
        Ok(json!({"token":id,"state":"queued"}))
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        self.queue.close();
    }
}

struct Job {
    stop: Stop,
    status: Value,
}
#[derive(Default)]
struct Pool {
    jobs: HashMap<String, Job>,
    waiting: VecDeque<(String, u64, Fallback)>,
    closed: bool,
}
impl Pool {
    // The sweep is periodic, but a one-use review ticket expires on the clock.
    fn discard_expired(&mut self, id: &str) {
        if self
            .jobs
            .get(id)
            .and_then(|j| j.status["expires"].as_f64())
            .is_some_and(|t| t <= now())
        {
            self.jobs.remove(id);
        }
    }
}
struct Queue {
    home: PathBuf,
    pool: Mutex<Pool>,
    wake: Condvar,
}

fn ready_dir(home: &Path) -> Result<PathBuf> {
    let dir = home.join("ready");
    crate::paths::check_link(&dir)?;
    Ok(dir)
}

fn ready_status(home: &Path, db: &Connection, id: &str) -> Result<Value> {
    // A valid earlier pickup can lack optional source, timing and digest metadata.
    let found = db.query_row(
        "select filename,size,source,expires,seconds,sha256 from ready left join ready_hash using(token)
         where token=?1 and expires>?2",
        params![id,now()],
        |r| Ok(json!({
            "state": "ready",
            "filename": r.get::<_, String>(0)?,
            "size": r.get::<_, u64>(1)?,
            "source": r.get::<_, Option<String>>(2)?,
            "expires": r.get::<_, f64>(3)?,
            "seconds": r.get::<_, Option<f64>>(4)?,
            "sha256": r.get::<_, Option<String>>(5)?
        })),
    ).optional()?;
    if let Some(value) = found {
        let path = ready_dir(home)?.join(id);
        crate::paths::check_link(&path)?;
        if path.is_file() {
            return Ok(value);
        }
    }
    Ok(json!({"state":"expired"}))
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

impl Queue {
    fn start(home: &Path) -> Result<Arc<Self>> {
        let queue = Arc::new(Self {
            home: home.into(),
            pool: Mutex::default(),
            wake: Condvar::new(),
        });
        queue.clean(&mut queue.pool.lock().unwrap(), true)?;
        for number in 0..WORKERS {
            let q = queue.clone();
            if let Err(e) = thread::Builder::new()
                .name(format!("omni-download-{number}"))
                .spawn(move || q.worker(number))
            {
                queue.close();
                return Err(e.into());
            }
        }
        Ok(queue)
    }

    fn close(&self) {
        let mut pool = self.pool.lock().unwrap();
        pool.closed = true;
        for job in pool.jobs.values() {
            job.stop.store(true, Ordering::Release);
        }
        pool.waiting.clear();
        self.wake.notify_all();
    }

    fn clean(&self, pool: &mut Pool, startup: bool) -> Result<()> {
        let dir = ready_dir(&self.home)?;
        let mut db = open_db(&self.home)?;
        let tx = db.transaction()?;
        let current = now();
        {
            let mut q = tx.prepare("select token from ready where expires<=?")?;
            for row in q.query_map([current], |r| r.get::<_, String>(0))? {
                let id = row?;
                if is_token(&id) {
                    remove_file(&dir.join(id))?;
                }
            }
        }
        tx.execute("delete from ready where expires<=?", [current])?;
        tx.execute(
            "delete from ready_hash where token not in (select token from ready)",
            [],
        )?;
        tx.commit()?;
        pool.jobs
            .retain(|_, j| j.status["expires"].as_f64().is_none_or(|t| t > current));
        if startup && dir.is_dir() {
            // Only at startup: any other worker may own an in-flight .part.
            let part = regex::Regex::new(r"^[0-9a-f]{32}\.[\w-]+\.part$")?;
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let id = name.to_string_lossy();
                if entry.file_type()?.is_file()
                    && (part.is_match(&id)
                        || (is_token(&id)
                            && !db.query_row(
                                "select exists(select 1 from ready where token=?)",
                                [id.as_ref()],
                                |r| r.get::<_, bool>(0),
                            )?))
                {
                    remove_file(&entry.path())?;
                }
            }
        }
        Ok(())
    }

    fn check_slot(&self, id: &str) -> Result<()> {
        let mut pool = self.pool.lock().unwrap();
        pool.discard_expired(id);
        require(
            !pool.jobs.contains_key(id)
                && ready_status(&self.home, &open_db(&self.home)?, id)?["state"] == "expired",
            "重复的任务编号",
        )?;
        require(
            pool.jobs
                .values()
                .filter(|job| matches!(job.status["state"].as_str(), Some("queued" | "running")))
                .count()
                < LIMIT,
            "队列已满，请稍后重试",
        )
    }

    fn submit(&self, id: &str, timeout: u64, run: Fallback) {
        let mut pool = self.pool.lock().unwrap();
        pool.jobs.insert(
            id.into(),
            Job {
                stop: Arc::new(AtomicBool::new(false)),
                status: json!({"state":"queued"}),
            },
        );
        pool.waiting.push_back((id.into(), timeout, run));
        self.wake.notify_one();
    }

    fn jobs(&self, args: &Value) -> Result<Value> {
        let tokens = args["tokens"].as_array().ok_or(INVALID)?;
        require(
            (1..=100).contains(&tokens.len())
                && tokens.iter().all(|v| v.as_str().is_some_and(is_token)),
            INVALID,
        )?;
        let cancel = args["cancel"] == true;
        let mut pool = self.pool.lock().unwrap();
        let mut results = json!({});
        let mut db = None;
        for token in tokens {
            let id = token.as_str().ok_or(INVALID)?;
            if !cancel {
                pool.discard_expired(id);
                if let Some(job) = pool.jobs.get(id) {
                    results[id] = job.status.clone();
                    continue;
                }
            }
            // Avoid touching the disk when only live transfers are polled.
            if db.is_none() {
                db = Some(open_db(&self.home)?);
            }
            let db = db.as_mut().unwrap();
            if cancel {
                if let Some(job) = pool.jobs.remove(id) {
                    job.stop.store(true, Ordering::Release);
                    pool.waiting.retain(|(key, _, _)| key != id);
                }
                let tx = db.transaction()?;
                tx.execute("delete from ready_hash where token=?", [id])?;
                if tx.execute("delete from ready where token=?", [id])? > 0 {
                    remove_file(&ready_dir(&self.home)?.join(id))?;
                }
                tx.commit()?;
            }
            results[id] = ready_status(&self.home, db, id)?;
        }
        Ok(json!({"jobs":results}))
    }

    fn worker(self: Arc<Self>, number: usize) {
        let mut sweep = Instant::now();
        loop {
            let (id, stop, timeout, run) = {
                let mut pool = self.pool.lock().unwrap();
                loop {
                    if pool.closed {
                        return;
                    }
                    if number == 0 && sweep.elapsed() >= Duration::from_secs(60) {
                        if self.clean(&mut pool, false).is_err() {
                            eprintln!("清理下载失败");
                        }
                        sweep = Instant::now();
                    }
                    if let Some((id, timeout, run)) = pool.waiting.pop_front() {
                        let job = pool.jobs.get_mut(&id).unwrap();
                        job.status = json!({"state":"running"});
                        break (id, job.stop.clone(), timeout, run);
                    }
                    pool = self
                        .wake
                        .wait_timeout(pool, Duration::from_secs(60))
                        .unwrap()
                        .0;
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.perform(&id, &stop, timeout, run)
            }))
            .unwrap_or_else(|_| Err("下载中断，请重试".into()));
            let mut pool = self.pool.lock().unwrap();
            if let Some(job) = pool
                .jobs
                .get_mut(&id)
                .filter(|j| Arc::ptr_eq(&j.stop, &stop))
            {
                match result {
                    Ok(None) => {
                        pool.jobs.remove(&id);
                    }
                    Ok(Some(entries)) => {
                        job.status =
                            json!({"state":"review","candidates":entries,"expires":now()+900.})
                    }
                    Err(err) => {
                        job.status =
                            json!({"state":"failed","error":err.to_string(),"expires":now()+TTL})
                    }
                }
            }
            self.wake.notify_all();
        }
    }

    fn perform(
        self: &Arc<Self>,
        id: &str,
        stop: &Stop,
        timeout: u64,
        run: Fallback,
    ) -> Result<Option<Vec<Value>>> {
        let progress: Progress = {
            let (q, id, stop) = (self.clone(), id.to_string(), stop.clone());
            Arc::new(move |value| {
                let mut pool = q.pool.lock().unwrap();
                if let Some(job) = pool
                    .jobs
                    .get_mut(&id)
                    .filter(|j| Arc::ptr_eq(&j.stop, &stop))
                {
                    job.status["progress"] = value;
                }
            })
        };
        let (mut file, name, size, source, started) = match run(stop.clone(), progress, timeout)? {
            Outcome::Review(items) => return Ok(Some(items)),
            Outcome::Ready {
                started,
                file,
                name,
                size,
                source,
            } => (file, name, size, source, started),
        };
        // A slow transfer may finish after cancellation or a library shutdown.
        require(!stop.load(Ordering::Acquire), "已取消")?;
        let dir = ready_dir(&self.home)?;
        fs::create_dir_all(&dir)?;
        let mut temp = tempfile::Builder::new()
            .prefix(&format!("{id}."))
            .suffix(".part")
            .tempfile_in(&dir)?;
        file.rewind()?;
        let hash = copy_verified(&mut file, &mut temp, size, Some(stop))?;
        let pool = self.pool.lock().unwrap();
        // Cancel may have already removed this ID and scheduled another request
        // with it. Only the original task may atomically publish its staged file.
        require(
            !stop.load(Ordering::Acquire)
                && pool
                    .jobs
                    .get(id)
                    .is_some_and(|j| Arc::ptr_eq(&j.stop, stop)),
            "已取消",
        )?;
        let mut db = open_db(&self.home)?;
        let tx = db.transaction()?;
        tx.execute("insert or replace into ready(token,filename,size,source,expires,seconds) values(?,?,?,?,?,?)",
                   params![id,name,size,source,now()+TTL,started.elapsed().as_secs_f64()])?;
        tx.execute(
            "insert or replace into ready_hash(token,sha256) values(?,?)",
            params![id, hash],
        )?;
        let target = dir.join(id);
        drop(temp.persist(&target)?);
        if let Err(e) = tx.commit() {
            remove_file(&target)?;
            return Err(e.into());
        }
        Ok(None)
    }
}

fn copy_verified(
    input: &mut File,
    out: &mut NamedTempFile,
    size: u64,
    stop: Option<&Stop>,
) -> Result<String> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut sha = Sha256::new();
    let mut written = 0u64;
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Acquire)) {
            return Err("已取消".into());
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        require(written <= size, "文件大小与媒体库不一致")?;
        out.write_all(&buf[..n])?;
        sha.update(&buf[..n]);
    }
    require(size > 0 && written == size, "文件大小与媒体库不一致")?;
    out.as_file().sync_all()?;
    Ok(crate::hex_digest(sha.finalize()))
}

pub(crate) fn open_ready(home: &Path, id: &str) -> Result<(File, Value)> {
    require(is_token(id), INVALID)?;
    let info = ready_status(home, &open_db(home)?, id)?;
    require(info["state"] == "ready", EXPIRED)?;
    let file = File::open(ready_dir(home)?.join(id))?;
    require(
        file.metadata()?.len() == info["size"].as_u64().ok_or(EXPIRED)?,
        EXPIRED,
    )?;
    Ok((file, info))
}

/// The importer checks the complete delivered digest before updating its own index.
pub fn pickup(home: &Path, token: &str) -> Result<(File, String, u64)> {
    let (file, info) = open_ready(home, token)?;
    Ok((
        file,
        info["filename"].as_str().ok_or(EXPIRED)?.into(),
        info["size"].as_u64().ok_or(EXPIRED)?,
    ))
}

fn publish(staged: &Path, target: &Path) -> io::Result<()> {
    match fs::hard_link(staged, target) {
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
            ) =>
        {
            // exFAT and some network volumes cannot publish with hard links.
            // Exclusive creation preserves other files even on a name collision.
            let mut src = File::open(staged)?;
            let mut dst = File::create_new(target)?;
            let result = io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all());
            if result.is_err() {
                drop(dst);
                let _ = fs::remove_file(target);
            }
            result
        }
        other => other,
    }
}

fn save(home: &Path, args: &Value) -> Result<Value> {
    let id = args["token"].as_str().ok_or(INVALID)?;
    let (mut stream, info) = open_ready(home, id)?;
    let name = info["filename"].as_str().ok_or(EXPIRED)?;
    let size = info["size"].as_u64().ok_or(EXPIRED)?;
    let ext = Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .ok_or(INVALID)?;
    require(
        !name.contains(['/', '\\']) && DOWNLOAD_FORMATS.contains(&ext),
        "文件名或格式无效",
    )?;
    let path = if let Some(p) = args["path"].as_str().filter(|s| !s.is_empty()) {
        PathBuf::from(p)
    } else {
        let dir = match args["directory"].as_str().filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => std::env::home_dir().ok_or("主目录缺失")?.join("Downloads"),
        };
        dir.join(name)
    };
    require(path.is_absolute(), "请选择有效位置")?;
    let parent = path
        .parent()
        .filter(|dir| dir.is_dir())
        .ok_or("下载目录不可用，请重新选择")?;
    let actual_ext = path
        .extension()
        .and_then(|x| x.to_str())
        .ok_or("保存时请保留原文件扩展名")?;
    require(
        ext.eq_ignore_ascii_case(actual_ext),
        "保存时请保留原文件扩展名",
    )?;
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or(INVALID)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".omni-")
        .suffix(".part")
        .tempfile_in(parent)?;
    let hash = copy_verified(&mut stream, &mut staged, size, None)?;
    require(info["sha256"] == hash, "暂存文件校验失败，请重新下载")?;
    let mut dest = path.clone();
    let mut i = 0;
    loop {
        match publish(staged.path(), &dest) {
            Ok(()) => break,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if !dest.is_symlink()
                    && dest.is_file()
                    && dest.metadata()?.len() == size
                    && crate::paths::checksum(&dest)? == hash
                {
                    break;
                }
                i += 1;
                dest = path.with_file_name(format!("{stem} ({i}).{actual_ext}"));
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(json!({"path":dest,"size":size,"sha256":hash}))
}

#[cfg(test)]
mod tests;
