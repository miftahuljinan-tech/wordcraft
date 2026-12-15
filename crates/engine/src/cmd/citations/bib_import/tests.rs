use super::*;
use crate::Session;
use serde_json::json;

const BIB: &str = r#"
@comment{exported by a reference manager}
@string{jnl = "Journal of Shared Studios"}

@article{Rivera2021,
  author = {Rivera, Alex and Chen, Mei and others},
  title = {Shared {S}paces and the Caf{\'e} Table},
  journal = jnl,
  year = {2021},
  month = may,
  volume = {12},
  number = {3},
  pages = {10--25},
  doi = {https://doi.org/10.1000/xyz123},
}

@book{who2021,
  author = {{World Health Organization}},
  title = "World report on hearing",
  publisher = {WHO Press},
  address = {Geneva},
  year = 2021,
}

@inproceedings{Plain Key,
  author = {Ann Smith and Bo Lee},
  title = {A paper},
  booktitle = {Proceedings of Things},
  date = {2019-07-04},
}

@misc{web1, title = {A page}, url = {https://example.org/a}, author = {Ng, Kim}}
@misc{empty1, note = {nothing to cite}}
"#;

fn bib() -> Vec<Source> {
    parse(Format::BibTex, BIB.as_bytes(), 100)
}

#[test]
fn bibtex_names_become_last_first_lists_and_a_braced_corporate_name_stays_whole() {
    let list = bib();
    let a = list.iter().find(|s| s.tag == "Rivera2021").unwrap();
    assert_eq!(a.author, "Rivera, Alex; Chen, Mei", "`and others` is not a person");
    let w = list.iter().find(|s| s.tag == "who2021").unwrap();
    assert_eq!((w.author.as_str(), w.corporate.as_str()), ("", "World Health Organization"));
    let p = list.iter().find(|s| s.title == "A paper").unwrap();
    assert_eq!(p.author, "Smith, Ann; Lee, Bo");
}

#[test]
fn bibtex_fields_are_cleaned_and_typed() {
    let list = bib();
    let a = list.iter().find(|s| s.tag == "Rivera2021").unwrap();
    assert_eq!(a.kind, "article");
    assert_eq!(a.title, "Shared Spaces and the Cafe\u{301} Table", "braces go; an accent command becomes a combining mark");
    assert_eq!(a.journal, "Journal of Shared Studios", "a @string macro is expanded");
    assert_eq!((a.year.as_str(), a.month.as_str(), a.volume.as_str(), a.issue.as_str()), ("2021", "May", "12", "3"));
    assert_eq!(a.pages, "10\u{2013}25");
    assert_eq!(a.doi, "10.1000/xyz123");
    let w = list.iter().find(|s| s.tag == "who2021").unwrap();
    assert_eq!((w.kind.as_str(), w.year.as_str(), w.city.as_str()), ("book", "2021", "Geneva"), "a bare number is a value");
    let p = list.iter().find(|s| s.title == "A paper").unwrap();
    assert_eq!(
        (p.kind.as_str(), p.journal.as_str(), p.year.as_str(), p.month.as_str(), p.day.as_str()),
        ("conference", "Proceedings of Things", "2019", "July", "04")
    );
    assert_eq!(list.iter().find(|s| s.title == "A page").unwrap().kind, "website");
}

#[test]
fn a_key_that_is_no_tag_leaves_the_tag_to_the_usual_way_and_an_entry_with_nothing_to_cite_is_dropped() {
    let list = bib();
    assert_eq!(list.iter().find(|s| s.title == "A paper").unwrap().tag, "", "a key with a space is no tag");
    assert!(list.iter().all(|s| s.tag != "empty1"), "no title and no author: nothing to cite");
    assert_eq!(list.len(), 4);
}

#[test]
fn a_damaged_or_hostile_file_gives_what_it_can_and_never_panics() {
    for bad in [
        "@",
        "@article",
        "@article{",
        "@article{k, title = {open",
        "@article{k, title = \"open",
        "@article{k, title = a # }",
        "@{}{}{",
        "\\",
        "@a{b,c=\\",
    ] {
        let _ = parse(Format::BibTex, bad.as_bytes(), 10);
    }
    let deep = format!("@book{{k, title = {}x{}}}", "{".repeat(50_000), "}".repeat(50_000));
    assert_eq!(parse(Format::BibTex, deep.as_bytes(), 10).len(), 1);
    let many = "@book{a, title={T}}\n".repeat(500);
    assert_eq!(parse(Format::BibTex, many.as_bytes(), 7).len(), 7, "the limit holds");
}

const RIS: &str = "TY  - JOUR\nAU  - Rivera, Alex\nAU  - Mei Chen\nTI  - Shared Spaces\nJO  - Journal of Studios\nPY  - 2021///\nDA  - 2021/05/03/\nVL  - 12\nIS  - 3\nSP  - 10\nEP  - 25\nDO  - 10.1000/xyz123\nER  - \n\nTY  - BOOK\nTI  - A Book\nPB  - Harbor Books\nCY  - Portland\nPY  - 2019\nER  -";

#[test]
fn ris_records_become_sources() {
    let list = parse(Format::Ris, RIS.as_bytes(), 10);
    assert_eq!(list.len(), 2, "a last record may have no blank line after it");
    let a = &list[0];
    assert_eq!((a.kind.as_str(), a.author.as_str(), a.title.as_str()), ("article", "Rivera, Alex; Chen, Mei", "Shared Spaces"));
    assert_eq!((a.year.as_str(), a.month.as_str(), a.day.as_str(), a.pages.as_str()), ("2021", "May", "03", "10\u{2013}25"));
    assert_eq!((list[1].kind.as_str(), list[1].publisher.as_str(), list[1].city.as_str()), ("book", "Harbor Books", "Portland"));
}

#[test]
fn the_format_comes_from_the_name_and_else_from_the_first_lines() {
    assert_eq!(format_of("a.BIB", b""), Some(Format::BibTex));
    assert_eq!(format_of("a.ris", b""), Some(Format::Ris));
    assert_eq!(format_of("Sources.xml", b"@x{"), None, "an .xml name is Word's file");
    assert_eq!(format_of("content-1234", BIB.as_bytes()), Some(Format::BibTex), "a copy under another name is sniffed");
    assert_eq!(format_of("content-1234", RIS.as_bytes()), Some(Format::Ris));
    assert_eq!(format_of("content-1234", b"\xef\xbb\xbf<?xml version=\"1.0\"?><b:Sources/>"), None);
}

fn write_temp(name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join(format!("wc-bib-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().to_string()
}

#[test]
fn imported_sources_can_be_cited_and_listed_and_a_second_import_adds_nothing() {
    let path = write_temp("library.bib", BIB);
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.sources", &json!({"import": path})).unwrap();
    assert_eq!(s.doc.sources.len(), 4);
    s.run("references.sources", &json!({"import": path})).unwrap();
    assert_eq!(s.doc.sources.len(), 4, "tags and titles already here are not added again");
    let tags: std::collections::HashSet<_> = s.doc.sources.iter().map(|x| x.tag.clone()).collect();
    assert_eq!(tags.len(), 4, "every source has its own tag");
    s.run("text.insert", &json!({"text": "Reported by "})).unwrap();
    s.run("references.citation", &json!({"tag": "Rivera2021"})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("references.bibliography", &json!({})).unwrap();
    let t = s.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(t.contains("(Rivera & Chen, 2021)"), "{t}");
    assert!(t.contains("Journal of Shared Studios"), "{t}");
}

#[test]
fn a_ris_file_imports_through_the_same_command() {
    let path = write_temp("library.ris", RIS);
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.sources", &json!({"import": path})).unwrap();
    assert_eq!(s.doc.sources.len(), 2);
    assert!(s.doc.sources.iter().all(|x| !x.tag.is_empty()));
}
