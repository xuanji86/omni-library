// Omni Index 1. Verify the original compact JWS, never re-serialize for verification.
use crate::{
    media::{arg, db},
    require, Result, Runtime,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use regex::Regex;
use ring::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::Path,
    sync::LazyLock,
    time::Duration,
};

const LIMIT: usize = 8 << 20;
const BAD: &str = "不支持的索引格式或字段";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    v: u8,
    name: String,
    seq: u64,
    entries: Vec<Entry>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    id: String,
    title: String,
    authors: Vec<String>,
    language: String,
    format: String,
    bytes: u64,
    sha256: String,
    rights: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    isbn13: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    year: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cover_sha256: Option<String>,
}
fn hash(b: impl AsRef<[u8]>) -> String {
    crate::hex_digest(Sha256::digest(b))
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
fn text(s: &str, len: usize) -> bool {
    static INVALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[:][/][/]|(^|\s)(~?|\.\.?|[a-zA-Z]:)/").unwrap());
    !s.trim().is_empty()
        && s.chars().count() <= len
        && !s.contains(['<', '>', '\\'])
        && !s.chars().any(char::is_control)
        && !INVALID.is_match(s)
}
fn validate(index: &Index) -> Result<()> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9]+(-[a-z0-9]+)*$").unwrap());
    static LANG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[a-z]{2,3}(-[A-Z][a-z]{3})?(-[A-Z]{2}|[0-9]{3})?$").unwrap());
    require(
        index.v == 1
            && text(&index.name, 128)
            && (1..=9007199254740991).contains(&index.seq)
            && index.entries.len() <= 5000,
        BAD,
    )?;
    let mut seen = HashSet::new();
    let mut files = HashSet::new();
    for e in &index.entries {
        require(
            e.id.len() <= 64
                && ID.is_match(&e.id)
                && text(&e.title, 512)
                && e.authors.len() <= 64
                && e.authors.iter().all(|s| text(s, 128))
                && LANG.is_match(&e.language)
                && matches!(e.format.as_str(), "epub" | "pdf")
                && (1..=268435456).contains(&e.bytes)
                && digest(&e.sha256)
                && matches!(
                    e.rights.as_str(),
                    "unknown"
                        | "CC0-1.0"
                        | "CC-BY-4.0"
                        | "CC-BY-SA-4.0"
                        | "public-domain"
                        | "permission"
                )
                && e.cover_sha256.as_deref().is_none_or(digest)
                && e.year.is_none_or(|y| (1..=9999).contains(&y))
                && e.volume.as_ref().is_none_or(|v| text(v, 64))
                && [&e.series, &e.publisher, &e.attribution]
                    .into_iter()
                    .flatten()
                    .all(|s| text(s, 512))
                && e.isbn13
                    .as_ref()
                    .is_none_or(|s| s.len() == 13 && crate::identity::isbns([s]).contains(s)),
            BAD,
        )?;
        require(
            seen.insert(&e.id) && files.insert(&e.sha256),
            "索引内存在重复条目或文件",
        )?;
    }
    Ok(())
}
fn verify(raw: &str) -> Result<(Index, String, String)> {
    require(raw.len() <= LIMIT, BAD)?;
    let (input, sig) = raw.rsplit_once('.').ok_or(BAD)?;
    let (h, body) = input.split_once('.').ok_or(BAD)?;
    require(h.len() <= 1024 && sig.len() == 86, BAD)?;
    let head: Header = serde_json::from_slice(&B64.decode(h)?)?;
    require(
        head.alg == "Ed25519" && head.typ == "omni-index+jws" && digest(&head.kid),
        BAD,
    )?;
    let bytes = (0..64)
        .step_by(2)
        .map(|i| u8::from_str_radix(&head.kid[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    signature::UnparsedPublicKey::new(&signature::ED25519, &bytes)
        .verify(input.as_bytes(), &B64.decode(sig)?)
        .map_err(|_| "索引签名无效")?;
    let payload = B64.decode(body)?;
    // Serde also accepts a struct encoded as a positional array and maps
    // explicit null to None. Neither representation belongs to the wire schema.
    let shape: Value = serde_json::from_slice(&payload)?;
    require(
        shape["entries"].as_array().is_some_and(|rows| {
            rows.iter().all(|r| {
                r.as_object()
                    .is_some_and(|obj| obj.values().all(|v| !v.is_null()))
            })
        }),
        BAD,
    )?;
    let index: Index = serde_json::from_slice(&payload)?;
    validate(&index)?;
    Ok((index, hash(&bytes), hash(payload)))
}
fn read(a: &Value, endpoint: Option<&str>) -> Result<String> {
    let input: Box<dyn Read> = if let Some(address) = endpoint {
        let url = url::Url::parse(address)?;
        require(
            address.len() <= 2048
                && url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.fragment().is_none()
                && url.query().is_none(),
            "请输入不含凭据、查询参数的 HTTPS 索引地址",
        )?;
        let client =
            crate::transfer::pinned_client(url.domain().ok_or(BAD)?, Duration::from_secs(20))?;
        let resp = client.get(url).send().map_err(|_| "无法访问索引")?;
        require(
            resp.status().as_u16() == 200,
            "无法读取索引，请使用不跳转的 HTTPS 直链",
        )?;
        Box::new(resp)
    } else {
        let path = Path::new(arg(a, "path")?);
        require(
            path.is_absolute() && path.symlink_metadata()?.is_file(),
            BAD,
        )?;
        Box::new(std::fs::File::open(path)?)
    };
    let mut raw = String::new();
    input.take(LIMIT as u64 + 1).read_to_string(&mut raw)?;
    Ok(raw)
}
pub(crate) fn dispatch(rt: &Runtime, a: &Value) -> Result<Value> {
    let action = arg(a, "action")?;
    let mut conn = db(&rt.home)?;
    for field in ["shelf", "id", "refresh"] {
        if let Some(id) = a[field].as_str() {
            crate::media::ensure_visible(rt, &conn, id)?;
        }
    }
    if action == "identity" {
        let key: Vec<u8> = conn.query_row(
            "SELECT secret FROM publishing WHERE library=?",
            [arg(a, "shelf")?],
            |r| r.get(0),
        )?;
        let signer = Ed25519KeyPair::from_pkcs8(&key).map_err(|_| BAD)?;
        return Ok(json!({"id":hash(signer.public_key().as_ref())}));
    }
    if action == "unsubscribe" {
        let id = arg(a, "id")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Keep the publisher high-water mark even after unsubscribing.
        require(
            tx.execute(
                "UPDATE subscriptions SET original='',url=NULL,paused=0 WHERE id=?",
                [id],
            )? == 1,
            BAD,
        )?;
        tx.execute("DELETE FROM indexed WHERE library=?", [id])?;
        tx.execute("UPDATE libraries SET archived=1 WHERE id=?", [id])?;
        tx.commit()?;
        return Ok(Value::Null);
    }
    if action == "publish" {
        return publish(rt, &mut conn, a);
    }
    if matches!(action, "pause" | "resume") {
        require(
            conn.execute(
                "UPDATE subscriptions SET paused=? WHERE id=?",
                params![action == "pause", arg(a, "id")?],
            )? == 1,
            BAD,
        )?;
        return Ok(Value::Null);
    }
    require(matches!(action, "preview" | "accept"), BAD)?;
    let id = a["refresh"].as_str();
    let endpoint = if let Some(s) = id {
        Some(conn.query_row("SELECT url FROM subscriptions JOIN libraries USING(id) WHERE id=? AND paused=0 AND archived=0",[s],|r|r.get::<_,String>(0)).map_err(|_|"索引已暂停或无在线地址")?)
    } else {
        a["url"].as_str().map(String::from)
    };
    let raw = read(a, endpoint.as_deref())?;
    let (index, pin, checksum) = verify(&raw)?;
    crate::media::ensure_visible(rt, &conn, &pin)?;
    require(id.is_none_or(|s| s == pin), "发布者指纹发生变化")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = tx
        .query_row(
            "SELECT seq,digest,paused FROM subscriptions WHERE id=?",
            [&pin],
            |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((seq, old, paused)) = &previous {
        require(!paused, "请先恢复订阅")?;
        require(index.seq >= *seq, "拒绝旧序号")?;
        require(index.seq != *seq || old == &checksum, "同序号的内容不一致")?;
    }
    let mut old = tx
        .prepare("SELECT id,entry FROM indexed WHERE library=?")?
        .query_map([&pin], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
    let (mut added, mut changed) = (0, 0);
    for e in &index.entries {
        match old.remove(&e.id) {
            None => added += 1,
            Some(v) if v != serde_json::to_string(e)? => changed += 1,
            _ => {}
        }
    }
    let report = json!({"id":pin,"seq":index.seq,"name":index.name,"count":index.entries.len(),"digest":checksum,"added":added,"removed":old.len(),"changed":changed,"previous":previous.as_ref().map(|v|v.0),"sample":index.entries.iter().take(3).map(|e|&e.title).collect::<Vec<_>>()});
    if action == "preview" {
        return Ok(report);
    }
    require(
        a["pin"] == pin && a["digest"] == checksum && a["previous"] == report["previous"],
        "索引已变更，请重新预览并核对指纹",
    )?;
    if previous.is_none() {
        let mut label = index.name.clone();
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM libraries WHERE name=? COLLATE NOCASE)",
            [&label],
            |r| r.get::<_, bool>(0),
        )? {
            label = format!("{} · {}", label, &pin[..8]);
        }
        tx.execute(
            "INSERT INTO libraries(id,name,kind) VALUES(?,?,'index')",
            params![pin, label],
        )?;
    } else {
        tx.execute("UPDATE libraries SET archived=0 WHERE id=?", [&pin])?;
    }
    tx.execute("INSERT INTO subscriptions(id,seq,digest,url,original) VALUES(?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET seq=excluded.seq,digest=excluded.digest,url=coalesce(excluded.url,url),original=excluded.original",params![pin,index.seq,checksum,endpoint,raw])?;
    tx.execute("DELETE FROM indexed WHERE library=?", [&pin])?;
    for e in index.entries {
        tx.execute(
            "INSERT INTO indexed VALUES(?,?,?)",
            params![pin, e.id, serde_json::to_string(&e)?],
        )?;
    }
    tx.commit()?;
    Ok(report)
}
pub(crate) fn items(conn: &Connection, id: &str, out: &mut Vec<Value>) -> Result<()> {
    let mut stmt=conn.prepare("SELECT entry, EXISTS(SELECT 1 FROM index_stars s WHERE s.library=i.library AND s.id=i.id AND s.sha=json_extract(i.entry,'$.sha256')) FROM indexed i WHERE library=?")?;
    let mut rows = stmt.query([id])?;
    while let Some(r) = rows.next()? {
        let e: Entry = serde_json::from_str(&r.get::<_, String>(0)?)?;
        out.push(json!({"library":id,"id":e.id,"title":e.title,"creator":e.authors.join(", "),"collection":e.series.unwrap_or_default(),"year":e.year,"star":r.get::<_,bool>(1)?,"sha":e.sha256,"rights":e.rights,"language":e.language,"format":e.format,"bytes":e.bytes,"isbn":e.isbn13,"assets":[]}));
    }
    Ok(())
}

fn publish(rt: &Runtime, conn: &mut Connection, a: &Value) -> Result<Value> {
    let shelf = arg(a, "shelf")?;
    let dest = arg(a, "path")?;
    rt.guard_export(dest)?;
    let selection = a["files"].as_array().ok_or(BAD)?;
    require(!selection.is_empty() && selection.len() <= 5000, BAD)?;
    let snapshot = rt.request("bootstrap", json!({"library":shelf}))?;
    let mut entries = Vec::new();
    for w in snapshot["works"].as_array().ok_or(BAD)? {
        for f in w["local"].as_array().ok_or(BAD)? {
            if !selection.contains(&f["sha256"]) {
                continue;
            }
            let code = arg(f, "code")?;
            let format = Path::new(arg(f, "file")?)
                .extension()
                .and_then(|v| v.to_str())
                .ok_or(BAD)?
                .to_ascii_lowercase();
            entries.push(Entry {
                id: arg(f, "sha256")?.to_owned(),
                sha256: arg(f, "sha256")?.to_owned(),
                title: arg(f, "title")?.to_owned(),
                authors: w["author"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default(),
                language: if code == "both" {
                    "mul".into()
                } else {
                    code.into()
                },
                format,
                bytes: f["size"].as_u64().ok_or(BAD)?,
                rights: "unknown".into(),
                series: Some(arg(w, "series")?.into()),
                year: w["year"].as_u64().and_then(|y| u16::try_from(y).ok()),
                volume: None,
                attribution: None,
                cover_sha256: None,
                publisher: None,
                isbn13: None,
            });
        }
    }
    require(
        entries.len() == selection.len(),
        "所选版本已变化，请重新选择",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let prior = tx
        .query_row(
            "SELECT seq,secret FROM publishing WHERE library=?",
            [shelf],
            |r| Ok((r.get::<_, u64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let (seq, secret) = match prior {
        Some((n, b)) => (n + 1, b),
        None => (
            1,
            Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .map_err(|_| BAD)?
                .as_ref()
                .to_vec(),
        ),
    };
    let signer = Ed25519KeyPair::from_pkcs8(&secret).map_err(|_| BAD)?;
    let header = Header {
        alg: "Ed25519".into(),
        typ: "omni-index+jws".into(),
        kid: crate::hex_digest(signer.public_key().as_ref()),
    };
    let index = Index {
        v: 1,
        seq,
        entries,
        name: arg(a, "name")?.into(),
    };
    validate(&index)?;
    let unsigned = format!(
        "{}.{}",
        B64.encode(serde_json::to_vec(&header)?),
        B64.encode(serde_json::to_vec(&index)?)
    );
    let raw = format!(
        "{}.{}",
        unsigned,
        B64.encode(signer.sign(unsigned.as_bytes()))
    );
    require(raw.len() <= LIMIT, BAD)?;
    let mut tmp = tempfile::NamedTempFile::new_in(Path::new(dest).parent().ok_or(BAD)?)?;
    tmp.write_all(raw.as_bytes())?;
    tmp.as_file().sync_all()?;
    tx.execute(
        "INSERT INTO publishing VALUES (?,?,?) ON CONFLICT(library) DO UPDATE SET seq=excluded.seq",
        params![shelf, seq, secret],
    )?;
    tx.commit()?;
    tmp.persist_noclobber(dest)
        .map_err(|_| "文件已存在或目录不可写")?;
    Ok(json!({"id":hash(signer.public_key().as_ref()),"seq":seq}))
}
