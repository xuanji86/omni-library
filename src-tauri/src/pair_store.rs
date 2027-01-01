// Build an allowlisted, portable snapshot inside the encrypted image. Never
// traverse the user's home, referenced directories, credential files or caches.
use super::*;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rusqlite::{params, types::ValueRef, Connection, OpenFlags};
pub(super) struct Scan {
    pub data: Catalog,
    pub paths: BTreeMap<String, PathBuf>,
    pub hidden: bool,
}
pub(super) fn safe(root: &Path, relative: &str) -> Result<PathBuf> {
    check(
        !relative.contains(['\\', ':', '\0']) && !relative.is_empty(),
        BAD,
    )?;
    let mut p = root.to_path_buf();
    for part in relative.split('/') {
        check(!matches!(part, "" | "." | "..") && !part.is_empty(), BAD)?;
        p.push(part);
        check(!p.is_symlink(), BAD)?;
    }
    Ok(p)
}
fn record(
    db: &Connection,
    table: &str,
    prefix: &str,
    map: &mut BTreeMap<String, Value>,
) -> Result<()> {
    let mut stmt = db.prepare(&format!("SELECT * FROM \"{table}\""))?;
    let cols = stmt
        .column_names()
        .iter()
        .map(|c| c.to_string())
        .collect::<Vec<_>>();
    let mut rows = stmt.query([])?;
    let mut i = 0;
    while let Some(row) = rows.next()? {
        let mut o = json!({});
        for (n, k) in cols.iter().enumerate() {
            let v = match row.get_ref(n)? {
                ValueRef::Integer(x) => json!(x),
                ValueRef::Real(x) => json!(x),
                ValueRef::Text(x) => json!(std::str::from_utf8(x)?),
                ValueRef::Blob(x) => json!(hash(x)),
                ValueRef::Null => Value::Null,
            };
            o[k] = v;
        }
        let identity = match table {
            "shelf" => json!([o["kind"], o["item"]]),
            "subtitles" => json!([o["asset"], o["file"]]),
            "actor_profiles" => json!([o["library"], o["actor"]]),
            "overrides" => json!([o["work"], o["layer"], o["field"]]),
            _ => o.get(&cols[0]).cloned().unwrap_or(json!(i)),
        };
        let name = format!("{prefix}/{table}/{}", hash(identity.to_string().as_bytes()));
        if map.contains_key(&name) {
            map.insert(format!("{name}-{i}"), o);
        } else {
            map.insert(name, o);
        }
        i += 1;
    }
    Ok(())
}
fn backup(src: &Path, dest: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.backup(rusqlite::MAIN_DB, dest, None)?;
    let c = Connection::open(dest)?;
    c.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA secure_delete=ON;")?;
    Ok(c)
}
impl Scan {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        path: PathBuf,
        rel: String,
        title: String,
        group: &str,
        kind: &str,
        hidden: bool,
        expected: &str,
    ) -> Result<()> {
        let Some(meta) = path.symlink_metadata().ok() else {
            if let Some(old) = self.data.files.get_mut(&rel) {
                if (expected.is_empty() || expected == old.sha) && !old.parts.is_empty() {
                    old.hidden = hidden;
                    old.title = title;
                    old.group = group.into();
                    return Ok(());
                }
            }
            return Err("原件缺失，请重新连接磁盘或定位文件".into());
        };
        check(
            meta.is_file() && path.is_absolute() && path.canonicalize()? == path,
            "不接受符号链接或目录",
        )?;
        let sha = if expected.is_empty() {
            file_hash(&path)?
        } else {
            expected.into()
        };
        check(key(&sha), BAD)?;
        let parts = self
            .data
            .files
            .get(&rel)
            .filter(|f| f.sha == sha && f.size == meta.len())
            .map(|f| f.parts.clone())
            .unwrap_or_default();
        self.data.files.insert(
            rel.clone(),
            Asset {
                title,
                group: group.into(),
                kind: kind.into(),
                size: meta.len(),
                sha,
                hidden,
                parts,
            },
        );
        self.paths.insert(rel, path);
        Ok(())
    }
    fn embed(&mut self, p: &Path, rel: &str) -> Result<()> {
        let bytes = fs::read(p)?;
        self.data.metadata.insert(rel.into(), B64.encode(bytes));
        Ok(())
    }
    fn media(&mut self, rt: &Runtime, temp: &Path) -> Result<Vec<(String, bool)>> {
        let dest = temp.join("media.sqlite");
        let db = backup(&rt.home.join("media.sqlite"), &dest)?;
        let mut books = vec![];
        let mut stmt = db.prepare(
            "SELECT id,kind,name,id IN(SELECT library FROM hidden_libraries) FROM libraries",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let lib: String = row.get(2)?;
            let hidden: bool = row.get(3)?;
            self.hidden |= hidden;
            check(media::valid_id(&id) || id == "main", BAD)?;
            if kind == "book" {
                books.push((id, hidden));
                continue;
            }
            let mut q=db.prepare("SELECT a.id,a.local_path,a.sha,a.ext,w.title,w.collection,c.title FROM assets a JOIN works w ON a.work=w.id LEFT JOIN audio_chapters c ON a.chapter=c.id WHERE a.library=?")?;
            let mut items = q.query([&id])?;
            while let Some(r) = items.next()? {
                let aid: String = r.get(0)?;
                let source: Option<String> = r.get(1)?;
                let sha: String = r.get(2)?;
                let ext: String = r.get(3)?;
                let title: String = r.get(4)?;
                let series: String = r.get(5)?;
                let chapter: Option<String> = r.get(6)?;
                check(media::supported(&kind, &ext) && key(&sha), BAD)?;
                let rel = format!("Media/{sha}.{ext}");
                let src = if let Some(s) = &source {
                    PathBuf::from(s)
                } else {
                    safe(&rt.home, &rel)?
                };
                let label = if let Some(c) = chapter {
                    format!("{title} · {c}")
                } else {
                    title
                };
                self.add(
                    src,
                    rel,
                    format!("{label}.{ext}"),
                    &format!("{lib} / {series}"),
                    "media",
                    hidden,
                    &sha,
                )?;
                if source.is_some() {
                    let tracks = media::subtitles::tracks(rt, &aid)?;
                    db.execute("DELETE FROM subtitles WHERE asset=?", [&aid])?;
                    for t in tracks {
                        let digest = file_hash(&t.path)?;
                        let file = format!(
                            "{digest}.{}",
                            t.path
                                .extension()
                                .and_then(|v| v.to_str())
                                .ok_or(BAD)?
                                .to_lowercase()
                        );
                        db.execute(
                            "INSERT OR IGNORE INTO subtitles VALUES(?,?,?,0)",
                            params![aid, file, t.title],
                        )?;
                        self.add(
                            t.path,
                            format!("Media/{file}"),
                            t.title,
                            &lib,
                            "subtitle",
                            hidden,
                            &digest,
                        )?;
                    }
                } else {
                    let mut sub = db.prepare("SELECT file,title FROM subtitles WHERE asset=?")?;
                    for row in sub.query_map([&aid], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })? {
                        let (file, name) = row?;
                        let rel = format!("Media/{file}");
                        self.add(
                            safe(&rt.home, &rel)?,
                            rel,
                            name,
                            &lib,
                            "subtitle",
                            hidden,
                            file.get(..64).ok_or(BAD)?,
                        )?;
                    }
                }
            }
        }
        drop(rows);
        drop(stmt);
        if db.table_exists(None, "detached")? {
            db.execute_batch("DELETE FROM detached")?;
        }
        db.execute_batch("DELETE FROM publishing; UPDATE assets SET local_path=NULL WHERE local_path IS NOT NULL;")?;
        let mut actors = db.prepare("SELECT library,actor,profile FROM actor_profiles")?;
        for row in actors.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (lib, name, raw) = row?;
            let mut value: Value = serde_json::from_str(&raw)?;
            if let Some(s) = value["avatar"].take().as_str() {
                let bytes = B64.decode(s)?;
                let file = temp.join(random_id()?);
                fs::write(&file, &bytes)?;
                let rel = format!("Profiles/{}.jpg", hash(&bytes));
                self.add(
                    file,
                    rel.clone(),
                    name.clone(),
                    &lib,
                    "avatar",
                    self.hidden,
                    "",
                )?;
                value["pairedAvatar"] = json!(rel);
                db.execute(
                    "UPDATE actor_profiles SET profile=? WHERE library=? AND actor=?",
                    params![value.to_string(), lib, name],
                )?;
            }
        }
        drop(actors);
        db.execute_batch("VACUUM")?;
        for t in [
            "libraries",
            "works",
            "assets",
            "preferred",
            "movie_details",
            "movie_tags",
            "subtitles",
            "movie_covers",
            "actor_profiles",
            "hidden_libraries",
            "subscriptions",
            "indexed",
            "index_stars",
            "audio_chapters",
            "audio_cursor",
        ] {
            if t == "preferred" && !db.table_exists(None, t)? {
                continue;
            }
            record(&db, t, "media", &mut self.data.records)?
        }
        drop(db);
        self.embed(&dest, "media.sqlite")?;
        Ok(books)
    }
    fn books(&mut self, rt: &Runtime, temp: &Path, id: &str, hidden: bool) -> Result<()> {
        let prefix = if id == "main" {
            String::new()
        } else {
            format!("Libraries/{id}/")
        };
        let dir = rt.home.join(&prefix);
        if !dir.exists() {
            return Ok(());
        }
        check(dir.canonicalize()? == dir, BAD)?;
        for (file, digest, title) in Runtime::catalog_files(&dir)? {
            let rel = file
                .strip_prefix(&rt.home)?
                .to_str()
                .ok_or(BAD)?
                .to_string();
            self.add(file, rel, title, id, "book", hidden, &digest)?;
        }
        for name in ["library.sqlite", "Books/.library/collection.sqlite"] {
            let rel = format!("{prefix}{name}");
            let p = safe(&rt.home, &rel)?;
            if !p.try_exists()? {
                continue;
            }
            let dest = temp.join(random_id()?);
            let db = backup(&p, &dest)?;
            if name == "library.sqlite" {
                // Only this device owns its pending jobs and resume files.
                // Strip the plans from the copy before another Mac can replay them.
                db.execute_batch(
                    "DELETE FROM ready; DELETE FROM ready_hash;
                     DROP TABLE IF EXISTS download_pending; VACUUM;",
                )?;
                record(&db, "shelf", id, &mut self.data.records)?;
            } else {
                for t in ["local_works", "editions", "overrides"] {
                    record(&db, t, id, &mut self.data.records)?
                }
            }
            drop(db);
            self.embed(&dest, &rel)?;
        }
        for name in [
            "Catalog/state.json",
            "Books/.library/index.json",
            "preferences.json",
            "Mirrors/sources.json",
        ] {
            let rel = format!("{prefix}{name}");
            let p = safe(&rt.home, &rel)?;
            if !p.try_exists()? {
                continue;
            }
            if name == "preferences.json" || name.starts_with("Mirrors/") {
                let mut v: Value = load(&p)?;
                sanitize(&mut v);
                self.data
                    .metadata
                    .insert(rel, B64.encode(serde_json::to_vec(&v)?));
            } else {
                self.embed(&p, &rel)?
            }
        }
        if dir.join("Catalog/state.json").exists() {
            let state: Value = load(&dir.join("Catalog/state.json"))?;
            for version in ["active", "previous"]
                .iter()
                .filter_map(|k| state[k].as_str())
            {
                check(key(version), BAD)?;
                let rel = format!("{prefix}Catalog/{version}");
                let base = safe(&rt.home, &rel)?;
                for f in [
                    "manifest.json",
                    "catalog.sqlite",
                    "star_trek_catalog.sqlite",
                    "Languages.json",
                    "TitleAliases.json",
                    "Translations.json",
                ] {
                    let p = safe(&base, f)?;
                    if p.is_file() {
                        if f.ends_with(".sqlite") && state["active"] == *version {
                            let db = Connection::open_with_flags(
                                &p,
                                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                            )?;
                            db.execute_batch("PRAGMA trusted_schema=OFF")?;
                            for t in ["works", "series"] {
                                record(&db, t, &format!("{id}/books"), &mut self.data.records)?
                            }
                        }
                        self.embed(&p, &format!("{rel}/{f}"))?
                    }
                }
                self.images(&rt.home, &format!("{rel}/covers"), id, hidden)?;
            }
        }
        for folder in [
            "Covers",
            "EditionCovers",
            "Books/.library/art",
            "Books/.library/covers",
        ] {
            self.images(
                &rt.home,
                &format!("{prefix}{folder}"),
                id,
                hidden || self.hidden,
            )?;
        }
        Ok(())
    }
    fn images(&mut self, home: &Path, rel: &str, id: &str, hidden: bool) -> Result<()> {
        let dir = safe(home, rel)?;
        if !dir.is_dir() {
            return Ok(());
        }
        for e in fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name().into_string().map_err(|_| BAD)?;
            if name.starts_with('.') {
                continue;
            }
            let path = format!("{rel}/{name}");
            if e.file_type()?.is_dir() {
                self.images(home, &path, id, hidden)?
            } else if e.file_type()?.is_file() {
                self.add(e.path(), path, name, id, "cover", hidden, "")?
            }
        }
        Ok(())
    }
}
fn sanitize(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.retain(|k, _| {
                !matches!(
                    k.to_lowercase().as_str(),
                    "token"
                        | "password"
                        | "cookie"
                        | "secret"
                        | "authorization"
                        | "apikey"
                        | "session"
                        | "directory"
                        | "headers"
                        | "email"
                        | "username"
                )
            });
            for a in map.values_mut() {
                sanitize(a)
            }
        }
        Value::Array(a) => {
            for v in a {
                sanitize(v)
            }
        }
        Value::String(s)
            if s.starts_with("https://")
                && (s.contains('@')
                    || s.contains('?')
                        && s.split('?')
                            .skip(1)
                            .any(|qs| qs.split('&').any(|p| !p.ends_with("={md5}")))) =>
        {
            s.clear()
        }
        _ => {}
    }
}
pub(super) fn scan(rt: &Runtime, tmp: &Path, old: &Catalog) -> Result<Scan> {
    check(
        !rt.transferring() && !rt.busy.load(std::sync::atomic::Ordering::SeqCst),
        "请先完成下载及编辑",
    )?;
    let mut v = Scan {
        data: Catalog {
            files: old.files.clone(),
            ..Default::default()
        },
        paths: BTreeMap::new(),
        hidden: false,
    };
    if rt.home.join("media.sqlite").exists() {
        let libs = v.media(rt, tmp)?;
        for (id, hidden) in libs {
            v.books(rt, tmp, &id, hidden)?
        }
    } else {
        v.books(rt, tmp, "main", false)?
    }
    let vault = rt.home.join("Private");
    if vault.join("catalog").exists() {
        v.hidden = true;
        for e in fs::read_dir(vault)? {
            let e = e?;
            let name = e.file_name().into_string().map_err(|_| BAD)?;
            if !name.starts_with('.') && e.file_type()?.is_file() {
                v.add(
                    e.path(),
                    format!("Private/{name}"),
                    "加密副本".into(),
                    "Private",
                    "private",
                    true,
                    "",
                )?;
            }
        }
    }
    // Removed media must not reappear in the next encrypted manifest.
    let mut live = std::collections::HashSet::new();
    for (key, row) in &v.data.records {
        if key.starts_with("media/assets/") {
            live.insert(format!(
                "Media/{}.{}",
                row["sha"].as_str().ok_or(BAD)?,
                row["ext"].as_str().ok_or(BAD)?
            ));
        }
        if key.starts_with("media/subtitles/") {
            live.insert(format!("Media/{}", row["file"].as_str().ok_or(BAD)?));
        }
    }
    v.data
        .files
        .retain(|p, _| !p.starts_with("Media/") || live.contains(p));
    for (p, a) in &v.data.files {
        v.data.records.insert(
            format!("files/{}", hash(p.as_bytes())),
            json!({"file":p,"size":a.size,"sha":a.sha,"kind":a.kind,"title":a.title}),
        );
    }
    for (p, b) in &v.data.metadata {
        if !p.ends_with(".sqlite") || p.contains("Catalog/") {
            v.data.records.insert(
                format!("catalog/{}", hash(p.as_bytes())),
                json!({"file":p,"digest":hash(b.as_bytes())}),
            );
        }
    }
    Ok(v)
}
// The last published manifest is a file inventory, never an ACL. Resolve
// the label from a currently visible link, even for content shared by hash.
pub(super) fn visible(home: &Path, c: &mut Catalog, unlocked: bool) -> Result<bool> {
    if unlocked {
        return Ok(false);
    }
    let db = Connection::open_with_flags(
        safe(home, "media.sqlite")?,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let hidden = db
        .prepare("SELECT library FROM hidden_libraries")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
    let mut visible = std::collections::HashMap::new();
    let mut stmt=db.prepare("SELECT a.sha,a.ext,w.title,l.name,w.collection,c.title,s.file,s.title FROM assets a JOIN works w ON w.id=a.work JOIN libraries l ON l.id=w.library
      LEFT JOIN hidden_libraries h ON h.library=l.id LEFT JOIN audio_chapters c ON c.id=a.chapter LEFT JOIN subtitles s ON s.asset=a.id
      WHERE h.library IS NULL AND NOT l.archived AND NOT w.archived ORDER BY a.rowid")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (sha, ext, title, lib, series): (String, String, String, String, String) =
            (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        let title = if let Some(chapter) = r.get::<_, Option<String>>(5)? {
            format!("{title} · {chapter}")
        } else {
            title
        };
        visible.insert(
            format!("Media/{sha}.{ext}"),
            (format!("{title}.{ext}"), format!("{lib} / {series}")),
        );
        if let Some(file) = r.get::<_, Option<String>>(6)? {
            visible.insert(format!("Media/{file}"), (r.get(7)?, lib));
        }
    }
    c.files.retain(|path, item| {
        if let Some((title, group)) = visible.remove(path) {
            item.title = title;
            item.group = group;
            item.hidden = false;
            return true;
        }
        match item.kind.as_str() {
            "media" | "private" => false,
            // External subtitle filenames and shared artwork may not have a
            // per-shelf owner in older catalogs. Fail closed when ambiguous.
            "subtitle" | "avatar" => hidden.is_empty() && !item.hidden,
            "book" | "cover" => {
                let owner = path
                    .strip_prefix("Libraries/")
                    .and_then(|s| s.split('/').next())
                    .unwrap_or("main");
                let shared_cover = item.kind == "cover" && owner == "main" && !hidden.is_empty();
                !(hidden.contains(owner) || item.hidden || shared_cover)
            }
            _ => false,
        }
    });
    Ok(!hidden.is_empty())
}

#[cfg(test)]
#[test]
fn pairing_excludes_device_downloads_and_preserves_the_source() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let rt = Runtime::new(root.join("source"), root.join("unused"))?;
    // Only queue access initializes transfer tables. Opening settings does not.
    rt.request("jobs", json!({"tokens":[random_id()?]}))?;
    let source = Connection::open(rt.home.join("library.sqlite"))?;
    source.execute_batch(
        "INSERT INTO shelf VALUES ('favorite','1','true');
         INSERT INTO ready(token) VALUES ('local-pickup');
         INSERT INTO ready_hash VALUES ('local-pickup','local-hash');",
    )?;
    let serial = random_id()?;
    source.execute(
        "INSERT INTO download_pending(token,md5,serial,plan) VALUES (?,?,?,'private-download-plan')",
        params![random_id()?, random_id()?, serial],
    )?;
    let resume = format!("ready/resume-{serial}");
    let partial = rt.home.join(&resume);
    fs::create_dir_all(&partial)?;
    fs::write(partial.join("file.part"), b"partial")?;
    let snapshot = scan(&rt, &root, &Catalog::default())?;
    assert!(!snapshot.data.files.keys().any(|p| p.starts_with("ready/")));
    let bytes = B64.decode(&snapshot.data.metadata["library.sqlite"])?;
    assert!(!bytes
        .windows(b"private-download-plan".len())
        .any(|b| b == b"private-download-plan"));
    let cfg = Config {
        paused: false,
        unpaired: false,
        id: random_id()?,
        name: "offline".into(),
        address: "https://example.invalid".into(),
        path: None,
    };
    let work = stage(&root, &cfg, &State::default(), &snapshot.data, None)?;
    let restored = root.join(work);
    assert!(!restored.join(resume).exists());
    let copy = Connection::open_with_flags(
        restored.join("library.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert!(!copy.table_exists(None, "download_pending")?);
    for table in ["ready", "ready_hash"] {
        let sql = format!("SELECT count(*) FROM {table}");
        assert_eq!(copy.query_row(&sql, [], |r| r.get::<_, i64>(0))?, 0);
        assert_eq!(source.query_row(&sql, [], |r| r.get::<_, i64>(0))?, 1);
    }
    assert_eq!(
        copy.query_row("SELECT value FROM shelf", [], |r| r.get::<_, String>(0))?,
        "true"
    );
    assert_eq!(
        source.query_row("SELECT plan FROM download_pending", [], |r| r
            .get::<_, String>(0))?,
        "private-download-plan"
    );
    assert_eq!(fs::read(partial.join("file.part"))?, b"partial");
    Ok(())
}
