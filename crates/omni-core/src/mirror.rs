//! A library starts with no mirrors. Every imported source needs explicit activation.
use crate::{require, ro, storage, transfer, Result};
use regex::Regex;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, LazyLock, Mutex},
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

const INVALID: &str = "镜像配置无效";
const MAX_CONFIG: u64 = 2_000_000;
const MAX_SAMPLE: u64 = 8 * 1024 * 1024;
const COOLDOWN: u64 = 30 * 60;
const FAILURE_LIMIT: u64 = 3;
static HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}$").unwrap());
static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9.-]{1,90}$").unwrap());
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{C}\p{Z}&&[^ ]]").unwrap());

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn hash(data: &[u8]) -> String {
    crate::hex_digest(Sha256::digest(data))
}
fn check(ok: bool) -> Result<()> {
    require(ok, INVALID)
}
fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn host_ok(s: &str) -> bool {
    HOST.is_match(s)
        && s.len() <= 253
        && s.split('.')
            .all(|p| p.len() <= 63 && !p.starts_with('-') && !p.ends_with('-'))
        && ![".local", ".localhost", ".internal", ".home.arpa"]
            .iter()
            .any(|suffix| s.ends_with(suffix))
}
fn check_url(s: &str, template: bool) -> Result<&str> {
    // Validate raw authority before URL normalization can drop credentials or a port.
    check(s.len() <= 1500 && s.is_ascii() && s.matches("{md5}").count() == usize::from(template))?;
    let (scheme, raw) = s.split_once("://").ok_or(INVALID)?;
    check(scheme.eq_ignore_ascii_case("https"))?;
    let host = raw.split(['/', '?', '#']).next().unwrap_or_default();
    let normalized = s.replace("{md5}", "0");
    check(
        host_ok(host)
            && normalized
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'{' | b'}' | b'#')),
    )?;
    let url = Url::parse(&normalized).map_err(|_| INVALID)?;
    check(
        url.host_str() == Some(host)
            && !url.query_pairs().any(|(key, _)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "token"
                        | "key"
                        | "access_token"
                        | "api_key"
                        | "apikey"
                        | "password"
                        | "auth"
                        | "session"
                        | "cookie"
                )
            }),
    )?;
    Ok(host)
}

fn empty_provider() -> Value {
    json!({"host":"","enabled":false,"fallback":false})
}
fn only(obj: &Value, keys: &[&str]) -> Result<()> {
    check(
        obj.as_object()
            .is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str()))),
    )
}
fn validate_provider(p: &Value) -> Result<()> {
    only(p, &["host", "enabled", "fallback"])?;
    let host = p["host"].as_str().ok_or(INVALID)?;
    let on = p["enabled"].as_bool().ok_or(INVALID)?;
    let fallback = p["fallback"].as_bool().ok_or(INVALID)?;
    check((host.is_empty() && !on || host_ok(host)) && (on || !fallback))
}

fn validate(config: &Value) -> Result<()> {
    only(config, &["schema", "sources", "provider"])?;
    check(config["schema"].as_u64() == Some(1))?;
    if let Some(p) = config.get("provider") {
        validate_provider(p)?;
    }
    let entries = config["sources"].as_array().ok_or(INVALID)?;
    check(entries.len() <= 64)?;
    let mut ids = HashSet::new();
    let mut routes = HashSet::new();
    for entry in entries {
        only(
            entry,
            &[
                "id",
                "name",
                "url",
                "enabled",
                "gateway",
                "files",
                "downloadHosts",
            ],
        )?;
        let id = entry["id"].as_str().ok_or(INVALID)?;
        let name = entry["name"].as_str().ok_or(INVALID)?;
        check(
            id != "auto"
                && ID.is_match(id)
                && ids.insert(id)
                && !name.trim().is_empty()
                && name.trim().chars().count() <= 80
                && !HIDDEN.is_match(name)
                && entry.get("enabled").is_none_or(Value::is_boolean),
        )?;
        let mut has_hosts = false;
        if let Some(v) = entry.get("downloadHosts") {
            let hosts = v.as_array().ok_or(INVALID)?;
            check(hosts.len() <= 32 && hosts.iter().all(|h| h.as_str().is_some_and(host_ok)))?;
            has_hosts = !hosts.is_empty();
        }
        if let Some(files) = entry.get("files") {
            let files = files.as_object().ok_or(INVALID)?;
            check(
                !files.is_empty()
                    && files.len() <= 4096
                    && !has_hosts
                    && entry.get("url").is_none()
                    && entry.get("gateway").is_none(),
            )?;
            for (md, item) in files {
                check(hex(md, 32))?;
                if let Some(s) = item.as_str() {
                    check_url(s, false)?;
                    continue;
                }
                only(item, &["url", "member", "size", "sha256"])?;
                let member = item["member"].as_str().ok_or(INVALID)?;
                check(
                    member.to_ascii_lowercase().ends_with(".pdf")
                        && !member.starts_with('/')
                        && !member.contains(['\\', ':', '\0'])
                        && !member.split('/').any(|part| part == "..")
                        && item["size"]
                            .as_u64()
                            .is_some_and(|n| (1..=256 * 1024 * 1024).contains(&n))
                        && item["sha256"].as_str().is_some_and(|h| hex(h, 64)),
                )?;
                check_url(item["url"].as_str().ok_or(INVALID)?, false)?;
            }
        } else {
            let url = entry["url"].as_str().ok_or(INVALID)?;
            check_url(url, true)?;
            let key = if let Some(g) = entry.get("gateway") {
                let host = g.as_str().ok_or(INVALID)?;
                check(!has_hosts && host_ok(host))?;
                host
            } else {
                url
            };
            check(routes.insert(key))?;
        }
    }
    Ok(())
}

fn signature(entry: &Value) -> String {
    let mut data = entry.clone();
    data.as_object_mut().unwrap().remove("enabled");
    crate::legacy_digest(data)
}
fn read(path: &Path) -> Result<Vec<u8>> {
    require(path.symlink_metadata()?.is_file(), "来源文件无效或过大")?;
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_CONFIG + 1)
        .read_to_end(&mut data)?;
    require(data.len() as u64 <= MAX_CONFIG, "来源文件无效或过大")?;
    Ok(data)
}
fn parse(data: &[u8]) -> Result<Value> {
    let mut cfg: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
    validate(&cfg)?;
    if cfg.get("provider").is_none() {
        cfg["provider"] = empty_provider();
    }
    Ok(cfg)
}
fn enabled(entry: &Value) -> bool {
    entry["enabled"].as_bool().unwrap_or(true)
}
fn disable(entries: &mut Value) {
    for e in entries.as_array_mut().unwrap() {
        e["enabled"] = json!(false)
    }
}
fn route(entry: &Value, md: &str, stamp: &str) -> Option<Value> {
    let mut x = if let Some(map) = entry.get("files") {
        let item = map.get(md)?;
        let mut r = if item.is_string() {
            json!({"url":item})
        } else {
            item.clone()
        };
        r["name"] = entry["name"].clone();
        r["id"] = entry["id"].clone();
        r
    } else {
        entry.clone()
    };
    x["_signature"] = json!(stamp);
    Some(x)
}

struct State {
    config: Value,
    revision: Option<String>,
    warning: bool,
    signatures: HashMap<String, String>,
    health: Value,
    testing: HashSet<String>,
    skipped: HashSet<String>,
}
impl State {
    fn entries(&self) -> &[Value] {
        self.config["sources"].as_array().unwrap()
    }
    fn install(&mut self, config: Value, revision: Option<String>) {
        self.skipped.clear();
        self.config = config;
        self.signatures = self
            .entries()
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), signature(e)))
            .collect();
        self.revision = revision;
    }
    fn reload(&mut self, root: &Path) {
        let result = read(&root.join("sources.json")).and_then(|bytes| {
            let rev = hash(&bytes);
            if self.revision.as_ref() != Some(&rev) {
                self.install(parse(&bytes)?, Some(rev))
            }
            Ok(())
        });
        self.warning = result.is_err();
        if self.warning && self.revision.is_none() {
            if let Ok(mut old) = read(&root.join("previous.json")).and_then(|b| parse(&b)) {
                disable(&mut old["sources"]);
                old["provider"] = empty_provider();
                self.install(old, None)
            }
        }
    }
    fn status(&self, id: &str) -> &Value {
        let info = &self.health[id];
        if info["signature"].as_str() == self.signatures.get(id).map(String::as_str) {
            info
        } else {
            &Value::Null
        }
    }
    fn view(&self) -> Value {
        let items: Vec<_> = self
            .entries()
            .iter()
            .map(|e| {
                let id = e["id"].as_str().unwrap();
                let info = self.status(id);
                let count = e["files"].as_object().map_or(0, |o| o.len());
                let kind = if count > 0 {
                    "mapped"
                } else if e.get("gateway").is_some() {
                    "ipfs"
                } else {
                    "dl"
                };
                let mut m = json!({"id":id,"name":e["name"],"kind":kind,"url":e["url"],
                "enabled":enabled(e),"testing":self.testing.contains(id),"coverage":count,
                "paused":info["until"].as_u64().unwrap_or(0)>now()});
                if self.skipped.contains(id) {
                    m["skipped"] = json!(true);
                }
                for k in [
                    "signature",
                    "at",
                    "ms",
                    "bps",
                    "failures",
                    "ok",
                    "reason",
                    "until",
                ] {
                    if let Some(v) = info.get(k) {
                        m[k] = v.clone()
                    }
                }
                m
            })
            .collect();
        json!({"mirrors":items,"revision":self.revision,"warning":if self.warning{INVALID}else{""}})
    }
    fn write(&mut self, root: &Path, cfg: Value) -> Result<()> {
        validate(&cfg)?;
        let data = serde_json::to_vec_pretty(&cfg)?;
        check(data.len() as u64 <= MAX_CONFIG)?;
        if !self.warning {
            storage::save(&root.join("previous.json"), &self.config)?;
        }
        storage::save(&root.join("sources.json"), &cfg)?;
        self.install(cfg, Some(hash(&data)));
        self.warning = false;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Store {
    home: PathBuf,
    root: PathBuf,
    state: Arc<Mutex<State>>,
}
impl Store {
    pub fn new(home: &Path) -> Result<Self> {
        let root = home.join("Mirrors");
        check(!root.is_symlink())?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(&root)?;
        let config = json!({"schema":1,"sources":[],"provider":empty_provider()});
        if !root.join("sources.json").try_exists()? {
            storage::save(&root.join("sources.json"), &config)?;
        }
        let health = read(&root.join("health.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let mut state = State {
            config,
            revision: None,
            warning: false,
            signatures: HashMap::new(),
            health,
            testing: HashSet::new(),
            skipped: HashSet::new(),
        };
        state.reload(&root);
        Ok(Self {
            home: home.to_owned(),
            root,
            state: Arc::new(Mutex::new(state)),
        })
    }
    pub fn provider(&self) -> Value {
        self.state.lock().unwrap().config["provider"].clone()
    }
    pub fn set_provider(&self, config: &Value) -> Result<()> {
        validate_provider(config)?;
        let mut state = self.state.lock().unwrap();
        state.reload(&self.root);
        let mut cfg = state.config.clone();
        cfg["provider"] = config.clone();
        state.write(&self.root, cfg)
    }
    pub fn dispatch(&self, args: &Value) -> Result<Value> {
        let mut state = self.state.lock().unwrap();
        state.reload(&self.root);
        if args.get("action").is_none() {
            return Ok(state.view());
        }
        let op = args["action"].as_str().ok_or(INVALID)?;
        let ident = match args.get("id") {
            None | Some(Value::Null) => None,
            Some(id) => Some(id.as_str().ok_or(INVALID)?),
        };
        if op == "export" {
            check(!state.warning)?;
            let dest = Path::new(args["path"].as_str().ok_or(INVALID)?);
            require(
                dest.is_absolute()
                    && dest.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                        matches!(s.to_ascii_lowercase().as_str(), "json" | "omnisources")
                    }),
                "请选择 .omnisources 文件",
            )?;
            let mut temp = tempfile::NamedTempFile::new_in(dest.parent().ok_or(INVALID)?)?;
            serde_json::to_writer_pretty(&mut temp, &state.config)?;
            temp.as_file().sync_all()?;
            temp.persist_noclobber(dest).map_err(|e| {
                if e.error.kind() == io::ErrorKind::AlreadyExists {
                    "文件已存在，请选择其他文件名"
                } else {
                    "无法读写文件，请检查目录"
                }
            })?;
            return Ok(state.view());
        }
        require(
            args["revision"] == json!(state.revision),
            "镜像列表已更新，请重新打开",
        )?;
        if op == "test" {
            // A probe contacts remote hosts. Only test the exact list the user confirmed.
            check(!state.warning)?;
            self.probe(&mut state, ident, args.get("md5"))?;
            return Ok(state.view());
        }
        let mut cfg = state.config.clone();
        let items = cfg["sources"].as_array_mut().unwrap();
        match op {
            "add" => {
                let url = args["url"].as_str().ok_or(INVALID)?;
                let host = check_url(url, true)?;
                let name = match args.get("name") {
                    None => None,
                    Some(v) => Some(v.as_str().ok_or(INVALID)?),
                };
                let name = name.filter(|s| !s.is_empty()).unwrap_or(host);
                items.push(json!({"id":format!("custom-{}",&hash(url.as_bytes())[..16]),"url":url,"name":name}))
            }
            "reset" => items.clear(),
            "import" => {
                let incoming = if let Some(dest) = args.get("path") {
                    let p = Path::new(dest.as_str().ok_or(INVALID)?);
                    check(p.is_absolute())?;
                    serde_json::from_slice(&read(p)?).map_err(|_| INVALID)?
                } else {
                    args["config"].clone()
                };
                validate(&incoming)?;
                cfg["sources"] = incoming["sources"].clone();
                disable(&mut cfg["sources"]);
                if let Some(p) = incoming.get("provider") {
                    cfg["provider"] = p.clone();
                    cfg["provider"]["enabled"] = json!(false);
                    cfg["provider"]["fallback"] = json!(false)
                }
            }
            "toggle" | "delete" => {
                let i = items
                    .iter()
                    .position(|e| e["id"].as_str() == ident)
                    .ok_or(INVALID)?;
                if op == "toggle" {
                    items[i]["enabled"] = json!(!enabled(&items[i]))
                } else {
                    items.remove(i);
                }
            }
            _ => return Err(INVALID.into()),
        }
        state.write(&self.root, cfg)?;
        Ok(state.view())
    }

    #[cfg(test)]
    pub fn sources(&self, requested: &str, md5: &str) -> Result<Vec<Value>> {
        Ok(self.select(requested, md5)?.0)
    }

    // Selection and its explanation must use the same snapshot. A nonempty
    // configuration can have zero routes for this file, or only paused ones.
    pub fn select(&self, requested: &str, md5: &str) -> Result<(Vec<Value>, &'static str)> {
        check(hex(md5, 32))?;
        let mut state = self.state.lock().unwrap();
        state.reload(&self.root);
        let time = now();
        let mut routes = Vec::new();
        let mut enabled_sources = false;
        let mut cooling = false;
        for entry in state.entries() {
            let id = entry["id"].as_str().unwrap();
            if !enabled(entry) || requested != "auto" && requested != id {
                continue;
            }
            enabled_sources = true;
            if let Some(r) = route(entry, md5, &state.signatures[id]) {
                let info = state.status(id);
                let until = info["until"].as_u64().unwrap_or(0);
                if requested == "auto" && until > time {
                    cooling = true;
                    continue;
                }
                // After cooldown, sample the failing lane before ordinary healthy mirrors.
                let rank = (
                    entry.get("files").is_none(),
                    entry.get("gateway").is_some(),
                    until == 0,
                    info["failures"].as_u64().unwrap_or(0),
                    Reverse(info["bps"].as_u64().unwrap_or(0)),
                );
                routes.push((rank, r))
            }
        }
        routes.sort_by_key(|r| r.0);
        let reason = if cooling {
            "匹配该文件的来源均已暂停，请在管理下载源中查看恢复时间或手动选择镜像重试"
        } else if enabled_sources {
            "已启用的来源不覆盖此文件，请选择其他来源"
        } else if requested != "auto" {
            "所选来源已关闭或移除，请切换至自动或其他来源"
        } else {
            "未启用可用来源，请在下载设置中添加或启用来源"
        };
        Ok((routes.into_iter().map(|(_, v)| v).collect(), reason))
    }

    pub fn observe(&self, route: &Value, ok: bool, seconds: f64, size: u64, reason: &str) {
        let Some(id) = route["id"].as_str() else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        let Some(stamp) = state.signatures.get(id).cloned() else {
            return;
        };
        if route["_signature"] != stamp
            || !state.entries().iter().any(|e| e["id"] == id && enabled(e))
        {
            return;
        }
        state.skipped.remove(id);
        let old = state.status(id);
        let fail = if ok {
            0
        } else {
            old["failures"].as_u64().unwrap_or(0).saturating_add(1)
        };
        let bps = if ok {
            (size as f64 / seconds.max(0.001)).round() as u64
        } else {
            old["bps"].as_u64().unwrap_or(0)
        };
        let time = now();
        state.health[id] = json!({
            "signature":stamp,"ok":ok,"at":time,
            "ms":(seconds*1000.0).round() as u64,"bps":bps,"failures":fail,
            "reason":reason,"until":if fail>=FAILURE_LIMIT{time+COOLDOWN}else{0}
        });
        // Losing telemetry must not invalidate an otherwise verified download.
        let _ = storage::save(&self.root.join("health.json"), &state.health);
    }

    fn probe(&self, state: &mut State, ident: Option<&str>, md: Option<&Value>) -> Result<()> {
        if !state.testing.is_empty() {
            return Ok(());
        }
        let md = match md {
            None | Some(Value::Null) => None,
            Some(v) => {
                let s = v.as_str().ok_or(INVALID)?;
                check(hex(s, 32))?;
                Some(s.to_owned())
            }
        };
        let entries: Vec<_> = state
            .entries()
            .iter()
            .filter(|e| enabled(e) && ident.is_none_or(|s| e["id"] == s))
            .cloned()
            .collect();
        check(!entries.is_empty())?;
        state
            .testing
            .extend(entries.iter().map(|e| e["id"].as_str().unwrap().to_owned()));
        let me = self.clone();
        let spawned = thread::Builder::new()
            .name("mirror-test".into())
            .spawn(move || {
                for e in entries {
                    let id = e["id"].as_str().unwrap();
                    let mut current = me.state.lock().unwrap();
                    if !current.entries().contains(&e) {
                        current.testing.remove(id);
                        continue;
                    }
                    let stamp = current.signatures[id].clone();
                    drop(current);
                    let start = Instant::now();
                    let result = me.sample(&e, md.as_deref(), &stamp);
                    let (ok, size, reason) = match result {
                        Ok(Some(n)) => (true, n, String::new()),
                        Ok(None) => {
                            // No transfer was attempted. Do not penalize a source
                            // for a catalog lacking a suitable speed-test sample.
                            let mut current = me.state.lock().unwrap();
                            if current.signatures.get(id) == Some(&stamp) {
                                current.skipped.insert(id.to_owned());
                            }
                            current.testing.remove(id);
                            continue;
                        }
                        Err(err) => (false, 0, err.to_string()),
                    };
                    me.observe(
                        &json!({"id":id,"_signature":stamp}),
                        ok,
                        start.elapsed().as_secs_f64(),
                        size,
                        &reason,
                    );
                    me.state.lock().unwrap().testing.remove(id);
                }
            });
        if let Err(err) = spawned {
            state.testing.clear();
            return Err(err.into());
        }
        Ok(())
    }

    fn sample(&self, entry: &Value, requested: Option<&str>, stamp: &str) -> Result<Option<u64>> {
        let db = ro(&self.home.join("catalog-local.sqlite"))?;
        let sample: Option<(String, u64)> = {
            let mut find=db.prepare("select md5, 大小 from files where md5=? and 大小 between 1 and 8388608 and coalesce(损坏,'')!='Y' and coalesce(下架,'') not in ('del','no')")?;
            let row = |r: &rusqlite::Row<'_>| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?));
            if let Some(want) = requested {
                find.query_row([want], row).optional()?
            } else if let Some(files) = entry["files"].as_object() {
                let mut picked = None;
                for md in files.keys() {
                    picked = find.query_row([md], row).optional()?;
                    if picked.is_some() {
                        break;
                    }
                }
                picked
            } else {
                db.query_row("select md5,大小 from files where 大小 between 1 and 8388608 and 格式 in ('epub','pdf','txt') and coalesce(损坏,'')!='Y' and coalesce(下架,'') not in ('del','no') order by 大小,md5 limit 1",[],row).optional()?
            }
        };
        let Some((md, size)) = sample else {
            return Ok(None);
        };
        check(hex(&md, 32))?;
        let Some(route) = route(entry, &md, stamp) else {
            return Ok(None);
        };
        if route["size"].as_u64().unwrap_or(0) > MAX_SAMPLE {
            return Ok(None);
        }
        drop(db);
        transfer::race(
            vec![route],
            &md,
            size,
            transfer::Limits {
                parallel: 1,
                timeout: 22,
            },
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
            None,
        )?;
        Ok(Some(size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = "https://mirror.example.org/{md5}";
    const MD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn edit(store: &Store, mut args: Value) -> Result<Value> {
        args["revision"] = store.dispatch(&json!({}))?["revision"].clone();
        store.dispatch(&args)
    }

    #[test]
    fn reject_bad_urls_secrets_and_malformed_maps() {
        for u in [
            "http://example.org/{md5}",
            "https://example.org/{md5}?%74oken=secret",
            "https://user:pass@example.org/{md5}",
            "https://localhost/{md5}",
            "https://127.0.0.1/{md5}",
            "https://example.org:443/{md5}",
            "https://example.org/{md5}{md5}",
            "https://example.org/{md5}#redirect",
        ] {
            assert!(check_url(u, true).is_err(), "{u}");
        }
        let mut source = json!({"name":"Archive","id":"zip","files":{(MD):{
            "url":"https://mirror.example.org/a.zip","member":"files/a.pdf","size":1234,"sha256":MD.repeat(2)
        }}});
        let valid = |s: &Value| validate(&json!({"schema":1,"sources":[s]})).is_ok();
        assert!(valid(&source));
        source["files"][MD]["member"] = json!("../a.pdf");
        assert!(!valid(&source));
        assert!(!valid(&json!({"name":"X","id":"auto","url":TEMPLATE})));
        assert!(!valid(
            &json!({"name":"X","id":"x","url":TEMPLATE,"downloadHosts":["localhost"]})
        ));
        assert!(
            validate_provider(&json!({"host":"example.org","enabled":false,"fallback":true}))
                .is_err()
        );
        assert!(validate_provider(
            &json!({"host":"example.org:8080","enabled":true,"fallback":false})
        )
        .is_err());
    }
    #[test]
    fn import_export_disabled_and_optimistic_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(&temp.path().join("app"))?;
        assert!(store.sources("auto", MD)?.is_empty());
        let config = json!({"schema":1,"sources":[
            {"name":"First","id":"x","url":TEMPLATE},
            {"name":"Map","id":"mapped","enabled":true,"files":{(MD):"https://files.example.org/a.pdf"}},
            {"name":"Gateway","id":"gw","url":TEMPLATE,"gateway":"gw.example.org"}],
            "provider":{"host":"account.example.org","enabled":true,"fallback":true}});
        let before = edit(&store, json!({"action":"import","config":config}))?;
        assert!(store.sources("auto", MD)?.is_empty());
        assert_eq!(store.provider()["enabled"], false);
        assert_eq!(store.provider()["fallback"], false);
        for id in ["x", "gw", "mapped"] {
            edit(&store, json!({"action":"toggle","id":id}))?;
        }
        assert!(store
            .dispatch(&json!({"action":"reset","revision":before["revision"]}))
            .is_err());
        let sources = store.sources("auto", MD)?;
        assert_eq!(sources[0]["url"], "https://files.example.org/a.pdf");
        assert_eq!(sources[1]["id"], "x");
        assert_eq!(sources[2]["id"], "gw");
        assert!(store.sources("mapped", &"b".repeat(32))?.is_empty());
        let path = temp.path().join("sources.omnisources");
        let export = json!({"action":"export","path":path});
        store.dispatch(&export)?;
        assert!(store.dispatch(&export).is_err());
        edit(&store, json!({"action":"reset"}))?;
        let after = edit(&store, json!({"action":"import","path":path}))?;
        assert_eq!(after["mirrors"].as_array().unwrap().len(), 3);
        assert!(store.sources("auto", MD)?.is_empty());
        Ok(())
    }

    #[test]
    fn signatures_health_cooldown_and_late_observation() -> Result<()> {
        // Python's sorted JSON escapes non-BMP codepoints as UTF-16 pairs.
        let row = json!({"name":"中文📚","id":"sample","enabled":false,"url":TEMPLATE});
        let python=br#"{"id": "sample", "name": "\u4e2d\u6587\ud83d\udcda", "url": "https://mirror.example.org/{md5}"}"#;
        assert_eq!(signature(&row), hash(python));
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path())?;
        edit(&store, json!({"action":"add","url":TEMPLATE}))?;
        let route = store.sources("auto", MD)?.pop().unwrap();
        let id = route["id"].as_str().unwrap();
        for _ in 0..3 {
            store.observe(&route, false, 0.05, 0, "timeout")
        }
        assert!(store.sources("auto", MD)?.is_empty());
        assert_eq!(store.sources(id, MD)?.len(), 1);
        let second = Store::new(temp.path())?;
        let view = second.dispatch(&json!({}))?;
        assert_eq!(view["mirrors"][0]["paused"], true);
        assert_eq!(view["mirrors"][0]["signature"], route["_signature"]);
        second.observe(&route, true, 0.5, 90, "");
        assert_eq!(second.dispatch(&json!({}))?["mirrors"][0]["bps"], 180);
        edit(
            &second,
            json!({"action":"import","config":{"schema":1,"sources":[
             {"id":id,"name":"another","url":"https://second.example.org/{md5}"}]}}),
        )?;
        edit(&second, json!({"action":"toggle","id":id}))?;
        second.observe(&route, false, 0.3, 0, "stale");
        assert!(second.dispatch(&json!({}))?["mirrors"][0]
            .get("failures")
            .is_none());
        Ok(())
    }

    #[test]
    fn mixed_case_https_keeps_url_and_defaults_name_to_checked_host() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path())?;
        let mixed = "HtTpS://mirror.example.org/Case/{md5}";
        let view = edit(&store, json!({"action":"add","url":mixed}))?;
        assert_eq!(view["mirrors"][0]["name"], "mirror.example.org");
        assert_eq!(view["mirrors"][0]["url"], mixed);
        assert!(view["mirrors"][0].get("signature").is_none());
        let uppercase = "HTTPS://example.org?file={md5}";
        let view = edit(&store, json!({"action":"add","name":"","url":uppercase}))?;
        assert_eq!(view["mirrors"][1]["name"], "example.org");
        assert_eq!(Store::new(temp.path())?.sources("auto", MD)?.len(), 2);
        assert!(check_url("HtTp://mirror.example.org/{md5}", true).is_err());
        assert!(check_url("HTTPS://user:pw@mirror.example.org/{md5}", true).is_err());
        Ok(())
    }

    #[test]
    fn absent_sample_is_not_a_failed_transfer() -> Result<()> {
        let dir = crate::test_home()?;
        crate::packages::open(dir.path())?;
        let store = Store::new(dir.path())?;
        let empty = store.select("auto", MD)?;
        assert!(empty.0.is_empty() && empty.1.starts_with("未启用"));
        edit(
            &store,
            json!({"action":"import","config":{"schema":1,"sources":[
                {"id":"limited","name":"Fixture","files":{MD:"https://books.example.org/book.epub"}}
            ]}}),
        )?;
        edit(&store, json!({"action":"toggle","id":"limited"}))?;
        let route = store.sources("auto", MD)?.pop().unwrap();
        assert!(store
            .sample(&route, None, route["_signature"].as_str().unwrap())?
            .is_none());
        for _ in 0..3 {
            store.observe(&route, false, 0.01, 0, "timeout");
        }
        assert!(store.select("auto", MD)?.1.contains("暂停"));
        assert!(store.select("auto", &"b".repeat(32))?.1.contains("不覆盖"));
        assert!(store.select("missing", MD)?.1.contains("关闭"));
        assert_eq!(store.sources("limited", MD)?.len(), 1);
        Ok(())
    }

    #[test]
    fn probe_rejects_stale_or_missing_revision_before_spawning() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path())?;
        let old = store.dispatch(&json!({}))?;
        edit(&store, json!({"action":"add","url":TEMPLATE}))?;
        for request in [
            json!({"action":"test","revision":old["revision"]}),
            json!({"action":"test"}),
        ] {
            assert_eq!(
                store.dispatch(&request).unwrap_err().to_string(),
                "镜像列表已更新，请重新打开"
            );
        }
        assert!(store.state.lock().unwrap().testing.is_empty());
        assert!(!store.root.join("health.json").exists());
        Ok(())
    }

    #[test]
    fn corrupted_disk_config_never_reactivates_previous_mirrors() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let s = Store::new(temp.path())?;
        edit(&s, json!({"action":"add","url":TEMPLATE}))?;
        edit(&s, json!({"action":"reset"}))?;
        fs::write(s.root.join("sources.json"), b"broken")?;
        let reopened = Store::new(temp.path())?;
        let view = reopened.dispatch(&json!({}))?;
        assert_eq!(view["warning"], INVALID);
        assert_eq!(view["mirrors"][0]["enabled"], false);
        assert!(reopened.sources("auto", MD)?.is_empty());
        assert!(reopened.dispatch(&json!({"action":"test"})).is_err());
        Ok(())
    }
}
