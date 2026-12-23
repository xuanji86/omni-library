// One catalog drives CLI flags, MCP schemas and validation. Never expose raw
// Runtime op names or let a tool select credentials, a host or a data directory.
use crate::backend::Backend;
use omni_core::Result;
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Read,
    Write,
    Delete,
    Import,
}
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub required: &'static str,
    pub optional: &'static str,
    pub access: Access,
}
macro_rules! tools {
    ($($mode:ident $name:ident ($req:literal, $opt:literal) $desc:literal;)*) => {
        pub const TOOLS: &[Tool]=&[$(Tool{name:stringify!($name),description:$desc,required:$req,optional:$opt,access:Access::$mode}),*];
    }
}
tools! {
    Read spaces ("","") "List online ordinary local locations or unencrypted server spaces.";
    Read shelves ("","") "List visible shelves, IDs, types, archive state and active item counts.";
    Read search ("","query shelf kind favorite archived offset limit") "List or search works by title, author, series, tag or chapter. Defaults to active works, 25 per page.";
    Read detail ("shelf id","offset limit") "Get a work including editions or media files, chapter titles, selected version and positions. Pages files.";
    Read trash ("shelf","offset limit") "List recoverable ebook editions and their trash IDs.";
    Write shelf_create ("kind name","") "Create an ordinary shelf (book, movie, episode, music, audiobook or comic).";
    Write shelf_rename ("shelf name","") "Rename a visible shelf.";
    Write shelf_archive ("shelf","") "Archive a shelf without removing its contents.";
    Write shelf_restore ("shelf","") "Restore an archived shelf.";
    Delete shelf_delete ("shelf confirm","") "Remove a media shelf and all its records. Does not erase original files. Confirm with the shelf ID.";
    Import new_book ("shelf title language","creator collection year category") "Add a manual ebook catalog entry. Language is the library label, e.g. 中文 or 英语.";
    Import import ("shelf path","title creator collection year number season language category id chapter label copy") "Import a file. For ebooks specify language and title or existing ID. For audiobooks title names the chapter and collection names the book. Local media reference files by default, server uploads copy.";
    Write edit ("shelf id","title creator collection year season number tags summary isbn publisher category") "Edit only supplied metadata. Tags are a JSON array for films, summary, ISBN, publisher and category apply to ebooks.";
    Write favorite ("shelf id value","") "Set or clear a favorite. Value is boolean.";
    Write reading ("shelf id state","") "Set ebook reading state to want, reading, read or clear.";
    Write progress ("shelf asset position","") "Save playback position in seconds for a media asset ID from detail.";
    Write finish ("shelf id","") "Mark an audiobook finished.";
    Write reset_progress ("shelf id","") "Reset all positions in an audiobook.";
    Write archive ("shelf id","") "Archive a media work, retaining files.";
    Write restore ("shelf id","") "Restore an archived media work.";
    Write move ("shelf id target","") "Move a media work to another visible shelf of the same type.";
    Write copy ("shelf id target","") "Copy a media work to another visible shelf of the same type.";
    Write prefer_version ("shelf id asset","") "Select the preferred media version.";
    Write rename_version ("shelf id asset label","") "Rename a media version.";
    Write chapters ("shelf id before rows","") "Edit or reorder audiobook chapters. Supply the prior ordered chapter IDs and a complete list of {id,number,title}.";
    Write split_chapters ("shelf id chapters title","") "Move selected chapter IDs into a new audiobook. Leave at least one chapter in the source.";
    Delete delete_chapter ("shelf id chapter confirm","") "Remove this chapter and all its version records. An empty work is removed too. Confirm with the chapter ID.";
    Delete merge_books ("shelf id source confirm","") "Append the source audiobook to the target id and remove the source record. Confirm with the source ID.";
    Write prefer_edition ("shelf sha","") "Prioritize an ebook edition in its language using its sha256 from detail.";
    Delete trash_edition ("shelf sha confirm","") "Move an ebook edition to library trash. Confirm with the exact sha256.";
    Write restore_edition ("shelf trash_id","") "Restore an ebook edition by trash ID.";
    Delete delete_version ("shelf id asset confirm","") "Remove a version record; an empty work is removed too. Confirm with the asset ID.";
    Delete delete ("shelf id confirm","") "Remove a media work and all its version records. Original files remain. Confirm with the work ID.";
}

fn field(name: &str) -> Value {
    match name {
        "value" | "favorite" | "archived" | "copy" => json!({"type":"boolean"}),
        "position" | "year" | "number" | "season" | "offset" | "limit" => {
            json!({"type":"integer","minimum":if name=="limit"{1}else{0},"maximum":match name{"limit"=>100,"year"|"season"=>9999,"number"=>999999,_=>99_999_999}})
        }
        "tags" | "before" | "chapters" => json!({"type":"array","items":{"type":"string"}}),
        "rows" => {
            json!({"type":"array","items":{"type":"object","required":["id","number","title"],"additionalProperties":false,"properties":{"id":{"type":"string"},"title":{"type":"string"},"number":{"type":"integer"}}}})
        }
        "state" => json!({"type":"string","enum":["want","reading","read","clear"]}),
        "space" => {
            json!({"type":"string","description":"Ordinary location/space ID from spaces. Defaults to primary."})
        }
        "confirm" => {
            json!({"type":"string","description":"Repeat the exact target identifier only after verifying deletion intent."})
        }
        _ => json!({"type":"string"}),
    }
}
impl Tool {
    fn fields(&self) -> impl Iterator<Item = &'static str> {
        self.required
            .split_whitespace()
            .chain(self.optional.split_whitespace())
            .chain((self.name != "spaces").then_some("space"))
    }
    pub fn schema(&self) -> Value {
        let props: Map<_, _> = self.fields().map(|k| (k.into(), field(k))).collect();
        json!({"name":self.name,"description":self.description,
            "annotations":{"readOnlyHint":self.access==Access::Read,"destructiveHint":self.access==Access::Delete},
            "inputSchema":{"type":"object","properties":props,"required":self.required.split_whitespace().collect::<Vec<_>>(),"additionalProperties":false}})
    }
    pub fn flag(&self, key: &str, raw: &str) -> Result<Value> {
        if field(key)["type"] == "string" {
            Ok(json!(raw))
        } else {
            Ok(serde_json::from_str(raw)?)
        }
    }
    pub fn validate(&self, args: &Value) -> Result<()> {
        let obj = args.as_object().ok_or("工具参数必须是 JSON 对象")?;
        for name in self.required.split_whitespace() {
            if !obj.contains_key(name) {
                return Err(format!("缺少参数 {name}").into());
            }
        }
        for (key, v) in obj {
            if !self.fields().any(|k| k == key) {
                return Err(format!("不支持的参数 {key}").into());
            }
            let spec = field(key);
            let valid = match spec["type"].as_str() {
                Some("integer") => v.as_u64().is_some_and(|n| {
                    n >= spec["minimum"].as_u64().unwrap() && n <= spec["maximum"].as_u64().unwrap()
                }),
                Some("boolean") => v.is_boolean(),
                Some("array") => v.as_array().is_some_and(|xs| {
                    xs.iter().all(|x| {
                        if key == "rows" {
                            x.as_object().is_some_and(|o| o.len() == 3)
                                && x["id"].is_string()
                                && x["title"].is_string()
                                && x["number"].is_u64()
                        } else {
                            x.is_string()
                        }
                    })
                }),
                _ => {
                    v.as_str().is_some_and(|s| {
                        !s.contains('\0')
                            && (!self.required.split_whitespace().any(|k| k == key)
                                || !s.trim().is_empty())
                    }) && spec["enum"].as_array().is_none_or(|all| all.contains(v))
                }
            };
            if !valid {
                return Err(format!("参数 {key} 格式或取值错误").into());
            }
        }
        if self.access == Access::Delete {
            let target = match self.name {
                "shelf_delete" => "shelf",
                "delete_version" => "asset",
                "delete_chapter" => "chapter",
                "merge_books" => "source",
                "trash_edition" => "sha",
                _ => "id",
            };
            if args["confirm"] != args[target] {
                return Err(format!("删除前请在 confirm 中重复目标 {target}").into());
            }
        }
        Ok(())
    }
}

pub struct Library {
    pub backend: Backend,
    pub read_only: bool,
    pub mcp: bool,
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn page(rows: &[Value], a: &Value) -> Value {
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let limit = a["limit"].as_u64().unwrap_or(25) as usize;
    let end = (offset + limit).min(rows.len());
    json!({"total":rows.len(),"items":&rows[offset.min(end)..end],"next":(end<rows.len()).then_some(end)})
}
fn pick(v: &Value, keys: &str) -> Value {
    Value::Object(
        keys.split_whitespace()
            .filter_map(|key| v.get(key).map(|x| (key.to_string(), x.clone())))
            .collect(),
    )
}
impl Library {
    pub fn allowed(&self, t: &Tool) -> bool {
        (!self.read_only || t.access == Access::Read) && !(self.mcp && t.access == Access::Import)
    }
    pub fn call(&self, name: &str, a: Value) -> Result<Value> {
        let t = TOOLS
            .iter()
            .find(|t| t.name == name)
            .filter(|t| self.allowed(t))
            .ok_or("工具不存在或当前配置不允许")?;
        t.validate(&a)?;
        let space = a["space"].as_str().unwrap_or("primary");
        let shelf = text(&a, "shelf");
        let id = text(&a, "id");
        let rpc = |op: &str, args: Value| self.backend.call(space, op, args, None);
        let libs = |action: &str| rpc("libraries", json!({"action":action}));
        match name {
            "spaces" => return rpc("spaces", json!({})),
            "shelves" => {
                let mut data = libs("overview")?;
                data["libraries"]
                    .as_array_mut()
                    .ok_or("无效的子库列表")?
                    .retain(|l| l["hidden"] != true);
                return Ok(data["libraries"].take());
            }
            "shelf_create" => {
                return rpc(
                    "libraries",
                    json!({"action":"create","kind":a["kind"],"name":a["name"]}),
                )
            }
            "search" => {
                let kind = text(&a, "kind");
                let mut args = json!({"action":"browse"});
                if !kind.is_empty() {
                    args["kind"] = json!(kind)
                }
                let all = rpc("libraries", args)?;
                let query = text(&a, "query").to_lowercase();
                let mut rows = vec![];
                for w in all["items"].as_array().ok_or("无效的作品列表")? {
                    if (!shelf.is_empty() && w["library"] != shelf)
                        || (w["archived"] == true) != (a["archived"] == true)
                        || (a["favorite"].is_boolean()
                            && (w["star"] == true) != (a["favorite"] == true))
                    {
                        continue;
                    }
                    let Some(lib) = all["libraries"].as_array().and_then(|ls| {
                        ls.iter()
                            .find(|l| l["id"] == w["library"] && l["hidden"] != true)
                    }) else {
                        continue;
                    };
                    if !kind.is_empty() && lib["kind"] != kind {
                        continue;
                    }
                    let mut terms = ["title", "creator", "collection", "search", "id"]
                        .map(|k| text(w, k))
                        .join(" ");
                    for file in w["assets"].as_array().into_iter().flatten() {
                        terms.push(' ');
                        terms.push_str(text(file, "chapterTitle"))
                    }
                    for tag in w["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        terms.push(' ');
                        terms.push_str(tag);
                    }
                    let terms = terms.to_lowercase();
                    if !query.split_whitespace().all(|q| terms.contains(q)) {
                        continue;
                    }
                    let mut row = pick(
                        w,
                        "id title creator collection year star archived resume finished",
                    );
                    row["shelf"] = w["library"].clone();
                    row["kind"] = lib["kind"].clone();
                    rows.push(row)
                }
                return Ok(page(&rows, &a));
            }
            _ => {}
        }
        let list = libs("list")?;
        let lib = list
            .as_array()
            .and_then(|ls| ls.iter().find(|l| l["id"] == shelf && l["hidden"] != true))
            .ok_or("找不到普通子库")?;
        let kind = text(lib, "kind");
        let book = kind == "book";
        let command = |cmd: &str, mut extra: Value| {
            extra["action"] = json!("manage");
            extra["shelf"] = json!(shelf);
            extra["cmd"] = json!(cmd);
            extra["ids"] = json!([id]);
            rpc("media", extra)
        };
        if let Some(action) = name.strip_prefix("shelf_") {
            if action == "delete" {
                if book || kind == "index" {
                    return Err("电子书和索引子库请使用归档".into());
                }
                return command("deleteShelf", json!({"confirm":true}));
            }
            return rpc(
                "libraries",
                json!({"action":action,"id":shelf,"name":a["name"]}),
            );
        }
        if lib["archived"] == true {
            return Err("请先恢复子库".into());
        }
        let snapshot = || rpc("bootstrap", json!({"library":shelf}));
        let work = || -> Result<Value> {
            let mut data = rpc("libraries", json!({"action":"browse","kind":kind}))?;
            let row = data["items"]
                .as_array_mut()
                .and_then(|rows| {
                    rows.iter_mut()
                        .find(|w| w["library"] == shelf && w["id"] == id)
                })
                .ok_or("作品不存在")?;
            Ok(row.take())
        };
        match name {
            "new_book" | "import" => {
                let file = if name == "import" {
                    let file = Path::new(text(&a, "path"));
                    if !file.symlink_metadata()?.is_file() {
                        return Err("仅支持普通文件".into());
                    }
                    let suffix = file
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let supported = if book {
                        matches!(suffix.as_str(), "pdf" | "epub")
                    } else {
                        omni_core::media::supported(kind, &suffix)
                    };
                    if !supported {
                        return Err("文件类型与目标库不符".into());
                    }
                    Some(file.canonicalize()?)
                } else {
                    None
                };
                let mut args = pick(&a, "title year number season label collection creator");
                let op = if book {
                    if !a["language"].is_string() {
                        return Err("电子书需提供 language，例如 中文".into());
                    }
                    args = json!({"library":shelf,"manual":true,"language":a["language"],"author":a["creator"],"series":a["collection"],"category":a["category"],"year":a["year"]});
                    if !id.is_empty() {
                        args["workID"] = json!(id.parse::<i64>()?)
                    } else {
                        args["newTitle"] = json!(a["title"].as_str().ok_or("请提供书名 title")?)
                    }
                    "import"
                } else {
                    if file.is_none() {
                        return Err("仅电子书支持手动建档".into());
                    }
                    args["shelf"] = json!(shelf);
                    args["copy"] = json!(a["copy"] == true);
                    if !id.is_empty() {
                        args["work"] = json!(id);
                        args["chapter"] = a["chapter"].clone()
                    }
                    if !args["title"].is_string() {
                        args["title"] = json!(file
                            .as_ref()
                            .and_then(|p| p.file_stem())
                            .and_then(|s| s.to_str())
                            .ok_or("文件名无效")?)
                    }
                    "media_add"
                };
                let answer = self.backend.call(space, op, args, file.as_deref())?;
                Ok(pick(
                    &answer,
                    "status message workID title language id asset archived",
                ))
            }
            "trash" | "trash_edition" | "restore_edition" | "prefer_edition" if book => {
                let data = snapshot()?;
                let restore = name == "restore_edition";
                if name == "trash" {
                    let rows: Vec<_> = data["trash"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|r| pick(r, "id title language sha256 trashID"))
                        .collect();
                    return Ok(page(&rows, &a));
                }
                let entries = if restore {
                    data["trash"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                } else {
                    data["works"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|w| w["local"].as_array().into_iter().flatten())
                        .collect()
                };
                let e = entries
                    .into_iter()
                    .find(|e| {
                        if restore {
                            e["trashID"] == a["trash_id"]
                        } else {
                            e["sha256"] == a["sha"]
                        }
                    })
                    .ok_or("版本不存在")?;
                let mode = match name {
                    "trash_edition" => "trash",
                    "restore_edition" => "restore",
                    _ => "primary",
                };
                rpc(
                    "manage",
                    json!({"library":shelf,"manage":mode,"sourceID":e["id"],"editionFile":e["file"],"sha":e["sha256"],"trashID":e["trashID"]}),
                )
            }
            "detail" if book => {
                let data = snapshot()?;
                let wid = id.parse::<i64>()?;
                let w = data["works"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|w| w["id"] == wid))
                    .ok_or("作品不存在")?;
                let mut entry = pick(
                    w,
                    "id title displayTitle author series year cat isbn codes edits",
                );
                entry["id"] = json!(id);
                let editions: Vec<_> = w["local"]
                    .as_array()
                    .ok_or("无效版本")?
                    .iter()
                    .map(|v| pick(v, "id title language version sha256 size code"))
                    .collect();
                entry["editions"] = page(&editions, &a);
                entry["favorite"] = json!(data["shelf"]["books"][id] == "1");
                entry["reading"] = data["shelf"]["reading"][id].clone();
                Ok(entry)
            }
            "detail" => {
                let mut w = work()?;
                if let Some(files) = w["assets"].as_array() {
                    w["assets"] = page(files, &a)
                }
                Ok(w)
            }
            "reading" | "favorite" if book => {
                let (k, v) = if name == "reading" {
                    (
                        "reading",
                        match text(&a, "state") {
                            "clear" => "",
                            s => s,
                        },
                    )
                } else {
                    ("books", if a["value"] == true { "1" } else { "" })
                };
                rpc(
                    "mark",
                    json!({"library":shelf,"kind":k,"item":id,"value":v}),
                )?;
                Ok(json!({"id":id,"updated":true}))
            }
            "edit" if book => {
                if ["season", "number", "tags"]
                    .iter()
                    .any(|k| a.get(k).is_some())
                {
                    return Err("电子书不支持影视字段".into());
                }
                let mut fields = Map::new();
                for key in [
                    "title",
                    "creator",
                    "collection",
                    "year",
                    "summary",
                    "isbn",
                    "publisher",
                    "category",
                ] {
                    if let Some(v) = a.get(key) {
                        let dest = match key {
                            "creator" => "author",
                            "collection" => "series",
                            "publisher" => "pub",
                            "category" => "cat",
                            v => v,
                        };
                        fields.insert(
                            dest.into(),
                            if key == "year" {
                                json!(v.to_string())
                            } else {
                                v.clone()
                            },
                        );
                    }
                }
                if fields.is_empty() {
                    return Err("缺少电子书编辑字段".into());
                }
                rpc(
                    "metadata",
                    json!({"library":shelf,"workID":id.parse::<i64>()?,"metadata":"edit","fields":fields}),
                )
            }
            _ if book => Err("电子书请使用阅读状态、编辑和版本回收站操作".into()),
            "edit" => {
                if ["summary", "isbn", "publisher", "category"]
                    .iter()
                    .any(|k| a.get(k).is_some())
                {
                    return Err("媒体作品不支持电子书字段".into());
                }
                let updates = pick(&a, "title creator collection year season number tags");
                if updates == json!({}) {
                    return Err("缺少媒体编辑字段".into());
                }
                let current = work()?;
                let mut data = pick(&current, "title creator collection year season number");
                data["expected"] = pick(&current, "title creator collection year season number");
                data.as_object_mut()
                    .unwrap()
                    .extend(updates.as_object().unwrap().clone());
                data["action"] = json!("edit");
                data["shelf"] = json!(shelf);
                data["id"] = json!(id);
                rpc("media", data)
            }
            "favorite" => rpc(
                "media",
                json!({"action":"star","shelf":shelf,"id":id,"value":a["value"],"sha":if kind=="index"{work()?["sha"].clone()}else{Value::Null}}),
            ),
            "progress" => rpc(
                "media",
                json!({"action":"progress","shelf":shelf,"id":a["asset"],"position":a["position"]}),
            ),
            "archive" | "restore" | "finish" => command(name, json!({})),
            "delete" => command("remove", json!({})),
            "reset_progress" => command("reset", json!({})),
            "move" | "copy" => command(name, json!({"target":a["target"]})),
            "prefer_version" | "rename_version" | "delete_version" => command(
                match name {
                    "prefer_version" => "preferred",
                    "rename_version" => "renameVersion",
                    _ => "removeVersion",
                },
                pick(&a, "asset label"),
            ),
            "split_chapters" => command("split", pick(&a, "chapters title")),
            "delete_chapter" => command("removeChapters", json!({"chapters":[a["chapter"]]})),
            "merge_books" => rpc(
                "media",
                json!({"action":"manage","shelf":shelf,"cmd":"merge","ids":[id,a["source"]]}),
            ),
            "chapters" => command(
                "chapters",
                json!({"before":a["before"],"chapters":a["rows"].as_array().unwrap().iter().map(|r|&r["id"]).collect::<Vec<_>>(),"rows":a["rows"]}),
            ),
            _ => Err("当前库不支持此操作".into()),
        }
    }
}
