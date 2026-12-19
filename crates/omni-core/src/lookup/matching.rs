use super::{text, Query};
use crate::identity::isbns;
use caseless::default_case_fold_str;
use regex::Regex;
use serde_json::Value;
use std::{collections::HashSet, sync::LazyLock};
use unicode_normalization::{char::canonical_combining_class, UnicodeNormalization};

fn words(value: &str) -> String {
    let folded: String = default_case_fold_str(value)
        .replace('&', " and ")
        .nfkd()
        .filter(|&ch| canonical_combining_class(ch) == 0 && !matches!(ch, '\'' | '’'))
        .collect();
    folded
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn surnames(name: &str) -> HashSet<String> {
    static ROLES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\([^)]*\)|\b(?:edited by|editor|eds?|jr|iii|with)\b[.]?").unwrap()
    });
    static SPLIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s+(?:and|with)\s+|[;&/、，]").unwrap());
    let mut keys = HashSet::new();
    for part in SPLIT.split(&ROLES.replace_all(name, "")) {
        let names: Vec<_> = part
            .split(',')
            .map(words)
            .filter(|s| !s.is_empty())
            .collect();
        if names.len() == 2 && !names[0].contains(' ') {
            keys.insert(names[0].clone());
        } else {
            for word in names
                .iter()
                .filter_map(|s| s.split_whitespace().next_back())
            {
                keys.insert(word.to_owned());
            }
        }
    }
    keys.retain(|k| {
        !matches!(
            k.as_str(),
            "various" | "others" | "authors" | "unknown" | "staff"
        )
    });
    keys
}

fn numeral(n: &str) -> &str {
    match n {
        "i" | "one" => "1",
        "ii" | "two" => "2",
        "iii" | "three" => "3",
        "iv" | "four" => "4",
        "v" | "five" => "5",
        "vi" | "six" => "6",
        "vii" | "seven" => "7",
        "viii" | "eight" => "8",
        "ix" | "nine" => "9",
        "x" | "ten" => "10",
        _ => n,
    }
}

fn volume(title: &str) -> String {
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:book|vol|volume|part|pt) (\w+)$").unwrap());
    END.replace(title, |m: &regex::Captures<'_>| {
        format!("part {}", numeral(&m[1]))
    })
    .into_owned()
}

pub(super) fn agrees(q: &Query<'_>, title: &str, candidate: &str, shared: bool) -> bool {
    static KIND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" (omnibus|young adult|abridged)$").unwrap());
    static EDITION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" (anthology|signature edition)$").unwrap());
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\bbook |\bpart |#)(\d+)$").unwrap());
    static SEQUENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(.*?) )?(?:(?:book|volume|vol|no|part) )?([0-9]+|[ivx]+|one|two|three|four|five|six|seven|eight|nine|ten)$").unwrap()
    });
    let a = words(title);
    let b = words(candidate);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    for kind in ["omnibus", "young adult", "abridged"] {
        if b.contains(kind) && !a.contains(kind) || !shared && a.contains(kind) && !b.contains(kind)
        {
            return false;
        }
    }
    let a = volume(&KIND.replace(&a, ""));
    let b = volume(&b);
    if a == b {
        return true;
    }
    let series = words(text(&q.input["series"]));
    let sub = words(text(&q.input["sub"]));
    let b = if shared {
        if EDITION.replace(&b, "") == a {
            return true;
        }
        let b = b.strip_suffix(" anthology").unwrap_or(&b);
        // Even matching ISBNs don't justify extracting an arbitrary subtitle or a different volume.
        if a.chars().count() >= 5 && b.ends_with(&format!(" {a}")) {
            if let Some((label, last)) = candidate.rsplit_once(':') {
                if volume(&words(last)) == a {
                    if let Some(m) = NUMBER.captures(&default_case_fold_str(label.trim())) {
                        if !q.number.is_empty()
                            && m[1].parse::<u64>().map(|v| v.to_string()).ok().as_ref()
                                != Some(&q.number)
                        {
                            return false;
                        }
                    }
                    let label = words(label);
                    return series.is_empty()
                        || label.contains(&series)
                        || !sub.is_empty() && label.contains(&sub);
                }
            }
        }
        b
    } else {
        &b
    };
    let Some(prefix) = b.strip_suffix(&format!(" {a}")) else {
        return false;
    };
    let aliases = [series, sub];
    if aliases.iter().any(|name| {
        !name.is_empty() && (prefix == name || shared && prefix.ends_with(&format!(" {name}")))
    }) {
        return true;
    }
    let Some(seq) = SEQUENCE.captures(prefix) else {
        return false;
    };
    if !q.number.is_empty()
        && q.number.trim_start_matches('0') != numeral(&seq[2]).trim_start_matches('0')
    {
        return false;
    }
    match seq.get(1) {
        Some(label) => aliases.iter().any(|name| name == label.as_str()),
        None => !q.number.is_empty() || shared,
    }
}

pub(super) fn identity(q: &Query<'_>, fields: &Value) -> Option<&'static str> {
    static SHORT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[一-鿿ぁ-ヿ가-힣]{2,4}$").unwrap());
    let shared = !q.codes.is_disjoint(&isbns([text(&fields["isbn"])]));
    let left = surnames(text(&q.input["author"]));
    let right = surnames(text(&fields["author"]));
    let same_author = !left.is_disjoint(&right);
    if !same_author && (!shared || !left.is_empty() && !right.is_empty()) {
        return None;
    }
    let title = text(&q.input["title"]);
    // An ISBN alone can identify candidates, but cannot verify a title for bulk fill.
    if title.trim().is_empty() {
        return shared.then_some("isbn");
    }
    if !agrees(q, title, text(&fields["title"]), shared) {
        return None;
    }
    if shared {
        return Some("isbn");
    }
    // A short Latin token is often just a series name. Short CJK titles are common.
    let title = words(title);
    (title.chars().count() >= 5 || SHORT.is_match(&title)).then_some("author")
}
