// All fixtures are local. These tests never query a provider.
use super::*;

fn request() -> Value {
    json!({"title":"Stone Roads","author":"M. Sun","series":"Tours","no":3,
           "isbn":"9780306406157","language":"eng","cat":"小说"})
}

#[test]
fn rejects_conflicting_titles_authors_and_volumes_even_with_isbn() {
    let req = request();
    let q = Query::new(&req);
    assert_eq!(matching::identity(&q, &req), Some("isbn"));
    for (field, value) in [
        ("author", "J. Frost"),
        ("title", "Tours #4: Stone Roads"),
        ("title", "Matilda"),
        ("title", "Stone Roads Omnibus"),
    ] {
        let mut other = req.clone();
        other[field] = json!(value);
        assert_eq!(matching::identity(&q, &other), None);
    }
    assert!(matching::agrees(
        &q,
        "Stone Roads",
        "Tours #3: Stone Roads",
        true
    ));
    assert!(matching::agrees(
        &q,
        "Stone Roads",
        "Tours Volume III Stone Roads",
        false
    ));
    assert!(!matching::agrees(
        &q,
        "Stone Roads",
        "Tours Volume IV Stone Roads",
        false
    ));
    assert!(matching::agrees(
        &q,
        "Stone Roads Part Two",
        "Stone Roads Vol. II",
        false
    ));
    let mut other = req.clone();
    other["isbn"] = Value::Null;
    other["author"] = json!("Sún, Marie");
    assert_eq!(matching::identity(&q, &other), Some("author"));
    let cjk = json!({"title":"山海","author":"林采"});
    assert_eq!(matching::identity(&Query::new(&cjk), &cjk), Some("author"));
    assert_eq!(
        matching::identity(&Query::new(&cjk), &json!({"title":"山海","author":"王秋"})),
        None
    );
    let short = json!({"title":"Sun","author":"Kim"});
    assert_eq!(matching::identity(&Query::new(&short), &short), None);
}

#[test]
fn conflicting_provider_disables_autofill_and_guessed_cover() {
    let req = request();
    let q = Query::new(&req);
    let cdn = providers::publisher_covers(&q, |url| {
        assert!(url.ends_with("/cvr9780306406157/stone-roads-9780306406157_hr.jpg"));
        Some(812)
    });
    let mut row = req.clone();
    row["pages"] = json!("55a");
    row["summary"] = json!("<b>Road</b> &amp; river");
    row["date"] = json!("2022-02-02");
    let got = candidates(
        &q,
        vec![
            (COVER, Ok(cdn.clone())),
            ("Open Library", Ok(vec![row.clone(), row.clone()])),
            ("Crossref", Err("offline".into())),
        ],
    );
    assert_eq!(got["unavailable"], json!(["Crossref"]));
    let hits = got["candidates"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["strong"], true);
    assert_eq!(
        hits[0]["fields"],
        json!({"title":"Stone Roads","author":"M. Sun","isbn":"9780306406157","summary":"Road & river","date":"2022-02-02","year":"2022"})
    );
    assert_eq!(hits[1]["reason"], "cover");
    assert_eq!(hits[1]["strong"], false);
    let mut bad = req.clone();
    bad["title"] = json!("Matilda");
    let got = candidates(
        &q,
        vec![
            (COVER, Ok(cdn)),
            ("Open Library", Ok(vec![row])),
            ("Crossref", Ok(vec![bad])),
        ],
    );
    assert_eq!(got["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(got["candidates"][0]["strong"], false);
    assert!(providers::publisher_covers(&q, |_| Some(MAX_ART + 1)).is_empty());
}

#[test]
fn provider_specific_records_keep_edition_identity() -> Result<()> {
    let req = request();
    let q = Query::new(&req);
    let open = providers::records("Open Library", &q, |url, params| {
        assert!(url.ends_with("/api/books"));
        assert!(params.contains(&("bibkeys", "ISBN:9780306406157")));
        Ok(br#"{"ISBN:9780306406157":{"title":"Stone Roads","authors":[{"name":"M. Sun"}],"number_of_pages":190,"publish_date":"2012"}}"#.to_vec())
    })?;
    let google = providers::records("Google Books", &q, |_, _| {
        Ok(br#"{"items":[{"volumeInfo":{"title":"Stone Roads","authors":["M. Sun"],"industryIdentifiers":[{"identifier":"0-306-40615-2"}],"imageLinks":{"thumbnail":"http://books.google.com/a.jpg"}}}]}"#.to_vec())
    })?;
    let apple = providers::records("Apple Books", &q, |url, params| {
        assert!(params.contains(&("country", "US")));
        if url.ends_with("/lookup") {
            Ok(br#"{"results":[]}"#.to_vec())
        } else {
            Ok(br#"{"results":[{"kind":"audiobook"},{"kind":"ebook","trackName":"Stone Roads","artistName":"M. Sun","releaseDate":"2015-08-08T11:30","artworkUrl100":"https://is1.mzstatic.com/100x100.jpg"}]}"#.to_vec())
        }
    })?;
    let crossref = providers::records("Crossref", &q, |_, _| {
        Ok(br#"{"message":{"items":[{"title":["Stone Roads"],"author":[{"given":"M.","family":"Sun"}],"published":{"date-parts":[[2002]]},"ISBN":["9780306406157"]}]}}"#.to_vec())
    })?;
    let xml = providers::records("ISFDB", &q, |_, _| {
        Ok(br#"<ISFDB><Publication><Title>Stone Roads</Title><Author>M. Sun</Author><Publisher>A</Publisher><Isbn>9780306406157</Isbn></Publication></ISFDB>footer"#.to_vec())
    })?;
    let got = candidates(
        &q,
        vec![
            ("Open Library", Ok(open)),
            ("Google Books", Ok(google)),
            ("Apple Books", Ok(apple)),
            ("ISFDB", Ok(xml)),
            ("Crossref", Ok(crossref)),
        ],
    );
    let hits = got["candidates"].as_array().unwrap();
    assert_eq!(hits.len(), 5);
    assert_eq!(hits[0]["fields"]["pages"], "190");
    assert_eq!(hits[1]["fields"]["cover"], "https://books.google.com/a.jpg");
    assert_eq!(hits[2]["fields"]["pub"], "A");
    assert_eq!(hits[3]["fields"]["year"], "2002");
    assert_eq!(hits[4]["source"], "Apple Books");
    assert_eq!(hits[4]["strong"], false);
    assert_eq!(hits[4]["fields"]["date"], "2015-08-08");
    assert_eq!(
        hits[4]["fields"]["cover"],
        "https://is1.mzstatic.com/2400x2400.jpg"
    );
    assert!(hits[4]["fields"].get("isbn").is_none());
    Ok(())
}

#[test]
fn provider_boundaries_and_opt_out() -> Result<()> {
    assert_eq!(
        sources(),
        json!([
            "Simon & Schuster",
            "Open Library",
            "Google Books",
            "Apple Books",
            "ISFDB",
            "Crossref"
        ])
    );
    assert_eq!(lookup(&json!({"sources":[]}))?["candidates"], json!([]));
    let req = request();
    assert!(providers::records("ISFDB", &Query::new(&req), |_, _| Ok(
        b"<!ENTITY bad><ISFDB></ISFDB>".to_vec()
    ))
    .is_err());
    let req = json!({"title":"山海","author":"林采","language":"chi"});
    let q = Query::new(&req);
    for name in ["ISFDB", "Crossref"] {
        assert!(providers::records(name, &q, |_, _| panic!("unexpected request"))?.is_empty());
    }
    let docs = providers::records("Open Library", &q, |_, _| {
        Ok(serde_json::to_vec(
            &json!({"docs":[{"title":"山海","author_name":["林采"],"isbn":["9780306406157"],"number_of_pages_median":393,"publisher":["A","B"]}]}),
        )?)
    })?;
    let got = candidates(&q, vec![("Open Library", Ok(docs))]);
    assert_eq!(
        got["candidates"][0]["fields"],
        json!({"title":"山海","author":"林采"})
    );
    assert_eq!(limited(&b"123"[..], 3)?, b"123");
    assert!(limited(&b"1234"[..], 3).is_err());
    for url in [
        "https://covers.openlibrary.org/b/id/45.jpg",
        "https://is1.mzstatic.com/file",
        "https://ia800.archive.org/download/olcovers1",
    ] {
        assert!(allowed_cover(&Url::parse(url)?))
    }
    for url in [
        "http://covers.openlibrary.org/x",
        "https://user@books.google.com/x",
        "https://books.google.com:42/x",
        "https://archive.org/unrelated",
        "https://books.google.com.example.org/x",
        "file:///tmp/example",
    ] {
        assert!(!allowed_cover(&Url::parse(url)?))
    }
    Ok(())
}
