//! One registry per desktop installation. A session is issued only after the
//! selected storage has passed its identity check. No path comes from a data RPC.
use crate::{media, require, token, Result, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex},
};

pub(crate) const MARKER: &str = ".omni-location";
const PRIMARY: &str = "primary";
const OFFLINE: &str = "媒体库不在线或目录身份不符，请接入原存储设备后重试";
const EXPIRED: &str = "媒体库已切换，请重新打开";
#[derive(Clone, Serialize, Deserialize)]
struct Place {
    id: String,
    name: String,
    path: PathBuf,
    managed: bool,
}

impl Place {
    fn check(&self) -> Result<()> {
        require(
            self.path.is_dir() && self.path.canonicalize().ok().as_ref() == Some(&self.path),
            OFFLINE,
        )?;
        if self.id != PRIMARY {
            let marker = self.path.join(MARKER);
            require(
                marker
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == 32)
                    && fs::read_to_string(marker).is_ok_and(|s| s == self.id)
                    && self
                        .path
                        .join("media.sqlite")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file()),
                OFFLINE,
            )?;
        }
        Ok(())
    }
    fn view(&self) -> Value {
        json!({"id":self.id,"name":self.name,"managed":self.managed,"online":self.check().is_ok(),
               "path":if self.managed{None}else{Some(self.path.file_name().unwrap_or_default().to_string_lossy())}})
    }
}
struct Session {
    id: String,
    place: Place,
    rt: Arc<Runtime>,
}
struct State {
    entries: Vec<Place>,
    active: Option<Session>,
}
pub struct Locations {
    pub primary: Arc<Runtime>,
    stable: PathBuf,
    state: Mutex<State>,
}
impl Locations {
    pub fn new(primary: Runtime, stable: PathBuf) -> Result<Self> {
        let path = primary.home.join("locations.json");
        crate::paths::check_link(&path)?;
        let entries: Vec<Place> = if path.try_exists()? {
            let rows: Vec<Place> = serde_json::from_slice(&fs::read(&path)?)?;
            require(
                rows.first()
                    .is_some_and(|p| p.id == PRIMARY && p.path == primary.home),
                "媒体库清单与应用目录不符",
            )?;
            for p in rows.iter().skip(1) {
                require(
                    media::valid_id(&p.id) && p.path.is_absolute(),
                    "媒体库清单损坏",
                )?;
            }
            rows
        } else {
            vec![Place {
                id: PRIMARY.into(),
                name: "本机媒体库".into(),
                path: primary.home.clone(),
                managed: true,
            }]
        };
        let registry = Self {
            primary: Arc::new(primary),
            stable: stable.canonicalize().unwrap_or(stable),
            state: Mutex::new(State {
                entries,
                active: None,
            }),
        };
        if !path.try_exists()? {
            let state = registry.state.lock().unwrap();
            registry.save(&state.entries)?;
        }
        Ok(registry)
    }

    fn save(&self, entries: &[Place]) -> Result<()> {
        let mut stage = tempfile::NamedTempFile::new_in(&self.primary.home)?;
        serde_json::to_writer(&mut stage, entries)?;
        stage.as_file().sync_all()?;
        stage.persist(self.primary.home.join("locations.json"))?;
        Ok(())
    }
    // A password-opened disk is deliberately absent from locations.json.
    // No ordinary "enter" call can reopen it after its session has ended.
    pub fn mount(&self, home: PathBuf, id: &str, name: &str) -> Result<Value> {
        let mut s = self.state.lock().map_err(|_| EXPIRED)?;
        require(s.active.is_none() && media::valid_id(id), "请先退出当前库")?;
        let mut rt = Runtime::existing(home, self.primary.legacy.clone())?;
        rt.access = self.primary.access.clone();
        let place = Place {
            id: id.into(),
            name: name.into(),
            path: rt.home.clone(),
            managed: true,
        };
        place.check()?;
        let ticket = token();
        let result = json!({"session":ticket,"place":{"id":id,"name":name,"managed":true,"online":true,"paired":true}});
        s.active = Some(Session {
            id: ticket,
            place,
            rt: Arc::new(rt),
        });
        Ok(result)
    }
    pub fn source(&self, id: &str) -> Result<Arc<Runtime>> {
        let s = self.state.lock().map_err(|_| EXPIRED)?;
        require(s.active.is_none(), "请先退出当前库")?;
        let p = s.entries.iter().find(|v| v.id == id).ok_or(EXPIRED)?;
        p.check()?;
        if id == PRIMARY {
            return Ok(self.primary.clone());
        }
        let mut rt = Runtime::existing(p.path.clone(), self.primary.legacy.clone())?;
        rt.access = self.primary.access.clone();
        Ok(Arc::new(rt))
    }
    pub fn resolve(&self, session: &str) -> Result<Arc<Runtime>> {
        let state = self.state.lock().map_err(|_| EXPIRED)?;
        let s = state
            .active
            .as_ref()
            .filter(|s| s.id == session)
            .ok_or(EXPIRED)?;
        s.place.check()?;
        Ok(s.rt.clone())
    }
    pub fn revoke_pair(&self) -> Option<String> {
        let mut s = self.state.lock().ok()?;
        let active = s.active.as_ref()?;
        if s.entries.iter().any(|p| p.id == active.place.id) {
            return None;
        }
        s.active.take().map(|v| v.id)
    }
    pub fn busy(&self) -> bool {
        self.state.lock().map_or(true, |s| {
            s.active
                .as_ref()
                .is_some_and(|a| a.rt.busy.load(Ordering::SeqCst) || a.rt.transferring())
        })
    }
    pub fn request(&self, req: &Value) -> Result<Value> {
        let mut s = self.state.lock().map_err(|_| EXPIRED)?;
        let action = media::arg(req, "action")?;
        if action == "list" {
            return Ok(Value::Array(s.entries.iter().map(Place::view).collect()));
        }
        if action == "leave" {
            let active = s
                .active
                .as_ref()
                .filter(|v| req["session"] == v.id)
                .ok_or(EXPIRED)?;
            require(
                !active.rt.transferring()
                    && (!active.rt.busy.load(Ordering::SeqCst) || active.place.check().is_err()),
                "请等待下载或当前操作完成后再切换",
            )?;
            s.active = None;
            return Ok(Value::Null);
        }
        if action == "rename" || action == "create" {
            let name = media::name(media::arg(req, "name")?)?;
            require(
                name.chars().count() <= 80
                    && !s.entries.iter().any(|p| {
                        p.name.eq_ignore_ascii_case(name)
                            && (action == "create" || req["id"] != p.id)
                    }),
                "库名已存在或超过 80 个字符",
            )?;
            let mut next = s.entries.clone();
            if action == "rename" {
                let p = next
                    .iter_mut()
                    .find(|p| p.id == req["id"])
                    .ok_or("未找到媒体库")?;
                p.name = name.into();
                self.save(&next)?;
                s.entries = next;
                return Ok(Value::Null);
            }
            let id = token();
            let managed = req.get("path").is_none_or(Value::is_null);
            let path = if managed {
                let base = self.primary.home.join("LocalMedia");
                crate::paths::check_link(&base)?;
                if !base.try_exists()? {
                    fs::create_dir(&base)?
                }
                let path = base.join(&id);
                fs::create_dir(&path)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                }
                path
            } else {
                let raw = PathBuf::from(media::arg(req, "path")?);
                require(
                    raw.is_absolute() && raw.symlink_metadata()?.is_dir(),
                    "请指定实际存在的空目录",
                )?;
                let path = raw.canonicalize()?;
                let overlaps = |base: &Path| {
                    let b = base.canonicalize().unwrap_or_else(|_| base.to_owned());
                    path.starts_with(&b) || b.starts_with(&path)
                };
                require(
                    !overlaps(&self.stable)
                        && !overlaps(&self.primary.legacy)
                        && !s.entries.iter().any(|p| overlaps(&p.path)),
                    "该位置已使用或与其他媒体库重叠",
                )?;
                path
            };
            require(
                fs::read_dir(&path)?.next().is_none(),
                "请指定空目录，已有文件不会被覆盖",
            )?;
            // Initialize away from the live directory, then publish only our two
            // new files with no-clobber semantics. Never chmod an external folder.
            let tmp = tempfile::tempdir_in(&path)?;
            drop(media::db(tmp.path())?);
            let mut marker = tempfile::NamedTempFile::new_in(&path)?;
            marker.write_all(id.as_bytes())?;
            marker.as_file().sync_all()?;
            let file = path.join("media.sqlite");
            let mut db = tempfile::NamedTempFile::new_in(&path)?;
            std::io::copy(
                &mut fs::File::open(tmp.path().join("media.sqlite"))?,
                &mut db,
            )?;
            db.as_file().sync_all()?;
            db.persist_noclobber(&file)?;
            let mark = path.join(MARKER);
            if let Err(err) = marker.persist_noclobber(&mark) {
                let _ = fs::remove_file(file);
                return Err(err.into());
            }
            let place = Place {
                id: id.clone(),
                name: name.into(),
                managed,
                path,
            };
            next.push(place.clone());
            if let Err(err) = self.save(&next) {
                let _ = fs::remove_file(mark);
                let _ = fs::remove_file(file);
                return Err(err);
            }
            s.entries = next;
            return Ok(place.view());
        }
        require(action == "enter", "未知位置操作")?;
        if let Some(old) = &s.active {
            require(
                s.entries.iter().any(|p| p.id == old.place.id),
                "请先锁定配对库",
            )?;
            require(
                !old.rt.transferring() && !old.rt.busy.load(Ordering::SeqCst),
                "请等待下载或当前操作完成后再切换",
            )?;
        }
        let place = s
            .entries
            .iter()
            .find(|p| p.id == req["id"])
            .ok_or("未找到媒体库")?
            .clone();
        place.check()?;
        let rt = if place.id == PRIMARY {
            self.primary.clone()
        } else {
            let mut rt = Runtime::existing(place.path.clone(), self.primary.legacy.clone())?;
            rt.access = self.primary.access.clone();
            Arc::new(rt)
        };
        let id = token();
        let result = json!({"session":id,"place":place.view()});
        s.active = Some(Session { id, place, rt });
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn registry(p: &Path) -> Result<Locations> {
        Locations::new(
            Runtime::new(p.join("existing"), p.join("legacy"))?,
            p.join("stable"),
        )
    }
    #[test]
    fn isolated_roots_and_stale_session() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path();
        let loc = registry(p)?;
        let open = |id: &str| -> Result<String> {
            Ok(loc.request(&json!({"action":"enter","id":id}))?["session"]
                .as_str()
                .unwrap()
                .to_owned())
        };
        let a = open("primary")?;
        let first = loc.resolve(&a)?;
        let id = first.request(
            "libraries",
            json!({"action":"create","kind":"music","name":"第一库独有"}),
        )?;
        first.access.set_unlocked(true);
        first.request(
            "libraries",
            json!({"action":"visibility","id":id["id"],"hidden":true}),
        )?;
        let created = loc.request(&json!({"action":"create","name":"二号"}))?;
        let second_id = created["id"].as_str().unwrap();
        first.busy.store(true, Ordering::SeqCst);
        assert!(open(second_id).is_err());
        first.busy.store(false, Ordering::SeqCst);
        let b = open(second_id)?;
        assert!(loc.resolve(&a).is_err());
        let second = loc.resolve(&b)?;
        assert_ne!(first.home, second.home);
        assert_eq!(
            second
                .request("libraries", json!({"action":"list"}))?
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(second.access.unlocked());
        first.request(
            "libraries",
            json!({"action":"create","kind":"book","name":"迟到的写入"}),
        )?;
        assert!(!second
            .request("libraries", json!({"action":"list"}))?
            .to_string()
            .contains("迟到"));
        second.access.set_unlocked(false);
        assert!(!first
            .request("libraries", json!({"action":"list"}))?
            .to_string()
            .contains("独有"));
        loc.request(&json!({"action":"rename","id":second_id,"name":"改名"}))?;
        let new = registry(p)?;
        let session = new.request(&json!({"action":"enter","id":second_id}))?;
        assert_eq!(session["place"]["name"], "改名");
        assert_eq!(
            new.resolve(session["session"].as_str().unwrap())?.home,
            second.home
        );
        Ok(())
    }
    #[test]
    fn detached_replaced_and_reconnected() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path();
        let loc = registry(p)?;
        let create = |path: &Path| loc.request(&json!({"action":"create","name":"盘","path":path}));
        for dir in ["stable", "existing/sub", "nonempty", "external"] {
            fs::create_dir_all(p.join(dir))?;
        }
        fs::write(p.join("nonempty/file"), b"stay")?;
        for d in ["stable", "existing/sub", "nonempty", "missing"] {
            assert!(create(&p.join(d)).is_err(), "{d}")
        }
        let disk = p.join("external");
        let place = create(&disk)?;
        let enter = || loc.request(&json!({"action":"enter","id":place["id"]}));
        let s = enter()?;
        let session = s["session"].as_str().unwrap();
        fs::create_dir(disk.join("inner"))?;
        for d in [&disk, &disk.join("inner")] {
            assert!(loc
                .request(&json!({"action":"create","name":"另一个库","path":d}))
                .is_err())
        }
        let parked = p.join("removed");
        fs::rename(&disk, &parked)?;
        assert!(loc.resolve(session).is_err());
        assert!(enter().is_err());
        assert!(!disk.exists());
        fs::create_dir(&disk)?;
        fs::write(disk.join(MARKER), "0".repeat(32))?;
        fs::write(disk.join("media.sqlite"), b"unrelated")?;
        assert!(enter().is_err());
        assert_eq!(fs::read(disk.join("media.sqlite"))?, b"unrelated");
        fs::rename(&disk, p.join("other"))?;
        fs::rename(&parked, &disk)?;
        assert_eq!(enter()?["place"]["online"], true);
        assert_eq!(fs::read(p.join("nonempty/file"))?, b"stay");
        Ok(())
    }
    #[test]
    fn same_ids_same_files_but_independent_history_and_sources() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = registry(t.path())?;
        let ebook = t.path().join("test.epub");
        fs::write(
            &ebook,
            include_bytes!("../../../tests/fixtures/example.epub"),
        )?;
        let music = t.path().join("test.flac");
        fs::write(&music, b"fLaCsample")?;
        let second = root.request(&json!({"action":"create","name":"第二个库"}))?;
        let mut paths = vec![];
        for (i, place) in [PRIMARY, second["id"].as_str().unwrap()]
            .into_iter()
            .enumerate()
        {
            let ticket = root.request(&json!({"action":"enter","id":place}))?;
            let rt = root.resolve(ticket["session"].as_str().unwrap())?;
            assert!(rt.request("bootstrap", json!({}))?["empty"] == true);
            let item=rt.request("import",json!({"manual":true,"path":ebook,"newTitle":"同名作品","series":"系列","language":"英语","category":"小说"}))?;
            assert_eq!(item["workID"], 900001);
            let library = rt.request(
                "libraries",
                json!({"action":"create","kind":"music","name":"音乐收藏"}),
            )?;
            let added = rt.request(
                "media_add",
                json!({"shelf":library["id"],"title":"同一首","path":music,"copy":true}),
            )?;
            paths.push(media::local_asset(&rt, added["asset"].as_str().unwrap())?.0);
            if i == 0 {
                rt.request("mark", json!({"kind":"books","item":900001,"value":"1"}))?;
                rt.request(
                    "mark",
                    json!({"kind":"reading","item":900001,"value":"reading"}),
                )?;
                rt.request("media",json!({"action":"progress","shelf":library["id"],"id":added["asset"],"position":42}))?;
                let revision = rt.request("mirrors", json!({}))?;
                rt.request("mirrors",json!({"action":"add","revision":revision["revision"],"name":"fixture","url":"https://mirror.example.org/{md5}"}))?;
            } else {
                let state = rt.request("bootstrap", json!({}))?;
                assert_eq!(state["shelf"]["books"], json!({}));
                assert_eq!(state["shelf"]["reading"], json!({}));
                assert!(!rt
                    .request("mirrors", json!({}))?
                    .to_string()
                    .contains("mirror.example.org"));
            }
            let summary = rt.request("libraries", json!({"action":"overview"}))?;
            assert_eq!(summary["libraries"][0]["count"], 1);
            assert_eq!(summary["libraries"][1]["count"], 1);
            let data = rt.request("libraries", json!({"action":"browse","kind":"music"}))?;
            assert_eq!(data["items"].as_array().unwrap().len(), 1);
            assert_eq!(
                data["items"][0]["assets"][0]["position"],
                if i == 0 { 42 } else { 0 }
            );
        }
        assert_ne!(paths[0], paths[1]);
        assert_eq!(fs::read(&paths[0])?, fs::read(&paths[1])?);
        let restarted = registry(t.path())?;
        assert!(restarted
            .primary
            .request("mirrors", json!({}))?
            .to_string()
            .contains("mirror.example.org"));
        assert_eq!(
            restarted.primary.request("bootstrap", json!({}))?["shelf"]["reading"]["900001"],
            "reading"
        );
        Ok(())
    }
}
