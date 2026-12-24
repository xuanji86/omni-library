// One catalog drives CLI flags, MCP schemas and validation. Never expose raw
// Runtime op names or let a tool select credentials, a host or a data directory.
use crate::backend::Backend;
use omni_core::Result;
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Read,
    /// Creates something new and changes nothing that exists.
    Add,
    Write,
    Delete,
    Import,
}
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub required: &'static str,
    pub optional: &'static str,
    pub access: Access,
}
macro_rules! tools {
    ($($mode:ident $name:ident $title:literal ($req:literal, $opt:literal) $desc:literal;)*) => {
        pub const TOOLS: &[Tool]=&[$(Tool{name:stringify!($name),title:$title,description:$desc,required:$req,optional:$opt,access:Access::$mode}),*];
    }
}
tools! {
    Read spaces "List spaces" ("","") "List online ordinary local locations or unencrypted server spaces.";
    Read shelves "List shelves" ("","") "List visible shelves, IDs, types, archive state and active item counts.";
    Read search "Search the library" ("","query shelf kind favorite archived offset limit") "List or search works by title, author, series, tag or chapter. Defaults to active works, 25 per page.";
    Read detail "Get work details" ("shelf id","offset limit") "Get a work including editions or media files, chapter titles, selected version and positions. Pages files.";
    Read trash "List trashed ebook editions" ("shelf","offset limit") "List recoverable ebook editions and their trash IDs.";
    Add shelf_create "Create shelf" ("kind name","") "Create an ordinary shelf (book, movie, episode, music, audiobook or comic).";
    Write shelf_rename "Rename shelf" ("shelf name","") "Rename a visible shelf.";
    Write shelf_archive "Archive shelf" ("shelf","") "Archive a shelf without removing its contents.";
    Write shelf_restore "Restore shelf" ("shelf","") "Restore an archived shelf.";
    Delete shelf_delete "Delete shelf" ("shelf confirm","") "Remove a media shelf and all its records. Does not erase original files. Confirm with the shelf ID.";
    Import new_book "Add ebook entry" ("shelf title language","creator collection year category") "Add a manual ebook catalog entry. Language is the library label, e.g. 中文 or 英语.";
    Import import "Import file" ("shelf path","title creator collection year number season language category id chapter label copy replace") "Import a file. For ebooks specify language, plus either title for a new work or id for an existing one, or replace alone to swap an edition for a newer file. An existing work keeps its metadata, use edit to change it. For audiobooks title names the chapter and collection names the book. Local media reference files by default, server uploads copy.";
    Write edit "Edit metadata" ("shelf id","title creator collection year season number tags summary isbn publisher category language") "Edit only supplied metadata, replacing the current values. Tags are a JSON array for films, summary, ISBN, publisher and category apply to ebooks. For ebooks, language edits that translation, such as its translated title, and omitting it edits the original work.";
    Write favorite "Set favorite" ("shelf id value","") "Set or clear a favorite. Value is boolean.";
    Write reading "Set reading state" ("shelf id state","") "Set ebook reading state to want, reading, read or clear.";
    Write progress "Save playback position" ("shelf asset position","") "Save playback position in seconds for a media asset ID from detail.";
    Write finish "Mark audiobook finished" ("shelf id","") "Mark an audiobook finished. Also resets the saved position of all its chapters to 0.";
    Write reset_progress "Reset playback progress" ("shelf id","") "Reset every saved playback position of a media work of any type to 0 and clear its finished mark. The old positions cannot be recovered.";
    Write archive "Archive work" ("shelf id","") "Archive a media work, retaining files.";
    Write restore "Restore work" ("shelf id","") "Restore an archived media work.";
    Write move "Move work" ("shelf id target","") "Move a media work to another visible shelf of the same type.";
    Add copy "Copy work" ("shelf id target","") "Copy a media work to another visible shelf of the same type.";
    Write prefer_version "Choose preferred version" ("shelf id asset","") "Select the preferred media version.";
    Write rename_version "Rename version" ("shelf id asset label","") "Rename a media version.";
    Write chapters "Edit chapters" ("shelf id before rows","") "Edit or reorder audiobook chapters, replacing every number and title. Both before and rows list all chapters as {id,number,title}: before in the current order exactly as detail returned them (chapter, chapterNumber, chapterTitle), rows in the new order. Fails if the chapters changed since that read.";
    Write split_chapters "Split chapters into a new audiobook" ("shelf id chapters title","") "Move selected chapter IDs into a new audiobook. Leave at least one chapter in the source.";
    Delete delete_chapter "Delete chapter" ("shelf id chapter confirm","") "Remove this chapter and all its version records. An empty work is removed too. Confirm with the chapter ID.";
    Delete merge_books "Merge audiobooks" ("shelf id source confirm","") "Append the source audiobook to the target id and remove the source record. Confirm with the source ID.";
    Write prefer_edition "Choose preferred ebook edition" ("shelf sha","") "Prioritize an ebook edition in its language using its sha256 from detail.";
    Delete trash_edition "Move ebook edition to trash" ("shelf sha confirm","") "Move an ebook edition to library trash. Confirm with the exact sha256.";
    Write restore_edition "Restore ebook edition" ("shelf trash_id","") "Restore an ebook edition by trash ID.";
    Delete delete_version "Delete version" ("shelf id asset confirm","") "Remove a version record; an empty work is removed too. Confirm with the asset ID.";
    Delete delete "Delete work" ("shelf id confirm","") "Remove a media work and all its version records. Original files remain. Confirm with the work ID.";
}

const KINDS: [&str; 6] = ["book", "movie", "episode", "music", "audiobook", "comic"];

fn field(tool: &str, name: &str) -> Value {
    let number = |min: u32, max: u32, about: &str| json!({"type":"integer","minimum":min,"maximum":max,"description":about});
    let flag = |about: &str| json!({"type":"boolean","description":about});
    let about = match name {
        "limit" => return number(1, 100, "Items per page, 25 by default."),
        "offset" => {
            return number(
                0,
                99_999_999,
                "Items to skip. Pass next from the previous page.",
            )
        }
        "position" => return number(0, 99_999_999, "Seconds from the start."),
        "year" => return number(0, 9999, "Four digits, 1000 to 2999 for ebooks."),
        "season" => return number(0, 9999, "Season of an episode."),
        "number" => return number(0, 999_999, "Episode, track or chapter number."),
        "value" => return flag("true to set, false to clear."),
        "favorite" => return flag("true for favorites only, false for the rest."),
        "archived" => return flag("true to list archived works instead of active ones."),
        "copy" => return flag("true to store a managed copy, false to reference the local file."),
        "tags" => {
            return json!({"type":"array","items":{"type":"string"},"description":"Complete list of film tags."})
        }
        "chapters" => {
            return json!({"type":"array","items":{"type":"string"},"description":"Chapter IDs from detail."})
        }
        "rows" | "before" => {
            return json!({"type":"array","items":{"type":"object","required":["id","number","title"],"additionalProperties":false,"properties":{"id":{"type":"string"},"title":{"type":"string"},"number":{"type":"integer","minimum":0,"maximum":999_999}}}})
        }
        "state" => return json!({"type":"string","enum":["want","reading","read","clear"]}),
        "kind" => {
            // Subscribed indexes can be searched but not created here.
            let extra = (tool == "search").then_some("index");
            return json!({"type":"string","enum":KINDS.into_iter().chain(extra).collect::<Vec<_>>(),"description":"Shelf type."});
        }
        "space" => "Ordinary location/space ID from spaces. Defaults to primary.",
        "shelf" => "Shelf ID from shelves.",
        "id" => "Work ID from search.",
        "asset" => "Media file ID from detail.",
        "sha" => "Edition sha256 from detail.",
        "trash_id" => "trashID from trash.",
        "chapter" => "Chapter ID from detail.",
        "source" => "ID of the audiobook that is merged in and removed.",
        "target" => "ID of the destination shelf.",
        "query" => "Words that must all match, ignoring case.",
        "creator" => "Author, artist, narrator or director.",
        "collection" => "Series of a book or film, show name, album, or title of an audiobook.",
        "category" => "Ebook category, e.g. 小说.",
        "label" => "Version label.",
        "path" => "Local file to import.",
        "replace" => {
            "sha256 of the ebook edition this file replaces. It moves to library trash after the import, and id and language default to its own."
        }
        "language" => "Library language label, e.g. 中文 or 英语.",
        "confirm" => {
            "Repeat the exact target identifier only after verifying deletion intent."
        }
        _ => return json!({"type":"string"}),
    };
    json!({"type":"string","description":about})
}
fn expected(spec: &Value) -> String {
    match spec["type"].as_str() {
        Some("integer") => format!("{}–{} 的整数", spec["minimum"], spec["maximum"]),
        Some("boolean") => "true 或 false".into(),
        Some("array") if spec["items"]["type"] == "object" => {
            "由 {id,number,title} 组成的 JSON 数组，number 为 0–999999 的整数".into()
        }
        Some("array") => "JSON 文本数组".into(),
        _ => match spec["enum"].as_array() {
            Some(all) => format!(
                "以下之一：{}",
                all.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("、")
            ),
            None => "非空文本".into(),
        },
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
        let props: Map<_, _> = self
            .fields()
            .map(|k| (k.into(), field(self.name, k)))
            .collect();
        // destructiveHint covers overwriting too, Access::Delete only adds the confirm check.
        json!({"name":self.name,"title":self.title,"description":self.description,
            "annotations":{"title":self.title,"readOnlyHint":self.access==Access::Read,"destructiveHint":matches!(self.access,Access::Write|Access::Delete)},
            "inputSchema":{"type":"object","properties":props,"required":self.required.split_whitespace().collect::<Vec<_>>(),"additionalProperties":false}})
    }
    pub fn flag(&self, key: &str, raw: &str) -> Result<Value> {
        let spec = field(self.name, key);
        if spec["type"] == "string" {
            Ok(json!(raw))
        } else {
            serde_json::from_str(raw)
                .map_err(|_| format!("参数 {key} 应为{}", expected(&spec)).into())
        }
    }
    pub fn validate(&self, args: &Value) -> Result<()> {
        let obj = args.as_object().ok_or("工具参数必须是 JSON 对象")?;
        let missing: Vec<_> = self
            .required
            .split_whitespace()
            .filter(|k| !obj.contains_key(*k))
            .collect();
        if !missing.is_empty() {
            return Err(format!("缺少参数 {}", missing.join("、")).into());
        }
        for (key, v) in obj {
            if !self.fields().any(|k| k == key) {
                return Err(format!("不支持的参数 {key}").into());
            }
            let spec = field(self.name, key);
            let valid = match spec["type"].as_str() {
                Some("integer") => v.as_u64().is_some_and(|n| {
                    n >= spec["minimum"].as_u64().unwrap() && n <= spec["maximum"].as_u64().unwrap()
                }),
                Some("boolean") => v.is_boolean(),
                Some("array") => v.as_array().is_some_and(|xs| {
                    xs.iter().all(|x| {
                        if key == "rows" || (key == "before" && !x.is_string()) {
                            x.as_object().is_some_and(|o| o.len() == 3)
                                && x["id"].is_string()
                                && x["title"].is_string()
                                && x["number"].as_u64().is_some_and(|n| n <= 999_999)
                        } else {
                            x.is_string()
                        }
                    })
                }),
                _ => {
                    v.as_str().is_some_and(|s| {
                        !s.contains('\0')
                            // An empty identifier, often an unset shell variable, must
                            // not widen the target. Editable text can be cleared.
                            && (!s.trim().is_empty()
                                || !self.required.split_whitespace().any(|k| k == key)
                                    && !matches!(
                                        key.as_str(),
                                        "space" | "shelf" | "id" | "chapter" | "language" | "replace"
                                    ))
                    }) && spec["enum"].as_array().is_none_or(|all| all.contains(v))
                }
            };
            if !valid {
                return Err(format!("参数 {key} 应为{}", expected(&spec)).into());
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
pub fn pick(v: &Value, keys: &str) -> Value {
    Value::Object(
        keys.split_whitespace()
            .filter_map(|key| v.get(key).map(|x| (key.to_string(), x.clone())))
            .collect(),
    )
}
fn edition(data: &Value, sha: &str) -> Option<Value> {
    let works = data["works"].as_array()?.iter();
    works
        .filter_map(|w| w["local"].as_array())
        .flatten()
        .find(|e| e["sha256"] == sha)
        .cloned()
}
fn siblings<'a>(data: &'a Value, e: &Value) -> Vec<&'a Value> {
    let works = data["works"].as_array().into_iter().flatten();
    works
        .filter(|w| w["id"] == e["id"])
        .filter_map(|w| w["local"].as_array())
        .flatten()
        .filter(|x| x["language"] == e["language"])
        .collect()
}
/// Finish `import --replace`: the new file takes the old one's place and
/// the old one goes to trash last, so a failure never loses an edition.
fn swap(
    answer: &Value,
    old: &Value,
    snapshot: &dyn Fn() -> Result<Value>,
    manage: &dyn Fn(&str, &Value) -> Result<Value>,
) -> Result<()> {
    if answer["sha"] == old["sha256"] {
        return Err("新文件与要替换的版本完全相同，未做改动".into());
    }
    // A retry after an interrupted replacement finds the file already imported.
    let same = answer["workID"] == old["id"] && answer["language"] == old["language"];
    if !same || !matches!(text(answer, "status"), "imported" | "duplicate") {
        return Err(format!(
            "未替换：{}（作品 {}，{}）",
            text(answer, "message"),
            answer["workID"],
            text(answer, "language")
        )
        .into());
    }
    let finish = || -> Result<()> {
        let data = snapshot()?;
        let all = siblings(&data, old);
        let new = all
            .iter()
            .find(|e| e["sha256"] == answer["sha"])
            .ok_or("未找到新版本")?;
        if all.first().is_some_and(|e| e["sha256"] == old["sha256"]) {
            manage("primary", new)?;
        }
        manage("trash", old).map(|_| ())
    };
    finish().map_err(|e| {
        format!("新文件已导入，但旧版未移入回收站：{e}。可重新执行同一命令完成替换").into()
    })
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
                if !shelf.is_empty() {
                    // An unknown shelf must not read as an empty one.
                    let found = all["libraries"]
                        .as_array()
                        .and_then(|ls| ls.iter().find(|l| l["id"] == shelf && l["hidden"] != true))
                        .ok_or("找不到普通子库，请用 shelves 查看 ID")?;
                    if found["archived"] == true {
                        return Err("请先恢复子库".into());
                    }
                }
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
            .ok_or("找不到普通子库，请用 shelves 查看 ID")?;
        let kind = text(lib, "kind");
        let book = kind == "book";
        // Catalog IDs are integers, so 0900001 must resolve to 900001 everywhere.
        let canonical = if book && !id.is_empty() {
            id.parse::<i64>()
                .map_err(|_| "电子书 ID 应为整数")?
                .to_string()
        } else {
            id.to_owned()
        };
        let id = canonical.as_str();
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
        let manage = |mode: &str, e: &Value| {
            rpc(
                "manage",
                json!({"library":shelf,"manage":mode,"sourceID":e["id"],"editionFile":e["file"],"sha":e["sha256"],"trashID":e["trashID"]}),
            )
        };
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
                let old = match a["replace"].as_str() {
                    Some(_) if !book => return Err("replace 仅适用于电子书版本".into()),
                    Some(sha) => Some(edition(&snapshot()?, sha).ok_or("要替换的版本不存在")?),
                    None => None,
                };
                if let Some(old) = &old {
                    if (!id.is_empty() && old["id"].as_i64() != id.parse().ok())
                        || (a["language"].is_string() && a["language"] != old["language"])
                    {
                        return Err(format!(
                            "要替换的版本属于作品 {}（{}），与 id 或 language 不符",
                            old["id"],
                            text(old, "language")
                        )
                        .into());
                    }
                }
                let mut args = pick(&a, "title year number season label collection creator");
                let op = if book {
                    let language = old.as_ref().unwrap_or(&a)["language"].clone();
                    if !language.is_string() {
                        return Err("电子书需提供 language，例如 中文".into());
                    }
                    let work = match &old {
                        Some(old) => old["id"].as_i64(),
                        None if id.is_empty() => None,
                        None => Some(id.parse::<i64>()?),
                    };
                    args = json!({"library":shelf,"manual":true,"language":language,"author":a["creator"],"series":a["collection"],"category":a["category"],"year":a["year"]});
                    if let Some(work) = work {
                        if let Some(key) = ["title", "creator", "collection", "year", "category"]
                            .into_iter()
                            .find(|k| a.get(k).is_some())
                        {
                            return Err(format!("导入到已有作品不会修改 {key}，请去掉该参数，导入后用 edit 修改（译名请加 language）").into());
                        }
                        args["workID"] = json!(work)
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
                let mut result = pick(
                    &answer,
                    "status message workID title language version id asset archived",
                );
                if let Some(sha) = answer.get("sha") {
                    result["sha256"] = sha.clone();
                }
                if let Some(old) = old {
                    swap(&answer, &old, &snapshot, &manage)?;
                    result["status"] = json!("replaced");
                    result["message"] = json!("已替换，旧版已移入回收站");
                    result["replaced"] = old["sha256"].clone();
                }
                Ok(result)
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
                let e = if restore {
                    data["trash"]
                        .as_array()
                        .and_then(|rows| rows.iter().find(|e| e["trashID"] == a["trash_id"]))
                        .cloned()
                } else {
                    edition(&data, text(&a, "sha"))
                }
                .ok_or("版本不存在")?;
                let mode = match name {
                    "trash_edition" => "trash",
                    "restore_edition" => "restore",
                    _ => "primary",
                };
                manage(mode, &e)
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
                    "id title displayTitle author series year cat isbn codes edits languageEdits",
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
                if a["year"]
                    .as_u64()
                    .is_some_and(|y| !(1000..3000).contains(&y))
                {
                    return Err("电子书的 year 应为 1000–2999".into());
                }
                let wid = id.parse::<i64>()?;
                let mut args =
                    json!({"library":shelf,"workID":wid,"metadata":"edit","fields":fields});
                if let Some(language) = a["language"].as_str() {
                    let data = snapshot()?;
                    let code = data["languages"]
                        .as_object()
                        .and_then(|all| all.iter().find(|(_, label)| *label == language))
                        .map(|(code, _)| code)
                        .ok_or("语言不存在，请使用库中的语言名称，例如 中文")?;
                    let work = data["works"]
                        .as_array()
                        .and_then(|rows| rows.iter().find(|w| w["id"] == wid))
                        .ok_or("作品不存在")?;
                    if work["lang"] != json!(code)
                        && ["collection", "year", "category"]
                            .iter()
                            .any(|k| a.get(k).is_some())
                    {
                        return Err(
                            "collection、year、category 属于作品本身，修改时请去掉 language".into(),
                        );
                    }
                    args["editionCode"] = json!(code);
                }
                rpc("metadata", args)
            }
            _ if book => Err("电子书请使用阅读状态、编辑和版本回收站操作".into()),
            "edit" => {
                if ["summary", "isbn", "publisher", "category", "language"]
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
            "chapters" => {
                let ids = |key: &str| -> Vec<Value> {
                    let rows = a[key].as_array().unwrap().iter();
                    rows.map(|r| r.get("id").unwrap_or(r).clone()).collect()
                };
                let mut args =
                    json!({"before":ids("before"),"chapters":ids("rows"),"rows":a["rows"]});
                let before = a["before"].as_array().unwrap();
                if before.iter().all(Value::is_object) {
                    args["expected"] = a["before"].clone();
                } else if self.mcp || before.iter().any(Value::is_object) {
                    return Err("before 需完整列出每一章的 {id,number,title}".into());
                }
                // lazy: a bare ID list from an existing CLI script skips the content
                // check. Reject it too once the ID-only case in tests/cli.mjs is updated.
                command("chapters", args)
            }
            _ => Err("当前库不支持此操作".into()),
        }
    }
}
