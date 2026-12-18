//! Local EPUB and PDF parsing. Only read files under the caller's staging area
//! or immutable copies in Books. Metadata must never trigger a network request.
use crate::{paths, require, Result};
use percent_encoding::percent_decode_str;
use regex::Regex;
use roxmltree::Document;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::LazyLock,
};
use tempfile::NamedTempFile;
use unicode_normalization::UnicodeNormalization;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

// lazy: 256 MiB per file, expanded ZIP and reading order. Larger illustrated
// works need streaming chapter processing and a separate import budget.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_XML: u64 = 8_000_000;
const MAX_COVER: u64 = 12_000_000;
const MIME: &[u8] = b"application/epub+zip";

pub struct Epub {
    pub title: String,
    pub author: String,
    pub tag: String,
    pub identifiers: Vec<String>,
    pub body: String,
    pub fingerprint: String,
}

fn check_file(path: &Path, limit: u64, message: &str) -> Result<u64> {
    paths::check_link(path)?;
    let m = fs::symlink_metadata(path)?;
    require(m.is_file() && m.len() <= limit, message)?;
    Ok(m.len())
}

fn entry_name(name: &str) -> Result<()> {
    require(
        !name.is_empty()
            && !name.starts_with('/')
            && !name.contains(['\\', '\0'])
            && !name.split('/').next().unwrap_or_default().contains(':')
            && !name.split('/').any(|p| p == ".."),
        "EPUB 内部路径不安全",
    )
}

pub fn package(source: &Path, dest: &Path) -> Result<()> {
    paths::check_link(source)?;
    require(source.symlink_metadata()?.is_dir(), "不是有效的 EPUB 包")?;
    let mime = source.join("mimetype");
    check_file(&mime, 127, "不是有效的 EPUB 包")?;
    require(fs::read(&mime)?.trim_ascii() == MIME, "不是有效的 EPUB 包")?;

    // Apple Books stores expanded books alongside local reading metadata.
    let mut files = Vec::new();
    let mut stack = vec![source.to_path_buf()];
    let mut total = MIME.len() as u64;
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let ty = item.file_type()?;
            require(!ty.is_symlink(), "书包中包含符号链接")?;
            let path = item.path();
            #[cfg(windows)]
            paths::check_link(&path)?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| "EPUB 文件名编码无效")?;
            if name.starts_with('.')
                || name.starts_with("iTunesMetadata")
                || name == "calibre_bookmarks.txt"
                || path == mime
            {
                continue;
            }
            if ty.is_dir() {
                stack.push(path)
            } else if ty.is_file() {
                let size = check_file(&path, MAX_BYTES - total, "EPUB 展开后超过 256 MB")?;
                total += size;
                files.push((path, size));
            }
        }
    }
    // A second import after user review must yield the identical byte digest.
    files.sort_unstable();
    let staged = NamedTempFile::new_in(dest.parent().ok_or("EPUB 目标路径无效")?)?;
    let mut zip = ZipWriter::new(staged);
    let options = SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    zip.start_file(
        "mimetype",
        options.compression_method(CompressionMethod::Stored),
    )?;
    zip.write_all(MIME)?;
    for (path, size) in files {
        let name = path
            .strip_prefix(source)?
            .to_str()
            .ok_or("EPUB 文件名编码无效")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        entry_name(&name)?;
        zip.start_file(
            name,
            options.compression_method(CompressionMethod::Deflated),
        )?;
        let mut file = File::open(&path)?.take(size + 1);
        require(io::copy(&mut file, &mut zip)? == size, "书包文件已变化")?;
    }
    zip.finish()?.persist_noclobber(dest)?;
    Ok(())
}

/// zip 2.x keeps one entry per name. Compare with the actual central records
/// before accepting a book or a catalog, including ZIP64 and archive comments.
pub fn open_zip(path: &Path) -> Result<ZipArchive<File>> {
    let mut file = File::open(path)?;
    let zip = ZipArchive::new(file.try_clone()?)?;
    file.seek(SeekFrom::Start(zip.central_directory_start()))?;
    // The fixed 46-byte central header is followed by name, extra and comment.
    // Count only the contiguous records. Never search inside compressed data.
    let mut header = [0u8; 46];
    for _ in 0..zip.len() {
        file.read_exact(&mut header)?;
        require(&header[..4] == b"PK\x01\x02", "ZIP 目录损坏")?;
        let skip = [28, 30, 32]
            .into_iter()
            .map(|p| u16::from_le_bytes([header[p], header[p + 1]]) as i64)
            .sum();
        file.seek_relative(skip)?;
    }
    file.read_exact(&mut header[..4])?;
    require(&header[..4] != b"PK\x01\x02", "ZIP 条目重复")?;
    Ok(zip)
}

fn member(zip: &mut ZipArchive<File>, key: &str, limit: u64) -> Result<Vec<u8>> {
    entry_name(key)?;
    let item = zip.by_name(key)?;
    let size = item.size();
    require(size <= limit, "EPUB 资源超过限制")?;
    let mut data = Vec::new();
    item.take(size + 1).read_to_end(&mut data)?;
    require(data.len() as u64 == size, "EPUB 校验失败")?;
    Ok(data)
}

fn xml(zip: &mut ZipArchive<File>, name: &str) -> Result<String> {
    let bytes = member(zip, name, MAX_XML)?;
    // XML metadata may use UTF-16. Decode before testing entity declarations.
    let text = if bytes.starts_with(&[0xfe, 0xff]) || bytes.starts_with(&[0xff, 0xfe]) {
        require(bytes.len() % 2 == 0, "EPUB 元数据编码无效")?;
        let decode = if bytes[0] == 0xfe {
            u16::from_be_bytes
        } else {
            u16::from_le_bytes
        };
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|p| decode([p[0], p[1]]))
            .collect::<Vec<_>>();
        String::from_utf16(&units).map_err(|_| "EPUB 元数据编码无效")?
    } else {
        String::from_utf8(bytes).map_err(|_| "EPUB 元数据编码无效")?
    };
    require(!text.contains("<!ENTITY"), "EPUB 元数据异常")?;
    Ok(text)
}

fn package_doc(zip: &mut ZipArchive<File>) -> Result<(String, String)> {
    let container = xml(zip, "META-INF/container.xml")?;
    let doc = Document::parse(&container)?;
    let key = doc
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .ok_or("EPUB 缺少书目路径")?;
    Ok((key.to_owned(), xml(zip, key)?))
}

fn href(opf: &str, link: &str) -> Result<String> {
    let part = link.split('#').next().unwrap_or_default();
    let decoded = percent_decode_str(part).decode_utf8()?;
    let mut path = opf
        .rsplit_once('/')
        .map_or(Vec::new(), |(p, _)| p.split('/').collect::<Vec<_>>());
    require(
        !decoded.starts_with('/') && !decoded.contains(':'),
        "EPUB 内部路径不安全",
    )?;
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                require(path.pop().is_some(), "EPUB 内部路径不安全")?;
            }
            text => path.push(text),
        }
    }
    let name = path.join("/");
    entry_name(&name)?;
    Ok(name)
}

fn clean_chapter(bytes: &[u8], body: &mut String) {
    static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<body\b[^>]*>").unwrap());
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<script\b[^>]*>.*?</script>|<style\b[^>]*>.*?</style>").unwrap()
    });
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let from = BODY.find_iter(&text).last().map_or(0, |m| m.end());
    let text = HIDDEN.replace_all(&text[from..], "");
    let direct = TAG.replace_all(&text, "");
    body.push_str(&html_escape::decode_html_entities(&direct));
}

pub fn read_epub(path: &Path) -> Result<Epub> {
    check_file(path, MAX_BYTES, "文件超过 256 MB")?;
    let mut zip = open_zip(path)?;
    let mut remaining = MAX_BYTES;
    for i in 0..zip.len() {
        let item = zip.by_index(i)?;
        let name = item.name();
        entry_name(name)?;
        let size = item.size();
        require(!item.is_symlink(), "EPUB 内部路径不安全")?;
        require(size <= remaining, "EPUB 条目重复或展开后超过 256 MB")?;
        remaining -= size;
        // Also verify CRC and declared size for non-spine members.
        let read = io::copy(&mut item.take(size + 1), &mut io::sink())?;
        require(read == size, "EPUB 校验失败")?;
    }
    require(
        member(&mut zip, "mimetype", 127)?.trim_ascii() == MIME,
        "EPUB 校验失败",
    )?;
    let (opf, raw) = package_doc(&mut zip)?;
    let doc = Document::parse(&raw)?;
    let section = |key: &str| {
        doc.root_element()
            .children()
            .find(|n| n.has_tag_name(key))
            .ok_or("EPUB 结构不完整")
    };
    let meta = section("metadata")?;
    let data = |key: &str| {
        meta.children()
            .find(|n| n.has_tag_name(key))
            .and_then(|n| n.text())
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let identifiers = meta
        .children()
        .filter(|n| n.has_tag_name("identifier"))
        .filter_map(|n| n.text())
        .map(String::from)
        .collect();
    let mut links = HashMap::new();
    for item in section("manifest")?
        .children()
        .filter(|n| n.has_tag_name("item"))
    {
        if let (Some(id), Some(link)) = (item.attribute("id"), item.attribute("href")) {
            require(links.insert(id, link).is_none(), "EPUB 资源编号重复")?;
        }
    }
    let mut body = String::new();
    let mut remaining = MAX_BYTES;
    for item in section("spine")?
        .children()
        .filter(|n| n.has_tag_name("itemref"))
    {
        let link = item
            .attribute("idref")
            .and_then(|id| links.get(id))
            .ok_or("EPUB 正文目录缺失")?;
        let key = href(&opf, link)?;
        let raw = member(&mut zip, &key, remaining)?;
        remaining -= raw.len() as u64;
        clean_chapter(&raw, &mut body);
        require(body.len() as u64 <= MAX_BYTES, "EPUB 正文过大")?;
    }
    require(!body.trim().is_empty(), "无法读取 EPUB 正文")?;
    // Same text is a hint for version review; never use this digest to replace a file.
    let normalized = body
        .nfc()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    let fingerprint = crate::hex_digest(Sha256::digest(normalized.as_bytes()));
    Ok(Epub {
        title: data("title"),
        author: data("creator"),
        tag: data("language").to_lowercase(),
        identifiers,
        body,
        fingerprint,
    })
}

pub fn language(text: &str, tag: &str, name: &str, languages: &Value) -> String {
    static EN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:the|and|of|that|with)\b").unwrap());
    let mut han = 0usize;
    let mut latin = 0usize;
    let mut korean = false;
    for ch in text.chars() {
        match ch {
            'ぁ'..='ヿ' => return "日语".to_owned(),
            '가'..='힣' => korean = true,
            '一'..='鿿' => han += 1,
            ch if ch.is_ascii_alphabetic() => latin += 1,
            _ => {}
        }
    }
    if han > 50 && !korean {
        return if latin * 2 > han * 3
            || name.contains("双语")
            || name.to_ascii_lowercase().contains("bilingual")
        {
            "双语"
        } else {
            "中文"
        }
        .to_owned();
    }
    let tag = tag.to_ascii_lowercase();
    if ["zh", "chi", "zho"].iter().any(|p| tag.starts_with(p))
        || ["中译", "中文版", "中文稿"]
            .iter()
            .any(|p| name.contains(p))
    {
        return "中文".to_owned();
    }
    let common = EN.find_iter(text).count();
    if latin > 500 && common * 100 > latin {
        return "英语".to_owned();
    }
    let code = match tag.split('-').next().unwrap_or_default() {
        "en" => "eng",
        "fr" | "fra" => "fre",
        "de" | "deu" => "ger",
        "es" => "spa",
        "it" => "ita",
        "cs" | "ces" => "cze",
        "ja" => "jpn",
        "ro" | "ron" => "rum",
        "ru" => "rus",
        "pt" => "por",
        "nl" | "nld" => "dut",
        "ko" => "kor",
        "pl" => "pol",
        "hu" => "hun",
        "no" => "nor",
        "sk" | "slk" => "slo",
        x => x,
    };
    if code != "eng" {
        if let Some(name) = languages[code].as_str() {
            return name.to_owned();
        }
    }
    if tag.starts_with("en") || common > 12 {
        "英语".to_owned()
    } else {
        String::new()
    }
}

fn extract_cover(folder: &Path, entry: &Value) -> Result<()> {
    static FALLBACK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:msr|calibre_)?cover1?\.(?:jpe?g|png|webp)$").unwrap()
    });
    let file = entry["file"].as_str().unwrap_or_default();
    let hash = entry["sha256"].as_str().unwrap_or_default();
    if !file.to_ascii_lowercase().ends_with(".epub")
        || hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Ok(());
    }
    let root = folder.join("EditionCovers");
    let dest = root.join(hash);
    paths::check_link(&root)?;
    if dest.exists() {
        return Ok(());
    }
    let path = paths::book_path(&folder.join("Books"), file)?;
    check_file(&path, MAX_BYTES, "书籍不可读")?;
    let mut zip = open_zip(&path)?;
    let (opf, raw) = package_doc(&mut zip)?;
    let doc = Document::parse(&raw)?;
    let cover = doc
        .descendants()
        .find(|n| n.has_tag_name("meta") && n.attribute("name") == Some("cover"))
        .and_then(|n| n.attribute("content"));
    let mut target = None;
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        if !matches!(
            item.attribute("media-type"),
            Some("image/jpeg" | "image/png" | "image/webp")
        ) {
            continue;
        }
        let Some(link) = item.attribute("href") else {
            continue;
        };
        let Ok(path) = href(&opf, link) else { continue };
        if item
            .attribute("properties")
            .unwrap_or_default()
            .split_whitespace()
            .any(|x| x == "cover-image")
            || (cover.is_some() && item.attribute("id") == cover)
        {
            target = Some(path);
            break;
        }
        if target.is_none() && FALLBACK.is_match(path.rsplit('/').next().unwrap_or_default()) {
            target = Some(path)
        }
    }
    if let Some(key) = target {
        let bytes = member(&mut zip, &key, MAX_COVER)?;
        fs::create_dir_all(&root)?;
        let mut out = NamedTempFile::new_in(root)?;
        out.write_all(&bytes)?;
        out.persist_noclobber(dest)?;
    }
    Ok(())
}

pub fn cache_cover(folder: &Path, entry: &mut Value) -> Result<()> {
    // Artwork is derived. Cover failure after a committed import must not
    // report the book as missing or cause a retry to duplicate that import.
    let _ = extract_cover(folder, entry);
    Ok(())
}

fn extract_pdf(path: &Path) -> Result<Value> {
    let pdf = lopdf::Document::load(path)?;
    let pages = pdf.get_pages().into_keys().collect::<Vec<_>>();
    require(
        pdf.trailer.get(b"Encrypt").is_err() && !pages.is_empty(),
        "受保护或没有有效页面",
    )?;
    let field = |key: &[u8]| {
        pdf.trailer
            .get_deref(b"Info", &pdf)
            .and_then(|i| i.as_dict())
            .and_then(|d| d.get_deref(key, &pdf))
            .and_then(lopdf::decode_text_string)
            .unwrap_or_default()
    };
    let mut info = json!({"pdfValid":true,"pdfTitle":field(b"Title"),"pdfAuthor":field(b"Author")});
    let mut sample = String::new();
    let mut hasher = Sha256::new();
    let mut pos = 0;
    let mut sample_chars = 0;
    // Keep the original per-page language sample. After the sample fills,
    // batch page numbers to avoid rebuilding lopdf's page tree for each page.
    while pos < pages.len() {
        let sampling = sample_chars < 12000;
        let end = (pos + if sampling { 1 } else { 64 }).min(pages.len());
        let text = pdf.extract_text(&pages[pos..end])?;
        if sampling {
            for ch in text.chars().take(4000) {
                sample.push(ch);
                sample_chars += 1;
            }
        }
        for word in text.split_whitespace() {
            hasher.update(word.as_bytes());
        }
        pos = end;
    }
    if sample_chars > 500 {
        info["pdfHash"] = json!(crate::hex_digest(hasher.finalize()));
    }
    info["pdfSample"] = json!(sample);
    Ok(info)
}

pub fn pdf_info(path: &Path) -> Result<Value> {
    check_file(path, MAX_BYTES, "PDF 不可读或超过 256 MiB")?;
    extract_pdf(path).map_err(|_| "PDF 损坏、受密码保护或无法解析".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, text_string, Object, Stream};

    fn fixture(root: &Path) -> Result<()> {
        fs::create_dir_all(root.join("META-INF"))?;
        fs::create_dir_all(root.join("OPS"))?;
        fs::write(root.join("mimetype"), MIME)?;
        fs::write(
            root.join("META-INF/container.xml"),
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#,
        )?;
        fs::write(
            root.join("OPS/content.opf"),
            r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/">
          <metadata><dc:title>  春日  </dc:title><dc:creator>梅</dc:creator><dc:language>ZH-Hans</dc:language>
          <dc:identifier>9780140328721</dc:identifier></metadata>
          <manifest><item id="a" href="chapter%201.xhtml#start"/>
             <item id="b" href="front.png" properties="cover-image" media-type="image/png"/></manifest>
          <spine><itemref idref="a"/></spine></package>"#,
        )?;
        fs::write(root.join("OPS/front.png"), b"thumb")?;
        fs::write(root.join("OPS/chapter 1.xhtml"), "<title>Discard</title><BODY><script>a</script><style>b</style><p>e\u{301} &amp; 春</p></BODY>")?;
        fs::write(root.join("iTunesMetadata.plist"), b"private")?;
        Ok(())
    }

    #[test]
    fn stable_review_digest_and_spine_fingerprint() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("expanded.epub");
        fixture(&source)?;
        let relative = "Series/Book/Title.epub";
        let dest = tmp.path().join("Books").join(relative);
        fs::create_dir_all(dest.parent().unwrap())?;
        package(&source, &dest)?;
        let same = tmp.path().join("next.epub");
        package(&source, &same)?;
        let checksum = paths::checksum(&dest)?;
        assert_eq!(paths::checksum(&same)?, checksum);
        assert!(package(&source, &dest).is_err());
        assert!(open_zip(&same)?.by_name("iTunesMetadata.plist").is_err());
        let book = read_epub(&dest)?;
        assert_eq!(book.title, "春日");
        assert_eq!(book.author, "梅");
        assert_eq!(book.tag, "zh-hans");
        assert_eq!(book.identifiers, ["9780140328721"]);
        assert_eq!(
            book.fingerprint,
            crate::hex_digest(Sha256::digest("é&春".as_bytes()))
        );
        let mut entry = json!({"file":relative,"sha256":checksum});
        cache_cover(tmp.path(), &mut entry)?;
        assert_eq!(
            fs::read(tmp.path().join("EditionCovers").join(checksum))?,
            b"thumb"
        );
        Ok(())
    }

    #[test]
    fn invalid_manifest_and_paths() -> Result<()> {
        assert!(href("book.opf", "%2e%2e/x").is_err());
        assert!(href("directory/book.opf", "../../x").is_err());
        assert!(entry_name("a\\book").is_err());
        assert!(entry_name("/root").is_err());
        assert_eq!(
            href("OPS/dir/book.opf", "../chapter%201.xhtml#here")?,
            "OPS/chapter 1.xhtml"
        );
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("expanded.epub");
        fixture(&source)?;
        let dest = tmp.path().join("bad.epub");
        fs::write(
            source.join("OPS/content.opf"),
            b"<!DOCTYPE package [<!ENTITY x 'test'>]><package/>",
        )?;
        package(&source, &dest)?;
        assert!(read_epub(&dest).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("mimetype", source.join("link"))?;
            assert!(package(&source, &tmp.path().join("no.epub")).is_err());
        }
        Ok(())
    }

    #[test]
    fn duplicate_names_in_zip_directory_are_rejected() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dest = tmp.path().join("duplicate.zip");
        let mut zip = ZipWriter::new(File::create(&dest)?);
        for name in ["a.txt", "b.txt"] {
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(b"data")?;
        }
        zip.finish()?;
        assert_eq!(open_zip(&dest)?.len(), 2);
        let mut bytes = fs::read(&dest)?;
        for offset in 0..bytes.len() - 4 {
            if &bytes[offset..offset + 5] == b"b.txt" {
                bytes[offset] = b'a'
            }
        }
        fs::write(&dest, bytes)?;
        assert!(open_zip(&dest).is_err());
        Ok(())
    }

    #[test]
    fn language_body_overrides_stale_tag() {
        let langs = json!({"fre":"法语","kor":"韩语","eng":"英语"});
        let cjk = "图书".repeat(30);
        assert_eq!(language("本です", "zh", "", &langs), "日语");
        assert_eq!(language(&cjk, "en", "", &langs), "中文");
        assert_eq!(language(&cjk, "en", "Bilingual", &langs), "双语");
        assert_eq!(language(&(cjk + "한국어"), "ko", "", &langs), "韩语");
        assert_eq!(language("", "fra-FR", "", &langs), "法语");
        assert_eq!(language("", "und", "", &langs), "");
        assert_eq!(language(&"THE BOOK ".repeat(100), "de", "", &langs), "英语");
    }

    #[test]
    fn pdf_blank_page_is_valid_without_fingerprint() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("blank.pdf");
        let mut doc = lopdf::Document::with_version("1.4");
        let pages = doc.new_object_id();
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","Parent"=>pages,"Resources"=>dictionary!{},
            "MediaBox"=>vec![0.into(),0.into(),200.into(),300.into()]},
        );
        let tree = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1};
        doc.objects.insert(pages, tree.into());
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        doc.trailer.set("Root", root);
        let info = doc.add_object(dictionary! {"Title"=>text_string("Cedar")});
        doc.trailer.set("Info", info);
        doc.save(&path)?;
        let parsed = pdf_info(&path)?;
        assert_eq!(parsed["pdfTitle"], "Cedar");
        assert!(parsed.get("pdfHash").is_none());
        Ok(())
    }

    #[test]
    fn pdf_metadata_and_body() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("sample.pdf");
        fs::write(&file, b"invalid")?;
        assert!(pdf_info(&file).is_err());
        let mut doc = lopdf::Document::with_version("1.5");
        let pages = doc.new_object_id();
        let info = doc
            .add_object(dictionary! {"Title"=>text_string("新月"),"Author"=>text_string("F. Lin")});
        let font=doc.add_object(dictionary!{"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier","Encoding"=>"WinAnsiEncoding"});
        let body = "Hello ".repeat(100);
        let content = doc.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 10 Tf ({body}) Tj ET").into_bytes(),
        ));
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","Parent"=>pages,"Contents"=>content,
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}}},
        );
        let page_tree = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1,
        "MediaBox"=> vec![0.into(),0.into(),500.into(),500.into()]};
        doc.objects.insert(pages, page_tree.into());
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        doc.trailer.set("Root", catalog);
        doc.trailer.set("Info", info);
        doc.save(&file)?;
        let parsed = pdf_info(&file)?;
        assert_eq!(parsed["pdfTitle"], "新月");
        assert_eq!(parsed["pdfAuthor"], "F. Lin");
        assert_eq!(
            parsed["pdfHash"],
            crate::hex_digest(Sha256::digest("Hello".repeat(100).as_bytes()))
        );
        Ok(())
    }
}
