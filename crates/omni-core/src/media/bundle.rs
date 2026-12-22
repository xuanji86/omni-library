// Offline film catalogs. Only allowlisted metadata crosses the boundary.
// No asset rows are synthesized: playback always resolves a real local asset.
use super::*;
use crate::{hex_digest, storage};
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

const BAD: &str = "影视数据包不完整、格式不支持或校验失败";
const STALE: &str = "数据包或本机目录已变化，请重新预览";
const ART: &str = "Books/.library/art/";
// lazy: 2 GiB including images, 32 MiB metadata per package. Split larger exports by shelf.
const LIMIT: u64 = 2 << 30;
const META: u64 = 32 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    id: String,
    shelves: Vec<Descriptor>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    id: String,
    kind: String,
    name: String,
    count: usize,
    sha256: String,
    bytes: u64,
}
#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Version {
    label: String,
    ext: String,
    bytes: u64,
    sha: String,
}
#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Details {
    code: String,
    studio: String,
    actors: String,
    genres: String,
    summary: String,
}
#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    title: String,
    creator: String,
    collection: String,
    year: Option<u32>,
    season: Option<u32>,
    number: Option<u32>,
    tags: Vec<String>,
    details: Option<Details>,
    cover: Option<String>,
    wide: Option<String>,
    poster: Option<String>,
    versions: Vec<Version>,
}
#[derive(Serialize, Deserialize)]
struct Row {
    original: Entry,
    local: Entry,
    missing: bool,
    #[serde(default)]
    dormant: bool,
}
type Snapshot = BTreeMap<String, Row>;

fn sha(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn film(kind: &str) -> bool {
    matches!(kind, "movie" | "episode")
}
fn art_key(digest: &str) -> String {
    format!("{ART}{digest}.jpg")
}
fn cover_id(key: Option<String>) -> Result<Option<String>> {
    key.map(|key| {
        key.strip_prefix(ART)
            .and_then(|s| s.strip_suffix(".jpg"))
            .filter(|s| hash(s))
            .map(String::from)
            .ok_or_else(|| BAD.into())
    })
    .transpose()
}
fn public_text(s: &str) -> Result<()> {
    require(
        !s.contains("://")
            && !s.starts_with(['/', '\\'])
            && !s.contains(":\\")
            && !s.contains("/Users/")
            && !s.contains("/private/var/")
            && !s.contains("/home/")
            && !s.contains("/Volumes/")
            && !s.contains('\0'),
        "导出字段不能包含链接、本机路径或控制字符",
    )
}

fn check(d: &Descriptor, rows: &[Entry], images: &mut BTreeSet<String>) -> Result<()> {
    require(
        film(&d.kind) && valid_id(&d.id) && d.count == rows.len() && d.count <= 100_000,
        BAD,
    )?;
    name(&d.name)?;
    public_text(&d.name)?;
    let mut ids = BTreeSet::new();
    let mut versions = BTreeSet::new();
    for e in rows {
        require(
            valid_id(&e.id) && ids.insert(&e.id) && e.wide.is_some() == e.poster.is_some(),
            BAD,
        )?;
        metadata(&json!(e))?;
        for s in [&e.title, &e.creator, &e.collection] {
            public_text(s)?;
        }
        require(e.tags.len() <= 128, BAD)?;
        for tag in &e.tags {
            require(name(tag)?.chars().count() <= 64, BAD)?;
            public_text(tag)?;
        }
        if let Some(m) = &e.details {
            for field in [&m.code, &m.studio, &m.actors, &m.genres, &m.summary] {
                require(field.chars().count() <= 4096, BAD)?;
                public_text(field)?;
            }
        }
        for id in [&e.cover, &e.wide, &e.poster].into_iter().flatten() {
            require(hash(id), BAD)?;
            images.insert(id.clone());
        }
        for v in &e.versions {
            clean(&v.label)?;
            public_text(&v.label)?;
            require(
                hash(&v.sha)
                    && versions.insert(&v.sha)
                    && v.bytes > 0
                    && supported(&d.kind, &v.ext),
                BAD,
            )?;
        }
    }
    Ok(())
}

fn entry_bytes(zip: &mut ZipArchive<fs::File>, name: &str, max: u64) -> Result<Vec<u8>> {
    let file = zip.by_name(name)?;
    let size = file.size();
    require(file.is_file() && size <= max, BAD)?;
    let mut data = Vec::new();
    file.take(size + 1).read_to_end(&mut data)?;
    require(data.len() as u64 == size, BAD)?;
    Ok(data)
}
struct Package {
    manifest: Manifest,
    shelves: Vec<Vec<Entry>>,
    images: BTreeSet<String>,
    zip: ZipArchive<fs::File>,
}
impl Package {
    fn read(path: &Path) -> Result<Self> {
        require(
            path.is_absolute()
                && path.symlink_metadata()?.is_file()
                && path.metadata()?.len() <= LIMIT,
            BAD,
        )?;
        let mut zip = crate::ebook::open_zip(path)?;
        require(
            zip.decompressed_size().is_some_and(|n| n <= LIMIT as u128),
            BAD,
        )?;
        let manifest: Manifest =
            serde_json::from_slice(&entry_bytes(&mut zip, "manifest.json", 1 << 20)?)?;
        require(
            manifest.schema == 1
                && valid_id(&manifest.id)
                && (1..=128).contains(&manifest.shelves.len()),
            BAD,
        )?;
        let mut remaining = META;
        let mut seen = BTreeSet::new();
        let mut shelves = Vec::new();
        let mut images = BTreeSet::new();
        for d in &manifest.shelves {
            require(
                valid_id(&d.id) && seen.insert(&d.id) && d.bytes <= remaining,
                BAD,
            )?;
            let bytes = entry_bytes(&mut zip, &format!("records/{}.json", d.id), d.bytes)?;
            require(
                bytes.len() as u64 == d.bytes && sha(&bytes) == d.sha256,
                BAD,
            )?;
            remaining -= d.bytes;
            let rows: Vec<Entry> = serde_json::from_slice(&bytes)?;
            check(d, &rows, &mut images)?;
            shelves.push(rows);
        }
        require(zip.len() == 1 + shelves.len() + images.len(), BAD)?;
        Ok(Self {
            manifest,
            shelves,
            images,
            zip,
        })
    }
    fn artwork(&mut self, home: Option<&Path>) -> Result<Artwork> {
        let mut staged = Artwork::default();
        for id in &self.images {
            let data = entry_bytes(&mut self.zip, &format!("art/{id}.jpg"), 20 << 20)?;
            require(
                sha(&data) == *id && image::guess_format(&data)? == image::ImageFormat::Jpeg,
                BAD,
            )?;
            storage::decode_image(&data)?;
            if let Some(home) = home {
                let root = home.join(ART);
                fs::create_dir_all(&root)?;
                let root = storage::confined(home, ART)?;
                let path = root.join(format!("{id}.jpg"));
                if path.try_exists()? {
                    require(
                        path.symlink_metadata()?.is_file() && paths::checksum(&path)? == *id,
                        BAD,
                    )?;
                } else {
                    let mut f = tempfile::NamedTempFile::new_in(root)?;
                    f.write_all(&data)?;
                    f.as_file().sync_all()?;
                    staged.files.push((f.into_temp_path(), path));
                }
            }
        }
        Ok(staged)
    }
}

// Keep a link to each file until SQLite commits. On failure, never unlink
// a pre-existing or independently replaced image.
#[derive(Default)]
struct Artwork {
    files: Vec<(tempfile::TempPath, PathBuf)>,
    published: usize,
}
impl Artwork {
    fn publish(mut self, tx: rusqlite::Transaction<'_>) -> Result<()> {
        for (tmp, path) in &self.files {
            fs::hard_link(tmp, path)?;
            self.published += 1;
        }
        tx.commit()?;
        self.published = 0;
        Ok(())
    }
}
impl Drop for Artwork {
    fn drop(&mut self) {
        for (tmp, path) in &self.files[..self.published] {
            if same_file::is_same_file(tmp, path).unwrap_or(false) {
                let _ = fs::remove_file(path);
            }
        }
    }
}
pub fn inspect(path: &Path) -> Result<Value> {
    let mut package = Package::read(path)?;
    package.artwork(None)?;
    let desc = &package.manifest.shelves;
    Ok(json!({"works":desc.iter().map(|d|d.count).sum::<usize>(),"shelves":desc}))
}

// Read the same public projection used by the browser; do not serialize a
// runtime Item wholesale (it contains favorites and playback positions).
fn entries(db: &Connection, lib: &str, include_dormant: bool) -> Result<Vec<Entry>> {
    let mut items = Vec::new();
    super::items(db, lib, &mut items, include_dormant)?;
    let mut art = db.prepare("SELECT wide,poster FROM movie_covers WHERE work=?")?;
    let mut result = Vec::new();
    for w in items
        .into_iter()
        .filter(|w| include_dormant || w["archived"] != true)
    {
        let id = arg(&w, "id")?;
        let (wide, poster) = art
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or_default();
        let versions = w["assets"]
            .as_array()
            .ok_or(BAD)?
            .iter()
            .map(|a| {
                Ok(Version {
                    label: a["label"].as_str().unwrap_or_default().into(),
                    ext: arg(a, "ext")?.into(),
                    bytes: a["bytes"].as_u64().ok_or(BAD)?,
                    sha: arg(a, "sha")?.into(),
                })
            })
            .collect::<Result<_>>()?;
        result.push(Entry {
            id: id.to_owned(),
            title: arg(&w, "title")?.into(),
            creator: w["creator"].as_str().unwrap_or_default().into(),
            collection: w["collection"].as_str().unwrap_or_default().into(),
            year: serde_json::from_value(w["year"].clone())?,
            season: serde_json::from_value(w["season"].clone())?,
            number: serde_json::from_value(w["number"].clone())?,
            tags: serde_json::from_value(w["tags"].clone())?,
            details: serde_json::from_value(w["details"].clone())?,
            cover: cover_id(w["cover"].as_str().map(String::from))?,
            wide: cover_id(wide)?,
            poster: cover_id(poster)?,
            versions,
        });
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

fn export(rt: &Runtime, db: &Connection, a: &Value, path: &Path) -> Result<Value> {
    rt.guard_export(arg(a, "path")?)?;
    let ids = a["shelves"].as_array().ok_or(BAD)?;
    require((1..=128).contains(&ids.len()), "请选择影视子库")?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or(BAD)?)?;
    let mut zip = ZipWriter::new(file.as_file_mut());
    let mut manifest = Manifest {
        schema: 1,
        id: token(),
        shelves: vec![],
    };
    let mut images = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for id in ids {
        let id = id.as_str().ok_or(BAD)?;
        require(seen.insert(id), BAD)?;
        let (kind,name)=db.query_row("SELECT kind,name FROM libraries WHERE id=? AND NOT archived AND kind IN ('movie','episode') AND id NOT IN (SELECT library FROM hidden_libraries) AND id NOT IN (SELECT library FROM media_catalogs)",[id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|"只能导出普通、未隐藏的电影或剧集子库")?;
        let rows = entries(db, id, false)?;
        let bytes = serde_json::to_vec(&rows)?;
        let d = Descriptor {
            id: id.into(),
            kind,
            name,
            count: rows.len(),
            sha256: sha(&bytes),
            bytes: bytes.len() as u64,
        };
        check(&d, &rows, &mut images)?;
        zip.start_file(format!("records/{id}.json"), SimpleFileOptions::default())?;
        zip.write_all(&bytes)?;
        manifest.shelves.push(d);
    }
    for id in images {
        let data = storage::file_data(&storage::confined(&rt.home, &art_key(&id))?)?;
        require(sha(&data) == id, BAD)?;
        zip.start_file(
            format!("art/{id}.jpg"),
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        zip.write_all(&data)?;
    }
    zip.start_file("manifest.json", SimpleFileOptions::default())?;
    zip.write_all(&serde_json::to_vec(&manifest)?)?;
    zip.finish()?.sync_all()?;
    let info = inspect(file.path())?;
    file.persist_noclobber(path)
        .map_err(|_| "无法导出，请选择未使用的文件名")?;
    Ok(info)
}

fn local_id(lib: &str, source: &str) -> String {
    sha(format!("{lib}:{source}").as_bytes())[..32].to_owned()
}
fn snapshot(db: &Connection, lib: &str) -> Result<Snapshot> {
    let mut result = Snapshot::new();
    // Rollback hides newly introduced rows from browsing, but a later import
    // must still see their local edits and include them in the preview stamp.
    let mut q = db.prepare("SELECT original,missing,archived FROM media_catalog_rows JOIN works ON work=id WHERE work=?")?;
    for mut local in entries(db, lib, true)? {
        let (raw, missing, dormant): (String, bool, bool) =
            q.query_row([&local.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let original: Entry = serde_json::from_str(&raw)?;
        local.id = original.id.clone();
        local.versions = original.versions.clone();
        result.insert(
            original.id.clone(),
            Row {
                original,
                local,
                missing,
                dormant,
            },
        );
    }
    Ok(result)
}
fn write_row(db: &Connection, lib: &str, kind: &str, row: &Row) -> Result<()> {
    let e = &row.local;
    let id = local_id(lib, &e.id);
    let n=db.execute("INSERT INTO works(id,library,title,creator,collection,year,season,number,cover) VALUES(?,?,?,?,?,?,?,?,?)
 ON CONFLICT(id) DO UPDATE SET title=excluded.title,creator=excluded.creator,collection=excluded.collection,year=excluded.year,season=excluded.season,number=excluded.number,cover=excluded.cover,archived=0 WHERE works.library=excluded.library",
 params![id,lib,e.title,e.creator,e.collection,e.year,e.season,e.number,e.cover.as_deref().map(art_key)])?;
    require(n == 1, "作品标识冲突")?;
    tags(db, kind, &id, &json!({"tags":e.tags}))?;
    db.execute("DELETE FROM movie_details WHERE work=?", [&id])?;
    if let Some(m) = &e.details {
        db.execute(
            "INSERT INTO movie_details VALUES(?,?)",
            params![id, serde_json::to_string(m)?],
        )?;
    }
    db.execute("DELETE FROM movie_covers WHERE work=?", [&id])?;
    if let (Some(w), Some(p)) = (&e.wide, &e.poster) {
        db.execute(
            "INSERT INTO movie_covers VALUES(?,?,?)",
            params![id, art_key(w), art_key(p)],
        )?;
    }
    db.execute(
        "INSERT OR REPLACE INTO media_catalog_rows(work,original,missing) VALUES(?,?,?)",
        params![id, serde_json::to_string(&row.original)?, row.missing],
    )?;
    Ok(())
}
fn restore(db: &Connection, lib: &str) -> Result<Value> {
    let (kind,raw):(String,String)=db.query_row("SELECT kind,previous FROM media_catalogs JOIN libraries ON library=id WHERE id=? AND NOT archived AND previous IS NOT NULL AND id NOT IN (SELECT library FROM hidden_libraries)",[lib],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|"没有可恢复的目录")?;
    let (rev, mut old): (String, Snapshot) = serde_json::from_str(&raw)?;
    let current = snapshot(db, lib)?;
    // Keep ids and favorites even for works introduced only in the newer version.
    db.execute("UPDATE works SET archived=1 WHERE library=?", [lib])?;
    for (id, row) in &mut old {
        if row.dormant {
            continue;
        }
        if let Some(now) = current.get(id) {
            if now.local != now.original && now.local != row.local {
                row.local = now.local.clone();
            }
        }
        write_row(db, lib, &kind, row)?;
    }
    db.execute(
        "UPDATE media_catalogs SET revision=?,previous=NULL WHERE library=?",
        params![rev, lib],
    )?;
    Ok(json!({"id":lib}))
}

fn apply(
    db: &Connection,
    package: &mut Package,
    a: &Value,
    install: bool,
    peer: &str,
) -> Result<Value> {
    let mut preview = vec![];
    let mut ids = vec![];
    for (d, rows) in package
        .manifest
        .shelves
        .iter()
        .zip(std::mem::take(&mut package.shelves))
    {
        let existing:Option<(String,String,String)>=db.query_row("SELECT library,revision,kind FROM media_catalogs JOIN libraries ON library=id WHERE source=? AND peer=? AND NOT archived AND library NOT IN (SELECT library FROM hidden_libraries)",params![d.id,peer],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let (lib, rev, kind) =
            existing.unwrap_or_else(|| (String::new(), String::new(), d.kind.clone()));
        require(kind == d.kind, BAD)?;
        let mut old = if lib.is_empty() {
            Snapshot::new()
        } else {
            snapshot(db, &lib)?
        };
        let baseline = sha(&serde_json::to_vec(&(&lib, &rev, &old))?);
        let mut added = 0;
        let mut changed = 0;
        let mut conflicts = vec![];
        let mut sample = vec![];
        let mut absent = old
            .iter()
            .filter(|(_, r)| !r.missing && !r.dormant)
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>();
        for e in &rows {
            absent.remove(&e.id);
            if sample.len() < 3
                && old
                    .get(&e.id)
                    .is_none_or(|r| r.dormant || r.missing || r.original != *e)
            {
                sample.push(e.title.clone());
            }
            match old.get(&e.id) {
                None => added += 1,
                Some(r) => {
                    if r.dormant {
                        added += 1;
                    } else if r.original != *e || r.missing {
                        changed += 1;
                    }
                    if r.local != r.original && r.local != *e && r.original != *e {
                        let before = json!(r.local);
                        let after = json!(e);
                        let fields: Vec<_> = [
                            "title",
                            "creator",
                            "collection",
                            "year",
                            "season",
                            "number",
                            "tags",
                            "details",
                            "cover",
                            "wide",
                            "poster",
                            "versions",
                        ]
                        .into_iter()
                        .filter(|key| before[*key] != after[*key])
                        .collect();
                        conflicts.push(json!({"id":e.id,"local":r.local.title,"incoming":e.title,"fields":fields}));
                    }
                }
            }
        }
        preview.push(json!({"source":d.id,"name":d.name,"kind":d.kind,"count":d.count,"added":added,"changed":changed,"missing":absent.len(),"sample":sample,"conflicts":conflicts,"target":lib,"baseline":baseline,"revision":d.sha256}));
        if !install {
            continue;
        }
        if rev == d.sha256 {
            ids.push(lib);
            continue;
        }
        let dest = if lib.is_empty() {
            let id = token();
            let mut title = format!("{} · 目录", d.name.chars().take(230).collect::<String>());
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM libraries WHERE name=?)",
                [&title],
                |r| r.get::<_, bool>(0),
            )? {
                title.push_str(&format!(" · {}", &id[..6]));
            }
            db.execute(
                "INSERT INTO libraries(id,name,kind) VALUES(?,?,?)",
                params![id, title, d.kind],
            )?;
            db.execute(
                "INSERT INTO media_catalogs(library,source,peer,revision) VALUES(?,?,?,?)",
                params![id, d.id, peer, d.sha256],
            )
            .map_err(|_| "该来源已存在，无法创建新目录")?;
            id
        } else {
            db.execute(
                "UPDATE media_catalogs SET revision=?,previous=? WHERE library=?",
                params![d.sha256, serde_json::to_string(&(&rev, &old))?, lib],
            )?;
            lib
        };
        for id in absent {
            db.execute(
                "UPDATE media_catalog_rows SET missing=1 WHERE work=?",
                [local_id(&dest, &id)],
            )?;
        }
        let chosen: BTreeSet<_> = a["take"]
            .get(&d.id)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for e in rows {
            let take = chosen.contains(e.id.as_str());
            let local = old
                .remove(&e.id)
                .filter(|r| r.original != r.local && !(take && r.original != e))
                .map(|r| r.local)
                .unwrap_or_else(|| e.clone());
            write_row(
                db,
                &dest,
                &kind,
                &Row {
                    original: e,
                    local,
                    missing: false,
                    dormant: false,
                },
            )?;
        }
        ids.push(dest);
    }
    let stamp = sha(&serde_json::to_vec(&(
        &package.manifest.id,
        peer,
        &preview,
    ))?);
    if install {
        require(a["stamp"] == stamp, STALE)?;
    }
    Ok(json!({"stamp":stamp,"shelves":preview,"ids":ids}))
}

pub(super) fn is_catalog(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM media_catalogs WHERE library=?)",
        [id],
        |r| r.get(0),
    )?)
}
// A file cannot nominate a server. The native receiver supplies the pinned
// identity only after verifying a paired transfer.
pub(crate) fn dispatch(rt: &Runtime, a: &Value) -> Result<Value> {
    process(rt, a, "")
}
pub fn paired(rt: &Runtime, a: &Value, peer: &str) -> Result<Value> {
    require(
        hash(peer) && matches!(arg(a, "action")?, "preview" | "install"),
        BAD,
    )?;
    process(rt, a, peer)
}

pub fn original(rt: &Runtime, shelf: &str, sha: &str) -> Result<Option<fs::File>> {
    require(valid_id(shelf) && hash(sha), BAD)?;
    let conn = db(&rt.home)?;
    let id:Option<String>=conn.query_row("SELECT a.id FROM assets a JOIN works w ON w.id=a.work JOIN libraries l ON l.id=a.library
    WHERE l.id=? AND a.sha=? AND NOT w.archived AND NOT l.archived AND l.kind IN ('movie','episode')
    AND l.id NOT IN (SELECT library FROM hidden_libraries)",params![shelf,sha],|r|r.get(0)).optional()?;
    id.map(|key| Ok(fs::File::open(super::asset(&rt.home, &key, true)?)?))
        .transpose()
}
pub fn request_original(rt: &Runtime, work: &str, digest: &str) -> Result<Value> {
    let conn = db(&rt.home)?;
    let (peer,source,record,title):(String,String,String,String)=conn.query_row("SELECT c.peer,c.source,r.original,w.title FROM media_catalog_rows r JOIN works w ON w.id=r.work JOIN media_catalogs c ON c.library=w.library JOIN libraries l ON l.id=c.library
    WHERE w.id=? AND NOT r.missing AND NOT w.archived AND NOT l.archived AND l.id NOT IN (SELECT library FROM hidden_libraries)",[work],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|_|"该目录已不可用")?;
    let entry: Entry = serde_json::from_str(&record)?;
    let v = entry
        .versions
        .iter()
        .find(|v| v.sha == digest)
        .ok_or("此版本已变化")?;
    require(hash(&peer) && supported("movie", &v.ext), BAD)?;
    let stem = title
        .replace(['/', '\\', ':'], "_")
        .chars()
        .take(48)
        .collect::<String>();
    Ok(json!({"peer":peer,"source":source,"bytes":v.bytes,"name":format!("{stem}.{}",v.ext)}))
}
fn process(rt: &Runtime, a: &Value, peer: &str) -> Result<Value> {
    require(
        !rt.home.join(".paired").try_exists()?,
        "加密配对库不参与影视数据包交换",
    )?;
    let mut db = db(&rt.home)?;
    let action = arg(a, "action")?;
    if action == "rollback" {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = restore(&tx, arg(a, "shelf")?)?;
        tx.commit()?;
        return Ok(result);
    }
    let path = Path::new(arg(a, "path")?);
    if action == "export" {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        return export(rt, &tx, a, path);
    }
    require(matches!(action, "preview" | "install"), BAD)?;
    let install = action == "install";
    let mut package = Package::read(path)?;
    let tx = db.transaction_with_behavior(if install {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    // Check the preview token and all row constraints before publishing artwork.
    // Invalid records or a failed image check roll back the whole SQL transaction.
    let result = apply(&tx, &mut package, a, install, peer)?;
    package
        .artwork(install.then_some(rt.home.as_path()))?
        .publish(tx)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_failure_removes_only_new_links() -> Result<()> {
        let dir = crate::test_home()?;
        let root = dir.path();
        let existing = root.join("existing.jpg");
        fs::write(&existing, b"original")?;
        let new = root.join("new.jpg");
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE parent(id INTEGER PRIMARY KEY);CREATE TABLE child(v INTEGER REFERENCES parent DEFERRABLE INITIALLY DEFERRED)")?;
        for fail_commit in [false, true] {
            let mut staged = Artwork::default();
            let tmp = tempfile::NamedTempFile::new_in(root)?.into_temp_path();
            staged.files.push((tmp, new.clone()));
            let tx = db.transaction()?;
            if fail_commit {
                tx.execute("INSERT INTO child VALUES(1)", [])?;
            } else {
                let other = tempfile::NamedTempFile::new_in(root)?.into_temp_path();
                staged.files.push((other, existing.clone()));
            }
            assert!(staged.publish(tx).is_err());
            assert!(!new.exists());
            assert_eq!(fs::read(&existing)?, b"original");
            assert_eq!(fs::read_dir(root)?.count(), 1);
        }
        Ok(())
    }
}
