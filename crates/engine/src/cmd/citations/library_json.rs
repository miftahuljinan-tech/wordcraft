//! Reading bibliography sources from the JSON an online reference library answers with: a list of
//! documents, each with a title, authors, a year and the usual publication fields. The result is
//! the same `Source` list that Word's `Sources.xml` and the BibTeX and RIS readers give, so Manage
//! Sources, citations and bibliographies treat them alike.
//!
//! Written from the field names the service documents, with no other program's code. The network
//! part lives in the app; this module only turns text into sources, so agents and the web app can
//! use it too.

use super::Source;
use super::bib_import::{bare_doi, month_name, year_of};
use serde_json::Value;

/// A JSON number or string as text.
fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// "Last, First; Last, First" from a list of `{first_name, last_name}`; a person with one name
/// only keeps it.
fn people(v: &Value, key: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in v.get(key).and_then(Value::as_array).into_iter().flatten() {
        let first = text(p, "first_name");
        let last = text(p, "last_name");
        match (last.is_empty(), first.is_empty()) {
            (true, true) => {}
            (false, true) => out.push(last),
            (true, false) => out.push(first),
            (false, false) => out.push(format!("{last}, {first}")),
        }
    }
    out.join("; ")
}

/// The source kind a document type maps to.
fn kind_of(ty: &str) -> &'static str {
    match ty {
        "journal" => "article",
        "book" => "book",
        "book_section" => "bookSection",
        "conference_proceedings" => "conference",
        "working_paper" | "report" => "report",
        "web_page" => "website",
        "magazine_article" | "newspaper_article" => "periodical",
        "film" | "television_broadcast" => "film",
        _ => "other",
    }
}

/// Page ranges use an en dash: "12-34" → "12–34".
fn pages_of(raw: &str) -> String {
    raw.trim().replace("--", "–").replace('-', "–")
}

fn source_of(doc: &Value) -> Source {
    let ids = doc.get("identifiers");
    let id = |k: &str| ids.map(|i| text(i, k)).unwrap_or_default();
    let url = doc
        .get("websites")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().filter_map(Value::as_str).map(str::trim).find(|u| !u.is_empty()))
        .unwrap_or_default()
        .to_string();
    let month = text(doc, "month");
    let day = text(doc, "day");
    Source {
        tag: String::new(),
        kind: kind_of(&text(doc, "type")).to_string(),
        author: people(doc, "authors"),
        corporate: String::new(),
        title: text(doc, "title"),
        year: year_of(&text(doc, "year")),
        publisher: text(doc, "publisher"),
        city: text(doc, "city"),
        journal: text(doc, "source"),
        volume: text(doc, "volume"),
        pages: pages_of(&text(doc, "pages")),
        url,
        editor: people(doc, "editors"),
        edition: text(doc, "edition"),
        issue: text(doc, "issue"),
        month: if month.is_empty() { month } else { month_name(&month) },
        day,
        accessed: text(doc, "accessed"),
        doi: bare_doi(&id("doi")),
    }
}

/// The sources in `json`, a list of documents, at most `max`. A document with neither a title nor
/// an author is dropped. `Err` when the text is not a JSON list.
pub(super) fn parse(json: &str, max: usize) -> Result<Vec<Source>, String> {
    let value: Value = serde_json::from_str(json).map_err(|e| format!("the library's answer is not valid JSON: {e}"))?;
    let Some(list) = value.as_array() else {
        return Err("the library's answer is not a list of documents".into());
    };
    Ok(list.iter().filter(|d| d.is_object()).map(source_of).filter(|s| !s.title.is_empty() || !s.author.is_empty()).take(max).collect())
}

#[cfg(test)]
mod tests;
