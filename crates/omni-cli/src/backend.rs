use omni_core::{locations::Locations, media, server_origin, Result, Runtime};
use reqwest::blocking::{multipart, Client};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const APP: &str = "org.omnilibrary.desktop";

pub fn default_home() -> Result<PathBuf> {
    let home = env::home_dir().ok_or("找不到用户目录")?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        env::var_os("APPDATA").ok_or("APPDATA 未设置")?.into()
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
    };
    Ok(base.join(APP))
}

pub enum Backend {
    Local(Box<Locations>),
    Remote {
        client: Client,
        origin: String,
        token: String,
    },
}

fn ordinary(home: &Path) -> Result<()> {
    if home.join(".paired").exists()
        || home.join(".server-lock").exists()
        || home
            .ancestors()
            .any(|d| d.ends_with("Paired") || d.ends_with("CloudSpaces"))
        || home.parent().is_some_and(|d| d.ends_with("Libraries"))
    {
        return Err("只能打开普通本机媒体库，连接服务器请使用 --server".into());
    }
    Ok(())
}

impl Backend {
    pub fn local(home: &Path, init: bool) -> Result<Self> {
        if init {
            if home.exists() && fs::read_dir(home)?.next().is_some() {
                return Err("init 仅接受空目录".into());
            }
            fs::create_dir_all(home)?;
        }
        let home = home.canonicalize()?;
        ordinary(&home)?;
        if !init && !home.join("locations.json").is_file() {
            return Err(
                "未找到本机媒体库。请先打开 Omni Library 或使用 omni --home DIR init".into(),
            );
        }
        let legacy = home.with_file_name("Star Trek Library");
        let stable = home.with_file_name("org.omnilibrary.preview.media");
        let rt = if init {
            Runtime::new(home, legacy)?
        } else {
            Runtime::existing(home, legacy)?
        };
        Ok(Self::Local(Box::new(Locations::new(rt, stable)?)))
    }
    pub fn remote(url: &str) -> Result<Self> {
        let origin = server_origin(url)?;
        let token = match env::var_os("OMNI_TOKEN_FILE") {
            Some(file) => fs::read_to_string(file)?.trim().to_owned(),
            None => env::var("OMNI_TOKEN").unwrap_or_default(),
        };
        if !(32..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Err("请设置 OMNI_TOKEN_FILE 或 OMNI_TOKEN".into());
        }
        Ok(Self::Remote {
            origin,
            token,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(300))
                .build()?,
        })
    }

    pub fn call(
        &self,
        space: &str,
        op: &str,
        mut args: Value,
        file: Option<&Path>,
    ) -> Result<Value> {
        if space != "primary" && !media::valid_id(space) {
            return Err("无效的媒体库位置".into());
        }
        match self {
            Self::Local(places) => {
                if op == "spaces" {
                    return Ok(Value::Array(
                        places
                            .shared_places()?
                            .into_iter()
                            .filter(|(_, _, rt)| ordinary(&rt.home).is_ok())
                            .map(|(id, name, _)| json!({"id":id,"name":name}))
                            .collect(),
                    ));
                }
                let rt = places.shared_place(space)?;
                ordinary(&rt.home)?;
                if let Some(path) = file {
                    let name = path.to_str().ok_or("无效文件名")?;
                    rt.guard_export(name)?;
                    args["path"] = json!(name);
                }
                rt.request(op, args)
            }
            Self::Remote {
                client,
                origin,
                token,
            } => {
                let (endpoint, data) = if op == "spaces" {
                    ("spaces", json!({"action":"list"}))
                } else {
                    (
                        if file.is_some() { "upload" } else { "rpc" },
                        json!({"op":op,"args":args}),
                    )
                };
                let req = client
                    .post(format!("{origin}/api/v1/{endpoint}"))
                    .bearer_auth(token)
                    .header("x-omni-space", space);
                let res = if let Some(path) = file {
                    req.multipart(
                        multipart::Form::new()
                            .text("request", data.to_string())
                            .file("file", path)?,
                    )
                } else {
                    req.json(&data)
                }
                .send()
                .map_err(|_| "服务器连接失败，请检查地址和证书")?;
                if !res.status().is_success() {
                    let code = res.status().as_u16();
                    // The server explains refusals in {"error":…}. A proxy may answer
                    // with anything, so take one short line of plain text at most.
                    let reason = serde_json::from_reader::<_, Value>(res.take(64 << 10))
                        .ok()
                        .and_then(|v| v["error"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    let reason: String = reason
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(300)
                        .collect();
                    return Err(if reason.is_empty() {
                        format!("服务器请求失败 HTTP {code}")
                    } else {
                        format!("{reason}（HTTP {code}）")
                    }
                    .into());
                }
                let value: Value = serde_json::from_reader(res.take(64 << 20))?;
                if op == "spaces" {
                    return Ok(Value::Array(
                        value
                            .as_array()
                            .ok_or("无效的媒体库列表")?
                            .iter()
                            .filter(|s| s["encrypted"] == false)
                            .map(|s| json!({"id":s["id"],"name":s["name"]}))
                            .collect(),
                    ));
                }
                Ok(value)
            }
        }
    }
}
