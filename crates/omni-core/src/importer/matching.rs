//! Resolve candidates against one committed catalog generation.
//! Conflicting clues yield review suggestions, never implicit reassignment.
use super::{array, string};
use crate::{
    identity::{isbns, norm, work_title},
    languages, read_json, require, resources, ro, store, Result,
};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

use crate::packages::DEFAULT_SERIES;
type Candidates = BTreeSet<i64>;

pub(super) struct Work {
    pub title: String,
    pub series: String,
    pub category: String,
    pub author: String,
    pub code: String,
    pub number: Option<i64>,
}

pub(super) struct Catalog {
    pub languages: Value,
    pub works: HashMap<i64, Work>,
    aliases: Value,
    variants: Value,
    titles: HashMap<String, Candidates>,
    identifiers: HashMap<String, Candidates>,
}

impl Catalog {
    pub fn load(home: &Path, plan: &Value) -> Result<Self> {
        let base = resources(home)?;
        let mut index = Self {
            languages: languages(home)?,
            aliases: read_json(&base.join("TitleAliases.json"))?,
            variants: read_json(&base.join("Translations.json"))?["variants"].take(),
            works: HashMap::new(),
            titles: HashMap::new(),
            identifiers: HashMap::new(),
        };
        let db = ro(&home.join("catalog-local.sqlite"))?;
        let mut statement =
            db.prepare("SELECT work_id,书名,系列,isbn,作者,语言,编号,类别 FROM v_works")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let work = Work {
                title: row.get(1)?,
                series: row.get(2)?,
                author: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                code: row.get(5)?,
                number: row.get(6)?,
                category: row
                    .get::<_, Option<String>>(7)?
                    .unwrap_or_else(|| "小说".into()),
            };
            let title = norm(&work.title);
            if title != norm(&work.series) {
                index.titles.entry(title).or_default().insert(id);
            }
            index.works.insert(id, work);
            for isbn in isbns(row.get::<_, Option<String>>(3)?) {
                index.identifiers.entry(isbn).or_default().insert(id);
            }
        }
        let path = store::database(&home.join("Books"));
        if path.is_file() {
            let local = store::connect(&path, false)?;
            let mut statement = local.prepare(
                "SELECT work,base,value FROM overrides WHERE field='title' OR field GLOB '*:title'",
            )?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let id = row.get(0)?;
                let base: String = row.get(1)?;
                if index.works.get(&id).is_some_and(|w| w.title == base) {
                    index
                        .titles
                        .entry(norm(&row.get::<_, String>(2)?))
                        .or_default()
                        .insert(id);
                }
            }
        }
        for (alias, original) in index.aliases.as_object().ok_or("无效别名")? {
            if let Some(ids) = index
                .titles
                .get(&norm(original.as_str().ok_or("无效别名")?))
                .cloned()
            {
                index.titles.entry(norm(alias)).or_default().extend(ids);
            }
        }
        for (wid, langs) in index.variants.as_object().ok_or("无效版本")? {
            let id = wid.parse::<i64>()?;
            for variant in langs.as_object().ok_or("无效版本")?.values() {
                let title = string(variant, "title")?;
                let plain: String = title.nfd().filter(|c| !is_combining_mark(*c)).collect();
                for key in [norm(title), norm(&plain)] {
                    index.titles.entry(key).or_default().insert(id);
                }
                for isbn in isbns([string(variant, "isbn")?]) {
                    index.identifiers.entry(isbn).or_default().insert(id);
                }
            }
        }
        for e in array(plan, "editions")? {
            index
                .titles
                .entry(norm(string(e, "title")?))
                .or_default()
                .insert(e["id"].as_i64().ok_or("本机编号无效")?);
        }
        Ok(index)
    }

    pub fn find_language(&self, id: i64, md5: &str) -> Option<&str> {
        self.variants[id.to_string()]
            .as_object()?
            .iter()
            .find_map(|(code, v)| {
                v["hashes"]
                    .as_array()?
                    .iter()
                    .any(|h| h == md5)
                    .then_some(code.as_str())
            })
    }

    pub fn code(&self, lang: &str) -> Result<&str> {
        self.languages
            .as_object()
            .ok_or("语言列表无效")?
            .iter()
            .find_map(|(k, v)| (v == lang).then_some(k.as_str()))
            .ok_or_else(|| "请核对书目和语言".into())
    }

    pub fn alias(&self, title: &str) -> Option<&str> {
        self.aliases
            .as_object()?
            .iter()
            .find_map(|(k, v)| (v == title).then_some(k.as_str()))
    }

    pub fn edition_title(&self, entries: &[Value], id: i64, code: &str) -> Result<String> {
        let w = self.works.get(&id).ok_or("书目不存在")?;
        let old = entries
            .iter()
            .find(|e| e["id"] == id && e["language"] == self.languages[code]);
        let label = if let Some(entry) = old {
            string(entry, "title")?
        } else {
            let alias = if matches!(code, "chi" | "both") {
                self.alias(&w.title)
            } else {
                None
            };
            alias
                .or_else(|| self.variants[id.to_string()][code]["title"].as_str())
                .unwrap_or(&w.title)
        };
        Ok(work_title(label, &w.series, &w.category))
    }

    pub fn new_work(&self, args: &Value, lang: &str, format: &str) -> Result<Value> {
        let series = args["series"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SERIES)
            .trim();
        let category = args["category"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("小说")
            .trim();
        let title = work_title(string(args, "newTitle")?, series, category);
        require(
            (1..=250).contains(&series.chars().count())
                && (1..=250).contains(&title.chars().count())
                && (1..=80).contains(&category.chars().count()),
            "请填写书名、类别和所属系列",
        )?;
        let key = norm(&title);
        require(
            !self
                .works
                .values()
                .any(|w| w.series == series && norm(&w.title) == key),
            "该系列已有同名书目，请选择已有书目",
        )?;
        let id = self
            .works
            .keys()
            .copied()
            .max()
            .unwrap_or(0)
            .max(900000)
            .checked_add(1)
            .ok_or("书目编号超限")?;
        let year = if args["year"].is_null() || args["year"] == "" {
            None
        } else {
            let n = args["year"]
                .as_i64()
                .or_else(|| args["year"].as_str()?.parse().ok())
                .ok_or("请填写四位年份")?;
            require((1000..3000).contains(&n), "请填写四位年份")?;
            Some(n)
        };
        Ok(
            json!({"id":id,"title":title,"series":series,"category":category,"author":args["author"].as_str().unwrap_or_default().trim(),"lang":self.code(lang)?,"format":format,"year":year}),
        )
    }

    pub fn identify(
        &self,
        title: &str,
        stem: &str,
        ids: &[String],
        known: Option<i64>,
        author: &str,
    ) -> Result<(Option<i64>, Option<i64>)> {
        let mut clues = Vec::new();
        if let Some(id) = known {
            clues.push(Candidates::from([id]));
        }
        for isbn in isbns(ids) {
            if let Some(set) = self.identifiers.get(&isbn) {
                clues.push(set.clone());
            }
        }
        let from_id = !clues.is_empty();
        let mut candidates = Candidates::new();
        let clean = Regex::new(r"(?i)[（(](中文|英语|双语)[）)]$|中译.*$|_bilingual$")?;
        let split = Regex::new(r"[:：]|\s+-\s+|\)_\s*")?;
        let formatted = work_title(title, "", "小说");
        for field in [
            title,
            &formatted,
            stem.split(" -- ").next().unwrap_or_default(),
        ] {
            let value = clean.replace_all(field, "");
            for part in [
                value.as_ref(),
                split.split(&value).last().unwrap_or_default(),
            ] {
                let key = norm(part);
                if key.is_empty() {
                    continue;
                }
                if let Some(hits) = self.titles.get(&key) {
                    candidates.extend(hits);
                    clues.push(hits.clone());
                    break;
                }
            }
        }
        let labels = [title, stem].map(|s| norm(s.split("中译").next().unwrap_or_default()));
        for alias in self.aliases.as_object().ok_or("无效别名")?.keys() {
            let key = norm(alias);
            if alias.chars().count() >= 3
                && !key.is_empty()
                && labels.iter().any(|s| s.ends_with(&key))
            {
                if let Some(hits) = self.titles.get(&key) {
                    candidates.extend(hits);
                    clues.push(hits.clone());
                }
            }
        }
        if clues.is_empty() {
            return Ok((None, None));
        }
        let mut common = clues[0].clone();
        for clue in &clues[1..] {
            common.retain(|id| clue.contains(id))
        }
        let suggestion = candidates
            .first()
            .or_else(|| common.first())
            .or_else(|| clues.iter().flatten().min())
            .copied();
        if !author.is_empty() && !from_id {
            let words = Regex::new("[a-z]{3,}")?;
            let authors = |s: &str| -> HashSet<String> {
                words
                    .find_iter(&s.to_lowercase())
                    .map(|m| m.as_str())
                    .filter(|w| !matches!(*w, "and" | "the" | "unknown"))
                    .map(str::to_owned)
                    .collect()
            };
            let names = authors(author);
            if !names.is_empty() {
                let mut matching = Candidates::new();
                let mut unknown = false;
                for id in &common {
                    let existing = authors(&self.works.get(id).ok_or("书目不存在")?.author);
                    if existing.is_empty() {
                        unknown = true
                    }
                    if !existing.is_disjoint(&names) {
                        matching.insert(*id);
                    }
                }
                if !matching.is_empty() {
                    common = matching
                } else if !unknown {
                    return Ok((None, suggestion));
                }
            }
        }
        if common.len() != 1 {
            return Ok((None, suggestion));
        }
        let id = *common.first().ok_or("书目不存在")?;
        let w = self.works.get(&id).ok_or("书目不存在")?;
        if (norm(&w.title) == norm(&w.series) && known.is_none())
            || (Regex::new("(?i)omnibus|合订|合集|三部曲|complete saga")?
                .is_match(&format!("{title} {stem}"))
                && !w.title.to_lowercase().contains("omnibus"))
        {
            return Ok((None, Some(id)));
        }
        Ok((Some(id), Some(id)))
    }
}
