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

mod pending;
use pending::Plan;

pub(super) type Access = Arc<dyn Fn() -> Result<()> + Send + Sync>;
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
    home: PathBuf,
    queue: Option<Arc<Queue>>,
    store: Store,
    provider: Provider,
}

impl Downloads {
    pub(super) fn transferring(&self) -> bool {
        self.queue.as_ref().is_some_and(|q| {
            q.pool.lock().map_or(true, |pool| {
                pool.jobs
                    .values()
                    .any(|job| matches!(job.status["state"].as_str(), Some("queued" | "running")))
            })
        })
    }

    pub fn new(home: &Path) -> Result<Self> {
        let store = Store::new(home)?;
        let provider = Provider::new(home, &store.provider())?;
        Ok(Self {
            home: home.into(),
            store,
            provider,
            queue: None,
        })
    }

    pub fn catalog_changed(&mut self) -> Result<()> {
        self.provider.catalog_changed()
    }

    #[cfg(test)]
    fn dispatch(&mut self, op: &str, args: &Value) -> Result<Value> {
        self.request(op, args, None)
    }

    pub fn request(&mut self, op: &str, args: &Value, access: Option<Access>) -> Result<Value> {
        require(args.is_object(), INVALID)?;
        // Inspecting source settings must not acquire the worker lease,
        // clean partials or restart another window's pending transfers.
        if matches!(op, "enqueue" | "jobs") && self.queue.is_none() {
            self.queue = Some(Queue::open(&self.home, self.store.clone(), access.clone())?);
        }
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
            "enqueue" => self.enqueue(args, access),
            "jobs" => self.queue.as_ref().ok_or(INVALID)?.jobs(args),
            "save_download" => save(&self.home, args),
            _ => Err("未知下载操作".into()),
        }
    }

    fn enqueue(&mut self, args: &Value, access: Option<Access>) -> Result<Value> {
        require(
            args.is_object() && args.get("mirrorsOnly").is_none_or(Value::is_boolean),
            INVALID,
        )?;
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
        let queue = self.queue.as_ref().ok_or(INVALID)?;
        queue.check_slot(&id)?;
        let run: Fallback = if let Some(ticket) = args.get("ticket") {
            let ticket = ticket.as_str().ok_or(INVALID)?;
            require(
                is_token(ticket) && args.get("md5").is_none() && args["mirrorsOnly"] != true,
                INVALID,
            )?;
            self.provider.manual_with_access(ticket, access)?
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
            let (mut sources, reason) = self.store.select(requested, &md5)?;
            let config = self.store.provider();
            self.provider.sync(&config)?;
            let fallback_enabled = requested == "auto"
                && args["mirrorsOnly"] != true
                && config["enabled"] == true
                && config["fallback"] == true;
            let prepare = if fallback_enabled {
                self.provider.prepare_fallback(&md5, access.clone())
            } else {
                None
            };
            let paused = sources.is_empty() && prepare.is_none() && requested == "auto";
            if paused {
                sources = self.store.select_for_retry(requested, &md5)?.0;
            }
            let mut plan = Plan::new(
                &self.home,
                &md5,
                requested,
                &sources,
                parallel as usize,
                timeout,
            )?;
            plan.access = access;
            require(!sources.is_empty() || prepare.is_some(), reason)?;
            if paused {
                plan.defer("镜像暂不可用", now());
            }
            let state = plan.status();
            let unauthenticated = !paused && fallback_enabled && prepare.is_none();
            queue.schedule(id.clone(), plan, prepare, unauthenticated)?;
            return Ok(json!({"token":id,"state":state["state"]}));
        };
        queue.submit(&id, timeout, run);
        Ok(json!({"token":id,"state":"queued"}))
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        if let Some(queue) = &self.queue {
            queue.close();
        }
    }
}

struct Job {
    stop: Stop,
    status: Value,
    plan: Option<Plan>,
}
#[derive(Default)]
struct Pool {
    jobs: HashMap<String, Job>,
    waiting: VecDeque<(String, u64, Fallback)>,
    closed: bool,
    owner: Option<Arc<File>>,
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
    store: Store,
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
    #[cfg(test)]
    fn start(home: &Path) -> Result<Arc<Self>> {
        Self::open(home, Store::new(home)?, None)
    }

    fn open(home: &Path, store: Store, access: Option<Access>) -> Result<Arc<Self>> {
        let queue = Arc::new(Self {
            home: home.into(),
            store,
            pool: Mutex::default(),
            wake: Condvar::new(),
        });
        {
            // Recovery, checkpoint cleanup and queue submission need a single owner.
            // A second runtime must never replay the same file or claim.
            let path = home.join("Mirrors/queue.lock");
            crate::paths::check_link(&path)?;
            let owner = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            owner
                .try_lock()
                .map_err(|_| "另一个应用正在使用此下载队列")?;
            let db = open_db(home)?;
            db.execute_batch("CREATE TABLE IF NOT EXISTS download_pending(
                 token TEXT PRIMARY KEY, md5 TEXT UNIQUE NOT NULL, serial TEXT NOT NULL, plan TEXT);")?;
            let mut pool = queue.pool.lock().unwrap();
            pool.owner = Some(Arc::new(owner));
            // NULL is the crash barrier before an external claim. Never
            // replay it, and release its digest for a later explicit decision.
            {
                let mut q = db.prepare("select token from download_pending where plan is null")?;
                for entry in q.query_map([], |r| r.get::<_, String>(0))? {
                    let id = entry?;
                    if is_token(&id) {
                        pool.jobs.insert(id, Job{stop:Arc::default(),plan:None,status:json!({
                            "state":"failed","error":"备用来源可能已扣除配额，请先核对后再试","expires":now()+TTL})});
                    }
                }
                db.execute("delete from download_pending where plan is null", [])?;
            }
            queue.clean(&mut pool, true)?;
            for (id, mut plan) in Plan::load(&db)? {
                plan.access = access.clone();
                queue.add_plan(&mut pool, id, plan, None, false);
            }
        }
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
        pool.owner.take();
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
                if let Some(serial) = id.strip_prefix("resume-").filter(|s| is_token(s)) {
                    if entry.file_type()?.is_dir()
                        && !db.query_row(
                            "select exists(select 1 from download_pending where serial=?)",
                            [serial],
                            |r| r.get::<_, bool>(0),
                        )?
                    {
                        crate::paths::check_link(&entry.path())?;
                        fs::remove_dir_all(entry.path())?;
                    }
                }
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
                .filter(|job| {
                    matches!(
                        job.status["state"].as_str(),
                        Some("queued" | "running" | "retrying")
                    )
                })
                .count()
                < LIMIT,
            "队列已满，请稍后重试",
        )
    }

    fn schedule(
        &self,
        id: String,
        plan: Plan,
        prepare: Option<crate::provider::Prepare>,
        unauthenticated: bool,
    ) -> Result<()> {
        let mut pool = self.pool.lock().unwrap();
        plan.insert(&open_db(&self.home)?, &id)?;
        self.add_plan(&mut pool, id, plan, prepare, unauthenticated);
        self.wake.notify_one();
        Ok(())
    }

    fn add_plan(
        &self,
        pool: &mut Pool,
        id: String,
        plan: Plan,
        prepare: Option<crate::provider::Prepare>,
        unauthenticated: bool,
    ) {
        let run = plan.runner(&id, &self.home, &self.store, prepare);
        let mut status = plan.status();
        if unauthenticated {
            status["fallbackStatus"] = json!("备用来源未登录，请恢复会话");
        }
        pool.waiting.push_back((id.clone(), plan.timeout, run));
        pool.jobs.insert(
            id,
            Job {
                stop: Arc::default(),
                status,
                plan: Some(plan),
            },
        );
    }

    fn submit(&self, id: &str, timeout: u64, run: Fallback) {
        let mut pool = self.pool.lock().unwrap();
        pool.jobs.insert(
            id.into(),
            Job {
                stop: Arc::new(AtomicBool::new(false)),
                status: json!({"state":"queued"}),
                plan: None,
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
        let retry_now = args["retryNow"] == true;
        require(!cancel || !retry_now, INVALID)?;
        let mut pool = self.pool.lock().unwrap();
        let mut results = json!({});
        let mut db = None;
        for token in tokens {
            let id = token.as_str().ok_or(INVALID)?;
            if !cancel {
                pool.discard_expired(id);
                if let Some(job) = pool.jobs.get_mut(id) {
                    if retry_now && job.status["state"] == "retrying" {
                        if let Some(plan) = &mut job.plan {
                            let mut next = plan.clone();
                            next.due = 0.;
                            require(next.save(&open_db(&self.home)?, id)?, INVALID)?;
                            *plan = next;
                            job.status = plan.status();
                            self.wake.notify_one();
                        }
                    }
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
                let tx = db.transaction()?;
                tx.execute("delete from download_pending where token=?", [id])?;
                tx.execute("delete from ready_hash where token=?", [id])?;
                let had_file = tx.execute("delete from ready where token=?", [id])? > 0;
                tx.commit()?;
                if let Some(job) = pool.jobs.remove(id) {
                    job.stop.store(true, Ordering::Release);
                    pool.waiting.retain(|(key, _, _)| key != id);
                    if let Some(plan) = job.plan {
                        plan.discard(&self.home);
                    }
                    self.wake.notify_all();
                }
                if had_file {
                    remove_file(&ready_dir(&self.home)?.join(id))?;
                }
            }
            results[id] = ready_status(&self.home, db, id)?;
        }
        Ok(json!({"jobs":results}))
    }

    fn worker(self: Arc<Self>, number: usize) {
        let mut sweep = Instant::now();
        loop {
            let (id, stop, timeout, run, owner) = {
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
                    let time = now();
                    let mut wait = 60f64;
                    let ready = pool.waiting.iter().position(|(id, _, _)| {
                        let due = pool.jobs[id].plan.as_ref().map_or(0., |p| p.due);
                        wait = wait.min(due - time);
                        due <= time
                    });
                    if let Some(index) = ready {
                        let (id, timeout, run) = pool.waiting.remove(index).unwrap();
                        let job = pool.jobs.get_mut(&id).unwrap();
                        job.status["state"] = json!("running");
                        if let Some(data) = job.status.as_object_mut() {
                            data.remove("error");
                            data.remove("retryAt");
                        }
                        break (id, job.stop.clone(), timeout, run, pool.owner.clone());
                    }
                    pool = self
                        .wake
                        .wait_timeout(pool, Duration::from_secs_f64(wait.max(0.001)))
                        .unwrap()
                        .0;
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.perform(&id, &stop, timeout, run)
            }))
            .unwrap_or_else(|_| Err("下载中断，请重试".into()));
            let mut pool = self.pool.lock().unwrap();
            // Retain the lease until a closing worker can no longer write a
            // checkpoint. Release before publishing a terminal state under lock.
            drop(owner);
            if pool.closed {
                return;
            }
            if let Some(job) = pool
                .jobs
                .get_mut(&id)
                .filter(|j| Arc::ptr_eq(&j.stop, &stop))
            {
                let mut plan = job.plan.take();
                let complete = matches!(result, Ok(None));
                let mut status = match result {
                    Ok(None) => Value::Null,
                    Ok(Some(entries)) => {
                        json!({"state":"review","candidates":entries,"expires":now()+900.})
                    }
                    Err(err) => {
                        json!({"state":"failed","error":err.to_string(),"expires":now()+TTL})
                    }
                };
                if !complete {
                    for key in ["failures", "fallbackStatus"] {
                        if let Some(value) = job.status.get(key) {
                            status[key] = value.clone();
                        }
                    }
                }
                if let Some(plan) = plan.as_mut() {
                    if let Some(error) = status["error"].as_str() {
                        if plan.defer(error, now()) {
                            match open_db(&self.home).and_then(|db| plan.save(&db, &id)) {
                                Ok(true) => {
                                    let mut waiting = plan.status();
                                    if let Some(failures) = status.get("failures") {
                                        waiting["failures"] = failures.clone();
                                    }
                                    let run = plan.runner(&id, &self.home, &self.store, None);
                                    job.status = waiting;
                                    job.plan = Some(plan.clone());
                                    pool.waiting.push_back((id, plan.timeout, run));
                                    self.wake.notify_all();
                                    continue;
                                }
                                Ok(false) => {
                                    status["fallbackStatus"] =
                                        json!("备用来源可能已扣除配额，请先核对后再试");
                                }
                                Err(_) => status["error"] = json!("下载任务已中断，请重试"),
                            }
                        }
                    }
                    if !complete
                        && open_db(&self.home)
                            .and_then(|db| {
                                // A local staging or commit failure can follow a paid
                                // transfer. Preserve the warning for that path too.
                                let paid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM download_pending WHERE token=? AND plan IS NULL)",[&id],|r|r.get(0))?;
                                if paid && status["state"]=="failed" {
                                    status["fallbackStatus"]=json!("备用来源可能已扣除配额，请先核对后再试");
                                }
                                db.execute("delete from download_pending where token=?", [&id])?;
                                Ok(())
                            })
                            .is_err()
                    {
                        eprintln!("清理下载状态失败");
                    }
                    plan.discard(&self.home);
                }
                if complete {
                    pool.jobs.remove(&id);
                } else {
                    job.status = status;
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
                    if let Some(message) = value.get("fallbackStatus") {
                        job.status["fallbackStatus"] = message.clone();
                        return;
                    }
                    if let Some(lanes) = value["mirrors"].as_array() {
                        let failures: Vec<_> = lanes
                            .iter()
                            .filter(|l| l["failed"] == true)
                            .map(|l| json!({"name":l["name"],"reason":l["reason"]}))
                            .collect();
                        if !failures.is_empty() {
                            job.status["failures"] = Value::Array(failures);
                        }
                    }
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
        tx.execute("DELETE FROM download_pending WHERE token=?", [id])?;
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
