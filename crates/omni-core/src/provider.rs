//! Optional user-configured account. The UI receives search tickets and quota
//! only; credentials never enter the queue, exported sources or job history.
#[cfg(target_os = "macos")]
mod keychain;
mod matching;
mod wire;

use crate::downloads::{filename, Fallback, Outcome, Progress, Stop};
use crate::{read_json, require, resources, ro, token, Result};
use matching::{Edition, Target};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const INVALID: &str = "Z-Library 返回的数据无效";
const INPUT: &str = "下载参数无效";
const LOGIN: &str = "请先登录 Z-Library";
const RELOGIN: &str = "请重新登录 Z-Library";
const EXPIRED: &str = "候选已过期，请重新搜索";
const TTL: Duration = Duration::from_secs(900);

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn number(value: &Value) -> Option<u64> {
    let digits = text(value);
    if digits.len() > 12 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

#[derive(Deserialize, Serialize)]
struct Session {
    host: String,
    uid: String,
    key: String,
}

impl Session {
    fn validate(&self, host: &str) -> Result<()> {
        require(
            self.host == host && !host.is_empty(),
            "未找到当前域名的已保存会话",
        )?;
        require(
            number(&json!(self.uid)).is_some_and(|n| n > 0)
                && (6..=512).contains(&self.key.len())
                && self
                    .key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._~=-".contains(&b)),
            "登录凭据无效",
        )
    }

    fn login(host: &str, args: &Value) -> Result<Self> {
        let field = |name: &str| {
            args[name]
                .as_str()
                .filter(|s| (1..=4096).contains(&s.chars().count()))
                .ok_or("缺少账号或密码")
        };
        let form = [("email", field("email")?), ("password", field("password")?)];
        let user = &wire::api(host, "user/login", Some(&form), None)?["user"];
        let key = ["remix_userkey", "remix_user_key"]
            .iter()
            .find_map(|&name| user[name].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("");
        Ok(Self {
            host: host.to_owned(),
            uid: text(&user["id"]),
            key: key.to_owned(),
        })
    }
}

#[derive(Default)]
struct State {
    session: Option<Arc<Session>>,
    quota: Value,
    generation: u64,
    fallback_generation: u64,
    tickets: HashMap<String, (Instant, Value)>,
}

impl State {
    fn invalidate(&mut self) {
        self.generation += 1;
        self.tickets.clear();
    }

    fn replace(&mut self, session: Option<Arc<Session>>, quota: Value) {
        self.invalidate();
        self.session = session;
        self.quota = quota;
    }

    fn publish(&mut self, generation: u64, items: &mut [Value], now: Instant) -> Result<()> {
        require(self.generation == generation, EXPIRED)?;
        self.tickets.retain(|_, (expiry, _)| *expiry > now);
        for item in items {
            let ticket = token();
            self.tickets
                .insert(ticket.clone(), (now + TTL, item.clone()));
            item["ticket"] = Value::String(ticket);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    // Checking the latest quota and resolving a metered file are one serialized
    // operation. Never hold the state lock over network or progress callbacks.
    gate: Mutex<()>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }
}

struct Claim {
    shared: Arc<Shared>,
    session: Arc<Session>,
    generation: u64,
    fallback_generation: Option<u64>,
}

impl Claim {
    fn new(shared: &Arc<Shared>, state: &State, automatic: bool) -> Option<Self> {
        Some(Self {
            shared: shared.clone(),
            session: state.session.clone()?,
            generation: state.generation,
            fallback_generation: automatic.then_some(state.fallback_generation),
        })
    }

    fn check(&self, stop: &Stop) -> Result<u64> {
        require(!stop.load(Ordering::Acquire), "已取消")?;
        let state = self.shared.state();
        require(state.generation == self.generation, EXPIRED)?;
        Ok(state.fallback_generation)
    }

    // Switching fallback off and on must not revive a queued automatic claim.
    // Manual tickets and transfers already billed remain independent of it.
    fn authorize(&self, stop: &Stop) -> Result<()> {
        let current = self.check(stop)?;
        require(
            self.fallback_generation
                .is_none_or(|generation| generation == current),
            "请先启用备用来源",
        )
    }

    fn obtain(
        &self,
        hit: Value,
        expiry: Instant,
        started: Instant,
        stop: Stop,
        report: Progress,
        timeout: u64,
    ) -> Result<Outcome> {
        let _gate = self.shared.gate.lock().map_err(|_| RELOGIN)?;
        self.authorize(&stop)?;
        require(Instant::now() < expiry, EXPIRED)?;
        let quota = wire::profile(&self.session)?;
        {
            let mut state = self.shared.state();
            require(state.generation == self.generation, EXPIRED)?;
            state.quota = quota.clone();
        }
        check_quota(&quota)?;
        self.authorize(&stop)?;
        require(Instant::now() < expiry, EXPIRED)?;
        let result = wire::claim(
            &self.session,
            &hit,
            &|| self.check(&stop).is_err(),
            &report,
            timeout,
            || {
                self.authorize(&stop)?;
                require(Instant::now() < expiry, EXPIRED)
            },
        );
        // Resolving the link may have spent quota even on network or verification
        // failure. Never restore an obsolete session after logout or a host change.
        if self.shared.state().generation == self.generation {
            let refreshed = if stop.load(Ordering::Acquire) {
                Value::Null
            } else {
                wire::profile(&self.session).unwrap_or(Value::Null)
            };
            let mut state = self.shared.state();
            if state.generation == self.generation {
                state.quota = refreshed;
            }
        }
        let file = result?;
        self.check(&stop)?;
        let digest = hit["md5"]
            .as_str()
            .or_else(|| hit["sha256"].as_str())
            .ok_or(INVALID)?;
        let name = filename(
            hit["title"].as_str().ok_or(INVALID)?,
            digest,
            hit["ext"].as_str().ok_or(INVALID)?,
        );
        Ok(Outcome::Ready {
            started,
            file,
            name,
            size: hit["size"].as_u64().ok_or(INVALID)?,
            source: "Z-Library".into(),
        })
    }
}

fn check_quota(quota: &Value) -> Result<()> {
    let (used, limit) = quota["used"]
        .as_u64()
        .zip(quota["limit"].as_u64())
        .ok_or("无法确认剩余配额")?;
    require(used < limit, "今日配额已用完")
}

pub struct Provider {
    home: PathBuf,
    marker: PathBuf,
    config: Value,
    variants: Value,
    shared: Arc<Shared>,
}

impl Provider {
    pub fn new(home: &Path, config: &Value) -> Result<Self> {
        let mut provider = Self {
            home: home.to_owned(),
            marker: home.join("Mirrors/keychain-host"),
            config: config.clone(),
            variants: Value::Null,
            shared: Arc::default(),
        };
        provider.catalog_changed()?;
        Ok(provider)
    }

    pub fn catalog_changed(&mut self) -> Result<()> {
        self.shared.state().invalidate();
        self.variants = Value::Null;
        let mut data = read_json(&resources(&self.home)?.join("Translations.json"))?;
        require(data["variants"].is_object(), "书目数据无效")?;
        self.variants = data["variants"].take();
        Ok(())
    }

    pub fn sync(&mut self, config: &Value) -> Result<()> {
        if self.config["host"] != config["host"] || self.config["enabled"] != config["enabled"] {
            self.shared.state().replace(None, Value::Null);
        }
        if self.config["fallback"] != config["fallback"] {
            self.shared.state().fallback_generation += 1;
        }
        self.config = config.clone();
        Ok(())
    }

    fn status(&self) -> Value {
        let state = self.shared.state();
        let mut status = json!({
            "host":self.config["host"], "enabled":self.config["enabled"], "fallback":self.config["fallback"],
            "connected":state.session.is_some(), "canRemember":cfg!(target_os="macos"), "remembered":self.marker.is_file(),
        });
        if state.quota.is_object() {
            status["used"] = state.quota["used"].clone();
            status["limit"] = state.quota["limit"].clone();
        }
        status
    }

    fn target(&self, edition: Edition<'_>) -> Result<Target> {
        require(self.variants.is_object(), "书目数据无效")?;
        Target::read(
            &ro(&self.home.join("catalog-local.sqlite"))?,
            &self.variants,
            edition,
        )
    }

    #[cfg(target_os = "macos")]
    fn save_session(&self, session: &Session) -> Result<()> {
        use std::io::Write;
        // Publish only the non-secret host first so a failed save leaves the
        // explicit clear action available. Do not follow a marker symlink.
        let folder = self.home.join("Mirrors");
        std::fs::create_dir_all(&folder)?;
        let mut stage = tempfile::NamedTempFile::new_in(folder)?;
        stage.write_all(session.host.as_bytes())?;
        stage.persist(&self.marker)?;
        keychain::save(&self.home, session)
    }

    fn forget(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        if self.marker.exists() {
            keychain::delete(&self.home)?;
            std::fs::remove_file(&self.marker)?;
        }
        Ok(())
    }

    fn authenticate(&self, host: &str, args: &Value, restore: bool) -> Result<Value> {
        // Login credentials belong to the host displayed when the form was
        // submitted. A restored keychain session carries its own host binding.
        require(
            args.get("host").map_or(restore, |h| h == host),
            "账号来源已变更",
        )?;
        let remember = args["remember"] == true;
        if restore {
            require(self.marker.is_file(), "未找到已保存的会话")?;
        }
        require(
            cfg!(target_os = "macos") || !(restore || remember),
            "当前系统暂不支持钥匙串",
        )?;
        let session = if restore {
            #[cfg(target_os = "macos")]
            {
                keychain::read(&self.home)?
            }
            #[cfg(not(target_os = "macos"))]
            {
                return Err("当前系统暂不支持钥匙串".into());
            }
        } else {
            Session::login(host, args)?
        };
        session.validate(host)?;
        let quota = wire::profile(&session)?;
        let session = Arc::new(session);
        self.shared.state().replace(Some(session.clone()), quota);
        #[cfg(target_os = "macos")]
        if !restore {
            let result = if remember {
                self.save_session(&session)
            } else {
                self.forget()
            };
            if result.is_err() {
                let mut status = self.status();
                status["warning"] = json!("登录成功，但钥匙串未能更新");
                return Ok(status);
            }
        }
        Ok(self.status())
    }

    pub fn dispatch(&mut self, args: &Value) -> Result<Value> {
        let action = args
            .get("action")
            .map_or(Some("status"), Value::as_str)
            .ok_or(INPUT)?;
        if action == "status" {
            return Ok(self.status());
        }
        if action == "logout" {
            self.shared.state().replace(None, Value::Null);
            self.forget()?;
            return Ok(self.status());
        }
        let host = self.config["host"]
            .as_str()
            .filter(|s| !s.is_empty() && self.config["enabled"] == true)
            .ok_or("请先启用账号来源")?;
        match action {
            "login" | "restore" => self.authenticate(host, args, action == "restore"),
            "profile" => {
                let _gate = self.shared.gate.lock().map_err(|_| RELOGIN)?;
                let session = self.shared.state().session.clone().ok_or(LOGIN)?;
                let quota = wire::profile(&session)?;
                self.shared.state().quota = quota;
                Ok(self.status())
            }
            "search" => {
                let target = self.target(Edition::Work(
                    args["wid"].as_i64().ok_or(INPUT)?,
                    args["code"].as_str().ok_or(INPUT)?,
                    args["ext"].as_str().ok_or(INPUT)?,
                ))?;
                let (session, generation) = {
                    let state = self.shared.state();
                    (state.session.clone(), state.generation)
                };
                // Anonymous search is intentional. Signing in invalidates all
                // prior tickets; even these candidates must be searched again.
                let (mut items, _) = target.search(|form| {
                    wire::api(host, "book/search", Some(form), session.as_deref())
                })?;
                self.shared
                    .state()
                    .publish(generation, &mut items, Instant::now())?;
                Ok(json!({"items":items}))
            }
            "test" => {
                let run = self.manual(args["ticket"].as_str().ok_or("请重新搜索")?)?;
                let started = Instant::now();
                let Outcome::Ready { size, .. } = run(Arc::default(), Arc::new(|_| {}), 60)? else {
                    return Err(EXPIRED.into());
                };
                Ok(
                    json!({"bytes":size,"seconds":started.elapsed().as_secs_f64(),"account":self.status()}),
                )
            }
            _ => Err(INPUT.into()),
        }
    }

    pub fn fallback(&self, md5: &str) -> Option<Fallback> {
        if self.config["enabled"] != true || self.config["fallback"] != true {
            return None;
        }
        let claim = Claim::new(&self.shared, &self.shared.state(), true)?;
        let target = self.target(Edition::File(md5));
        Some(Box::new(move |stop, report, timeout| {
            let started = Instant::now();
            claim.authorize(&stop)?;
            let target = target?;
            report(wire::progress(target.size.ok_or(INVALID)?, 0, 0.0));
            let (mut items, auto) = target.search(|form| {
                claim.authorize(&stop)?;
                wire::checked_api(
                    &claim.session.host,
                    "book/search",
                    Some(form),
                    Some(&claim.session),
                    || claim.authorize(&stop),
                )
            })?;
            claim.authorize(&stop)?;
            let now = Instant::now();
            if let Some(i) = auto {
                return claim.obtain(
                    items.swap_remove(i),
                    now + TTL,
                    started,
                    stop,
                    report,
                    timeout,
                );
            }
            require(!items.is_empty(), "Z-Library 没有匹配版本")?;
            claim
                .shared
                .state()
                .publish(claim.generation, &mut items, now)?;
            Ok(Outcome::Review(items))
        }))
    }

    pub fn manual(&self, ticket: &str) -> Result<Fallback> {
        let mut state = self.shared.state();
        let (expiry, hit) = state.tickets.remove(ticket).ok_or(EXPIRED)?;
        require(expiry > Instant::now(), EXPIRED)?;
        let claim = Claim::new(&self.shared, &state, false).ok_or(LOGIN)?;
        Ok(Box::new(move |stop, report, timeout| {
            claim.obtain(hit, expiry, Instant::now(), stop, report, timeout)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(folder: &Path) -> Provider {
        Provider {
            home: folder.to_owned(),
            marker: folder.join("Mirrors/keychain-host"),
            config: json!({"host":"sample","enabled":true,"fallback":false}),
            variants: json!({}),
            shared: Arc::default(),
        }
    }

    fn session() -> Arc<Session> {
        Arc::new(Session {
            host: "sample".into(),
            uid: "17".into(),
            key: "example-session".into(),
        })
    }

    fn issue(provider: &Provider) -> Result<String> {
        let mut state = provider.shared.state();
        let generation = state.generation;
        let mut items = [json!({"title":"Example"})];
        state.publish(generation, &mut items, Instant::now())?;
        Ok(text(&items[0]["ticket"]))
    }

    #[test]
    fn login_requires_the_displayed_host_before_credentials() -> Result<()> {
        let tmp = crate::test_home()?;
        let mut account = provider(tmp.path());
        for args in [
            json!({"action":"login"}),
            json!({"action":"login","host":null}),
            json!({"action":"login","host":"previous"}),
        ] {
            assert_eq!(
                account.dispatch(&args).unwrap_err().to_string(),
                "账号来源已变更"
            );
        }
        let current = json!({"action":"login","host":"sample"});
        assert_eq!(
            account.dispatch(&current).unwrap_err().to_string(),
            "缺少账号或密码"
        );
        Ok(())
    }

    #[test]
    fn disabling_fallback_revokes_pending_auto_claims_only() -> Result<()> {
        let tmp = crate::test_home()?;
        let mut account = provider(tmp.path());
        let off = account.config.clone();
        let on = json!({"host":"sample","enabled":true,"fallback":true});
        account.sync(&on)?;
        account
            .shared
            .state()
            .replace(Some(session()), json!({"used":0,"limit":1}));
        let queued = account.fallback("unused").unwrap();
        let automatic = Claim::new(&account.shared, &account.shared.state(), true).unwrap();
        let manual = Claim::new(&account.shared, &account.shared.state(), false).unwrap();
        let ticket = issue(&account)?;
        let stop = Stop::default();
        automatic.authorize(&stop)?;
        account.sync(&off)?;
        assert!(account.fallback("unused").is_none());
        assert!(automatic.authorize(&stop).is_err());
        manual.authorize(&stop)?;
        let _manual = account.manual(&ticket)?;
        account.sync(&on)?;
        assert!(automatic.authorize(&stop).is_err());
        let error = queued(stop, Arc::new(|_| panic!("revoked task started")), 1800)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "请先启用备用来源");
        Ok(())
    }

    #[test]
    fn anonymous_tickets_do_not_carry_over_and_claims_are_single_use() -> Result<()> {
        let tmp = crate::test_home()?;
        let account = provider(tmp.path());
        let ticket = issue(&account)?;
        assert!(account.fallback("unused").is_none());
        account
            .shared
            .state()
            .replace(Some(session()), json!({"used":1,"limit":10}));
        assert!(account.manual(&ticket).is_err());
        let ticket = issue(&account)?;
        assert_eq!(ticket.len(), 32);
        let _run = account.manual(&ticket)?;
        assert!(account.manual(&ticket).is_err());
        let expired = issue(&account)?;
        account.shared.state().tickets.get_mut(&expired).unwrap().0 = Instant::now();
        assert!(account.manual(&expired).is_err());
        assert_eq!(account.status()["used"], 1);
        assert!(!account.status().to_string().contains("example-session"));
        Ok(())
    }

    #[test]
    fn catalog_or_host_change_revokes_inflight_search_and_queued_claim() -> Result<()> {
        let tmp = crate::test_home()?;
        let mut account = provider(tmp.path());
        account
            .shared
            .state()
            .replace(Some(session()), json!({"used":0,"limit":1}));
        let old = account.shared.state().generation;
        let claim = Claim::new(&account.shared, &account.shared.state(), false).unwrap();
        account.shared.state().invalidate();
        assert!(account
            .shared
            .state()
            .publish(old, &mut [json!({})], Instant::now())
            .is_err());
        assert!(claim.check(&Arc::default()).is_err());
        let new_ticket = issue(&account)?;
        account.sync(&json!({"host":"changed","enabled":true,"fallback":true}))?;
        assert!(account.manual(&new_ticket).is_err());
        assert_eq!(account.status()["connected"], false);
        assert!(account.status().get("used").is_none());
        assert!(account
            .dispatch(&json!({"action":"login","host":"sample"}))
            .is_err());
        assert!(account.dispatch(&json!({"action":"restore"})).is_err());
        Ok(())
    }

    #[test]
    fn validate_host_key_and_metered_quota() {
        let s = session();
        assert!(s.validate("sample").is_ok());
        assert!(s.validate("other").is_err());
        let mut bad = session();
        Arc::get_mut(&mut bad).unwrap().key = "key; injected".to_owned();
        assert!(bad.validate("sample").is_err());
        assert!(check_quota(&json!({"used":0,"limit":1})).is_ok());
        for q in [
            json!({"used":1,"limit":1}),
            json!({"used":null,"limit":1}),
            json!({"used":0}),
        ] {
            assert!(check_quota(&q).is_err());
        }
    }
}
