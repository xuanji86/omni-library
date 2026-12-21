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
    #[serde(default)]
    removed: bool,
}

impl Place {
    fn check(&self) -> Result<()> {
        require(
            self.path.is_dir() && self.path.canonicalize().ok().as_ref() == Some(&self.path),
            OFFLINE,
        )?;
        if self.id != PRIMARY || !self.managed {
            let marker = self.path.join(MARKER);
            require(
                marker
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == self.id.len() as u64)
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
        json!({"removed":self.removed,"id":self.id,"name":self.name,"managed":self.managed,"online":self.check().is_ok(),
               "path":if self.managed{None}else{Some(self.path.file_name().unwrap_or_default().to_string_lossy())}})
    }
}
// The registry, paired disks, credentials and device vault stay with this
// installation. Never recursively copy sibling media libraries or follow links.
fn visit(root: &Path, dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let p = item.path();
        let n = item.file_name();
        let filename = n.to_string_lossy();
        if filename.ends_with(".sqlite-wal") || filename.ends_with(".sqlite-journal") {
            require(item.metadata()?.len() == 0, "数据库仍在写入，请退出后重试")?;
            continue;
        }
        if filename.ends_with(".sqlite-shm") {
            continue;
        }
        if dir == root
            && !matches!(
                n.to_str(),
                Some(
                    "media.sqlite"
                        | "library.sqlite"
                        | "catalog-local.sqlite"
                        | "catalog-local.sha256"
                        | "Books"
                        | "Catalog"
                        | "Covers"
                        | "EditionCovers"
                        | "Media"
                        | "Profiles"
                        | "Mirrors"
                        | "Libraries"
                        | "Backups"
                        | "preferences.json"
                        | "downloads.json"
                        | "ready"
                )
            )
        {
            continue;
        }
        if n == "keychain-host" {
            continue;
        }
        let ty = item.file_type()?;
        require(
            ty.is_dir() || ty.is_file(),
            "目录包含链接或特殊文件，迁移已停止",
        )?;
        if ty.is_dir() {
            visit(root, &p, f)?
        } else {
            f(&p)?
        }
    }
    Ok(())
}
struct Session {
    id: String,
    place: Place,
    rt: Arc<Runtime>,
}
struct State {
    entries: Vec<Place>,
    active: Option<Session>,
    // Navigation revokes ordinary calls immediately. Only the player may still
    // resolve this ticket for decoding and saving progress in the source root.
    playback: Option<Session>,
}
pub struct Locations {
    pub primary: Arc<Runtime>,
    stable: PathBuf,
    state: Mutex<State>,
    // One runtime per place, shared by the desktop session and paired
    // devices so both pass through the same writer gates. Lock after `state`.
    live: Mutex<std::collections::HashMap<String, Arc<Runtime>>>,
}
impl Locations {
    pub fn new(primary: Runtime, stable: PathBuf) -> Result<Self> {
        let path = primary.home.join("locations.json");
        crate::paths::check_link(&path)?;
        let entries: Vec<Place> = if path.try_exists()? {
            let mut rows: Vec<Place> = serde_json::from_slice(&fs::read(&path)?)?;
            require(
                rows.first()
                    .is_some_and(|p| p.id == PRIMARY && (p.managed || p.path.is_absolute())),
                "媒体库清单与应用目录不符",
            )?;
            // App-managed directories live inside the app's data directory,
            // which moves when iOS reinstalls or updates the app. Derive them.
            for p in rows.iter_mut().filter(|p| p.managed) {
                p.path = if p.id == PRIMARY {
                    primary.home.clone()
                } else {
                    primary.home.join("LocalMedia").join(&p.id)
                };
            }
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
                removed: false,
            }]
        };
        let registry = Self {
            primary: Arc::new(primary),
            stable: stable.canonicalize().unwrap_or(stable),
            state: Mutex::new(State {
                entries,
                active: None,
                playback: None,
            }),
            live: Mutex::default(),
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
            removed: false,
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
        let p = s
            .entries
            .iter()
            .find(|v| v.id == id && !v.removed)
            .ok_or(EXPIRED)?;
        p.check()?;
        self.shared(p)
    }
    fn shared(&self, place: &Place) -> Result<Arc<Runtime>> {
        if place.id == PRIMARY && place.managed {
            return Ok(self.primary.clone());
        }
        let mut live = self.live.lock().map_err(|_| EXPIRED)?;
        if let Some(rt) = live.get(&place.id).filter(|rt| rt.home == place.path) {
            return Ok(rt.clone());
        }
        let mut rt = Runtime::existing(place.path.clone(), self.primary.legacy.clone())?;
        rt.access = self.primary.access.clone();
        let rt = Arc::new(rt);
        live.insert(place.id.clone(), rt.clone());
        Ok(rt)
    }
    // Before a place moves or goes offline, nobody else may hold its runtime.
    fn release(&self, id: &str) -> Result<()> {
        let mut live = self.live.lock().map_err(|_| EXPIRED)?;
        if let Some(rt) = live.get(id) {
            require(
                // Views made for devices hold the gates, not this Arc.
                Arc::strong_count(rt) == 1
                    && Arc::strong_count(&rt.gates) == 1
                    && !rt.transferring()
                    && !rt.busy.load(Ordering::SeqCst),
                "其他设备正在使用此媒体库，请稍后再试",
            )?;
        }
        live.remove(id);
        Ok(())
    }
    /// Every place that is online now, for paired devices. Password-opened
    /// disks are never in this list: they live only in a desktop session.
    pub fn shared_places(&self) -> Result<Vec<(String, String, Arc<Runtime>)>> {
        let s = self.state.lock().map_err(|_| EXPIRED)?;
        let mut out = vec![];
        for p in s.entries.iter().filter(|p| !p.removed && p.check().is_ok()) {
            out.push((p.id.clone(), p.name.clone(), self.shared(p)?));
        }
        Ok(out)
    }
    pub fn shared_place(&self, id: &str) -> Result<Arc<Runtime>> {
        let s = self.state.lock().map_err(|_| EXPIRED)?;
        let p = s
            .entries
            .iter()
            .find(|p| p.id == id && !p.removed)
            .ok_or(OFFLINE)?;
        p.check()?;
        self.shared(p)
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
    pub fn playback(&self, session: &str) -> Result<Arc<Runtime>> {
        let state = self.state.lock().map_err(|_| EXPIRED)?;
        let s = state
            .active
            .iter()
            .chain(state.playback.iter())
            .find(|s| s.id == session)
            .ok_or(EXPIRED)?;
        s.place.check()?;
        Ok(s.rt.clone())
    }
    pub fn for_command(&self, session: &str, op: &str, args: &Value) -> Result<Arc<Runtime>> {
        if op == "media" && args["action"] == "progress" && args.get("library").is_none() {
            self.playback(session)
        } else {
            self.resolve(session)
        }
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
        if action == "releasePlayback" {
            if s.playback.as_ref().is_some_and(|p| req["session"] == p.id) {
                s.playback = None
            }
            return Ok(Value::Null);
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
            if req["keepPlaying"] == true {
                require(
                    s.entries
                        .iter()
                        .any(|p| p.id == active.place.id && !p.removed),
                    EXPIRED,
                )?;
                s.playback = s.active.take();
            } else {
                s.active = None;
            }
            return Ok(Value::Null);
        }
        if matches!(action, "detach" | "reattach" | "capacity" | "relocate") {
            require(
                s.active.is_none() && !self.primary.transferring(),
                "请先退出媒体库并完成下载",
            )?;
            if matches!(action, "detach" | "relocate") {
                require(
                    s.playback.as_ref().is_none_or(|p| p.place.id != req["id"]),
                    "请先停止此库的播放",
                )?;
            }
            let mut next = s.entries.clone();
            let index = next.iter().position(|p| p.id == req["id"]).ok_or(EXPIRED)?;
            let p = &next[index];
            if matches!(action, "detach" | "relocate") {
                self.release(&p.id)?;
            }
            if matches!(action, "detach" | "reattach") {
                if action == "reattach" {
                    p.check()?;
                }
                next[index].removed = action == "detach";
            } else {
                p.check()?;
                let root = &p.path;
                if action == "capacity" {
                    let mut total = 0;
                    let mut count = 0;
                    visit(root, root, &mut |file| {
                        total += file.metadata()?.len();
                        count += 1;
                        Ok(())
                    })?;
                    return Ok(json!({"bytes":total,"files":count,"path":root}));
                }
                let raw = PathBuf::from(media::arg(req, "path")?);
                require(
                    raw.is_absolute() && raw.symlink_metadata()?.is_dir(),
                    "请选择实际目录",
                )?;
                let dest = raw.canonicalize()?;
                for base in next.iter().map(|p| &p.path).chain([
                    &self.primary.home,
                    &self.stable,
                    &self.primary.legacy,
                ]) {
                    require(
                        !dest.starts_with(base) && !base.starts_with(&dest),
                        "不能与已有库重叠",
                    )?;
                }
                require(fs::read_dir(&dest)?.next().is_none(), "请选择空目录")?;
                let stage = tempfile::tempdir_in(&dest)?;
                let target = stage.path().join("Library");
                fs::create_dir(&target)?;
                visit(root, root, &mut |file| {
                    let out = target.join(file.strip_prefix(root)?);
                    fs::create_dir_all(out.parent().ok_or(OFFLINE)?)?;
                    let mut f = fs::File::create_new(&out)?;
                    std::io::copy(&mut fs::File::open(file)?, &mut f)?;
                    f.sync_all()?;
                    require(
                        crate::paths::checksum(file)? == crate::paths::checksum(&out)?,
                        "目录校验失败",
                    )
                })?;
                fs::write(target.join(MARKER), &p.id)?;
                drop(media::db(&target)?);
                let final_path = dest.join(format!("Omni-{}", crate::token()));
                fs::rename(&target, &final_path)?;
                next[index].path = final_path;
                next[index].managed = false;
                next[index].check()?;
            }
            self.save(&next)?;
            s.entries = next;
            return Ok(s.entries[index].view());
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
                    .find(|p| p.id == req["id"] && !p.removed)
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
                removed: false,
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
            .find(|p| p.id == req["id"] && !p.removed)
            .ok_or("未找到媒体库")?
            .clone();
        place.check()?;
        let rt = self.shared(&place)?;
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
    fn devices_and_the_desktop_share_one_runtime_per_place() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let all = registry(dir.path())?;
        all.request(&json!({"action":"create","name":"Kids"}))?;
        let id = all.state.lock().unwrap().entries[1].id.clone();
        let visit = all.request(&json!({"action":"enter","id":id}))?;
        let desktop = all.resolve(visit["session"].as_str().unwrap())?;
        let device = all.shared_place(&id)?;
        assert!(Arc::ptr_eq(&desktop, &device));
        assert_eq!(all.shared_places()?.len(), 2);
        all.request(&json!({"action":"leave","session":visit["session"]}))?;
        drop(desktop);
        // A device still holds the library: it may not move or go offline.
        assert!(all.request(&json!({"action":"detach","id":id})).is_err());
        let view = device.view(crate::LibraryAccess::default());
        drop(device);
        assert!(all.request(&json!({"action":"detach","id":id})).is_err());
        drop(view);
        all.request(&json!({"action":"detach","id":id}))?;
        assert!(all.shared_place(&id).is_err());
        assert_eq!(all.shared_places()?.len(), 1);
        Ok(())
    }
    #[test]
    fn a_view_shares_gates_but_not_the_unlock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rt = Runtime::new(dir.path().join("home"), dir.path().join("legacy"))?;
        rt.access.set_unlocked(true);
        let hidden = rt.request(
            "libraries",
            json!({"action":"create","name":"Private","kind":"music","hidden":true}),
        )?;
        let device = rt.view(crate::LibraryAccess::default());
        assert!(Arc::ptr_eq(&rt.gates, &device.gates));
        assert!(Arc::ptr_eq(&rt.busy, &device.busy));
        let names = |r: &Runtime| -> Result<usize> {
            Ok(r.request("libraries", json!({"action":"list"}))?
                .as_array()
                .unwrap()
                .len())
        };
        assert_eq!(names(&rt)?, names(&device)? + 1);
        device.access.set_unlocked(true);
        assert_eq!(names(&rt)?, names(&device)?);
        rt.access.set_unlocked(false);
        assert!(device.access.unlocked());
        assert!(hidden["id"].is_string());
        Ok(())
    }
    #[test]
    fn managed_places_follow_a_moved_app_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let old = registry(dir.path())?;
        old.request(&json!({"action":"create","name":"Kids"}))?;
        let id = old.state.lock().unwrap().entries[1].id.clone();
        drop(old);
        fs::rename(dir.path().join("existing"), dir.path().join("moved"))?;
        let moved = dir.path().join("moved").canonicalize()?;
        let new = Locations::new(
            Runtime::new(moved.clone(), dir.path().join("legacy"))?,
            dir.path().join("stable"),
        )?;
        let entries = new.state.lock().unwrap().entries.clone();
        assert_eq!(entries[0].path, moved);
        assert_eq!(entries[1].path, moved.join("LocalMedia").join(&id));
        entries[1].check()?;
        Ok(())
    }
    #[test]
    fn playback_scope_survives_navigation_only() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let loc = registry(tmp.path())?;
        let first = loc.request(&json!({"action":"enter","id":"primary"}))?;
        let ticket = first["session"].as_str().unwrap();
        loc.request(&json!({"action":"leave","session":ticket,"keepPlaying":true}))?;
        let other = loc.request(&json!({"action":"create","name":"other"}))?;
        loc.request(&json!({"action":"enter","id":other["id"]}))?;
        assert!(loc.resolve(ticket).is_err());
        assert!(loc
            .for_command(ticket, "media", &json!({"action":"manage"}))
            .is_err());
        assert_eq!(
            loc.for_command(ticket, "media", &json!({"action":"progress"}))?
                .home,
            loc.primary.home
        );
        loc.request(&json!({"action":"releasePlayback","session":ticket}))?;
        assert!(loc.playback(ticket).is_err());
        Ok(())
    }
    #[test]
    fn management_relocation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().canonicalize()?;
        let loc = registry(&p)?;
        let src = p.join("existing/Media");
        fs::create_dir_all(&src)?;
        fs::write(src.join("sample"), b"keep")?;
        let target = p.join("new");
        fs::create_dir(&target)?;
        let op = |action: &str| loc.request(&json!({"action":action,"id":"primary","path":target}));
        assert!(op("capacity")?["bytes"].as_u64().unwrap() >= 4);
        op("relocate")?;
        op("detach")?;
        assert!(op("enter").is_err());
        op("reattach")?;
        let next = registry(&p)?;
        let v = next.request(&json!({"action":"enter","id":"primary"}))?;
        let rt = next.resolve(v["session"].as_str().unwrap())?;
        assert!(rt.home.starts_with(target));
        assert_eq!(
            fs::read(rt.home.join("Media/sample"))?,
            fs::read(src.join("sample"))?
        );
        Ok(())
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
