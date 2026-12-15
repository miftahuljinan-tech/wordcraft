//! Reading bibliography sources from the text formats reference managers export: BibTeX (`.bib`)
//! and RIS (`.ris`). The result is the same `Source` list that Word's own `Sources.xml` gives, so
//! Manage Sources, citations and bibliographies treat the two alike.
//!
//! Written from the formats' public descriptions, with no other program's code.

use super::Source;
use std::collections::HashMap;

/// A text format of a sources file; a file that is neither is a Word bibliography file (XML).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    BibTex,
    Ris,
}

/// The format of a sources file: from its file extension, and when that says nothing (a file
/// the system copied under another name) from what the file starts with.
pub(super) fn format_of(path: &str, bytes: &[u8]) -> Option<Format> {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("bib" | "bibtex") => return Some(Format::BibTex),
        Some("ris") => return Some(Format::Ris),
        Some("xml") => return None,
        _ => {}
    }
    let head = String::from_utf8_lossy(bytes.get(..bytes.len().min(4096)).unwrap_or_default());
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if head.starts_with('<') {
        None
    } else if head.starts_with("TY  -") || head.contains("\nTY  -") {
        Some(Format::Ris)
    } else if head.starts_with('@') || head.contains("\n@") {
        Some(Format::BibTex)
    } else {
        None
    }
}

/// The sources in `bytes`, at most `max` of them. Entries with no title and no author are left
/// out: there is nothing to cite.
pub(super) fn parse(format: Format, bytes: &[u8], max: usize) -> Vec<Source> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut list = match format {
        Format::BibTex => bibtex(text, max),
        Format::Ris => ris(text, max),
    };
    list.retain(|s| !s.title.is_empty() || !s.author.is_empty() || !s.corporate.is_empty());
    list
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// "5" or "05" or "may" or "May" → "May"; anything else as written.
pub(super) fn month_name(raw: &str) -> String {
    let raw = raw.trim();
    if let Ok(n) = raw.parse::<usize>()
        && let Some(m) = n.checked_sub(1).and_then(|i| MONTHS.get(i))
    {
        return (*m).to_string();
    }
    let lower = raw.to_ascii_lowercase();
    MONTHS.iter().find(|m| lower.len() >= 3 && m.to_ascii_lowercase().starts_with(&lower)).map_or_else(|| raw.to_string(), |m| (*m).to_string())
}

/// The first run of four digits ("2020-05-01" → "2020").
pub(super) fn year_of(raw: &str) -> String {
    let digits: Vec<(usize, char)> = raw.char_indices().collect();
    for w in digits.windows(4) {
        if w.iter().all(|(_, c)| c.is_ascii_digit())
            && let (Some(a), Some(b)) = (w.first(), w.last())
        {
            return raw.get(a.0..b.0 + 1).unwrap_or_default().to_string();
        }
    }
    String::new()
}

/// "First Last" → "Last, First"; "Last, First" as it is.
fn last_first(name: &str) -> String {
    let name = name.trim();
    if name.contains(',') {
        return name.to_string();
    }
    match name.rsplit_once(' ') {
        Some((first, last)) => format!("{}, {}", last.trim(), first.trim()),
        None => name.to_string(),
    }
}

/// A DOI without the address in front of it.
pub(super) fn bare_doi(raw: &str) -> String {
    let raw = raw.trim();
    for prefix in ["https://doi.org/", "http://doi.org/", "https://dx.doi.org/", "http://dx.doi.org/", "doi:"] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            return rest.trim().to_string();
        }
    }
    raw.to_string()
}

// ---------------------------------------------------------------------------------------------
// BibTeX
// ---------------------------------------------------------------------------------------------

/// One field value as written: its text with the braces kept, and whether the whole value is one
/// braced group (`{{World Health Organization}}`), which BibTeX uses to keep a name unsplit.
struct Raw {
    text: String,
    protected: bool,
}

fn bibtex(text: &str, max: usize) -> Vec<Source> {
    let b = text.as_bytes();
    let mut strings: HashMap<String, String> =
        MONTHS.iter().map(|m| (m.get(..3).unwrap_or_default().to_ascii_lowercase(), (*m).to_string())).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = b.get(i..).and_then(|r| r.iter().position(|&c| c == b'@')) {
        let (entry, next) = read_entry(text, i + at + 1, &mut strings);
        i = next.max(i + at + 1);
        if let Some(src) = entry {
            out.push(src);
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

/// The index of the `}` that closes the `{` at `open` (the end of the text when it never closes).
fn closing_brace(b: &[u8], open: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&c) = b.get(i) {
        match c {
            b'\\' => i += 1,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Reads the entry whose type starts at `start` (just after the `@`); returns the source it
/// makes, if it makes one, and where to look for the next entry.
fn read_entry(text: &str, start: usize, strings: &mut HashMap<String, String>) -> (Option<Source>, usize) {
    let b = text.as_bytes();
    let mut i = start;
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    let ty_start = i;
    while b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) {
        i += 1;
    }
    let ty = text.get(ty_start..i).unwrap_or_default().to_ascii_lowercase();
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if b.get(i) != Some(&b'{') {
        return (None, i);
    }
    let end = closing_brace(b, i);
    let body = text.get(i + 1..end).unwrap_or_default();
    let next = end + 1;
    match ty.as_str() {
        "comment" | "preamble" | "" => (None, next),
        "string" => {
            for (name, value) in fields(body, strings) {
                strings.insert(name, value.text.replace(['{', '}'], ""));
            }
            (None, next)
        }
        _ => {
            let (key, rest) = body.split_once(',').unwrap_or((body, ""));
            (Some(source_from_bibtex(&ty, key.trim(), fields(rest, strings))), next)
        }
    }
}

/// The `name = value` pairs of an entry's body; names in lower case.
fn fields(s: &str, strings: &HashMap<String, String>) -> Vec<(String, Raw)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while b.get(i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            i += 1;
        }
        let name_start = i;
        while b.get(i).is_some_and(|c| *c != b'=' && *c != b',') {
            i += 1;
        }
        if i >= b.len() {
            return out;
        }
        if b.get(i) == Some(&b',') {
            continue;
        }
        let name = s.get(name_start..i).unwrap_or_default().trim().to_ascii_lowercase();
        let (value, next) = read_value(s, i + 1, strings);
        i = next;
        if !name.is_empty() {
            out.push((name, value));
        }
    }
}

/// A value from `start`: braced, quoted or bare parts joined by `#`.
fn read_value(s: &str, start: usize, strings: &HashMap<String, String>) -> (Raw, usize) {
    let b = s.as_bytes();
    let mut i = start;
    let mut text = String::new();
    let mut parts = 0;
    let mut first_is_group = false;
    loop {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let (part, next, group) = read_part(s, i, strings);
        text.push_str(&part);
        if parts == 0 {
            first_is_group = group;
        }
        parts += 1;
        i = next;
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if b.get(i) == Some(&b'#') {
            i += 1;
            continue;
        }
        break;
    }
    let protected = first_is_group && parts == 1 && text.starts_with('{') && closing_brace(text.as_bytes(), 0) + 1 == text.len();
    (Raw { text, protected }, i)
}

/// One part of a value: (its text, where it ends, whether it was a braced group).
fn read_part(s: &str, i: usize, strings: &HashMap<String, String>) -> (String, usize, bool) {
    let b = s.as_bytes();
    match b.get(i) {
        Some(b'{') => {
            let end = closing_brace(b, i);
            (s.get(i + 1..end).unwrap_or_default().to_string(), end + 1, true)
        }
        Some(b'"') => {
            let mut j = i + 1;
            let mut depth = 0usize;
            while let Some(&c) = b.get(j) {
                match c {
                    b'\\' => j += 1,
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b'"' if depth == 0 => break,
                    _ => {}
                }
                j += 1;
            }
            (s.get(i + 1..j).unwrap_or_default().to_string(), j + 1, false)
        }
        _ => {
            let mut j = i;
            while b.get(j).is_some_and(|c| !c.is_ascii_whitespace() && *c != b',' && *c != b'#' && *c != b'}') {
                j += 1;
            }
            let word = s.get(i..j).unwrap_or_default();
            let value = strings.get(&word.to_ascii_lowercase()).cloned().unwrap_or_else(|| word.to_string());
            (value, j.max(i + 1), false)
        }
    }
}

/// A name list or a single corporate author, as `author;` text and a corporate name.
fn people(raw: &Raw) -> (String, String) {
    if raw.protected {
        let name = clean(&raw.text);
        if !name.contains(',') {
            return (String::new(), name);
        }
    }
    let mut names = Vec::new();
    for part in split_and(&raw.text) {
        let name = clean(&part);
        if name.is_empty() || name.eq_ignore_ascii_case("others") {
            continue;
        }
        names.push(last_first(&name));
    }
    (names.join("; "), String::new())
}

/// `text` split at the word `and` outside braces.
fn split_and(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for word in text.split_inclusive(char::is_whitespace) {
        let bare = word.trim();
        for c in word.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        if bare.eq_ignore_ascii_case("and") && depth == 0 {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push_str(word);
        }
    }
    parts.push(current);
    parts
}

/// A field's text as plain text: braces gone, `\&`-style escapes and accent commands turned
/// into the characters they stand for, dashes and spaces tidied.
fn clean(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' | '}' => {}
            '~' => out.push(' '),
            '\\' => tex_escape(&mut it, &mut out),
            _ => out.push(c),
        }
    }
    let out = out.replace("---", "\u{2014}").replace("--", "\u{2013}");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The combining mark an accent command puts on the next letter.
fn accent_mark(c: char) -> Option<char> {
    Some(match c {
        '\'' => '\u{301}',
        '`' => '\u{300}',
        '^' => '\u{302}',
        '"' => '\u{308}',
        '~' => '\u{303}',
        '=' => '\u{304}',
        '.' => '\u{307}',
        'c' => '\u{327}',
        'v' => '\u{30C}',
        'u' => '\u{306}',
        'H' => '\u{30B}',
        _ => return None,
    })
}

/// The letter an accent applies to, after the command (`\'e`, `\'{e}`, `\'{\i}`).
fn accent_target(it: &mut std::iter::Peekable<std::str::Chars>) -> Option<char> {
    while it.next_if(|c| c.is_whitespace() || *c == '{').is_some() {}
    let c = it.next()?;
    if c != '\\' {
        return Some(c);
    }
    let cmd = it.next()?;
    Some(if cmd == 'i' || cmd == 'j' { cmd } else { return None })
}

/// After a backslash: one escaped character, an accent, or a command to drop.
fn tex_escape(it: &mut std::iter::Peekable<std::str::Chars>, out: &mut String) {
    let Some(&next) = it.peek() else { return };
    if matches!(next, '&' | '%' | '$' | '#' | '_' | '{' | '}') {
        out.push(next);
        it.next();
    } else if next == '\\' {
        out.push(' ');
        it.next();
    } else if !next.is_ascii_alphabetic() {
        if let Some(mark) = accent_mark(next) {
            it.next();
            if let Some(letter) = accent_target(it) {
                out.push(letter);
                out.push(mark);
            }
        } else {
            it.next();
        }
    } else {
        let mut cmd = String::new();
        while let Some(l) = it.next_if(char::is_ascii_alphabetic) {
            cmd.push(l);
        }
        tex_command(&cmd, it, out);
    }
}

/// A named command: the few that stand for a letter, the accents written as letters, else dropped.
fn tex_command(cmd: &str, it: &mut std::iter::Peekable<std::str::Chars>, out: &mut String) {
    if let Some(mark) = cmd.chars().next().filter(|_| cmd.len() == 1).and_then(accent_mark) {
        if let Some(letter) = accent_target(it) {
            out.push(letter);
            out.push(mark);
        }
        return;
    }
    let letter = match cmd {
        "ss" => "\u{df}",
        "o" => "\u{f8}",
        "O" => "\u{d8}",
        "ae" => "\u{e6}",
        "AE" => "\u{c6}",
        "aa" => "\u{e5}",
        "AA" => "\u{c5}",
        "l" => "\u{142}",
        "L" => "\u{141}",
        "i" => "i",
        "j" => "j",
        _ => "",
    };
    out.push_str(letter);
    // A space ends a command name and is not text.
    it.next_if(|c| *c == ' ');
}

/// The tag a BibTeX key makes: itself when Word accepts it, else none (a tag is made then).
fn tag_from_key(key: &str) -> String {
    let ok = !key.is_empty() && key.len() <= 40 && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok { key.to_string() } else { String::new() }
}

fn kind_of_bibtex(ty: &str, has_url: bool) -> &'static str {
    match ty {
        "article" | "periodical" | "suppperiodical" => "article",
        "book" | "booklet" | "mvbook" | "collection" | "mvcollection" | "proceedings" | "mvproceedings" | "manual" => "book",
        "inbook" | "incollection" | "bookinbook" | "suppbook" | "suppcollection" => "bookSection",
        "inproceedings" | "conference" => "conference",
        "techreport" | "report" => "report",
        "online" | "electronic" | "www" | "webpage" => "website",
        "misc" if has_url => "website",
        _ => "other",
    }
}

fn source_from_bibtex(ty: &str, key: &str, fields: Vec<(String, Raw)>) -> Source {
    let get = |names: &[&str]| -> Option<&Raw> { names.iter().find_map(|n| fields.iter().find(|(f, _)| f == n).map(|(_, v)| v)) };
    let text = |names: &[&str]| get(names).map(|r| clean(&r.text)).unwrap_or_default();
    let mut src = Source { tag: tag_from_key(key), ..Default::default() };
    src.kind = kind_of_bibtex(ty, !text(&["url"]).is_empty()).to_string();
    if let Some(r) = get(&["author"]) {
        (src.author, src.corporate) = people(r);
    }
    if src.author.is_empty()
        && src.corporate.is_empty()
        && let Some(r) = get(&["organization", "institution"])
        && matches!(ty, "manual" | "techreport" | "report" | "misc" | "online")
    {
        src.corporate = clean(&r.text);
    }
    if let Some(r) = get(&["editor"]) {
        src.editor = people(r).0;
    }
    src.title = text(&["title"]);
    src.journal = text(&["journal", "journaltitle", "booktitle"]);
    src.year = or(year_of(&text(&["year"])), || year_of(&text(&["date"])));
    src.month = month_name(&text(&["month"]));
    let date = text(&["date"]);
    if src.month.is_empty() || src.month == "0" {
        src.month = date.split('-').nth(1).map(month_name).unwrap_or_default();
    }
    src.day = date.split('-').nth(2).map(|d| d.trim().to_string()).unwrap_or_default();
    src.publisher = text(&["publisher", "institution", "organization", "school"]);
    src.city = text(&["address", "location"]);
    src.volume = text(&["volume"]);
    src.issue = text(&["number", "issue"]);
    src.pages = text(&["pages"]);
    src.edition = text(&["edition"]);
    src.url = text(&["url"]);
    src.accessed = text(&["urldate"]);
    src.doi = bare_doi(&text(&["doi"]));
    src
}

/// `a`, or `b` when `a` is empty.
fn or(a: String, b: impl FnOnce() -> String) -> String {
    if a.is_empty() { b() } else { a }
}

// ---------------------------------------------------------------------------------------------
// RIS
// ---------------------------------------------------------------------------------------------

fn ris(text: &str, max: usize) -> Vec<Source> {
    let mut out = Vec::new();
    let mut record: Vec<(&str, &str)> = Vec::new();
    for line in text.lines() {
        let Some((tag, value)) = ris_line(line) else { continue };
        if tag == "ER" {
            if !record.is_empty() {
                out.push(source_from_ris(&record));
                if out.len() >= max {
                    return out;
                }
            }
            record.clear();
        } else {
            record.push((tag, value));
        }
    }
    if !record.is_empty() && out.len() < max {
        out.push(source_from_ris(&record));
    }
    out
}

/// `TY  - JOUR` → ("TY", "JOUR"): two characters, two spaces, a hyphen, a space.
fn ris_line(line: &str) -> Option<(&str, &str)> {
    let tag = line.get(..2)?;
    if !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let rest = line.get(2..)?;
    let value = rest.strip_prefix("  - ").or_else(|| rest.strip_prefix("  -").filter(|v| v.is_empty()))?;
    Some((tag, value.trim()))
}

fn kind_of_ris(ty: &str) -> &'static str {
    match ty {
        "JOUR" | "JFULL" | "EJOUR" | "MGZN" | "NEWS" | "ABST" => "article",
        "BOOK" | "EBOOK" | "EDBOOK" | "SER" | "GEN" => "book",
        "CHAP" | "ECHAP" => "bookSection",
        "CONF" | "CPAPER" => "conference",
        "RPRT" => "report",
        "ELEC" | "WEB" | "BLOG" | "ICOMM" => "website",
        _ => "other",
    }
}

fn source_from_ris(record: &[(&str, &str)]) -> Source {
    let all = |tags: &[&str]| -> Vec<&str> { record.iter().filter(|(t, v)| tags.contains(t) && !v.is_empty()).map(|(_, v)| *v).collect() };
    let first = |tags: &[&str]| all(tags).first().map(|v| (*v).to_string()).unwrap_or_default();
    let names = |tags: &[&str]| all(tags).into_iter().map(last_first).collect::<Vec<_>>().join("; ");
    let mut src = Source { kind: kind_of_ris(&first(&["TY"])).to_string(), ..Default::default() };
    src.author = names(&["AU", "A1"]);
    src.editor = names(&["ED", "A2"]);
    src.title = first(&["TI", "T1", "CT"]);
    src.journal = first(&["JO", "JF", "T2", "BT", "JA"]);
    let date = or(first(&["DA"]), || first(&["PY", "Y1"]));
    src.year = or(year_of(&first(&["PY", "Y1"])), || year_of(&date));
    let mut parts = date.split('/');
    let _ = parts.next();
    src.month = parts.next().filter(|m| !m.is_empty()).map(month_name).unwrap_or_default();
    src.day = parts.next().map(|d| d.trim().to_string()).unwrap_or_default();
    src.volume = first(&["VL"]);
    src.issue = first(&["IS"]);
    src.pages = match (first(&["SP"]), first(&["EP"])) {
        (a, b) if !a.is_empty() && !b.is_empty() => format!("{a}\u{2013}{b}"),
        (a, _) => a,
    };
    src.publisher = first(&["PB"]);
    src.city = first(&["CY"]);
    src.edition = first(&["ET"]);
    src.url = first(&["UR", "L1"]);
    src.doi = bare_doi(&first(&["DO", "DOI"]));
    src
}

#[cfg(test)]
mod tests;
