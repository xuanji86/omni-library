//! Shared text rules for local imports, catalog matching and metadata lookups.
use caseless::Caseless;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};
use unicode_normalization::UnicodeNormalization;

pub fn norm(s: &str) -> String {
    // Python's isalnum matches letters and numbers, not combining marks.
    static DROP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());
    let folded = s.nfkc().default_case_fold().collect::<String>();
    DROP.replace_all(&folded, "").into_owned()
}

fn check_digit(first_twelve: &[u8]) -> u8 {
    let sum: u32 = first_twelve
        .iter()
        .enumerate()
        .map(|(i, d)| u32::from(d - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    b'0' + ((10 - sum % 10) % 10) as u8
}

pub fn isbns(values: impl IntoIterator<Item = impl AsRef<str>>) -> HashSet<String> {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:urn:)?isbn(?:1[03])?:?").unwrap());
    let mut result = HashSet::new();
    for value in values {
        for token in value.as_ref().split([';', ',']) {
            let mut code = PREFIX
                .replace(token.trim(), "")
                .replace(|c: char| c == '-' || c.is_whitespace(), "")
                .to_ascii_uppercase();
            let bytes = code.as_bytes();
            if bytes.len() == 10
                && bytes[..9].iter().all(u8::is_ascii_digit)
                && (bytes[9].is_ascii_digit() || bytes[9] == b'X')
            {
                let sum: usize = bytes
                    .iter()
                    .enumerate()
                    .map(|(i, d)| {
                        (10 - i)
                            * if *d == b'X' {
                                10
                            } else {
                                usize::from(d - b'0')
                            }
                    })
                    .sum();
                if !sum.is_multiple_of(11) {
                    continue;
                }
                code = format!("978{}", &code[..9]);
                code.push(check_digit(code.as_bytes()) as char);
            }
            let bytes = code.as_bytes();
            if bytes.len() == 13
                && (code.starts_with("978") || code.starts_with("979"))
                && bytes.iter().all(u8::is_ascii_digit)
                && bytes[12] == check_digit(&bytes[..12])
            {
                result.insert(code);
            }
        }
    }
    result
}

pub fn work_title(name: &str, series: &str, category: &str) -> String {
    static AFTER_SERIES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:\s*(?:[#＃]\s*\d+|第[一二三四五六七八九十百0-9]+[卷册冊部]|(?:Book|Vol\.?|Volume)\s+(?:\d+|[ivxl]+)))?(?:\s*[:：﹕–—·]\s*|\s+-\s+)(.+)$"
    ).unwrap()
    });
    let title = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if !matches!(category, "小说" | "漫画") || series.is_empty() || series.starts_with('(') {
        return title;
    }
    // Match the literal series name separately so imported metadata never becomes a regex.
    let mut rest = title.chars();
    for ch in series.chars() {
        if !rest
            .next()
            .is_some_and(|c| c == ch || c.to_lowercase().eq(ch.to_lowercase()))
        {
            return title;
        }
    }
    if let Some(parts) = AFTER_SERIES.captures(rest.as_str()) {
        return parts[1].trim().to_owned();
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalized_letters() {
        assert_eq!(norm("Ｆｏｏ！Straße／第四册 Ⅱ"), "foostrasse第四册ii");
        assert_eq!(norm("Cafe\u{301}"), norm("CAFÉ"));
    }
    #[test]
    fn validate_before_converting() {
        let codes = isbns([
            "urn:isbn:0-306-40615-2; 9780306406157",
            "ISBN10: 080442957x, 9780306406150",
            "ISBN13: 979-10-90636-07-1",
        ]);
        assert_eq!(
            codes,
            HashSet::from([
                "9780306406157".to_owned(),
                "9780804429573".to_owned(),
                "9791090636071".to_owned()
            ])
        );
        assert!(isbns([
            "0131103629",
            "1234567890128",
            "97803064061X7",
            "X80442957X",
            ""
        ])
        .is_empty());
    }
    #[test]
    fn remove_only_known_series_prefixes() {
        assert_eq!(
            work_title("  A+B   Vol. IV  -   Journey ", "a+b", "小说"),
            "Journey"
        );
        assert_eq!(work_title("合辑 第三卷：港湾", "合辑", "漫画"), "港湾");
        assert_eq!(
            work_title("合辑 第三卷：港湾", "合辑", "资料"),
            "合辑 第三卷：港湾"
        );
        assert_eq!(work_title("Hello-World", "Hello", "小说"), "Hello-World");
        assert_eq!(
            work_title("The River: Town", "The", "小说"),
            "The River: Town"
        );
        assert_eq!(work_title(" Hello   World ", "", "小说"), "Hello World");
    }
}
