// An ordinary library owns a Runtime. Encrypted libraries have no runtime,
// playback or RPC surface: the server only handles immutable ciphertext.
use super::*;
use axum::{body::Bytes, extract::Path as Route};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex};

#[derive(Clone, Serialize, Deserialize)]
struct Space {
    id: String,
    name: String,
    encrypted: bool,
    #[serde(default)]
    head: String,
    #[serde(default)]
    forks: Vec<String>,
}
pub(super) struct Cloud {
    root: PathBuf,
    pub auth: Vec<u8>,
    entries: Mutex<Vec<Space>>,
    live: Mutex<HashMap<String, Shared>>,
}
pub(super) type Fleet = Arc<Cloud>;
fn valid(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
fn server(rt: Runtime) -> Shared {
    Arc::new(Server {
        files: Default::default(),
        rt,
        transfers: tokio::sync::Semaphore::new(3),
        history: Default::default(),
        streams: Default::default(),
    })
}
impl Cloud {
    pub fn new(rt: Runtime, token: String) -> omni_core::Result<Fleet> {
        let root = rt.home.join("CloudSpaces");
        fs::create_dir_all(&root)?;
        if root.canonicalize()? != root {
            return Err("Invalid registry".into());
        }
        let path = root.join("registry.json");
        let entries: Vec<Space> = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            vec![Space {
                id: "primary".into(),
                name: "云端媒体库".into(),
                encrypted: false,
                head: String::new(),
                forks: vec![],
            }]
        };
        if entries
            .first()
            .is_none_or(|v| v.id != "primary" || v.encrypted)
            || entries.iter().skip(1).any(|v| !media::valid_id(&v.id))
        {
            return Err("Invalid registry".into());
        }
        Ok(Arc::new(Self {
            root,
            auth: format!("Bearer {token}").into_bytes(),
            entries: Mutex::new(entries),
            live: Mutex::new(HashMap::from([("primary".into(), server(rt))])),
        }))
    }
    fn dir(&self, id: &str) -> Result<PathBuf> {
        if !media::valid_id(id) {
            return Err(bad());
        }
        let p = self.root.join(id);
        if p.canonicalize().map_err(|_| fail())? != p || !p.is_dir() {
            return Err(fail());
        }
        Ok(p)
    }
    fn ordinary(&self, id: &str) -> Result<Shared> {
        let mut cache = self.live.lock().map_err(|_| fail())?;
        if let Some(v) = cache.get(id) {
            return Ok(v.clone());
        }
        if !self
            .entries
            .lock()
            .map_err(|_| fail())?
            .iter()
            .any(|v| v.id == id && !v.encrypted)
        {
            return Err(bad());
        }
        let rt =
            Runtime::new(self.dir(id)?, self.root.join(".desktop-only")).map_err(|_| fail())?;
        rt.request("bootstrap", json!({})).map_err(user)?;
        let v = server(rt);
        cache.insert(id.into(), v.clone());
        Ok(v)
    }
    fn object(&self, id: &str, key: &str) -> Result<PathBuf> {
        if !valid(key)
            || !self
                .entries
                .lock()
                .map_err(|_| fail())?
                .iter()
                .any(|s| s.id == id && s.encrypted)
        {
            return Err(bad());
        }
        let p = self.dir(id)?.join(key);
        if p.is_symlink() {
            return Err(fail());
        }
        Ok(p)
    }
    fn edit(&self, a: Value) -> Result<Value> {
        let mut locked = self.entries.lock().map_err(|_| fail())?;
        let mut next = locked.clone();
        let action = a["action"].as_str().ok_or_else(bad)?;
        if action == "list" {
            return Ok(json!(&next));
        }
        let id = a["id"].as_str().ok_or_else(bad)?;
        if !media::valid_id(id) && id != "primary" {
            return Err(bad());
        }
        let found = next.iter().position(|s| s.id == id);
        let result = match action {
            "create" | "rename" => {
                let name = a["name"].as_str().ok_or_else(bad)?.trim();
                let encrypted = a["encrypted"] == true;
                if name.is_empty()
                    || name.chars().count() > 80
                    || name.chars().any(char::is_control)
                    || next
                        .iter()
                        .any(|s| s.id != id && s.name.eq_ignore_ascii_case(name))
                {
                    return Err(Error(StatusCode::CONFLICT, "库名无效或已使用".into()));
                }
                if action == "rename" {
                    let x = &mut next[found.ok_or_else(bad)?];
                    x.name = name.into();
                    json!(x)
                } else if let Some(i) = found {
                    if next[i].encrypted != encrypted || next[i].name != name {
                        return Err(bad());
                    }
                    return Ok(json!(next[i]));
                } else {
                    let dir = self.root.join(id);
                    fs::create_dir(&dir).map_err(|_| fail())?;
                    let space = Space {
                        id: id.into(),
                        name: name.into(),
                        encrypted,
                        head: String::new(),
                        forks: vec![],
                    };
                    next.push(space.clone());
                    json!(space)
                }
            }
            "publish" => {
                let v = &mut next[found.ok_or_else(bad)?];
                let new = a["head"].as_str().ok_or_else(bad)?;
                let old = a["base"].as_str().ok_or_else(bad)?;
                if !v.encrypted || !valid(new) || !self.dir(id)?.join(new).is_file() {
                    return Err(bad());
                }
                if v.head == new || v.forks.iter().any(|h| h == new) {
                    return Ok(json!(v));
                }
                if v.head == old && (v.forks.is_empty() || a["resolve"] == json!(v.forks)) {
                    v.head = new.into();
                    v.forks.clear();
                } else if !a["resolve"].is_null() {
                    return Err(Error(StatusCode::CONFLICT, "版本已变化，请重新对比".into()));
                } else {
                    // Keep the old revision in the encrypted parent chain. Only
                    // advance the exact branch named by the publishing client.
                    if let Some(fork) = v.forks.iter_mut().find(|h| h.as_str() == old) {
                        *fork = new.into()
                    } else {
                        v.forks.push(new.into())
                    }
                }
                json!(v)
            }
            _ => return Err(bad()),
        };
        if omni_core::storage::save(&self.root.join("registry.json"), &json!(&next)).is_err() {
            if action == "create" && found.is_none() {
                let _ = fs::remove_dir(self.root.join(id));
            }
            return Err(fail());
        }
        *locked = next;
        Ok(result)
    }
}
pub(super) async fn select(
    State(cloud): State<Fleet>,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    let id = match req.headers().get("x-omni-space") {
        Some(s) => s.to_str().map_err(|_| bad())?,
        None => req
            .uri()
            .query()
            .and_then(|q| q.strip_prefix("space="))
            .unwrap_or("primary"),
    }
    .to_owned();
    let s = thread(move || cloud.ordinary(&id)).await?;
    req.extensions_mut().insert(s);
    Ok(next.run(req).await)
}
pub(super) async fn manage(State(s): State<Fleet>, Json(a): Json<Value>) -> Result<Json<Value>> {
    thread(move || s.edit(a).map(Json)).await
}
pub(super) async fn put(
    State(s): State<Fleet>,
    Route((id, k)): Route<(String, String)>,
    bytes: Bytes,
) -> Result<StatusCode> {
    thread(move || {
        let p = s.object(&id, &k)?;
        if bytes.len() < 28 || omni_core::hex_digest(Sha256::digest(&bytes)) != k {
            return Err(bad());
        }
        if !p.exists() {
            use std::io::Write;
            let mut tmp =
                tempfile::NamedTempFile::new_in(p.parent().unwrap()).map_err(|_| fail())?;
            tmp.write_all(&bytes)
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| fail())?;
            if let Err(e) = tmp.persist_noclobber(&p) {
                if e.error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(fail());
                }
            }
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
pub(super) async fn read(
    State(s): State<Fleet>,
    Route((id, k)): Route<(String, String)>,
) -> Result<Response> {
    let p = s.object(&id, &k)?;
    let f = tokio::fs::File::open(p)
        .await
        .map_err(|_| Error(StatusCode::NOT_FOUND, "备份对象不存在".into()))?;
    Ok(Body::from_stream(ReaderStream::with_capacity(f, 128 * 1024)).into_response())
}
