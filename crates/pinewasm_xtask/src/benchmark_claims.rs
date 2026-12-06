//! Published speed figures, tied to data.
//!
//! `README.md` and `docs/benchmarks.md` print speed figures. Every such figure
//! has to be declared in the claims file, and this module finds them with one
//! pinned token grammar so that an undeclared figure cannot be added silently.

use crate::command::repo_root;
use crate::TaskResult;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(crate) const CLAIMS: &str = "benchmarks/claims/speed-claims-v1.json";
pub(crate) const DOCUMENTS: [&str; 2] = ["README.md", "docs/benchmarks.md"];

/// One speed figure found in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    /// The figure with any separator collapsed to one space, e.g. `15.3 seconds`.
    pub text: String,
    /// One-based line of the number.
    pub line: usize,
    pub section: String,
}

/// A Markdown document split into lines, with the enclosing section of every
/// line.
pub(crate) struct Document {
    /// Section title per line: the text of the nearest ATX heading above it
    /// that is outside a code fence, or "" before the first heading.
    pub sections: Vec<String>,
}

impl Document {
    pub(crate) fn parse(text: &str) -> Self {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut sections = Vec::with_capacity(lines.len());
        let mut section = String::new();
        let mut fence: Option<(char, usize)> = None;
        for line in lines {
            let trimmed = line.trim_end_matches('\r');
            let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
            let body = &trimmed[indent..];
            match fence {
                Some((marker, length)) => {
                    let run = body.chars().take_while(|c| *c == marker).count();
                    if indent <= 3
                        && run >= length
                        && body[run * marker.len_utf8()..].trim().is_empty()
                    {
                        fence = None;
                    }
                }
                None => {
                    let marker = body.chars().next().filter(|c| *c == '`' || *c == '~');
                    let run = marker.map_or(0, |m| body.chars().take_while(|c| *c == m).count());
                    if indent <= 3 && run >= 3 {
                        fence = marker.map(|m| (m, run));
                    } else if let Some(title) = heading(trimmed) {
                        section = title;
                    }
                }
            }
            sections.push(section.clone());
        }
        Self { sections }
    }
}

/// The title of a Markdown ATX heading line, if it is one.
fn heading(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let body = &line[indent..];
    let level = body.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &body[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let title = rest.trim();
    let title = title.trim_end_matches('#');
    Some(title.trim().to_owned())
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Units in match order: a longer unit is tried before its prefix. The flag
/// says whether the unit needs a separating space.
const UNITS: [(&str, bool); 5] = [
    ("milliseconds", false),
    ("ms", false),
    ("×", false),
    ("seconds", true),
    ("s", true),
];

/// Find every speed figure in a document.
///
/// Grammar: a number (`\d+(\.\d+)?`, not preceded by a word character, `.`
/// or `,`) followed by `×`, `ms` or `milliseconds` (space optional), or by
/// `s` or `seconds` (space required), with no word character after the unit.
/// A space is one run of spaces or tabs, or one line break with optional
/// spaces or tabs around it; a blank line ends a figure. Code fences and
/// tables are scanned like prose. A number whose unit appears only in a table
/// header is not a figure here.
pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let document = Document::parse(text);
    let mut line_starts = vec![0];
    line_starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    let line_of = |offset: usize| line_starts.partition_point(|start| *start <= offset) - 1;
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at + 1 < bytes.len() && bytes[at] == b'.' && bytes[at + 1].is_ascii_digit() {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
        }
        let preceded = text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| word_char(c) || c == '.' || c == ',');
        if preceded {
            continue;
        }
        let number = &text[start..at];
        let (spaced, unit_at) = separator(text, at);
        let rest = &text[unit_at..];
        for (unit, needs_space) in UNITS {
            if (needs_space && !spaced) || !rest.starts_with(unit) {
                continue;
            }
            if rest[unit.len()..].chars().next().is_some_and(word_char) {
                continue;
            }
            let line = line_of(start);
            found.push(Token {
                text: if spaced {
                    format!("{number} {unit}")
                } else {
                    format!("{number}{unit}")
                },
                line: line + 1,
                section: document.sections[line].clone(),
            });
            break;
        }
    }
    found
}

/// Skip the separator after a number: spaces or tabs, and at most one line
/// break that does not start a blank line. Returns whether any separator was
/// present and the offset after it.
fn separator(text: &str, from: usize) -> (bool, usize) {
    let bytes = text.as_bytes();
    let blanks = |mut at: usize| {
        while at < bytes.len() && (bytes[at] == b' ' || bytes[at] == b'\t') {
            at += 1;
        }
        at
    };
    let mut at = blanks(from);
    let mut newline = at;
    if newline < bytes.len() && bytes[newline] == b'\r' {
        newline += 1;
    }
    if newline < bytes.len() && bytes[newline] == b'\n' {
        let next = blanks(newline + 1);
        let blank_line = next >= bytes.len() || bytes[next] == b'\n' || bytes[next] == b'\r';
        if blank_line {
            return (at > from, at);
        }
        at = next;
    }
    (at > from, at)
}

/// The figures each claim declares, as `(file, section) -> texts`.
fn declared_tokens(claims: &Value) -> TaskResult<BTreeMap<(String, String), Vec<String>>> {
    let mut declared: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for claim in claims["claims"]
        .as_array()
        .ok_or("claims must be an array")?
    {
        if claim["kind"] == "recomputed-label" {
            continue;
        }
        let text = claim["text"].as_str().ok_or("claim text missing")?;
        for location in claim["locations"]
            .as_array()
            .ok_or("claim locations missing")?
        {
            let file = location["file"].as_str().ok_or("location file missing")?;
            let section = location["section"]
                .as_str()
                .ok_or("location section missing")?;
            let count = location["count"].as_u64().ok_or("location count missing")?;
            let entry = declared
                .entry((file.to_owned(), section.to_owned()))
                .or_default();
            for _ in 0..count {
                entry.push(text.to_owned());
            }
        }
    }
    for texts in declared.values_mut() {
        texts.sort();
    }
    Ok(declared)
}

/// Compare the figures found in each (file, section) with the declared ones,
/// as multisets.
fn scan_failures(claims: &Value, documents: &BTreeMap<String, String>) -> TaskResult<Vec<String>> {
    let declared = declared_tokens(claims)?;
    let mut found: BTreeMap<(String, String), Vec<Token>> = BTreeMap::new();
    for (file, text) in documents {
        for token in tokens(text) {
            found
                .entry((file.clone(), token.section.clone()))
                .or_default()
                .push(token);
        }
    }
    let mut failures = Vec::new();
    let keys: std::collections::BTreeSet<_> = declared.keys().chain(found.keys()).collect();
    for key in keys {
        let mut expected = declared.get(key).cloned().unwrap_or_default();
        for token in found.get(key).map(Vec::as_slice).unwrap_or_default() {
            if let Some(index) = expected.iter().position(|text| *text == token.text) {
                expected.remove(index);
            } else {
                failures.push(format!(
                    "{}:{} ({}): undeclared speed figure `{}`",
                    key.0, token.line, key.1, token.text
                ));
            }
        }
        for missing in expected {
            failures.push(format!(
                "{} ({}): declared figure `{missing}` was not found",
                key.0, key.1
            ));
        }
    }
    Ok(failures)
}

fn read_documents(root: &Path) -> TaskResult<BTreeMap<String, String>> {
    DOCUMENTS
        .iter()
        .map(|file| {
            fs::read_to_string(root.join(file))
                .map(|text| ((*file).to_owned(), text))
                .map_err(|error| format!("cannot read {file}: {error}"))
        })
        .collect()
}

fn read_claims(root: &Path) -> TaskResult<Value> {
    let path = root.join(CLAIMS);
    let bytes = fs::read(&path).map_err(|error| format!("cannot read {CLAIMS}: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid {CLAIMS}: {error}"))
}

/// Every speed figure in the documents must be declared in the claims file.
fn check_tokens(root: &Path) -> TaskResult {
    let documents = read_documents(root)?;
    let failures = match read_claims(root) {
        Ok(claims) => scan_failures(&claims, &documents)?,
        Err(error) => {
            let mut failures = vec![error];
            for (file, text) in &documents {
                for token in tokens(text) {
                    failures.push(format!(
                        "{file}:{} ({}): undeclared speed figure `{}`",
                        token.line, token.section, token.text
                    ));
                }
            }
            failures
        }
    };
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} published speed-figure problem(s):\n  {}",
            failures.len(),
            failures.join("\n  ")
        ))
    }
}

pub(crate) fn run(args: &[String]) -> TaskResult {
    if !args.is_empty() {
        return Err("usage: cargo xtask benchmark-claims".into());
    }
    check_tokens(&repo_root()?)?;
    println!("Every speed figure in the README and benchmark report is declared.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_speed_figures_are_tied_to_data() {
        let root = repo_root().unwrap();
        if let Err(error) = check_tokens(&root) {
            panic!("{error}");
        }
    }
}
