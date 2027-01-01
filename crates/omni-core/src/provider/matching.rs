use super::{number, text, INVALID};
use crate::identity::{isbns, norm};
use crate::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};

const FORMATS: &[&str] = &[
    "epub", "pdf", "mobi", "azw3", "azw", "fb2", "txt", "rtf", "djvu", "cbz",
];

fn language(code: &str) -> Option<&'static str> {
    Some(match code {
        "eng" => "english",
        "chi" => "chinese",
        "ger" => "german",
        "fre" => "french",
        "spa" => "spanish",
        "ita" => "italian",
        "cze" => "czech",
        "jpn" => "japanese",
        "rum" => "romanian",
        "rus" => "russian",
        "por" => "portuguese",
        "dut" => "dutch",
        "kor" => "korean",
        "pol" => "polish",
        "hun" => "hungarian",
        "nor" => "norwegian",
        "slo" => "slovak",
        _ => return None,
    })
}

fn author_key(author: &str) -> Vec<String> {
    let mut words: Vec<_> = caseless::default_case_fold_str(author)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && *word != "and")
        .map(str::to_owned)
        .collect();
    words.sort_unstable();
    words
}

pub(super) enum Edition<'a> {
    Work(i64, &'a str, &'a str),
    File(&'a str),
}

pub(super) struct Target {
    titles: [String; 2],
    author: Vec<String>,
    codes: Vec<String>,
    language: &'static str,
    ext: String,
    md5: Option<String>,
    pub size: Option<u64>,
}

impl Target {
    // Read SQL and translations together on the dispatcher, before a worker
    // can observe a replacement catalog. Never retain a connection for HTTP.
    pub fn read(db: &Connection, variants: &Value, edition: Edition<'_>) -> Result<Self> {
        let (wid, requested, ext, size, md5) = match edition {
            Edition::Work(id, code, ext) => (id, Some(code), ext.to_owned(), None, None),
            Edition::File(md) => {
                let (id, ext, size): (i64, String, u64) = db
                    .query_row(
                        "SELECT work_id,格式,大小 FROM files WHERE md5=?",
                        [md],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?
                    .ok_or("媒体库中没有此文件")?;
                (id, None, ext, Some(size), Some(md.to_owned()))
            }
        };
        let (original, author, default, isbn): (String, String, String, String) = db
            .query_row(
                "SELECT 书名,coalesce(作者,''),语言,coalesce(isbn,'') FROM works WHERE work_id=?",
                [wid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or("书目不存在")?;
        let versions = &variants[wid.to_string()];
        let code = requested
            .or_else(|| {
                let md = md5.as_deref()?;
                versions.as_object()?.iter().find_map(|(code, variant)| {
                    variant["hashes"]
                        .as_array()?
                        .iter()
                        .any(|hash| hash == md)
                        .then_some(code.as_str())
                })
            })
            .unwrap_or(&default);
        let variant = &versions[code];
        let title = variant["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&original);
        let raw = if code == default {
            &isbn
        } else {
            variant["isbn"].as_str().unwrap_or("")
        };
        // Shared identifiers cannot authorize an automatic metered claim.
        let mut codes = Vec::new();
        let mut check =
            db.prepare("SELECT 1 FROM works WHERE work_id!=? AND instr(isbn,?)>0 LIMIT 1")?;
        for code in isbns([raw]) {
            if !check.exists(rusqlite::params![wid, &code])? {
                codes.push(code);
            }
        }
        codes.sort_unstable();
        let language = language(code)
            .filter(|_| FORMATS.contains(&ext.as_str()))
            .ok_or("此语言或格式需手动查找")?;
        Ok(Self {
            titles: [title.to_owned(), original],
            author: author_key(&author),
            codes,
            language,
            ext,
            md5,
            size,
        })
    }

    fn candidate(&self, row: &Value) -> Option<Value> {
        let id = text(&row["id"]);
        let hash = row["hash"].as_str()?;
        let size = number(&row["filesize"])?;
        let title = row["title"].as_str()?;
        if id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_digit())
            || !(1..=128).contains(&hash.len())
            || !hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !row["extension"].as_str()?.eq_ignore_ascii_case(&self.ext)
            || !row["language"]
                .as_str()?
                .eq_ignore_ascii_case(self.language)
            || !(1..=512 * 1024 * 1024).contains(&size)
            || title.is_empty()
            || text(&row["deleted"]) == "1"
        {
            return None;
        }
        let mut codes: Vec<_> =
            isbns(["isbn", "isbn10", "isbn13", "identifier"].map(|key| text(&row[key])))
                .into_iter()
                .collect();
        codes.sort_unstable();
        let author = text(&row["author"]);
        let eligible = self.codes.iter().any(|code| codes.contains(code))
            && !self.author.is_empty()
            && author_key(&author) == self.author
            && self.titles.iter().any(|name| norm(name) == norm(title));
        let mut hit = json!({
            "id":format!("{id}:{hash}"), "title": title, "author": author,
            "year": text(&row["year"]), "ext": self.ext, "size": size, "language": self.language,
            "isbn": codes, "publisher": text(&row["publisher"]), "eligible":eligible,
        });
        for (key, len) in [("md5", 32), ("sha256", 64)] {
            if let Some(value) = row[key]
                .as_str()
                .filter(|v| v.len() == len && v.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                hit[key] = Value::String(value.to_ascii_lowercase());
            }
        }
        if hit["md5"].is_null() && hit["sha256"].is_null() {
            return None;
        }
        let exact = self.md5.is_some()
            && self.md5.as_deref() == hit["md5"].as_str()
            && self.size == Some(size);
        hit["rank"] = json!(if exact { 2 } else { u8::from(eligible) });
        Some(hit)
    }

    pub fn search(
        &self,
        mut request: impl FnMut(&[(&str, &str)]) -> Result<Value>,
    ) -> Result<(Vec<Value>, Option<usize>)> {
        let mut hits = Map::new();
        let mut complete = self.codes.len() <= 3;
        let mut queries: Vec<_> = self.codes.iter().take(3).collect();
        if !queries.contains(&&self.titles[0]) {
            queries.push(&self.titles[0]);
        }
        for query in queries {
            if query == &self.titles[0] && hits.values().any(|h| h["eligible"] == true) {
                break;
            }
            let reply = request(&[
                ("message", query),
                ("page", "1"),
                ("limit", "50"),
                ("languages[]", self.language),
                ("extensions[]", &self.ext),
            ])?;
            let page = &reply["pagination"];
            complete &= matches!(number(&page["total_pages"]), Some(0 | 1))
                && (page["next"].is_null()
                    || page["next"] == false
                    || page["next"] == 0
                    || page["next"] == "");
            if let Some(rows) = reply.get("books") {
                for row in rows.as_array().ok_or(INVALID)? {
                    if let Some(hit) = self.candidate(row) {
                        hits.insert(hit["id"].as_str().ok_or(INVALID)?.to_owned(), hit);
                    }
                }
            }
        }
        let mut items: Vec<Value> = hits.into_iter().map(|(_, hit)| hit).collect();
        items.sort_by_key(|h| (std::cmp::Reverse(h["rank"].as_u64()), h["eligible"] != true));
        // Decide before truncating. A unique bibliographic match may still be
        // another edition. Only the requested digest AND size allow auto-claim.
        let mut eligible = items
            .iter()
            .enumerate()
            .filter(|(_, h)| h["eligible"] == true);
        let auto = eligible
            .next()
            .filter(|(_, h)| h["rank"] == 2)
            .map(|(i, _)| i)
            .filter(|_| complete && eligible.next().is_none());
        items.truncate(30);
        Ok((items, auto.filter(|&i| i < 30)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(Connection, Value)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE works(work_id,书名,作者,语言,isbn);
            CREATE TABLE files(work_id,格式,大小,md5);
            INSERT INTO works VALUES(1,'Omni','Jane Reader','eng','9780306406157');
            INSERT INTO files VALUES(1,'txt',6,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');",
        )?;
        Ok((
            db,
            json!({"id":1,"hash":"hash","filesize":6,"title":"Omni","author":"Reader, Jane",
            "extension":"TXT","language":"English","md5":"a".repeat(32),"isbn":"0306406152"}),
        ))
    }

    #[test]
    fn require_unique_complete_corroborated_match_before_claim() -> Result<()> {
        let (db, mut hit) = fixture()?;
        let target = Target::read(&db, &Value::Null, Edition::File(&"a".repeat(32)))?;
        let page = |rows: Vec<Value>, pages: u64| {
            target.search(|_| Ok(json!({"books":rows,"pagination":{"total_pages":pages}})))
        };
        let (items, auto) = page(vec![hit.clone()], 1)?;
        assert_eq!(auto, Some(0));
        assert_eq!(items[0]["rank"], 2);
        assert_eq!(page(vec![hit.clone()], 2)?.1, None);
        let mut second = hit.clone();
        second["id"] = json!(2);
        assert_eq!(page(vec![hit.clone(), second], 1)?.1, None);
        hit["author"] = json!("Reader");
        let (items, auto) = page(vec![hit.clone()], 1)?;
        assert_eq!(items[0]["rank"], 2);
        assert_eq!(auto, None);
        hit["hash"] = json!("../");
        assert!(page(vec![hit], 1)?.0.is_empty());
        Ok(())
    }

    #[test]
    fn other_files_with_the_same_metadata_always_need_review() -> Result<()> {
        let (db, hit) = fixture()?;
        let target = Target::read(&db, &Value::Null, Edition::File(&"a".repeat(32)))?;
        for (key, value) in [
            ("filesize", json!(7)),
            ("md5", json!("b".repeat(32))),
            ("md5", Value::Null),
        ] {
            let mut other = hit.clone();
            other[key] = value;
            other["sha256"] = json!("b".repeat(64));
            let (items, auto) =
                target.search(|_| Ok(json!({"books":[other],"pagination":{"total_pages":1}})))?;
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["rank"], 1);
            assert_eq!(auto, None);
        }
        let mut other = hit.clone();
        other["id"] = json!(2);
        other["md5"] = json!("b".repeat(32));
        let (items, auto) = target
            .search(|_| Ok(json!({"books":[hit,other,hit],"pagination":{"total_pages":1}})))?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["rank"], 2);
        assert_eq!(auto, None);
        Ok(())
    }

    #[test]
    fn honor_translations_and_exclude_shared_isbn() -> Result<()> {
        let (db, _) = fixture()?;
        let variants =
            json!({"1":{"chi":{"title":"全书","isbn":"9780306406157","hashes":["a".repeat(32)]}}});
        db.execute(
            "INSERT INTO works VALUES(2,'Other','Some Writer','eng','9780306406157')",
            [],
        )?;
        let target = Target::read(&db, &variants, Edition::File(&"a".repeat(32)))?;
        assert_eq!(target.titles[0], "全书");
        assert_eq!(target.language, "chinese");
        assert!(target.codes.is_empty());
        assert!(Target::read(&db, &variants, Edition::Work(1, "eng", "exe")).is_err());
        Ok(())
    }
}
