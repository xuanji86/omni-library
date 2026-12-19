use super::{arg, db, direct, ensure_visible, snapshot};
use crate::{media::name, require, storage, Result, Runtime};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
struct Profile {
    name: String,
    source: String,
    bio: String,
    avatar: Option<String>,
}

pub(super) fn dispatch(rt: &Runtime, a: &Value, action: &str, epoch: u64) -> Result<Value> {
    let mut conn = db(&rt.home)?;
    let tx = conn.transaction()?;
    let (work,library):(String,String)=tx.query_row("SELECT w.id,w.library FROM assets a JOIN works w ON a.work=w.id JOIN libraries l ON l.id=w.library WHERE a.id=? AND l.kind IN ('movie','episode') AND NOT w.archived AND NOT l.archived",[arg(a,"asset")?],|r|Ok((r.get(0)?,r.get(1)?)))?;
    ensure_visible(rt, &tx, &library)?;
    let actor = name(arg(a, "actor")?)?;
    require(
        snapshot(&tx, &work)?
            .movie
            .actors
            .split(['、', '，', ',', ';', '；', '|', '\n'])
            .any(|v| v.trim() == actor),
        "演员资料已变更，请刷新",
    )?;
    // Bind the saved portrait to a visible shelf. A name appearing in an
    // unlocked shelf never makes a private shelf's saved profile readable.
    let result = match action {
        "actor_read" => {
            let cached: Option<String> = tx
                .query_row(
                    "SELECT profile FROM actor_profiles WHERE library=? AND actor=?",
                    params![library, actor],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(s) = cached {
                let mut profile: Value = serde_json::from_str(&s)?;
                if let Some(key) = profile["pairedAvatar"].as_str().filter(|v| {
                    v.starts_with("Profiles/")
                        && v.ends_with(".jpg")
                        && v.len() == 77
                        && v[9..v.len() - 4].bytes().all(|b| b.is_ascii_hexdigit())
                }) {
                    if let Ok(path) = storage::confined(&rt.home, key) {
                        profile["avatar"] = json!(STANDARD.encode(storage::file_data(&path)?));
                    }
                }
                serde_json::to_value(serde_json::from_value::<Profile>(profile)?)?
            } else {
                Value::Null
            }
        }
        "actor_lookup" => {
            drop(tx);
            return direct::general::lookup(rt, epoch, a, true);
        }
        "actor_remove" => {
            tx.execute(
                "DELETE FROM actor_profiles WHERE library=? AND actor=?",
                params![library, actor],
            )?;
            Value::Null
        }
        "actor_save" => {
            let mut profile: Profile = serde_json::from_value(a["profile"].clone())?;
            name(&profile.name)?;
            name(&profile.source)?;
            require(profile.bio.chars().count() <= 2400, "简介过长")?;
            if let Some(data) = profile.avatar.as_mut() {
                require(data.len() <= 2 << 20, "头像过大")?;
                *data = STANDARD.encode(storage::jpeg(
                    storage::decode_image(&STANDARD.decode(&*data)?)?,
                    320,
                )?);
            }
            tx.execute("INSERT INTO actor_profiles(library,actor,profile) VALUES (?,?,?) ON CONFLICT(library,actor) DO UPDATE SET profile=excluded.profile",params![library,actor,serde_json::to_string(&profile)?])?;
            json!(profile)
        }
        _ => return Err("未知演员操作".into()),
    };
    require(
        rt.access.0.load(std::sync::atomic::Ordering::SeqCst) == epoch,
        "解锁状态已变化",
    )?;
    tx.commit()?;
    Ok(result)
}
