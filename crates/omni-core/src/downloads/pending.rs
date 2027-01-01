//! Only ordinary, content-addressed downloads may survive a process exit.
//! Rebuild URLs from still-enabled sources. Never persist a ticket, signed
//! redirect, account session or permission to spend quota.
use super::*;
use crate::provider::{Prepare, Prepared};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

const RETRY: [u64; 3] = [120, 600, 1800];
const CHANGED: &str = "原下载来源已变更，请重新开始下载";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Plan {
    #[serde(skip)]
    pub access: Option<Access>,
    key: String,
    md5: String,
    mirror: String,
    allowed: Vec<String>,
    work: i64,
    size: u64,
    parallel: usize,
    pub timeout: u64,
    pub retry: usize,
    pub due: f64,
    error: String,
}

fn edition(home: &Path, md5: &str) -> Result<(i64, String, u64)> {
    let (work,title,ext,size) = ro(&home.join("catalog-local.sqlite"))?
        .query_row("select w.work_id,w.书名,f.格式,f.大小 from files f join works w using(work_id)
          where md5=?1 and coalesce(f.损坏,'')!='Y' and coalesce(f.下架,'') not in ('no','del') and f.大小>0",
          [md5],|r| Ok((r.get(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get(3)?)))
        .optional()?.ok_or("媒体库中没有此文件或该版本不可下载")?;
    require(DOWNLOAD_FORMATS.contains(&ext.as_str()), "该版本不可下载")?;
    Ok((work, filename(&title, md5, &ext), size))
}

impl Plan {
    pub fn new(
        home: &Path,
        md5: &str,
        mirror: &str,
        sources: &[Value],
        parallel: usize,
        timeout: u64,
    ) -> Result<Self> {
        let (work, _, size) = edition(home, md5)?;
        Ok(Self {
            access: None,
            key: crate::token(),
            md5: md5.into(),
            mirror: mirror.into(),
            work,
            size,
            parallel,
            timeout,
            allowed: sources
                .iter()
                .filter_map(|s| s["_signature"].as_str().map(str::to_owned))
                .collect(),
            retry: 0,
            due: 0.,
            error: String::new(),
        })
    }

    pub fn status(&self) -> Value {
        if self.due == 0. {
            return json!({"state":"queued"});
        }
        json!({"state":"retrying","retryAt":self.due,"retry":self.retry,"error":self.error,
            "fallbackStatus":"仅重试普通镜像，不消耗账号配额"})
    }

    pub fn defer(&mut self, error: &str, at: f64) -> bool {
        if self.allowed.is_empty() || !transfer::transient(error) || self.retry >= RETRY.len() {
            return false;
        }
        self.due = at + RETRY[self.retry] as f64;
        self.retry += 1;
        self.error = error.to_owned();
        true
    }

    pub fn insert(&self, db: &Connection, id: &str) -> Result<()> {
        let n = db.execute(
            "INSERT OR IGNORE INTO download_pending(token,md5,serial,plan) VALUES (?,?,?,?)",
            params![id, self.md5, self.key, serde_json::to_string(self)?],
        )?;
        require(n == 1, "此文件已在下载队列中。")
    }

    pub fn save(&self, db: &Connection, id: &str) -> Result<bool> {
        Ok(db.execute("UPDATE download_pending SET plan=? WHERE token=? AND md5=? AND serial=? AND plan IS NOT NULL",
            params![serde_json::to_string(self)?,id,self.md5,self.key])? == 1)
    }

    pub fn load(db: &Connection) -> Result<Vec<(String, Self)>> {
        let mut q = db.prepare(
            "SELECT token,md5,plan,serial FROM download_pending WHERE plan IS NOT NULL ORDER BY rowid",
        )?;
        let mut rows = q.query([])?;
        let mut plans = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let plan: Self = serde_json::from_str(&row.get::<_, String>(2)?)?;
            require(
                is_token(&id)
                    && is_token(&plan.key)
                    && is_token(&plan.md5)
                    && plan.md5 == row.get::<_, String>(1)?
                    && plan.key == row.get::<_, String>(3)?
                    && plan.retry <= RETRY.len()
                    && plan.due >= 0.
                    && plan.due.is_finite()
                    && (1..=3).contains(&plan.parallel)
                    && (15..=1800).contains(&plan.timeout)
                    && plans.len() < LIMIT,
                INVALID,
            )?;
            plans.push((id, plan));
        }
        Ok(plans)
    }

    fn path(&self, home: &Path) -> Result<PathBuf> {
        let folder = ready_dir(home)?.join(format!("resume-{}", self.key));
        crate::paths::check_link(&folder)?;
        Ok(folder)
    }

    pub fn discard(&self, home: &Path) {
        if let Ok(dir) = self.path(home) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    pub fn runner(
        &self,
        id: &str,
        home: &Path,
        store: &Store,
        prepare: Option<Prepare>,
    ) -> Fallback {
        let plan = self.clone();
        let home = home.to_owned();
        let id = id.to_owned();
        let store = store.clone();
        Box::new(move |stop, report, timeout| {
            if let Some(check) = &plan.access {
                check()?;
            }
            let started = Instant::now();
            let (work, name, size) = edition(&home, &plan.md5)?;
            require(work == plan.work && size == plan.size, CHANGED)?;
            let (mut routes, reason) = if plan.retry == 0 {
                store.select(&plan.mirror, &plan.md5)?
            } else {
                store.select_for_retry(&plan.mirror, &plan.md5)?
            };
            let authorized = |s: &Value| {
                s["_signature"]
                    .as_str()
                    .is_some_and(|sig| plan.allowed.iter().any(|a| a == sig))
            };
            routes.retain(authorized);
            // A different job may have paused the last matching route
            // while this job waited for a worker. Keep its checkpoint.
            if routes.is_empty()
                && !plan.allowed.is_empty()
                && plan.retry == 0
                && store
                    .select_for_retry(&plan.mirror, &plan.md5)?
                    .0
                    .iter()
                    .any(authorized)
            {
                return Err("镜像暂不可用".into());
            }
            if plan.retry > 0 {
                for route in &mut routes {
                    route["_retry"] = json!(true);
                }
            }
            let mut backup = Lookup::new(prepare, report.clone());
            let error = if routes.is_empty() {
                if plan.allowed.is_empty() {
                    reason.to_owned()
                } else {
                    CHANGED.into()
                }
            } else {
                let dir = plan.path(&home)?;
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.recursive(true).create(&dir)?;
                let transfer = transfer::Job {
                    md5: &plan.md5,
                    size,
                    stop: stop.clone(),
                    report: report.clone(),
                    store: Some(store),
                };
                match transfer.download(
                    routes,
                    transfer::Limits {
                        parallel: plan.parallel,
                        timeout,
                    },
                    Some(&dir),
                    |_, idle| {
                        backup.start();
                        backup.ready() && idle
                    },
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
                    Err(e) => e.to_string(),
                }
            };
            require(!stop.load(Ordering::Acquire), "已取消")?;
            let remaining = || Duration::from_secs(timeout).saturating_sub(started.elapsed());
            if !remaining().is_zero() {
                backup.start();
            }
            let Some(prepared) = backup.take(&stop, remaining) else {
                return Err(error.into());
            };
            require(!stop.load(Ordering::Acquire), "已取消")?;
            let left = remaining().as_secs();
            require(left > 0, "下载超时，请重试")?;
            if let Some(check) = &plan.access {
                check()?;
            }
            if prepared.metered {
                report(json!({"fallbackStatus":"正在从备用来源取件"}));
            }
            // Persist the crash barrier at the last pre-charge check, not when
            // starting a free search. No credential or paid request is replayable.
            let charged = Arc::new(AtomicBool::new(false));
            let committed = charged.clone();
            let gate = Box::new(move || {
                if let Some(check) = &plan.access {
                    check()?;
                }
                let n=open_db(&home)?.execute(
                    "UPDATE download_pending SET plan=NULL WHERE token=? AND md5=? AND serial=? AND plan IS NOT NULL",
                    params![id,plan.md5,plan.key])?;
                require(n == 1, "已取消")?;
                committed.store(true, Ordering::Release);
                Ok(())
            });
            let outcome = (prepared.run)(stop.clone(), report.clone(), left, gate);
            if outcome.is_err() && !stop.load(Ordering::Acquire) {
                if charged.load(Ordering::Acquire) {
                    report(json!({"fallbackStatus":"备用来源可能已扣除配额，请先核对后再试"}));
                } else if transfer::transient(&error) {
                    return Err(error.into());
                }
            }
            outcome
        })
    }
}

// A speculative search can only return a deferred action. The calling
// worker is the sole publisher and decides between a mirror and this action.
struct Lookup {
    prepare: Option<Prepare>,
    receive: Option<Receiver<Result<Prepared>>>,
    found: Option<Prepared>,
    stop: Stop,
    report: Progress,
}
impl Drop for Lookup {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Lookup {
    fn new(prepare: Option<Prepare>, report: Progress) -> Self {
        Self {
            prepare,
            receive: None,
            found: None,
            stop: Arc::default(),
            report,
        }
    }
    fn start(&mut self) {
        let Some(prepare) = self.prepare.take() else {
            return;
        };
        (self.report)(json!({"fallbackStatus":"正在查找备用版本"}));
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = self.stop.clone();
        if thread::Builder::new()
            .name("omni-source-search".into())
            .spawn(move || {
                let _ = tx.send(prepare(stop));
            })
            .is_ok()
        {
            self.receive = Some(rx);
        } else {
            (self.report)(json!({"fallbackStatus":"备用来源搜索失败"}));
        }
    }
    fn poll(&mut self, wait: Duration) {
        let Some(rx) = &self.receive else { return };
        match rx.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => return,
            Ok(Ok(prepared)) => {
                self.found = Some(prepared);
                (self.report)(json!({"fallbackStatus":"已找到备用版本，正在等待镜像结果"}));
            }
            _ => (self.report)(json!({"fallbackStatus":"备用来源搜索失败"})),
        }
        self.receive = None;
    }
    fn ready(&mut self) -> bool {
        self.poll(Duration::ZERO);
        self.found.is_some()
    }
    fn take(&mut self, stop: &Stop, remaining: impl Fn() -> Duration) -> Option<Prepared> {
        while self.receive.is_some() && !stop.load(Ordering::Acquire) {
            let wait = remaining().min(Duration::from_millis(100));
            if wait.is_zero() {
                break;
            }
            self.poll(wait);
        }
        self.found.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "cafebabecafebabecafebabecafebabe";

    fn fixture() -> Result<(tempfile::TempDir, Arc<Queue>, Plan)> {
        let tmp = crate::test_home()?;
        crate::packages::open(tmp.path())?;
        let db = Connection::open(tmp.path().join("catalog-local.sqlite"))?;
        db.execute("INSERT INTO works(work_id,书名) values(10,'fixture')", [])?;
        db.execute(
            "INSERT INTO files(work_id,大小,格式,md5) values(10,3,'epub',?)",
            [A],
        )?;
        let q = Queue::start(tmp.path())?;
        let plan = Plan::new(
            tmp.path(),
            A,
            "auto",
            &[json!({"_signature":"example"})],
            3,
            180,
        )?;
        Ok((tmp, q, plan))
    }

    #[test]
    fn retry_schedule_is_bounded_and_only_applies_to_transient_errors() -> Result<()> {
        let (_tmp, q, mut plan) = fixture()?;
        for error in [
            "镜像返回 HTTP 404",
            "镜像返回 HTTP 410",
            "文件大小与媒体库不一致",
            "已取消",
        ] {
            assert!(!plan.defer(error, 50.));
        }
        for (err, delay) in [
            ("镜像返回 HTTP 500", 120.),
            ("镜像返回 HTTP 502", 600.),
            ("镜像返回 HTTP 504", 1800.),
        ] {
            assert!(plan.defer(err, 10.));
            assert_eq!(plan.due, 10. + delay);
        }
        assert!(!plan.defer("镜像返回 HTTP 504", 50.));
        q.close();
        Ok(())
    }

    #[test]
    fn waiting_survives_restart_without_permissions_and_cancel_drops_checkpoint() -> Result<()> {
        let (tmp, q, mut plan) = fixture()?;
        let db = open_db(tmp.path())?;
        let folder = plan.path(tmp.path())?;
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("checkpoint"), b"ab")?;
        assert!(plan.defer("镜像返回 HTTP 504", now()));
        let due = plan.due;
        q.schedule(
            A.into(),
            plan.clone(),
            Some(Box::new(|_| panic!("waiting task must not search"))),
            false,
        )?;
        assert!(Queue::start(tmp.path()).is_err());
        assert!(q.schedule(B.into(), plan, None, false).is_err());
        q.close();
        let reopened = Queue::start(tmp.path())?;
        let status = &reopened.jobs(&json!({"tokens":[A]}))?["jobs"][A];
        assert_eq!(status["state"], "retrying");
        assert_eq!(status["retry"], 1);
        assert!((status["retryAt"].as_f64().unwrap() - due).abs() < 0.001);
        assert_eq!(fs::read(folder.join("checkpoint"))?, b"ab");
        reopened.jobs(&json!({"tokens":[A],"cancel":true}))?;
        assert!(!folder.exists());
        assert!(Plan::load(&db)?.is_empty());
        reopened.close();
        let again = Queue::start(tmp.path())?;
        assert_eq!(
            again.jobs(&json!({"tokens":[A]}))?["jobs"][A]["state"],
            "expired"
        );
        again.close();
        Ok(())
    }

    #[test]
    fn paid_crash_record_never_replays_or_holds_a_digest_hostage() -> Result<()> {
        let (tmp, q, plan) = fixture()?;
        let db = open_db(tmp.path())?;
        let folder = plan.path(tmp.path())?;
        fs::create_dir_all(&folder)?;
        plan.insert(&db, A)?;
        db.execute("UPDATE download_pending SET plan=NULL WHERE token=?", [A])?;
        q.close();
        let reopened = Queue::start(tmp.path())?;
        assert!(!folder.exists());
        let status = &reopened.jobs(&json!({"tokens":[A]}))?["jobs"][A];
        assert_eq!(status["state"], "failed");
        assert!(status["error"].as_str().unwrap().contains("可能已扣除"));
        plan.insert(&db, B)?;
        reopened.jobs(&json!({"tokens":[B],"cancel":true}))?;
        reopened.close();
        Ok(())
    }

    #[test]
    fn delayed_attempt_does_not_touch_a_locked_library_or_replay_a_ticket() -> Result<()> {
        let (tmp, q, mut plan) = fixture()?;
        assert!(plan.defer("镜像返回 HTTP 500", now()));
        q.schedule(A.into(), plan, None, false)?;
        q.close();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = calls.clone();
        let access = Arc::new(move || {
            called.fetch_add(1, Ordering::SeqCst);
            Err("媒体库已重新锁定".into())
        });
        let reopened = Queue::open(tmp.path(), Store::new(tmp.path())?, Some(access))?;
        let reply = reopened.jobs(&json!({"tokens":[A,A],"retryNow":true}))?;
        assert_eq!(reply["jobs"][A]["state"], "queued");
        let status = super::super::tests::finished(&reopened, A)?;
        assert_eq!(status["error"], "媒体库已重新锁定");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(Plan::load(&open_db(tmp.path())?)?.is_empty());
        reopened.close();
        Ok(())
    }

    #[test]
    fn real_worker_defers_without_occupying_a_slot_then_rechecks_routes() -> Result<()> {
        let (tmp, q, plan) = fixture()?;
        let db = open_db(tmp.path())?;
        {
            let mut pool = q.pool.lock().unwrap();
            plan.insert(&db, A)?;
            q.add_plan(&mut pool, A.into(), plan, None, false);
            // Only the first network reply is injected. Use the real scheduler
            // and current (empty) source list for the next attempt.
            pool.waiting[0].2 = Box::new(|_, report, _| {
                report(
                    json!({"total":3,"mirrors":[{"name":"mirror","failed":true,"reason":"镜像返回 HTTP 502"}]}),
                );
                Err("镜像返回 HTTP 502".into())
            });
            q.wake.notify_all();
        }
        let status = super::super::tests::finished(&q, A)?;
        assert_eq!(status["state"], "retrying");
        assert_eq!(status["failures"][0]["reason"], "镜像返回 HTTP 502");
        assert_eq!(Plan::load(&db)?[0].1.retry, 1);
        q.submit(B, 30, Box::new(|_, _, _| Err("another job".into())));
        assert_eq!(
            super::super::tests::finished(&q, B)?["error"],
            "another job"
        );
        q.jobs(&json!({"tokens":[A],"retryNow":true}))?;
        assert_eq!(super::super::tests::finished(&q, A)?["error"], CHANGED);
        assert!(Plan::load(&db)?.is_empty());
        q.close();
        Ok(())
    }
}
