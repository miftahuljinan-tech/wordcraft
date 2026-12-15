use super::*;
use serde_json::json;

#[test]
fn a_journal_article_keeps_its_fields() {
    let doc = json!([{
        "title": "Reading across traditions",
        "type": "journal",
        "authors": [{"first_name": "Aisha", "last_name": "Rahman"}, {"last_name": "Plato"}],
        "editors": [{"first_name": "Eka", "last_name": "Putra"}],
        "year": 2021,
        "month": 3,
        "day": 9,
        "source": "Journal of Shared Studies",
        "volume": "12",
        "issue": "4",
        "pages": "101-118",
        "publisher": "Example Press",
        "city": "Tegal",
        "websites": ["", "https://example.org/a"],
        "identifiers": {"doi": "https://doi.org/10.1000/xyz"}
    }]);
    let list = parse(&doc.to_string(), 10).unwrap();
    assert_eq!(list.len(), 1);
    let s = &list[0];
    assert_eq!(s.kind, "article");
    assert_eq!(s.author, "Rahman, Aisha; Plato");
    assert_eq!(s.editor, "Putra, Eka");
    assert_eq!(s.year, "2021");
    assert_eq!(s.month, "March");
    assert_eq!(s.day, "9");
    assert_eq!(s.journal, "Journal of Shared Studies");
    assert_eq!(s.pages, "101–118");
    assert_eq!(s.url, "https://example.org/a");
    assert_eq!(s.doi, "10.1000/xyz");
    assert!(s.tag.is_empty(), "the tag is made when the source is merged");
}

#[test]
fn document_types_map_to_kinds_and_the_rest_is_other() {
    let kinds = |ty: &str| parse(&json!([{"title": "T", "type": ty}]).to_string(), 1).unwrap()[0].kind.clone();
    assert_eq!(kinds("book"), "book");
    assert_eq!(kinds("book_section"), "bookSection");
    assert_eq!(kinds("web_page"), "website");
    assert_eq!(kinds("thesis"), "other");
    assert_eq!(kinds("something new"), "other");
}

#[test]
fn a_document_without_title_and_author_is_dropped_and_the_limit_holds() {
    let docs = json!([{"year": 2020}, {"title": "A"}, {"title": "B"}, {"authors": [{"last_name": "Solo"}]}, 7, "x", null]);
    let list = parse(&docs.to_string(), 2).unwrap();
    assert_eq!(list.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["A", "B"]);
}

#[test]
fn text_that_is_not_a_list_is_refused_and_nothing_panics() {
    assert!(parse("", 10).is_err());
    assert!(parse("{\"title\": \"x\"}", 10).is_err());
    assert!(parse("not json", 10).is_err());
    let odd = json!([{"title": 5, "authors": "no list", "year": [1], "identifiers": 3, "websites": {"a": 1}}]);
    let list = parse(&odd.to_string(), 10).unwrap();
    assert_eq!(list[0].title, "5");
    assert!(list[0].author.is_empty() && list[0].year.is_empty() && list[0].doi.is_empty());
}
