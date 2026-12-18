use super::*;
use rusqlite::OpenFlags;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static COVER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\Acovers/[a-f0-9]{1,64}\.(?:jpg|png|webp)\z").unwrap());

pub(super) fn manifest(raw: &[u8]) -> Result<Manifest> {
    require((raw.len() as u64) < MAX_MANIFEST, INVALID)?;
    let m: Manifest = serde_json::from_slice(raw)?;
    let omni = m.files.contains_key(DB);
    require(
        m.schema == 1
            && (omni || m.works > 0)
            && omni != m.files.contains_key(LEGACY_DB)
            && RESOURCES.iter().all(|name| m.files.contains_key(*name)),
        INVALID,
    )?;
    for (name, hash) in &m.files {
        require(
            valid_hex(hash, 64)
                && (RESOURCES.contains(&name.as_str())
                    || matches!(name.as_str(), DB | LEGACY_DB)
                    || COVER.is_match(name)),
            INVALID,
        )?;
    }
    Ok(m)
}

fn validate_files(dir: &Path, m: &Manifest) -> Result<()> {
    check_link(&dir.join("covers"))?;
    for (name, hash) in &m.files {
        let path = dir.join(name);
        check_link(&path)?;
        require(path.is_file() && checksum(&path)? == *hash, INVALID)?;
        if name.starts_with("covers/") {
            let mut buf = [0u8; 8];
            let n = File::open(path)?.read(&mut buf)?;
            require(
                [b"\xff\xd8".as_slice(), b"\x89PNG", b"RIFF", b"GIF8"]
                    .iter()
                    .any(|prefix| buf[..n].starts_with(prefix)),
                INVALID,
            )?;
        }
    }
    require(
        source_in(dir)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| m.files.contains_key(name)),
        INVALID,
    )
}

fn valid_cover(m: &Manifest, name: &str) -> bool {
    name.is_empty() || (name.starts_with("covers/") && m.files.contains_key(name))
}

fn languages(dir: &Path) -> Result<HashMap<String, String>> {
    let _: HashMap<String, String> =
        serde_json::from_slice(&fs::read(dir.join("TitleAliases.json"))?)?;
    let langs: HashMap<String, String> =
        serde_json::from_slice(&fs::read(dir.join("Languages.json"))?)?;
    require(
        ["chi", "eng", "both"]
            .iter()
            .all(|code| langs.contains_key(*code))
            && langs.values().collect::<HashSet<_>>().len() == langs.len()
            && langs.iter().all(|(code, value)| {
                (3..=4).contains(&code.len())
                    && code.bytes().all(|b| b.is_ascii_lowercase())
                    && !value.trim().is_empty()
            }),
        INVALID,
    )?;
    Ok(langs)
}

fn database(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        immutable(path)?,
        OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    require(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
        WHERE type='trigger' OR upper(sql) LIKE 'CREATE VIRTUAL TABLE%')",
            [],
            |r| r.get::<_, bool>(0),
        )?,
        INVALID,
    )?;
    let required: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table'
        AND name IN ('series','works','files','metadata')",
        [],
        |r| r.get(0),
    )?;
    require(
        required == 4
            && db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
            && db
                .prepare("PRAGMA foreign_key_check")?
                .query([])?
                .next()?
                .is_none(),
        INVALID,
    )?;
    Ok(db)
}

fn validate_codes(
    dir: &Path,
    m: &Manifest,
    langs: &HashMap<String, String>,
    titles: &HashMap<i64, String>,
    files: &HashMap<String, i64>,
) -> Result<()> {
    let data = read_json(&dir.join("Translations.json"))?;
    for target in data["links"].as_object().ok_or(INVALID)?.values() {
        require(
            titles.contains_key(&target.as_i64().ok_or(INVALID)?),
            INVALID,
        )?;
    }
    for (wid, variants) in data["variants"].as_object().ok_or(INVALID)? {
        let id = wid.parse::<i64>()?;
        require(id.to_string() == *wid && titles.contains_key(&id), INVALID)?;
        for (code, variant) in variants.as_object().ok_or(INVALID)? {
            require(
                langs.contains_key(code)
                    && variant["title"].is_string()
                    && variant["isbn"].is_string()
                    && valid_cover(m, variant["cover"].as_str().ok_or(INVALID)?),
                INVALID,
            )?;
            if let Some(fields) = variant.get("fields") {
                require(
                    fields
                        .as_object()
                        .ok_or(INVALID)?
                        .values()
                        .all(Value::is_string),
                    INVALID,
                )?;
            }
            for hash in variant["hashes"].as_array().ok_or(INVALID)? {
                require(
                    files.get(hash.as_str().ok_or(INVALID)?) == Some(&id),
                    INVALID,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_local(
    local: &Value,
    mut titles: HashMap<i64, String>,
    langs: &HashMap<String, String>,
) -> Result<()> {
    let incompatible = "数据包与本机藏书不兼容";
    for work in local["extra"].as_array().ok_or(incompatible)? {
        let id = work["id"].as_i64().ok_or(incompatible)?;
        let title = work["title"].as_str().ok_or(incompatible)?.to_owned();
        require(
            !work["series"]
                .as_str()
                .ok_or(incompatible)?
                .trim()
                .is_empty()
                && titles.insert(id, title).is_none(),
            incompatible,
        )?;
    }
    // Trashed editions still need the same mapping when restored.
    for section in ["editions", "trash"] {
        let Some(items) = local.get(section) else {
            continue;
        };
        for edition in items.as_array().ok_or(incompatible)? {
            let id = edition["id"].as_i64().ok_or(incompatible)?;
            require(
                titles
                    .get(&id)
                    .is_some_and(|title| edition["work"] == *title)
                    && langs.values().any(|lang| edition["language"] == *lang),
                incompatible,
            )?;
        }
    }
    Ok(())
}

pub(super) fn validate(dir: &Path, plan: &Value, version: &str) -> Result<Manifest> {
    let path = dir.join(MANIFEST);
    check_link(dir)?;
    check_link(&path)?;
    require(
        path.is_file() && fs::metadata(&path)?.len() < MAX_MANIFEST,
        INVALID,
    )?;
    let raw = fs::read(path)?;
    require(digest(&raw) == version, INVALID)?;
    let m = manifest(&raw)?;
    validate_files(dir, &m)?;
    let langs = languages(dir)?;
    let db = database(&source_in(dir))?;
    require(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM series WHERE 名称 IS NULL OR trim(名称)='')",
            [],
            |r| r.get::<_, bool>(0),
        )?,
        INVALID,
    )?;
    require(
        db.query_row("SELECT count(*) FROM works", [], |r| r.get::<_, u64>(0))? == m.works,
        INVALID,
    )?;
    let mut titles = HashMap::new();
    let mut counts = HashMap::new();
    let mut stmt = db.prepare(
        "SELECT w.work_id,w.书名,w.语言,w.文件数 FROM works w JOIN series USING(series_id)",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let id = r.get::<_, i64>(0)?;
        let title = r.get::<_, String>(1)?;
        require(
            (1..=(1_i64 << 53) - 1).contains(&id)
                && !title.trim().is_empty()
                && langs.contains_key(&r.get::<_, String>(2)?)
                && titles.insert(id, title).is_none(),
            INVALID,
        )?;
        if let Some(count) = r.get::<_, Option<i64>>(3)? {
            require(count >= 0, INVALID)?;
            counts.insert(id, count);
        }
    }
    require(titles.len() as u64 == m.works, INVALID)?;
    let mut files = HashMap::new();
    let mut stmt = db.prepare("SELECT md5,work_id FROM files")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let hash = r.get::<_, String>(0)?;
        let wid = r.get::<_, i64>(1)?;
        require(
            valid_hex(&hash, 32) && titles.contains_key(&wid) && files.insert(hash, wid).is_none(),
            INVALID,
        )?;
        if let Some(count) = counts.get_mut(&wid) {
            *count -= 1;
        }
    }
    require(counts.values().all(|&n| n == 0), INVALID)?;
    let mut stmt = db.prepare("SELECT 封面 FROM metadata WHERE 封面 IS NOT NULL")?;
    for cover in stmt.query_map([], |r| r.get::<_, String>(0))? {
        require(valid_cover(&m, &cover?), INVALID)?;
    }
    validate_codes(dir, &m, &langs, &titles, &files)?;
    validate_local(plan, titles, &langs)?;
    Ok(m)
}
