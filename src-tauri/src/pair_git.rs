use super::*;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use git2::{ObjectType, Oid, Repository};

pub(super) fn repo(root: &Path) -> Result<Repository> {
    let p = root.join("history.git");
    Ok(if p.exists() {
        Repository::open_bare(p)?
    } else {
        let r = Repository::init_bare(p)?;
        r.set_head("refs/heads/main")?;
        r
    })
}
fn tree(r: &Repository, c: &Catalog) -> Result<Oid> {
    let mut b = r.treebuilder(None)?;
    for (name, value) in &c.records {
        let data = serde_json::to_vec_pretty(&json!({"key":name,"record":value}))?;
        b.insert(
            format!("{}.json", hash(name.as_bytes())),
            r.blob(&data)?,
            0o100644,
        )?;
    }
    Ok(b.write()?)
}
pub(super) fn checkpoint(
    root: &Path,
    c: &Catalog,
    parents: &[Version],
    msg: &str,
) -> Result<Version> {
    let r = repo(root)?;
    let tree = tree(&r, c)?;
    let now = clock();
    let identity = root.join("device.json");
    let device: String = if identity.exists() {
        load(&identity)?
    } else {
        let value = random_id()?;
        save(&identity, &value)?;
        value
    };
    check(media::valid_id(&device), BAD)?;
    let author = format!("Omni {} <device@example.org> {now} +0000", &device[..8]);
    let mut raw = format!("tree {tree}\n");
    for p in parents {
        raw.push_str(&format!("parent {}\n", Oid::from_str(&p.commit)?))
    }
    raw.push_str(&format!("author {author}\ncommitter {author}\n\n{msg}\n"));
    let id = r.odb()?.write(ObjectType::Commit, raw.as_bytes())?;
    // Pin every version, including a side branch rejected by the remote CAS.
    r.reference(&format!("refs/omni/{id}"), id, true, "checkpoint")?;
    Ok(Version {
        commit: id.to_string(),
        raw,
        time: now,
        ..Default::default()
    })
}
fn import(root: &Path, v: &Version, c: &Catalog) -> Result<()> {
    let r = repo(root)?;
    let id = r.odb()?.write(ObjectType::Commit, v.raw.as_bytes())?;
    check(
        id.to_string() == v.commit && r.find_commit(id)?.tree_id() == tree(&r, c)?,
        BAD,
    )?;
    r.reference(&format!("refs/omni/{id}"), id, true, "verified")?;
    // A recovered device starts with the current Git tree only. Track missing
    // parent boundaries until an explicit request fills the older commits.
    let boundary = r.path().join("shallow");
    let mut tips = if boundary.is_file() {
        fs::read_to_string(&boundary)?
            .lines()
            .map(Oid::from_str)
            .collect::<std::result::Result<Vec<_>, _>>()?
    } else {
        vec![]
    };
    tips.push(id);
    let mut missing = String::new();
    for tip in tips {
        if r.find_commit(tip)?
            .parent_ids()
            .any(|p| r.find_commit(p).is_err())
        {
            missing.push_str(&format!("{tip}\n"))
        }
    }
    if missing.is_empty() {
        if boundary.is_file() {
            fs::remove_file(boundary)?
        }
    } else {
        fs::write(boundary, missing)?
    }
    Ok(())
}
pub(super) fn set_head(root: &Path, v: &Version) -> Result<()> {
    let r = repo(root)?;
    let oid = Oid::from_str(&v.commit)?;
    r.reference("refs/heads/main", oid, true, "activate")?;
    Ok(())
}
pub(super) fn read(root: &Path, id: &str) -> Result<(Version, Catalog)> {
    check(key(id), BAD)?;
    let v: Version = load(&root.join(format!("history/{id}.json")))?;
    let f = File::open(root.join(format!("history/{id}.gz")))?;
    Ok((v, serde_json::from_reader(GzDecoder::new(f).take(1 << 30))?))
}
fn cache(root: &Path, id: &str, v: &Version, packed: &[u8]) -> Result<()> {
    let dir = root.join("history");
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(packed)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(format!("{id}.gz")))?;
    save(&dir.join(format!("{id}.json")), v)
}
pub(super) fn fetch(root: &Path, net: &Net, id: &str) -> Result<(Version, Catalog)> {
    if let Ok(pair) = read(root, id) {
        return Ok(pair);
    }
    let v: Version = serde_json::from_slice(&net.get("version", id)?)?;
    check(
        v.parts.len() <= 256 && v.parents.iter().all(|p| key(p)),
        BAD,
    )?;
    let mut packed = vec![];
    for h in &v.parts {
        packed.extend(net.get("catalog", h)?)
    }
    let c: Catalog = serde_json::from_reader(GzDecoder::new(packed.as_slice()).take(1 << 30))?;
    import(root, &v, &c)?;
    cache(root, id, &v, &packed)?;
    Ok((v, c))
}
pub(super) fn publish(
    root: &Path,
    net: &Net,
    mut v: Version,
    parents: Vec<String>,
    c: &Catalog,
) -> Result<String> {
    let mut pack = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut pack, c)?;
    let packed = pack.finish()?;
    v.parents = parents;
    for chunk in packed.chunks(CHUNK) {
        v.parts.push(net.put("catalog", chunk.to_vec())?)
    }
    let id = net.put("version", serde_json::to_vec(&v)?)?;
    cache(root, &id, &v, &packed)?;
    Ok(id)
}
pub(super) fn history(root: &Path, head: &str, net: Option<&Net>) -> Result<Value> {
    let mut pending = vec![head.to_owned()];
    let mut seen = std::collections::HashSet::new();
    let mut rows = vec![];
    let mut missing = false;
    while let Some(h) = pending.pop() {
        if h.is_empty() || !seen.insert(h.clone()) {
            continue;
        }
        let v = if let Some(net) = net {
            fetch(root, net, &h)?.0
        } else {
            let path = root.join(format!("history/{h}.json"));
            if !path.exists() {
                missing = true;
                continue;
            }
            load::<Version>(&path)?
        };
        rows.push(json!({"head":h,"commit":v.commit,"time":v.time,"parents":v.parents,"message":v.raw.lines().last()}));
        pending.extend(v.parents);
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r["time"].as_u64().unwrap_or(0)));
    Ok(json!({"rows":rows,"missing":missing}))
}
pub(super) fn diff(root: &Path, from: &str, to: &str) -> Result<Value> {
    let (_, a) = read(root, from)?;
    let (_, b) = read(root, to)?;
    let mut rows = vec![];
    let keys = a
        .records
        .keys()
        .chain(b.records.keys())
        .collect::<std::collections::BTreeSet<_>>();
    for k in keys {
        let left = a.records.get(k);
        let right = b.records.get(k);
        if left == right {
            continue;
        }
        let columns = [left, right]
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .flat_map(|o| o.keys())
            .collect::<std::collections::BTreeSet<_>>();
        let name = right.or(left).unwrap();
        let label = name["title"]
            .as_str()
            .or(name["name"].as_str())
            .or(name["actor"].as_str())
            .unwrap_or_else(|| k.split('/').nth(1).unwrap_or("记录"));
        for col in columns {
            let old = left.map(|v| &v[col]);
            let new = right.map(|v| &v[col]);
            if old != new {
                rows.push(json!({"title":label,"field":col,"before":old,"after":new}));
            }
        }
    }
    Ok(json!(rows))
}

pub(super) fn pending(root: &Path, base: &str) -> Result<Option<Version>> {
    let p = root.join("draft.json");
    if !p.try_exists()? {
        return Ok(None);
    }
    let v: Version = load(&p)?;
    Ok((v.parents.first().is_some_and(|s| s == base)).then_some(v))
}
pub(super) fn draft(root: &Path, c: &Catalog, parent: &Version, base: &str) -> Result<Version> {
    if let Some(v) = pending(root, base)? {
        let r = repo(root)?;
        if r.find_commit(Oid::from_str(&v.commit)?)?.tree_id() == tree(&r, c)? {
            return Ok(v);
        }
    }
    let mut v = checkpoint(root, c, std::slice::from_ref(parent), "更新媒体库")?;
    v.parents = vec![base.to_owned()];
    save(&root.join("draft.json"), &v)?;
    Ok(v)
}
// A server cannot make an older head current by replaying valid ciphertext.
// Traverse only authenticated version headers, never media or old catalogs.
pub(super) fn lineage(net: &Net, head: &str, base: &str) -> Result<()> {
    let mut visit = vec![head.to_owned()];
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = visit.pop() {
        if id == base {
            return Ok(());
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let v: Version = serde_json::from_slice(&net.get("version", &id)?)?;
        if v.parents.iter().any(|x| x == base) {
            return Ok(());
        }
        visit.extend(v.parents);
    }
    Err("云端版本不包含本机基线，已暂停自动替换".into())
}
