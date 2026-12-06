//! Published speed figures, tied to data.
//!
//! `README.md` and `docs/benchmarks.md` print speed figures. Every such figure
//! is declared in `benchmarks/claims/speed-claims-v1.json`. Figures with
//! samples in that file are recomputed from them, the cross-engine table is
//! rendered and compared, and figures without samples here must sit beside a
//! fixed sentence that says they cannot be checked. Each figure outside the
//! table is tied to its baseline and meaning by an anchored phrase. A pinned
//! token grammar (see [`tokens`]) finds the figures it knows how to read in
//! those two documents, so an undeclared one in a detected form fails. Other
//! documents, spelled-out numbers, units outside the grammar, and table
//! columns whose unit is only in the header are not scanned.
//!
//! The check shows that the printed figures follow from the stored samples.
//! It cannot show that the samples match the original measurement.
//!
//! The claims file may also declare one PineWASM-only subject-tier bundle, an
//! exploratory record that is not a performance claim. Its contents are
//! checked everywhere; its recorded revision only where git history has it.

use crate::benchmark_run::{archive_contents, generated, median, read, write};
use crate::command::{git_is_ancestor, output_allow_failure, repo_root, sha256};
use crate::TaskResult;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::Path;
use std::process::Command;

pub(crate) const CLAIMS: &str = "benchmarks/claims/speed-claims-v1.json";
/// The scanned documents.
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

/// A Markdown document split into lines, with the enclosing section and the
/// code-fence state of every line.
pub(crate) struct Document {
    pub lines: Vec<String>,
    /// Section title per line: the text of the nearest ATX heading above it
    /// that is outside a code fence, or "" before the first heading. A `#`
    /// line inside a fence never opens a section.
    pub sections: Vec<String>,
    /// Whether the line belongs to a code fence, markers included.
    pub fenced: Vec<bool>,
}

impl Document {
    pub(crate) fn parse(text: &str) -> Self {
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| line.trim_end_matches('\r').to_owned())
            .collect();
        let mut sections = Vec::with_capacity(lines.len());
        let mut fenced = Vec::with_capacity(lines.len());
        let mut section = String::new();
        let mut fence: Option<(char, usize)> = None;
        for trimmed in &lines {
            let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
            let body = &trimmed[indent..];
            match fence {
                Some((marker, length)) => {
                    fenced.push(true);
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
                    fenced.push(indent <= 3 && run >= 3);
                    if indent <= 3 && run >= 3 {
                        fence = marker.map(|m| (m, run));
                    } else if let Some(title) = heading(trimmed) {
                        section = title;
                    }
                }
            }
            sections.push(section.clone());
        }
        Self {
            lines,
            sections,
            fenced,
        }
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

/// Whether a unit may, must, or must not be separated from its number.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spacing {
    Optional,
    Required,
    Forbidden,
}

/// Units in match order: a longer unit is tried before its prefix. A space
/// inside a unit matches one run of spaces, tabs or no-break spaces.
const UNITS: [(&str, Spacing); 27] = [
    ("times faster", Spacing::Required),
    ("times slower", Spacing::Required),
    ("times quicker", Spacing::Required),
    ("times as fast", Spacing::Required),
    ("% faster", Spacing::Forbidden),
    ("% slower", Spacing::Forbidden),
    ("% quicker", Spacing::Forbidden),
    ("-fold", Spacing::Forbidden),
    ("milliseconds", Spacing::Optional),
    ("microseconds", Spacing::Optional),
    ("nanoseconds", Spacing::Optional),
    ("ms", Spacing::Optional),
    ("µs", Spacing::Optional),
    ("μs", Spacing::Optional),
    ("us", Spacing::Forbidden),
    ("ns", Spacing::Optional),
    ("×", Spacing::Optional),
    ("&times;", Spacing::Optional),
    ("x", Spacing::Forbidden),
    ("X", Spacing::Forbidden),
    ("seconds", Spacing::Required),
    ("secs", Spacing::Optional),
    ("sec", Spacing::Optional),
    ("minutes", Spacing::Optional),
    ("mins", Spacing::Optional),
    ("min", Spacing::Optional),
    ("s", Spacing::Required),
];

/// Emphasis markers allowed between a number and its unit, as in `**40**×`.
const EMPHASIS: [&str; 4] = ["**", "__", "*", "_"];

/// Inline space: a space, a tab, a no-break space or a narrow no-break space.
fn inline_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{a0}' | '\u{202f}')
}

/// Length of a run of inline spaces (and `&nbsp;` entities) at the start.
fn inline_spaces(text: &str) -> usize {
    let mut at = 0;
    loop {
        if let Some(c) = text[at..].chars().next().filter(|c| inline_space(*c)) {
            at += c.len_utf8();
        } else if text[at..].starts_with("&nbsp;") {
            at += "&nbsp;".len();
        } else {
            return at;
        }
    }
}

/// Match `unit` at the start of `text`, letting each space in the unit match
/// a run of inline spaces. Returns the matched length.
fn match_unit(text: &str, unit: &str) -> Option<usize> {
    let mut at = 0;
    for (index, word) in unit.split(' ').enumerate() {
        if index > 0 {
            let run = inline_spaces(&text[at..]);
            if run == 0 {
                return None;
            }
            at += run;
        }
        if !text[at..].starts_with(word) {
            return None;
        }
        at += word.len();
    }
    Some(at)
}

/// End of a number at `start`: digits, optional comma groups of exactly
/// three digits, then an optional fraction.
fn number_end(bytes: &[u8], start: usize) -> usize {
    let digits = |mut at: usize| {
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        at
    };
    let mut at = digits(start);
    if at - start <= 3 {
        while bytes.get(at) == Some(&b',') && digits(at + 1) == at + 4 {
            at += 4;
        }
    }
    if bytes.get(at) == Some(&b'.') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
        at = digits(at + 1);
    }
    at
}

/// Find every speed figure in a document.
///
/// A figure is a number (`1`, `1.5`, `1,234` or `1,234.5`, not preceded by a
/// word character, `.`, `,` or `^`), optionally followed by Markdown emphasis
/// markers, then a unit from [`UNITS`]. Ratios: `×`, `&times;`, `x` or `X`
/// (no space), `-fold`, `N times faster|slower|quicker|as fast`, and
/// `N% faster|slower|quicker`. Durations: `ns`, `µs`, `ms`, `sec`, `min`,
/// `minutes` and their long forms (space optional), `us` (no space, so the
/// word "us" is not a unit), and `s` or `seconds` (space required, so
/// `1990s` is not a figure). A space is a run
/// of spaces, tabs, no-break spaces or `&nbsp;`, or one line break with such
/// spaces around it; a blank line ends a figure. No word character may follow
/// the unit. Code fences and tables are scanned like prose. Not detected: a
/// number whose unit is only in a table header, spelled-out numbers, and
/// units outside this list.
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
        at = number_end(bytes, start);
        let preceded = text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| word_char(c) || matches!(c, '.' | ',' | '^'));
        if preceded {
            continue;
        }
        let number = &text[start..at];
        let emphasis = EMPHASIS
            .iter()
            .find(|marker| text[at..].starts_with(**marker))
            .map_or("", |marker| *marker);
        let (spaced, unit_at) = separator(text, at + emphasis.len());
        let rest = &text[unit_at..];
        for (unit, spacing) in UNITS {
            let allowed = match spacing {
                Spacing::Optional => true,
                Spacing::Required => spaced,
                Spacing::Forbidden => !spaced,
            };
            let Some(length) = match_unit(rest, unit).filter(|_| allowed) else {
                continue;
            };
            if rest[length..].chars().next().is_some_and(word_char) {
                continue;
            }
            let line = line_of(start);
            found.push(Token {
                text: format!("{number}{emphasis}{}{unit}", if spaced { " " } else { "" }),
                line: line + 1,
                section: document.sections[line].clone(),
            });
            break;
        }
    }
    found
}

/// Skip the separator after a number: inline spaces, and at most one line
/// break that does not start a blank line. Returns whether any separator was
/// present and the offset after it.
fn separator(text: &str, from: usize) -> (bool, usize) {
    let bytes = text.as_bytes();
    let mut at = from + inline_spaces(&text[from..]);
    let mut newline = at;
    if bytes.get(newline) == Some(&b'\r') {
        newline += 1;
    }
    if bytes.get(newline) == Some(&b'\n') {
        let next = newline + 1 + inline_spaces(&text[newline + 1..]);
        let blank_line = matches!(bytes.get(next), None | Some(b'\n' | b'\r'));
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
            let count = location["count"]
                .as_u64()
                .filter(|count| *count <= MAX_LOCATION_COUNT)
                .ok_or("location count missing or above the cap")?;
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

/// Digest of the canonical serialization of the claims file's `samples`.
///
/// This is a tripwire against an accidental sample edit, not a guard: an
/// edit that changes the samples, this digest, the claims and the prose
/// together passes.
pub(crate) const SAMPLES_SHA256: &str =
    "96ad6e55813a2add4b3021dff857c08fceecf23219cdb93b38348a8c6ea3876f";

/// Rejected when the scaled value sits this close to a rounding tie.
const TIE_TOLERANCE: f64 = 1e-9;

/// Project caps for a committed subject-tier bundle, below the repository's
/// general 16 MiB limit for compressed benchmark data.
const BUNDLE_COMPRESSED_CAP: usize = 6 * 1024 * 1024;
const BUNDLE_EXPANDED_CAP: usize = 12 * 1024 * 1024;
const RESULTS_DIR: &str = "benchmarks/results";
const USER_PATH_MARKERS: [&str; 5] = ["/Users/", "/home/", "/root/", "C:\\", "\\Users\\"];

/// Settings for one check run.
pub(crate) struct Options {
    /// Fail when the bundle's recorded revision is absent or its sources
    /// drifted since.
    pub require_current: bool,
    pub samples_sha256: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            require_current: false,
            samples_sha256: SAMPLES_SHA256.to_owned(),
        }
    }
}

/// Canonical JSON: object keys sorted, no whitespace, numbers in `serde_json`'s
/// shortest round-trip form.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub(crate) fn samples_digest(claims: &Value) -> String {
    let mut text = String::new();
    canonical(&claims["samples"], &mut text);
    sha256(text.as_bytes())
}

/// Geometric mean as `exp(mean(ln r))`, the formula of Python's
/// `statistics.geometric_mean`, which produced the published figures.
fn geometric_mean(values: &[f64]) -> f64 {
    (values.iter().map(|value| value.ln()).sum::<f64>() / values.len() as f64).exp()
}

/// Format with `decimals` digits, refusing a value whose rounding direction
/// would depend on the last bits of the binary value. With `y = x * 10^d`,
/// the value is ambiguous when `|y - floor(y) - 0.5| < 1e-9`.
fn fixed(value: f64, decimals: usize) -> TaskResult<String> {
    if !value.is_finite() {
        return Err(format!("recomputed value {value} is not finite"));
    }
    let scaled = value * 10_f64.powi(decimals as i32);
    if (scaled - scaled.floor() - 0.5).abs() < TIE_TOLERANCE {
        return Err(format!(
            "recomputed value {value} sits on a rounding tie at {decimals} decimals"
        ));
    }
    Ok(format!("{value:.decimals$}"))
}

/// The samples stored in the claims file.
struct Samples {
    subject: String,
    baselines: Vec<String>,
    workloads: Vec<String>,
    totals: BTreeMap<String, BTreeMap<String, Vec<f64>>>,
    corpus: Vec<(f64, f64)>,
}

fn string_list(value: &Value, what: &str) -> TaskResult<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| format!("{what} must be an array"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{what} must hold strings"))
        })
        .collect()
}

fn positive_list(value: &Value, what: &str) -> TaskResult<Vec<f64>> {
    value
        .as_array()
        .ok_or_else(|| format!("{what} must be an array"))?
        .iter()
        .map(|item| {
            item.as_f64()
                .filter(|number| number.is_finite() && *number > 0.0)
                .ok_or_else(|| format!("{what} must hold positive numbers"))
        })
        .collect()
}

impl Samples {
    fn parse(samples: &Value) -> TaskResult<Self> {
        let cross = &samples["cross_engine"];
        let subject = cross["subject"]
            .as_str()
            .ok_or("cross_engine.subject missing")?
            .to_owned();
        let baselines = string_list(&cross["baselines"], "cross_engine.baselines")?;
        let workloads = string_list(&cross["workloads"], "cross_engine.workloads")?;
        let distinct = |names: &[String]| {
            names
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == names.len()
        };
        if !distinct(&workloads) || !distinct(&baselines) || baselines.contains(&subject) {
            return Err("cross_engine workloads and engines must be distinct".into());
        }
        if baselines.is_empty() || workloads.is_empty() {
            return Err("cross_engine needs at least one baseline and workload".into());
        }
        let table = cross["totals_ms"]
            .as_object()
            .ok_or("cross_engine.totals_ms missing")?;
        if table.len() != workloads.len() {
            return Err("cross_engine.totals_ms must hold exactly the declared workloads".into());
        }
        let mut totals = BTreeMap::new();
        for workload in &workloads {
            let row = table
                .get(workload.as_str())
                .and_then(Value::as_object)
                .ok_or_else(|| format!("cross_engine.totals_ms.{workload} missing"))?;
            if row.len() != baselines.len() + 1 {
                return Err(format!(
                    "cross_engine.totals_ms.{workload} must hold exactly the declared engines"
                ));
            }
            let mut engines = BTreeMap::new();
            let mut length = None;
            for engine in std::iter::once(&subject).chain(&baselines) {
                let xs = positive_list(
                    row.get(engine.as_str()).unwrap_or(&Value::Null),
                    &format!("cross_engine.totals_ms.{workload}.{engine}"),
                )?;
                if xs.is_empty() || length.is_some_and(|n| n != xs.len()) {
                    return Err(format!(
                        "cross_engine.totals_ms.{workload} needs equal, non-empty paired repetitions"
                    ));
                }
                length = Some(xs.len());
                engines.insert(engine.clone(), xs);
            }
            totals.insert(workload.clone(), engines);
        }
        let mut corpus = Vec::new();
        for pair in samples["generated_strategy"]["medians_ms"]
            .as_array()
            .ok_or("generated_strategy.medians_ms missing")?
        {
            let pair = positive_list(pair, "generated_strategy.medians_ms entry")?;
            let [subject_ms, baseline_ms] = pair[..] else {
                return Err("generated_strategy.medians_ms entries are pairs".into());
            };
            corpus.push((subject_ms, baseline_ms));
        }
        if corpus.is_empty() {
            return Err("generated_strategy.medians_ms is empty".into());
        }
        Ok(Self {
            subject,
            baselines,
            workloads,
            totals,
            corpus,
        })
    }

    fn baseline(&self, derivation: &Value) -> TaskResult<String> {
        let baseline = derivation["baseline"]
            .as_str()
            .ok_or("derivation baseline missing")?;
        if self.baselines.iter().any(|known| known == baseline) {
            Ok(baseline.to_owned())
        } else {
            Err(format!("unknown baseline {baseline}"))
        }
    }

    /// Median over paired repetitions of baseline time / subject time.
    fn paired_ratio(&self, workload: &str, baseline: &str) -> f64 {
        let row = &self.totals[workload];
        let ratios: Vec<f64> = row[baseline]
            .iter()
            .zip(&row[&self.subject])
            .map(|(other, subject)| other / subject)
            .collect();
        median(&ratios)
    }

    /// The workload with the largest median paired ratio and that ratio.
    fn peak(&self, baseline: &str) -> TaskResult<(String, f64)> {
        let mut best: Option<(String, f64)> = None;
        let mut tied = false;
        for workload in &self.workloads {
            let ratio = self.paired_ratio(workload, baseline);
            match &best {
                Some((_, top)) if ratio == *top => tied = true,
                Some((_, top)) if ratio < *top => {}
                _ => {
                    best = Some((workload.clone(), ratio));
                    tied = false;
                }
            }
        }
        if tied {
            return Err(format!(
                "two workloads tie for the largest ratio against {baseline}"
            ));
        }
        best.ok_or_else(|| "no workloads".into())
    }

    fn corpus_peak(&self) -> TaskResult<(f64, f64)> {
        let ratio = |pair: &(f64, f64)| pair.1 / pair.0;
        let top = self.corpus.iter().map(ratio).fold(f64::MIN, f64::max);
        let mut peaks = self.corpus.iter().filter(|pair| ratio(pair) == top);
        let peak = *peaks.next().ok_or("no generated-strategy pairs")?;
        if peaks.next().is_some() {
            return Err("two generated-strategy pairs tie for the largest ratio".into());
        }
        Ok(peak)
    }

    /// The printed text a recomputed claim must carry.
    fn derive(&self, derivation: &Value) -> TaskResult<String> {
        let op = derivation["op"].as_str().ok_or("derivation op missing")?;
        match op {
            "cross_peak_ratio" => Ok(format!(
                "{}×",
                fixed(self.peak(&self.baseline(derivation)?)?.1, 1)?
            )),
            "cross_peak_workload" => Ok(self.peak(&self.baseline(derivation)?)?.0),
            "cross_geomean_ratio" => {
                let baseline = self.baseline(derivation)?;
                let ratios: Vec<f64> = self
                    .workloads
                    .iter()
                    .map(|workload| self.paired_ratio(workload, &baseline))
                    .collect();
                Ok(format!("{}×", fixed(geometric_mean(&ratios), 1)?))
            }
            "cross_table_cell" => {
                let (workload, engine) = (
                    derivation["workload"].as_str().unwrap_or_default(),
                    derivation["engine"].as_str().unwrap_or_default(),
                );
                Ok(format!("{} s", self.table_cell(workload, engine)?))
            }
            "corpus_geomean_ratio" => {
                let ratios: Vec<f64> = self.corpus.iter().map(|(s, b)| b / s).collect();
                Ok(format!("{}×", fixed(geometric_mean(&ratios), 1)?))
            }
            "corpus_peak_ratio" => {
                let (subject, baseline) = self.corpus_peak()?;
                Ok(format!("{}×", fixed(baseline / subject, 1)?))
            }
            "corpus_peak_member" => {
                let (subject, baseline) = self.corpus_peak()?;
                let value = match derivation["member"].as_str() {
                    Some("subject") => subject,
                    Some("baseline") => baseline,
                    other => return Err(format!("unknown corpus pair member {other:?}")),
                };
                Ok(format!("{} ms", fixed(value, 1)?))
            }
            other => Err(format!("unknown derivation op {other}")),
        }
    }

    /// Median time in seconds, three decimals.
    fn table_cell(&self, workload: &str, engine: &str) -> TaskResult<String> {
        let xs = self
            .totals
            .get(workload)
            .and_then(|row| row.get(engine))
            .ok_or_else(|| format!("no samples for {workload}/{engine}"))?;
        fixed(median(xs) / 1000.0, 3)
    }

    /// The cross-engine table as the report prints it.
    fn table(&self) -> TaskResult<Vec<String>> {
        let engines: Vec<&String> = std::iter::once(&self.subject)
            .chain(&self.baselines)
            .collect();
        let mut lines = vec![
            format!(
                "| Workload | {} |",
                engines
                    .iter()
                    .map(|e| e.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            format!("| --- |{}", " ---: |".repeat(engines.len())),
        ];
        for workload in &self.workloads {
            let mut label = workload.clone();
            if let Some(first) = label.get(..1) {
                label = format!("{}{}", first.to_uppercase(), &label[1..]);
            }
            let cells = engines
                .iter()
                .map(|engine| self.table_cell(workload, engine).map(|v| format!("{v} s")))
                .collect::<TaskResult<Vec<_>>>()?;
            lines.push(format!("| {label} | {} |", cells.join(" | ")));
        }
        Ok(lines)
    }
}

/// The paragraphs of one section outside code fences, each with every run of
/// whitespace, line breaks included, collapsed to one space. A blank line or
/// a fence ends a paragraph.
fn paragraphs(document: &Document, section: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for (index, line) in document.lines.iter().enumerate() {
        let inside = document.sections[index] == section && !document.fenced[index];
        if !inside || line.trim().is_empty() {
            if !current.trim().is_empty() {
                out.push(collapse(&current));
            }
            current.clear();
            continue;
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        out.push(collapse(&current));
    }
    out
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapse whitespace runs but keep a leading or trailing space, so a phrase
/// template's word boundaries survive.
fn collapse_keeping_edges(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// How many headings outside code fences carry this title.
fn section_count(document: &Document, section: &str) -> usize {
    document
        .lines
        .iter()
        .zip(&document.fenced)
        .filter(|(line, fenced)| !**fenced && heading(line).as_deref() == Some(section))
        .count()
}

#[cfg(test)]
fn section_exists(document: &Document, section: &str) -> bool {
    section_count(document, section) > 0
}

/// A declared section must exist exactly once, or figures could be
/// attributed to the wrong copy.
fn section_failure(
    parsed: &BTreeMap<&String, Document>,
    file: &str,
    section: &str,
) -> Option<String> {
    match parsed
        .get(&file.to_owned())
        .map(|document| section_count(document, section))
    {
        Some(1) => None,
        Some(0) | None => Some(format!("no section `{section}` in `{file}`")),
        Some(count) => Some(format!(
            "section `{section}` occurs {count} times in `{file}`; declared sections must be unique"
        )),
    }
}

/// Largest `count` a location may declare.
const MAX_LOCATION_COUNT: u64 = 100;

/// Placeholders in an anchored phrase: `{claim.id}`.
fn phrase_ids(template: &str) -> Vec<String> {
    regex::Regex::new(r"\{([a-z0-9_.]+)\}")
        .map(|pattern| {
            pattern
                .captures_iter(template)
                .map(|captures| captures[1].to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Check the anchored phrases that tie each figure to its baseline and
/// meaning, and that every non-table figure location is anchored.
fn phrase_failures(
    claims: &Value,
    entries: &[Value],
    parsed: &BTreeMap<&String, Document>,
) -> Vec<String> {
    let mut failures = Vec::new();
    let texts: BTreeMap<&str, &str> = entries
        .iter()
        .filter(|claim| claim["kind"] != "recomputed-label")
        .filter_map(|claim| Some((claim["id"].as_str()?, claim["text"].as_str()?)))
        .collect();
    let mut anchored: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    let Some(phrases) = claims["phrases"].as_array() else {
        failures.push(format!("{CLAIMS}: phrases must be an array"));
        return failures;
    };
    for phrase in phrases {
        let file = phrase["file"].as_str().unwrap_or_default();
        let section = phrase["section"].as_str().unwrap_or_default();
        let template = phrase["text"].as_str().unwrap_or_default();
        let ids = phrase_ids(template);
        if ids.is_empty() {
            failures.push(format!("phrase `{template}` names no claim"));
            continue;
        }
        if let Some(failure) = section_failure(parsed, file, section) {
            failures.push(format!("phrase `{template}`: {failure}"));
            continue;
        }
        let mut rendered = template.to_owned();
        let mut known = true;
        for id in &ids {
            match texts.get(id.as_str()) {
                Some(text) => rendered = rendered.replace(&format!("{{{id}}}"), text),
                None => {
                    failures.push(format!("phrase `{template}` names unknown claim `{id}`"));
                    known = false;
                }
            }
            *anchored
                .entry((id.clone(), file.to_owned(), section.to_owned()))
                .or_default() += 1;
        }
        if !known {
            continue;
        }
        let rendered = collapse_keeping_edges(&rendered);
        let rendered = rendered.trim();
        let present = parsed.get(&file.to_owned()).is_some_and(|document| {
            paragraphs(document, section)
                .iter()
                .any(|paragraph| paragraph.contains(rendered))
        });
        if !present {
            failures.push(format!(
                "{file} ({section}): anchored phrase not found: `{rendered}`"
            ));
        }
    }
    for claim in entries {
        let id = claim["id"].as_str().unwrap_or_default();
        if claim["kind"] == "recomputed-label" || claim["derivation"]["op"] == "cross_table_cell" {
            continue;
        }
        for location in claim["locations"].as_array().into_iter().flatten() {
            let file = location["file"].as_str().unwrap_or_default();
            let section = location["section"].as_str().unwrap_or_default();
            let count = location["count"].as_u64().unwrap_or_default();
            let have = anchored
                .get(&(id.to_owned(), file.to_owned(), section.to_owned()))
                .copied()
                .unwrap_or_default();
            if have < count {
                failures.push(format!(
                    "{id}: {file} ({section}) declares {count} location(s) but only {have} \
                     anchored phrase(s) name it"
                ));
            }
        }
    }
    failures
}

/// Labels found for an anchored `{label}` phrase in a section.
fn phrase_labels(document: &Document, section: &str, template: &str) -> TaskResult<Vec<String>> {
    let (before, after) = template
        .split_once("{label}")
        .ok_or_else(|| format!("phrase `{template}` has no {{label}} placeholder"))?;
    let pattern = format!(
        "{}([A-Za-z0-9_-]+){}",
        regex::escape(&collapse_keeping_edges(before)),
        regex::escape(&collapse_keeping_edges(after))
    );
    let pattern = regex::Regex::new(&pattern).map_err(|error| error.to_string())?;
    Ok(paragraphs(document, section)
        .iter()
        .flat_map(|paragraph| {
            pattern
                .captures_iter(paragraph)
                .map(|captures| captures[1].to_owned())
                .collect::<Vec<_>>()
        })
        .collect())
}

/// Every check that reads only the claims file and the two documents.
pub(crate) fn document_failures(
    claims: &Value,
    documents: &BTreeMap<String, String>,
    samples_sha256: &str,
) -> Vec<String> {
    let mut failures = Vec::new();
    if claims["schema_version"] != 1 {
        failures.push(format!("{CLAIMS}: schema_version must be 1"));
        return failures;
    }
    let digest = samples_digest(claims);
    if digest != samples_sha256 {
        failures.push(format!(
            "{CLAIMS}: samples changed (digest {digest}, pinned {samples_sha256}); a sample edit \
             must update the pinned digest and every derived figure together"
        ));
    }
    let samples = match Samples::parse(&claims["samples"]) {
        Ok(samples) => samples,
        Err(error) => {
            failures.push(format!("{CLAIMS}: {error}"));
            return failures;
        }
    };
    let parsed: BTreeMap<&String, Document> = documents
        .iter()
        .map(|(file, text)| (file, Document::parse(text)))
        .collect();
    let sentence = claims["not_checkable_sentence"]
        .as_str()
        .map(collapse)
        .unwrap_or_default();
    if sentence.is_empty() {
        failures.push(format!("{CLAIMS}: not_checkable_sentence missing"));
    }
    let Some(entries) = claims["claims"].as_array() else {
        failures.push(format!("{CLAIMS}: claims must be an array"));
        return failures;
    };
    let mut ids = std::collections::BTreeSet::new();
    let mut labels = BTreeMap::new();
    for claim in entries {
        let id = claim["id"].as_str().unwrap_or_default();
        if id.is_empty() || !ids.insert(id) {
            failures.push(format!("{CLAIMS}: claim id `{id}` is missing or repeated"));
        }
        let text = claim["text"].as_str().unwrap_or_default();
        let kind = claim["kind"].as_str().unwrap_or_default();
        let locations = claim["locations"].as_array().cloned().unwrap_or_default();
        if locations.is_empty() {
            failures.push(format!("{id}: no locations"));
        }
        for location in &locations {
            let file = location["file"].as_str().unwrap_or_default();
            let section = location["section"].as_str().unwrap_or_default();
            if let Some(failure) = section_failure(&parsed, file, section) {
                failures.push(format!("{id}: {failure}"));
            }
            if kind != "recomputed-label"
                && !location["count"]
                    .as_u64()
                    .is_some_and(|count| (1..=MAX_LOCATION_COUNT).contains(&count))
            {
                failures.push(format!(
                    "{id}: {file} ({section}) count must be between 1 and {MAX_LOCATION_COUNT}"
                ));
            }
        }
        match kind {
            "recomputed" | "recomputed-label" => match samples.derive(&claim["derivation"]) {
                Ok(derived) if derived == text => {}
                Ok(derived) => failures.push(format!(
                    "{id}: printed `{text}` but the samples give `{derived}`"
                )),
                Err(error) => failures.push(format!("{id}: {error}")),
            },
            "recorded-external" => {
                if !claim["derivation"].is_null() {
                    failures.push(format!("{id}: a recorded-external claim has no derivation"));
                }
                for location in &locations {
                    let file = location["file"].as_str().unwrap_or_default();
                    let section = location["section"].as_str().unwrap_or_default();
                    let stated = parsed.get(&file.to_owned()).is_some_and(|document| {
                        paragraphs(document, section)
                            .iter()
                            .any(|paragraph| paragraph.contains(&sentence))
                    });
                    if !stated {
                        failures.push(format!(
                            "{id}: {file} ({section}) prints a figure with no samples here but \
                             lacks the not-checkable sentence"
                        ));
                    }
                }
            }
            other => failures.push(format!("{id}: unknown kind `{other}`")),
        }
        if kind == "recomputed-label" {
            // Phrases are held to the label the samples give, so a sample
            // edit that moves the largest ratio fails at each phrase too.
            let expected = samples
                .derive(&claim["derivation"])
                .unwrap_or_else(|_| text.to_owned());
            labels.insert(id, expected.clone());
            for location in &locations {
                let file = location["file"].as_str().unwrap_or_default();
                let section = location["section"].as_str().unwrap_or_default();
                let template = location["phrase"].as_str().unwrap_or_default();
                let Some(document) = parsed.get(&file.to_owned()) else {
                    continue;
                };
                match phrase_labels(document, section, template) {
                    Ok(found) if found.is_empty() => failures.push(format!(
                        "{id}: phrase `{template}` is missing from {file} ({section})"
                    )),
                    Ok(found) => {
                        for label in found.iter().filter(|label| **label != expected) {
                            failures.push(format!(
                                "{id}: {file} ({section}) names `{label}` but the samples give `{expected}`"
                            ));
                        }
                    }
                    Err(error) => failures.push(format!("{id}: {error}")),
                }
            }
        }
    }
    let distinct: std::collections::BTreeSet<_> = labels.values().collect();
    if distinct.len() > 1 {
        failures.push(format!(
            "the largest-ratio workload differs across baselines ({labels:?}), so a sentence \
             naming one workload for all baselines is false"
        ));
    }
    failures.extend(phrase_failures(claims, entries, &parsed));
    match scan_failures(claims, documents) {
        Ok(found) => failures.extend(found),
        Err(error) => failures.push(format!("{CLAIMS}: {error}")),
    }
    let table_file = claims["table"]["file"].as_str().unwrap_or_default();
    let table_section = claims["table"]["section"].as_str().unwrap_or_default();
    if let Some(failure) = section_failure(&parsed, table_file, table_section) {
        failures.push(format!("cross-engine table: {failure}"));
    }
    match (samples.table(), parsed.get(&table_file.to_owned())) {
        (Ok(rendered), Some(document)) => {
            let found = document
                .lines
                .windows(rendered.len())
                .enumerate()
                .any(|(at, window)| {
                    document.sections[at] == table_section
                        && !document.fenced[at]
                        && window == rendered
                });
            if !found {
                failures.push(format!(
                    "{table_file} ({table_section}): the cross-engine table differs from the table \
                     rendered from the samples:\n{}",
                    rendered.join("\n")
                ));
            }
        }
        (Err(error), _) => failures.push(format!("cross-engine table: {error}")),
        (_, None) => failures.push(format!(
            "cross-engine table file `{table_file}` is not checked"
        )),
    }
    failures
}

/// The recorded subject build must stay absent: the claims say so.
fn subject_failures(root: &Path, claims: &Value) -> Vec<String> {
    let subject = &claims["subject"];
    let mut failures = Vec::new();
    if subject["present_in_this_repository"] != false {
        failures.push(format!(
            "{CLAIMS}: the measured subject is declared present; revise the claims"
        ));
    }
    let Some(revision) = subject["revision"]
        .as_str()
        .filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        failures.push(format!("{CLAIMS}: subject revision missing"));
        return failures;
    };
    let resolved = output_allow_failure(Command::new("git").arg("-C").arg(root).args([
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{revision}^{{commit}}"),
    ]));
    if resolved.is_ok_and(|result| result.status.success()) {
        failures.push(format!(
            "subject revision {revision} now resolves to a commit in this repository; revise the \
             claims file and the documents, which say that build is not here"
        ));
    }
    failures
}

fn git_succeeds(root: &Path, args: &[&str]) -> bool {
    output_allow_failure(Command::new("git").arg("-C").arg(root).args(args))
        .is_ok_and(|result| result.status.success())
}

fn files_under(directory: &Path, prefix: &str, out: &mut Vec<String>) -> TaskResult {
    let Ok(entries) = fs::read_dir(directory) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = format!("{prefix}/{name}");
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            files_under(&entry.path(), &relative, out)?;
        } else {
            out.push(relative);
        }
    }
    Ok(())
}

fn strings_in(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| strings_in(item, out)),
        Value::Object(map) => {
            for (key, item) in map {
                out.push(key.clone());
                strings_in(item, out);
            }
        }
        _ => {}
    }
}

fn host_os_is_normalized(os: &str) -> bool {
    regex::Regex::new(r"^(Darwin|Linux) [0-9][^ ]* [A-Za-z0-9_]+$")
        .is_ok_and(|pattern| pattern.is_match(os))
}

/// Check the declared subject-tier bundle, or that none is present.
fn bundle_failures(
    root: &Path,
    claims: &Value,
    options: &Options,
    notes: &mut Vec<String>,
) -> Vec<String> {
    let mut failures = Vec::new();
    let mut present = Vec::new();
    if let Err(error) = files_under(&root.join(RESULTS_DIR), RESULTS_DIR, &mut present) {
        failures.push(error);
    }
    let declared = &claims["bundle"];
    if declared.is_null() {
        for file in present {
            failures.push(format!(
                "{file}: no bundle is declared in {CLAIMS}, so nothing may sit under {RESULTS_DIR}/"
            ));
        }
        notes.push("no bundle declared; bundle checks skipped".into());
        return failures;
    }
    let Some(path) = declared["path"].as_str().filter(|path| {
        path.starts_with(&format!("{RESULTS_DIR}/"))
            && path.ends_with(".json.gz")
            && !path.contains("..")
    }) else {
        failures.push(format!(
            "{CLAIMS}: bundle must be null or name a {RESULTS_DIR}/*.json.gz path"
        ));
        return failures;
    };
    for file in present.iter().filter(|file| *file != path) {
        failures.push(format!("{file}: not the declared bundle"));
    }
    let bytes = match fs::read(root.join(path)) {
        Ok(bytes) => bytes,
        Err(error) => {
            failures.push(format!("{path}: declared bundle cannot be read: {error}"));
            return failures;
        }
    };
    if bytes.len() > BUNDLE_COMPRESSED_CAP {
        failures.push(format!(
            "{path}: {} compressed bytes exceed the {BUNDLE_COMPRESSED_CAP}-byte cap",
            bytes.len()
        ));
        return failures;
    }
    let mut expanded = Vec::new();
    let read = flate2::read::GzDecoder::new(&bytes[..])
        .take(BUNDLE_EXPANDED_CAP as u64 + 1)
        .read_to_end(&mut expanded);
    if let Err(error) = read {
        failures.push(format!("{path}: {error}"));
        return failures;
    }
    if expanded.len() > BUNDLE_EXPANDED_CAP {
        failures.push(format!(
            "{path}: expanded size exceeds the {BUNDLE_EXPANDED_CAP}-byte cap"
        ));
        return failures;
    }
    let archive = match archive_contents(&bytes) {
        Ok(archive) => archive,
        Err(error) => {
            failures.push(format!("{path}: {error}"));
            return failures;
        }
    };
    let files = &archive["files"];
    let mut texts = Vec::new();
    strings_in(&archive, &mut texts);
    for marker in USER_PATH_MARKERS {
        if texts.iter().any(|text| text.contains(marker)) {
            failures.push(format!("{path}: contains a user path (`{marker}`)"));
        }
    }
    let before = &files["environment-before.json"];
    let after = &files["environment-after.json"];
    for (name, snapshot) in [("before", before), ("after", after)] {
        let os = snapshot["os"].as_str().unwrap_or_default();
        if !host_os_is_normalized(os) {
            failures.push(format!(
                "{path}: environment-{name} os is not `<system> <release> <machine>`; run \
                 `cargo xtask benchmark-claims normalize-host` on the measuring host"
            ));
        }
        if !snapshot["power"]
            .as_str()
            .is_some_and(|power| power.starts_with("declared: "))
        {
            failures.push(format!(
                "{path}: environment-{name} power mode was not declared through \
                 PINEWASM_BENCHMARK_POWER_MODE"
            ));
        }
        if snapshot["dirty"] != "" {
            failures.push(format!("{path}: environment-{name} records a dirty tree"));
        }
    }
    if files["manifest.json"]["status"] != "exploratory-not-accepted" {
        failures.push(format!(
            "{path}: the bundle manifest status must stay exploratory-not-accepted"
        ));
    }
    let Some(recorded) = before["sha256"].as_object() else {
        failures.push(format!("{path}: recorded source hashes missing"));
        return failures;
    };
    if before["sha256"] != after["sha256"] || before["runner_commit"] != after["runner_commit"] {
        failures.push(format!(
            "{path}: environment snapshots disagree on sources or revision"
        ));
    }
    let mut sources = Vec::new();
    for (key, digest) in recorded {
        let digest = digest.as_str().unwrap_or_default();
        if key == "subject_binary" {
            notes.push("subject_binary: not checked (platform-specific build)".into());
        } else if let Some(stem) = key
            .strip_prefix("benchmark-data/")
            .and_then(|name| name.strip_suffix(".json"))
        {
            let archived = &files[format!("inputs/{stem}.json")];
            let archived_digest = serde_json::to_vec(archived)
                .map(|bytes| sha256(&bytes))
                .unwrap_or_default();
            if archived.is_null() || archived_digest != digest {
                failures.push(format!(
                    "{path}: archived inputs/{stem}.json does not match the recorded {key}"
                ));
            }
            match stem.parse::<usize>() {
                Ok(bars) if (50..=100_000).contains(&bars) => {
                    let regenerated = serde_json::to_vec(&generated(bars))
                        .map(|bytes| sha256(&bytes))
                        .unwrap_or_default();
                    notes.push(if regenerated == digest {
                        format!("{key}: regenerated input matches")
                    } else {
                        format!(
                            "{key}: regeneration differs on this platform (libm); not a failure"
                        )
                    });
                }
                _ => failures.push(format!("{path}: unexpected recorded input {key}")),
            }
        } else {
            sources.push((key.clone(), digest.to_owned()));
        }
    }
    let revision = before["runner_commit"].as_str().unwrap_or_default();
    if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        failures.push(format!("{path}: recorded revision is not a full commit id"));
        return failures;
    }
    if !git_succeeds(root, &["cat-file", "-e", &format!("{revision}^{{commit}}")]) {
        let shallow = crate::command::git(root, &["rev-parse", "--is-shallow-repository"])
            .is_ok_and(|text| text.trim() == "true");
        if options.require_current {
            failures.push(format!(
                "{path}: recorded revision {revision} is not available and --require-current needs it"
            ));
        } else if shallow {
            notes.push(format!(
                "revision {revision} not verified: shallow clone (ancestry, source hashes at the \
                 revision, compiler version and drift were not checked)"
            ));
        } else {
            failures.push(format!(
                "{path}: recorded revision {revision} is not in this full clone"
            ));
        }
        return failures;
    }
    match git_is_ancestor(root, revision, "HEAD") {
        Ok(true) => {}
        Ok(false) => failures.push(format!(
            "{path}: recorded revision {revision} is not an ancestor of HEAD"
        )),
        Err(error) => failures.push(format!("{path}: {error}")),
    }
    let blob_digest = |commit: &str, file: &str| {
        crate::command::output_allow_failure(
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["show", &format!("{commit}:{file}")]),
        )
        .ok()
        .filter(|result| result.status.success())
        .map(|result| sha256(&result.stdout))
    };
    let mut drifted = Vec::new();
    for (file, digest) in &sources {
        if blob_digest(revision, file).as_deref() != Some(digest.as_str()) {
            failures.push(format!(
                "{path}: recorded hash of {file} differs from {file} at {revision}"
            ));
        }
        if blob_digest("HEAD", file).as_deref() != Some(digest.as_str()) {
            drifted.push(file.clone());
        }
    }
    match crate::command::git(
        root,
        &[
            "show",
            &format!("{revision}:crates/pinewasm_compiler/VERSION"),
        ],
    ) {
        Ok(version) => notes.push(format!(
            "compiler version at {revision}: {}",
            version.trim()
        )),
        Err(error) => failures.push(format!(
            "{path}: no compiler version at {revision}: {error}"
        )),
    }
    if let Ok(changed) = crate::command::git(
        root,
        &[
            "diff",
            "--name-only",
            revision,
            "HEAD",
            "--",
            "crates",
            "benchmarks",
            "Cargo.lock",
            "rust-toolchain.toml",
        ],
    ) {
        let changed: Vec<&str> = changed.lines().collect();
        let wider: Vec<&str> = changed
            .iter()
            .copied()
            .filter(|path| {
                path.starts_with("crates/")
                    || *path == "Cargo.lock"
                    || *path == "rust-toolchain.toml"
            })
            .collect();
        if options.require_current && !wider.is_empty() {
            failures.push(format!(
                "{path}: crates, Cargo.lock or rust-toolchain.toml changed since {revision} \
                 and --require-current is set: {}",
                wider.join(", ")
            ));
        }
        notes.push(format!(
            "changed since {revision}: {}",
            if changed.is_empty() {
                "nothing".to_owned()
            } else {
                changed.join(", ")
            }
        ));
    }
    if !drifted.is_empty() {
        let message = format!(
            "bundle sources drifted since {revision}: {}",
            drifted.join(", ")
        );
        if options.require_current {
            failures.push(message);
        } else {
            notes.push(format!("{message} (the bundle describes {revision} only)"));
        }
    }
    failures
}

/// Only these two documents are scanned. Other pages mention durations that
/// are not speed claims (scan budgets, timestamp ranges, memory sizes).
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

/// Run every check on a checkout. Returns the notes to print, or every
/// failure at once.
pub(crate) fn check_root(root: &Path, options: &Options) -> TaskResult<Vec<String>> {
    let documents = read_documents(root)?;
    let claims = read_claims(root)?;
    let mut notes = Vec::new();
    let mut failures = document_failures(&claims, &documents, &options.samples_sha256);
    failures.extend(subject_failures(root, &claims));
    failures.extend(bundle_failures(root, &claims, options, &mut notes));
    if failures.is_empty() {
        Ok(notes)
    } else {
        Err(format!(
            "{} published speed-figure problem(s):\n  {}",
            failures.len(),
            failures.join("\n  ")
        ))
    }
}

/// The host identity `uname` reports: system name, release and machine.
pub(crate) struct Uname {
    pub system: String,
    pub release: String,
    pub machine: String,
}

/// Reduce the recorded `uname -a` string of both environment snapshots to
/// `<system> <release> <machine>`, after checking that it was recorded on
/// this host. Must run on the measuring host, before archiving.
pub(crate) fn normalize_host(folder: &Path, host: &Uname) -> TaskResult {
    let names = ["environment-before.json", "environment-after.json"];
    let mut snapshots = Vec::new();
    for name in names {
        let mut snapshot = read(&folder.join(name))?;
        let os = snapshot["os"]
            .as_str()
            .ok_or_else(|| format!("{name}: os missing"))?;
        let fields: Vec<&str> = os.split_whitespace().collect();
        if fields.first() != Some(&host.system.as_str())
            || fields.get(2) != Some(&host.release.as_str())
            || !fields.contains(&host.machine.as_str())
        {
            return Err(format!(
                "{name}: recorded os does not match this host's `uname -s`, `uname -r` and \
                 `uname -m`; normalize on the measuring host"
            ));
        }
        if !snapshot["power"]
            .as_str()
            .is_some_and(|power| power.starts_with("declared: "))
        {
            return Err(format!(
                "{name}: power was not declared; set PINEWASM_BENCHMARK_POWER_MODE and measure again"
            ));
        }
        snapshot["os"] =
            Value::String(format!("{} {} {}", host.system, host.release, host.machine));
        snapshots.push(snapshot);
    }
    if snapshots[0]["os"] != snapshots[1]["os"] || snapshots[0]["power"] != snapshots[1]["power"] {
        return Err("the two environment snapshots disagree after normalization".into());
    }
    for (name, snapshot) in names.iter().zip(&snapshots) {
        write(&folder.join(name), snapshot)?;
    }
    Ok(())
}

fn uname(flag: &str) -> TaskResult<String> {
    let text = crate::command::text(Command::new("uname").arg(flag))?;
    let text = text.trim().to_owned();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Err(format!("unexpected `uname {flag}` output `{text}`"));
    }
    Ok(text)
}

pub(crate) fn run(args: &[String]) -> TaskResult {
    const USAGE: &str =
        "usage: cargo xtask benchmark-claims [--require-current] | benchmark-claims normalize-host DIR";
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["normalize-host", folder] => {
            let host = Uname {
                system: uname("-s")?,
                release: uname("-r")?,
                machine: uname("-m")?,
            };
            normalize_host(Path::new(folder), &host)?;
            println!(
                "Normalized host identity to `{} {} {}`.",
                host.system, host.release, host.machine
            );
            Ok(())
        }
        [] | ["--require-current"] => {
            let options = Options {
                require_current: !args.is_empty(),
                ..Options::default()
            };
            for note in check_root(&repo_root()?, &options)? {
                println!("note: {note}");
            }
            println!(
                "Published speed figures match the stored samples and every figure is declared."
            );
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{temp_dir, TempDir};
    use serde_json::json;

    /// The not-checkable sentence as `docs/benchmarks.md` wraps it.
    const WRAPPED_SENTENCE: &str = "The samples and the measured PineWASM 21.1.0 build behind the \
        figures in this section are\nnot in this repository, so they cannot be checked here.";

    fn committed() -> (Value, BTreeMap<String, String>) {
        let root = repo_root().unwrap();
        (read_claims(&root).unwrap(), read_documents(&root).unwrap())
    }

    fn replace_once(documents: &mut BTreeMap<String, String>, file: &str, from: &str, to: &str) {
        let text = documents.get_mut(file).unwrap();
        assert_eq!(text.matches(from).count(), 1, "`{from}` in {file}");
        *text = text.replacen(from, to, 1);
    }

    fn failures(claims: &Value, documents: &BTreeMap<String, String>) -> Vec<String> {
        document_failures(claims, documents, SAMPLES_SHA256)
    }

    fn assert_fails(found: &[String], needle: &str) {
        assert!(
            found.iter().any(|failure| failure.contains(needle)),
            "expected a failure containing `{needle}`, got {found:#?}"
        );
    }

    fn samples_mut<'a>(claims: &'a mut Value, workload: &str, engine: &str) -> &'a mut Vec<Value> {
        claims["samples"]["cross_engine"]["totals_ms"][workload][engine]
            .as_array_mut()
            .unwrap()
    }

    fn scale(claims: &mut Value, workload: &str, engine: &str, factor: f64) {
        for value in samples_mut(claims, workload, engine) {
            *value = json!(value.as_f64().unwrap() * factor);
        }
    }

    #[test]
    fn published_speed_figures_are_tied_to_data() {
        let (claims, documents) = committed();
        assert_eq!(
            scan_failures(&claims, &documents).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn committed_claims_and_documents_pass() {
        let notes = check_root(&repo_root().unwrap(), &Options::default())
            .unwrap_or_else(|error| panic!("{error}"));
        for note in notes {
            println!("note: {note}");
        }
    }

    #[test]
    fn every_recomputed_claim_matches_its_printed_text() {
        let (claims, documents) = committed();
        let samples = Samples::parse(&claims["samples"]).unwrap();
        let recomputed: Vec<&Value> = claims["claims"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|claim| claim["kind"].as_str().unwrap().starts_with("recomputed"))
            .collect();
        assert_eq!(recomputed.len(), 29);
        for claim in recomputed {
            assert_eq!(
                samples.derive(&claim["derivation"]).unwrap(),
                claim["text"].as_str().unwrap(),
                "{}",
                claim["id"]
            );
        }
        let text = |id: &str| {
            claims["claims"]
                .as_array()
                .unwrap()
                .iter()
                .find(|claim| claim["id"] == id)
                .unwrap()["text"]
                .clone()
        };
        assert_eq!(text("corpus.peak.pinewasm_ms"), "26.1 ms");
        assert_eq!(text("corpus.peak.pineforge_ms"), "769.6 ms");
        for baseline in ["pinets", "pineforge", "pynecore"] {
            assert_eq!(text(&format!("cross.peak_workload.{baseline}")), "periodic");
        }
        assert!(failures(&claims, &documents).is_empty());
    }

    #[test]
    fn peak_workload_label_moves_with_the_samples() {
        let (mut claims, documents) = committed();
        // Weighted becomes PyneCore's largest ratio.
        scale(&mut claims, "weighted", "PyneCore", 1.2);
        let digest = samples_digest(&claims);
        let found = document_failures(&claims, &documents, &digest);
        assert_fails(
            &found,
            "cross.peak_workload.pynecore: printed `periodic` but the samples give `weighted`",
        );
        assert_fails(&found, "docs/benchmarks.md (Cross-engine benchmark) names `periodic` but the samples give `weighted`");
        assert_fails(
            &found,
            "README.md (Performance) names `periodic` but the samples give `weighted`",
        );
    }

    #[test]
    fn peak_workload_label_disagreement_across_baselines_fails() {
        let (mut claims, documents) = committed();
        scale(&mut claims, "momentum", "PineTS", 3.0);
        let digest = samples_digest(&claims);
        let found = document_failures(&claims, &documents, &digest);
        assert_fails(
            &found,
            "the largest-ratio workload differs across baselines",
        );
    }

    #[test]
    fn changed_label_in_prose_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "The periodic workload gave the largest ratios",
            "The momentum workload gave the largest ratios",
        );
        assert_fails(
            &failures(&claims, &documents),
            "names `momentum` but the samples give `periodic`",
        );
    }

    #[test]
    fn label_phrase_split_across_lines_still_matches() {
        let (claims, committed_documents) = committed();
        let mut documents = committed_documents.clone();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "The periodic workload gave the largest ratios",
            "The  periodic workload gave the\n  largest ratios",
        );
        replace_once(
            &mut documents,
            "README.md",
            "come from the periodic strategy",
            "come from the\n  periodic   strategy",
        );
        assert_eq!(failures(&claims, &documents), Vec::<String>::new());

        let mut documents = committed_documents.clone();
        replace_once(
            &mut documents,
            "README.md",
            "come from the periodic strategy",
            "come from the\n  momentum strategy",
        );
        assert_fails(&failures(&claims, &documents), "names `momentum`");

        let mut documents = committed_documents;
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "The periodic workload gave the largest ratios",
            "The periodic workload gave the\n\nlargest ratios",
        );
        assert_fails(
            &failures(&claims, &documents),
            "phrase `The {label} workload gave the largest ratios` is missing",
        );
    }

    #[test]
    fn label_phrase_with_markup_inside_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "The periodic workload gave the largest ratios",
            "The **periodic** workload gave the largest ratios",
        );
        assert_fails(
            &failures(&claims, &documents),
            "is missing from docs/benchmarks.md",
        );
    }

    #[test]
    fn not_checkable_sentence_split_across_lines_still_matches() {
        let (claims, mut documents) = committed();
        let text = documents.get_mut("docs/benchmarks.md").unwrap();
        assert_eq!(text.matches(WRAPPED_SENTENCE).count(), 2);
        let rewrapped = WRAPPED_SENTENCE
            .replace('\n', " ")
            .replacen(" measured ", "\n  measured  ", 1)
            .replacen(" so they ", " so\nthey ", 1);
        *text = text.replace(WRAPPED_SENTENCE, &rewrapped);
        assert_eq!(failures(&claims, &documents), Vec::<String>::new());
        let text = documents.get_mut("docs/benchmarks.md").unwrap();
        *text = text.replace(&rewrapped, &rewrapped.replacen(" so\n", " so\n\n", 1));
        assert_fails(
            &failures(&claims, &documents),
            "lacks the not-checkable sentence",
        );
    }

    #[test]
    fn recorded_external_claim_without_the_not_checkable_sentence_fails() {
        let (claims, mut documents) = committed();
        let text = documents.get_mut("docs/benchmarks.md").unwrap();
        assert_eq!(text.matches(WRAPPED_SENTENCE).count(), 2);
        *text = text.replace(WRAPPED_SENTENCE, "These figures were measured elsewhere.");
        let found = failures(&claims, &documents);
        assert_fails(&found, "replay.end_to_end: docs/benchmarks.md (PineTS end-to-end replay) prints a figure with no samples here");
        assert_fails(&found, "long.window.pinets: docs/benchmarks.md (Longer histories) prints a figure with no samples here");
    }

    #[test]
    fn peak_pair_members_come_from_the_max_ratio_pair() {
        let (mut claims, documents) = committed();
        claims["samples"]["generated_strategy"]["medians_ms"]
            .as_array_mut()
            .unwrap()
            .reverse();
        let digest = samples_digest(&claims);
        assert_eq!(
            document_failures(&claims, &documents, &digest),
            Vec::<String>::new()
        );

        let (mut claims, documents) = committed();
        let pairs = claims["samples"]["generated_strategy"]["medians_ms"]
            .as_array_mut()
            .unwrap();
        assert_eq!(pairs[0], json!([26.0535, 769.5873]));
        pairs[0] = json!([26.0535, 100.0]);
        let digest = samples_digest(&claims);
        let found = document_failures(&claims, &documents, &digest);
        assert_fails(&found, "corpus.peak.pinewasm_ms: printed `26.1 ms`");
        assert_fails(&found, "corpus.peak.pineforge_ms: printed `769.6 ms`");
        assert_fails(&found, "corpus.peak.ratio: printed `29.5×`");
    }

    #[test]
    fn malformed_samples_fail_without_panicking() {
        let (claims, documents) = committed();
        for edit in [
            "/samples/cross_engine/totals_ms/momentum",
            "/samples/cross_engine/totals_ms/momentum/PineTS",
            "/samples/generated_strategy/medians_ms/0",
        ] {
            let mut edited = claims.clone();
            *edited.pointer_mut(edit).unwrap() = json!("not samples");
            let digest = samples_digest(&edited);
            assert!(
                !document_failures(&edited, &documents, &digest).is_empty(),
                "{edit}"
            );
        }
        let mut renamed = claims.clone();
        renamed["samples"]["cross_engine"]["workloads"][0] = json!("unknown");
        let digest = samples_digest(&renamed);
        assert!(!document_failures(&renamed, &documents, &digest).is_empty());
    }

    #[test]
    fn geometric_mean_matches_the_python_formula() {
        let (claims, _) = committed();
        let samples = Samples::parse(&claims["samples"]).unwrap();
        let ratios: Vec<f64> = samples
            .workloads
            .iter()
            .map(|workload| samples.paired_ratio(workload, "PineTS"))
            .collect();
        // statistics.geometric_mean is exp(fmean(map(log, data))).
        let python = (ratios.iter().map(|r| r.ln()).sum::<f64>() / ratios.len() as f64).exp();
        assert_eq!(geometric_mean(&ratios), python);
        assert_eq!(fixed(python, 1).unwrap(), "14.6");
        assert_eq!(
            samples
                .derive(&json!({"op":"cross_geomean_ratio","baseline":"PineTS"}))
                .unwrap(),
            "14.6×"
        );
    }

    #[test]
    fn rust_formatting_rounds_exact_ties_half_to_even() {
        // 0.125 and 0.375 are exact in binary, so these are true ties.
        assert_eq!(format!("{:.2}", 0.125_f64), "0.12");
        assert_eq!(format!("{:.2}", 0.375_f64), "0.38");
        assert_eq!(format!("{:.0}", 2.5_f64), "2");
    }

    #[test]
    fn recomputed_value_on_a_rounding_tie_is_rejected() {
        assert!(fixed(0.125, 2).unwrap_err().contains("rounding tie"));
        assert!(fixed(18.45, 1).unwrap_err().contains("rounding tie"));
        assert!(fixed(f64::NAN, 1).is_err());
    }

    #[test]
    fn recomputed_value_just_off_a_tie_rounds_from_the_f64() {
        // The committed figure closest to a tie: window / PyneCore,
        // 18427.502 ms -> 18.428 s, 0.002 of a last-digit unit above a tie.
        assert_eq!(fixed(18427.502 / 1000.0, 3).unwrap(), "18.428");
        assert_eq!(fixed(18427.498 / 1000.0, 3).unwrap(), "18.427");
    }

    #[test]
    fn sample_change_that_keeps_every_printed_figure_fails_on_digest() {
        let (mut claims, documents) = committed();
        // Not a median of any row, and too small to move a ratio's text.
        samples_mut(&mut claims, "momentum", "PineWASM")[4] = json!(1282.443);
        let found = failures(&claims, &documents);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_fails(&found, "samples changed");
    }

    #[test]
    fn coordinated_edit_of_samples_digest_and_prose_passes() {
        // The digest is a tripwire, not a guard: this documents its limit.
        let (mut claims, documents) = committed();
        samples_mut(&mut claims, "momentum", "PineWASM")[4] = json!(1282.443);
        let digest = samples_digest(&claims);
        assert_eq!(
            document_failures(&claims, &documents, &digest),
            Vec::<String>::new()
        );
    }

    #[test]
    fn changed_cell_fails_the_table_comparison() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "| 8.512 s |",
            "| 8.513 s |",
        );
        let found = failures(&claims, &documents);
        assert_fails(&found, "the cross-engine table differs");
        assert_fails(&found, "undeclared speed figure `8.513 s`");
    }

    #[test]
    fn changed_row_label_fails_the_table_comparison() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "| Weighted |",
            "| Weighed |",
        );
        assert_fails(
            &failures(&claims, &documents),
            "the cross-engine table differs",
        );
    }

    #[test]
    fn changed_column_header_fails_the_table_comparison() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "| Workload | PineWASM | PineTS | PineForge | PyneCore |",
            "| Workload | PineWASM | PineForge | PineTS | PyneCore |",
        );
        assert_fails(
            &failures(&claims, &documents),
            "the cross-engine table differs",
        );
    }

    #[test]
    fn unlisted_figure_in_prose_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "## Longer histories\n",
            "## Longer histories\n\nA warm run took 3.2 ms.\n",
        );
        assert_fails(
            &failures(&claims, &documents),
            "(Longer histories): undeclared speed figure `3.2 ms`",
        );
    }

    #[test]
    fn unlisted_figure_in_a_fence_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "## Longer histories\n",
            "## Longer histories\n\n~~~text\nspeedup: 40×\n~~~\n",
        );
        assert_fails(
            &failures(&claims, &documents),
            "(Longer histories): undeclared speed figure `40×`",
        );
    }

    #[test]
    fn unlisted_figure_in_the_readme_overview_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "README.md",
            "| **23.6×** |",
            "| **23.6×** |\n| Other | **2.0×** |",
        );
        assert_fails(
            &failures(&claims, &documents),
            "README.md:36 (Overview): undeclared speed figure `2.0×`",
        );
    }

    #[test]
    fn declared_claim_missing_from_its_section_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "**17.1× vs PyneCore**",
            "**much faster than PyneCore**",
        );
        assert_fails(
            &failures(&claims, &documents),
            "docs/benchmarks.md (Longer histories): declared figure `17.1×` was not found",
        );
    }

    #[test]
    fn figure_moved_to_another_section_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "**17.1× vs PyneCore**",
            "**faster than PyneCore**",
        );
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "## Generated-strategy replay\n",
            "## Generated-strategy replay\n\nAlso 17.1× vs PyneCore.\n",
        );
        let found = failures(&claims, &documents);
        assert_fails(
            &found,
            "(Longer histories): declared figure `17.1×` was not found",
        );
        assert_fails(
            &found,
            "(Generated-strategy replay): undeclared speed figure `17.1×`",
        );
    }

    #[test]
    fn swapped_readme_rows_fail() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "README.md",
            "| PineTS 0.13.1 | **18.5×** |",
            "| PineTS 0.13.1 | **23.6×** |",
        );
        replace_once(
            &mut documents,
            "README.md",
            "| PyneCore 6.12.1 | **23.6×** |",
            "| PyneCore 6.12.1 | **18.5×** |",
        );
        let found = failures(&claims, &documents);
        assert_fails(
            &found,
            "anchored phrase not found: `| PineTS 0.13.1 | **18.5×** |`",
        );
        assert_fails(
            &found,
            "anchored phrase not found: `| PyneCore 6.12.1 | **23.6×** |`",
        );
    }

    #[test]
    fn swapped_geometric_means_fail() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "were **14.6×**,",
            "were **21.0×**,",
        );
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "and **21.0×**, respectively",
            "and **14.6×**, respectively",
        );
        assert_fails(
            &failures(&claims, &documents),
            "anchored phrase not found: `The geometric means across",
        );
    }

    #[test]
    fn figure_moved_to_another_baseline_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "**18.5× vs PineTS**",
            "**18.5× vs TradingView**",
        );
        assert_fails(
            &failures(&claims, &documents),
            "anchored phrase not found: `for all three baselines",
        );
    }

    #[test]
    fn reworded_figure_meaning_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "docs/benchmarks.md",
            "The geometric means across the four workloads were",
            "The slowest-case ratios were",
        );
        assert_fails(
            &failures(&claims, &documents),
            "anchored phrase not found: `The geometric means across",
        );
    }

    #[test]
    fn unanchored_figure_location_fails() {
        let (mut claims, documents) = committed();
        let phrases = claims["phrases"].as_array_mut().unwrap();
        let before = phrases.len();
        phrases.retain(|phrase| {
            !phrase["text"]
                .as_str()
                .unwrap()
                .contains("{corpus.peak.ratio}")
        });
        assert_eq!(phrases.len(), before - 1);
        assert_fails(
            &failures(&claims, &documents),
            "corpus.peak.ratio: docs/benchmarks.md (Generated-strategy replay) declares 1 location(s) but only 0",
        );
    }

    #[test]
    fn phrase_naming_an_unknown_claim_fails() {
        let (mut claims, documents) = committed();
        claims["phrases"][0]["text"] = json!("| PineTS 0.13.1 | **{cross.peak.unknown}** |");
        assert_fails(
            &failures(&claims, &documents),
            "names unknown claim `cross.peak.unknown`",
        );
    }

    #[test]
    fn duplicate_section_title_fails() {
        let (claims, mut documents) = committed();
        replace_once(
            &mut documents,
            "README.md",
            "## Quickstart\n",
            "## Overview\n\nAgain.\n\n## Quickstart\n",
        );
        assert_fails(
            &failures(&claims, &documents),
            "section `Overview` occurs 2 times in `README.md`",
        );
    }

    #[test]
    fn location_count_above_the_cap_fails() {
        let (mut claims, documents) = committed();
        claims["claims"][0]["locations"][0]["count"] = json!(MAX_LOCATION_COUNT + 1);
        let found = failures(&claims, &documents);
        assert_fails(&found, "count must be between 1 and 100");
        assert_fails(&found, "location count missing or above the cap");
        claims["claims"][0]["locations"][0]["count"] = json!(0);
        assert_fails(
            &failures(&claims, &documents),
            "count must be between 1 and 100",
        );
    }

    #[test]
    fn hardened_grammar_finds_other_written_forms() {
        let texts = |text: &str| -> Vec<String> {
            tokens(text).into_iter().map(|token| token.text).collect()
        };
        for (input, expected) in [
            ("ran 40x faster", "40x"),
            ("ran 40X faster", "40X"),
            ("a 1,234× gain", "1,234×"),
            ("a **40**× gain", "40**×"),
            ("a 40&times; gain", "40&times;"),
            ("a 40 &times; gain", "40 &times;"),
            ("ran 40 times faster", "40 times faster"),
            ("ran 40  times\u{a0}slower", "40 times slower"),
            ("a 40-fold gain", "40-fold"),
            ("4000% faster", "4000% faster"),
            ("took 3 µs", "3 µs"),
            ("took 3 μs", "3 μs"),
            ("took 3us", "3us"),
            ("took 40 ns", "40 ns"),
            ("took 2 sec", "2 sec"),
            ("took 2 minutes", "2 minutes"),
            ("took 2 min.", "2 min"),
            ("took 40\u{a0}ms", "40 ms"),
            ("took 40&nbsp;ms", "40 ms"),
            ("took 1,234.5 ms", "1,234.5 ms"),
        ] {
            assert_eq!(texts(input), vec![expected], "{input}");
        }
        // Plain counts and sizes are not speed figures.
        for input in [
            "1,234 instructions retired",
            "4,096 bytes and 65,536 bars",
            "256 MiB (4,096 × 64 KiB)",
            "at most 2^53 ms",
            "x86_64 and 0x1F",
            "a 1920x1080 chart",
            "| 4 | x |",
            "58 of 100 slots, 8% of runs",
            "a 500 minimum",
            "2 us-east hosts",
        ] {
            let found = texts(input);
            assert!(
                found.is_empty() || input.contains("4,096 ×"),
                "{input}: {found:?}"
            );
        }
        // A number and unit split by a table header remain a declared gap.
        assert!(texts("| Workload | Time (ms) |\n| --- | ---: |\n| Momentum | 1.129 |").is_empty());
    }

    #[test]
    fn fenced_hash_comment_does_not_open_a_section() {
        let text = "# Report\n\n## Cross\n\n```python\n# Generated-strategy medians\nx = 1  # 3.5×\n```\n\nAfter 2.0×.\n\n## Next\n";
        let document = Document::parse(text);
        let found = tokens(text);
        assert_eq!(found.len(), 2);
        assert!(
            found.iter().all(|token| token.section == "Cross"),
            "{found:?}"
        );
        assert!(section_exists(&document, "Cross"));
        assert!(!section_exists(&document, "Generated-strategy medians"));
        assert!(document.fenced[5] && !document.fenced[9]);
    }

    #[test]
    fn token_grammar_is_pinned() {
        let texts = |text: &str| -> Vec<String> {
            tokens(text).into_iter().map(|token| token.text).collect()
        };
        for (input, expected) in [
            ("a 18.5× b", "18.5×"),
            ("a 26.1 ms b", "26.1 ms"),
            ("a 26.1ms b", "26.1ms"),
            ("a 26.1 milliseconds b", "26.1 milliseconds"),
            ("a 15.3 seconds b", "15.3 seconds"),
            ("a 2 s b", "2 s"),
        ] {
            assert_eq!(texts(input), vec![expected], "{input}");
        }
        let split = tokens("line one\nlasted 15.3\n  seconds in all\n");
        assert_eq!(split.len(), 1);
        assert_eq!(split[0].text, "15.3 seconds");
        assert_eq!(split[0].line, 2);
        for input in [
            "PineWASM 21.1.0 ran",
            "on 4,096 bars",
            "all 40,000 trials",
            "the 1990s",
            "took 2s",
            "lasted 15.3\n\nseconds",
            "| Workload | Time (s) |\n| --- | ---: |\n| Momentum | 1.129 |",
            "2 sweeps and 5 sets",
            "v1.10.0 ms",
        ] {
            assert_eq!(texts(input), Vec::<String>::new(), "{input}");
        }
    }

    // Temporary git repositories for the subject and bundle checks.

    fn git(root: &Path, args: &[&str]) -> String {
        let result = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=Benchmark Test",
                "-c",
                "user.email=benchmark-test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    fn put(root: &Path, file: &str, bytes: &[u8]) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    const BUNDLE: &str = "benchmarks/results/subject-tiers-v1.json.gz";
    const SOURCES: [(&str, &str); 3] = [
        (
            "benchmarks/manifests/subject-tiers-v1.json",
            "{\"status\":\"exploratory-not-accepted\"}",
        ),
        ("Cargo.lock", "# lock\n"),
        ("crates/pinewasm_compiler/VERSION", "1.2.3\n"),
    ];

    /// A repository holding the committed documents and claims, a few
    /// recorded sources at revision R, and (when `declare` is set) a bundle
    /// committed after R.
    struct Repo {
        _temp: TempDir,
        root: std::path::PathBuf,
        revision: String,
    }

    fn input() -> Value {
        json!({"data": {"close": [1.0, 2.0]}, "expected": {}})
    }

    fn snapshot(revision: &str) -> Value {
        let mut hashes = serde_json::Map::new();
        for (file, contents) in SOURCES {
            hashes.insert(file.into(), json!(sha256(contents.as_bytes())));
        }
        hashes.insert("subject_binary".into(), json!(sha256(b"binary")));
        hashes.insert(
            "benchmark-data/2000.json".into(),
            json!(sha256(&serde_json::to_vec(&input()).unwrap())),
        );
        json!({
            "runner_commit": revision,
            "dirty": "",
            "sha256": hashes,
            "os": "Darwin 25.6.0 arm64",
            "cpu": "test cpu",
            "memory_bytes": "1",
            "logical_cpus": "1",
            "power": "declared: AC power, default mode",
            "provenance_complete": true,
        })
    }

    /// Write a bundle through the real archive writer.
    fn bundle_bytes(before: &Value, after: &Value, archived_input: &Value) -> Vec<u8> {
        let temp = temp_dir("claims-bundle").unwrap();
        let folder = temp.path().join("run");
        for (name, value) in [
            (
                "manifest.json",
                json!({"status": "exploratory-not-accepted"}),
            ),
            ("environment-before.json", before.clone()),
            ("environment-after.json", after.clone()),
            ("gates.json", json!([])),
            ("samples.json", json!([])),
            ("summary.json", json!([])),
            ("inputs/2000.json", archived_input.clone()),
        ] {
            write(&folder.join(name), &value).unwrap();
        }
        fs::create_dir_all(folder.join("outputs")).unwrap();
        let file = temp.path().join("bundle.json.gz");
        crate::benchmark_run::archive(&folder, &file).unwrap();
        fs::read(file).unwrap()
    }

    fn repo(declare: bool, edit: impl FnOnce(&mut Value, &mut Value, &mut Value)) -> Repo {
        let temp = temp_dir("claims-repo").unwrap();
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        let real = repo_root().unwrap();
        for file in DOCUMENTS {
            put(&root, file, &fs::read(real.join(file)).unwrap());
        }
        let mut claims = read_claims(&real).unwrap();
        if declare {
            claims["bundle"] = json!({"path": BUNDLE});
        }
        put(&root, CLAIMS, &serde_json::to_vec_pretty(&claims).unwrap());
        for (file, contents) in SOURCES {
            put(&root, file, contents.as_bytes());
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "sources"]);
        let revision = git(&root, &["rev-parse", "HEAD"]);
        let (mut before, mut after, mut archived) =
            (snapshot(&revision), snapshot(&revision), input());
        edit(&mut before, &mut after, &mut archived);
        if declare {
            put(&root, BUNDLE, &bundle_bytes(&before, &after, &archived));
            git(&root, &["add", "-A"]);
            git(&root, &["commit", "-q", "-m", "bundle"]);
        }
        Repo {
            _temp: temp,
            root,
            revision,
        }
    }

    fn check(root: &Path, require_current: bool) -> TaskResult<Vec<String>> {
        check_root(
            root,
            &Options {
                require_current,
                ..Options::default()
            },
        )
    }

    fn assert_error(result: TaskResult<Vec<String>>, needle: &str) {
        match result {
            Ok(notes) => panic!("expected `{needle}`, but the check passed: {notes:#?}"),
            Err(error) => assert!(error.contains(needle), "expected `{needle}` in:\n{error}"),
        }
    }

    fn has_note(notes: &[String], needle: &str) -> bool {
        notes.iter().any(|note| note.contains(needle))
    }

    #[test]
    fn subject_flag_true_or_resolvable_revision_fails() {
        let repo = repo(false, |_, _, _| {});
        assert!(check(&repo.root, false).is_ok());
        let edit_subject = |edit: &dyn Fn(&mut Value)| {
            let mut claims = read_claims(&repo.root).unwrap();
            edit(&mut claims["subject"]);
            put(
                &repo.root,
                CLAIMS,
                &serde_json::to_vec_pretty(&claims).unwrap(),
            );
        };
        edit_subject(&|subject| subject["present_in_this_repository"] = json!(true));
        assert_error(
            check(&repo.root, false),
            "the measured subject is declared present",
        );
        let prefix = repo.revision[..10].to_owned();
        edit_subject(&|subject| {
            subject["present_in_this_repository"] = json!(false);
            subject["revision"] = json!(prefix);
        });
        assert_error(check(&repo.root, false), "now resolves to a commit");
        // A prefix that names only a blob is not the recorded build.
        let blob = git(&repo.root, &["rev-parse", "HEAD:Cargo.lock"]);
        let blob = blob[..12].to_owned();
        edit_subject(&|subject| subject["revision"] = json!(blob));
        assert!(check(&repo.root, false).is_ok());
    }

    #[test]
    fn bundle_declared_but_missing_fails() {
        let repo = repo(false, |_, _, _| {});
        let mut claims = read_claims(&repo.root).unwrap();
        claims["bundle"] = json!({"path": BUNDLE});
        put(
            &repo.root,
            CLAIMS,
            &serde_json::to_vec_pretty(&claims).unwrap(),
        );
        assert_error(check(&repo.root, false), "declared bundle cannot be read");
    }

    #[test]
    fn undeclared_file_under_results_fails() {
        let repo = repo(false, |_, _, _| {});
        let notes = check(&repo.root, false).unwrap();
        assert!(has_note(&notes, "no bundle declared"));
        put(&repo.root, "benchmarks/results/other.json.gz", b"x");
        assert_error(check(&repo.root, false), "no bundle is declared");
    }

    #[test]
    fn committed_bundle_passes_with_full_history() {
        let repo = repo(true, |_, _, _| {});
        let notes = check(&repo.root, true).unwrap_or_else(|error| panic!("{error}"));
        assert!(has_note(
            &notes,
            &format!("compiler version at {}: 1.2.3", repo.revision)
        ));
        assert!(has_note(&notes, "subject_binary: not checked"));
    }

    #[test]
    fn committed_claims_pass_in_a_shallow_clone() {
        let repo = repo(true, |_, _, _| {});
        let temp = temp_dir("claims-shallow").unwrap();
        let clone = temp.path().join("clone");
        let source = format!("file://{}", repo.root.display());
        let result = Command::new("git")
            .args(["clone", "-q", "--depth", "1", &source])
            .arg(&clone)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            git(&clone, &["rev-parse", "--is-shallow-repository"]),
            "true"
        );
        let notes = check(&clone, false).unwrap_or_else(|error| panic!("{error}"));
        assert!(
            has_note(&notes, "not verified: shallow clone"),
            "{notes:#?}"
        );
        assert!(!has_note(&notes, "compiler version at"));

        // Every rule that needs no history still runs in the shallow clone.
        let edit_file = |file: &str, from: &str, to: &str| {
            let original = fs::read_to_string(clone.join(file)).unwrap();
            assert!(original.contains(from), "{from}");
            put(&clone, file, original.replacen(from, to, 1).as_bytes());
            let result = check(&clone, false);
            put(&clone, file, original.as_bytes());
            result
        };
        assert_error(
            edit_file("README.md", "**18.5×**", "**18.6×**"),
            "undeclared speed figure `18.6×`",
        );
        assert_error(
            edit_file("docs/benchmarks.md", "| 8.512 s |", "| 8.513 s |"),
            "cross-engine table differs",
        );
        assert_error(
            edit_file(
                "README.md",
                "come from the periodic strategy",
                "come from the window strategy",
            ),
            "names `window`",
        );
        assert_error(edit_file(CLAIMS, "1131.362", "1131.363"), "samples changed");
        let original = fs::read(clone.join(BUNDLE)).unwrap();
        let revision = repo.revision.clone();
        let mut raw = snapshot(&revision);
        raw["os"] = json!("Darwin host.example 25.6.0 Darwin Kernel Version 25.6.0 arm64");
        put(&clone, BUNDLE, &bundle_bytes(&raw, &raw, &input()));
        assert_error(
            check(&clone, false),
            "os is not `<system> <release> <machine>`",
        );
        put(&clone, BUNDLE, &oversized_bundle());
        assert_error(check(&clone, false), "expanded size exceeds");
        put(&clone, BUNDLE, &original);
        assert!(check(&clone, false).is_ok());
    }

    fn oversized_bundle() -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &vec![b' '; BUNDLE_EXPANDED_CAP + 1]).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn bundle_over_size_cap_fails() {
        let repo = repo(true, |_, _, _| {});
        put(&repo.root, BUNDLE, &oversized_bundle());
        assert_error(check(&repo.root, false), "expanded size exceeds");
        // Incompressible bytes over the compressed cap.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let noise: Vec<u8> = (0..=BUNDLE_COMPRESSED_CAP)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        put(&repo.root, BUNDLE, &noise);
        assert_error(check(&repo.root, false), "compressed bytes exceed");
    }

    #[test]
    fn missing_revision_in_a_full_clone_fails() {
        let missing = "0123456789abcdef0123456789abcdef01234567";
        let repo = repo(true, |before, after, _| {
            before["runner_commit"] = json!(missing);
            after["runner_commit"] = json!(missing);
        });
        assert_eq!(
            git(&repo.root, &["rev-parse", "--is-shallow-repository"]),
            "false"
        );
        assert_error(check(&repo.root, false), "is not in this full clone");
    }

    #[test]
    fn require_current_fails_when_revision_is_absent() {
        let repo = repo(true, |_, _, _| {});
        let temp = temp_dir("claims-shallow-current").unwrap();
        let clone = temp.path().join("clone");
        let source = format!("file://{}", repo.root.display());
        let result = Command::new("git")
            .args(["clone", "-q", "--depth", "1", &source])
            .arg(&clone)
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            git(&clone, &["rev-parse", "--is-shallow-repository"]),
            "true"
        );
        assert_error(check(&clone, true), "--require-current needs it");
    }

    #[test]
    fn bundle_revision_not_an_ancestor_fails() {
        let repo = repo(false, |_, _, _| {});
        git(&repo.root, &["checkout", "-q", "-b", "side"]);
        put(&repo.root, "side.txt", b"side");
        git(&repo.root, &["add", "side.txt"]);
        git(&repo.root, &["commit", "-q", "-m", "side"]);
        let side = git(&repo.root, &["rev-parse", "HEAD"]);
        git(&repo.root, &["checkout", "-q", "main"]);
        let snapshot = snapshot(&side);
        put(
            &repo.root,
            BUNDLE,
            &bundle_bytes(&snapshot, &snapshot, &input()),
        );
        let mut claims = read_claims(&repo.root).unwrap();
        claims["bundle"] = json!({"path": BUNDLE});
        put(
            &repo.root,
            CLAIMS,
            &serde_json::to_vec_pretty(&claims).unwrap(),
        );
        assert_error(check(&repo.root, false), "is not an ancestor of HEAD");
    }

    #[test]
    fn bundle_hash_mismatch_at_recorded_revision_fails() {
        let repo = repo(true, |before, after, _| {
            for snapshot in [before, after] {
                snapshot["sha256"]["Cargo.lock"] = json!(sha256(b"another lock"));
            }
        });
        assert_error(
            check(&repo.root, false),
            "recorded hash of Cargo.lock differs",
        );
    }

    #[test]
    fn bundle_recorded_dirty_tree_fails() {
        let repo = repo(true, |before, _, _| before["dirty"] = json!("?? scratch\n"));
        assert_error(
            check(&repo.root, false),
            "environment-before records a dirty tree",
        );
    }

    #[test]
    fn bundle_benchmark_data_hash_checked_against_archived_input() {
        let repo = repo(true, |_, _, archived| {
            archived["data"]["close"][0] = json!(9.0);
        });
        assert_error(
            check(&repo.root, false),
            "archived inputs/2000.json does not match",
        );
    }

    #[test]
    fn bundle_benchmark_data_regeneration_mismatch_is_printed_not_failed() {
        let repo = repo(true, |_, _, _| {});
        let notes = check(&repo.root, false).unwrap();
        assert!(has_note(
            &notes,
            "benchmark-data/2000.json: regeneration differs on this platform"
        ));
    }

    #[test]
    fn bundle_compiler_version_is_derived_from_revision() {
        let repo = repo(true, |_, _, _| {});
        put(&repo.root, "crates/pinewasm_compiler/VERSION", b"9.9.9\n");
        git(&repo.root, &["commit", "-q", "-am", "later version"]);
        let notes = check(&repo.root, false).unwrap();
        assert!(
            has_note(
                &notes,
                &format!("compiler version at {}: 1.2.3", repo.revision)
            ),
            "{notes:#?}"
        );
    }

    #[test]
    fn bundle_drift_is_listed_and_fails_only_when_current_is_required() {
        let repo = repo(true, |_, _, _| {});
        put(&repo.root, "Cargo.lock", b"# newer lock\n");
        git(&repo.root, &["commit", "-q", "-am", "newer lock"]);
        let notes = check(&repo.root, false).unwrap();
        assert!(
            has_note(&notes, "bundle sources drifted since"),
            "{notes:#?}"
        );
        assert!(has_note(&notes, "Cargo.lock"));
        assert_error(check(&repo.root, true), "bundle sources drifted since");
    }

    #[test]
    fn require_current_fails_when_crates_changed_since_the_revision() {
        let repo = repo(true, |_, _, _| {});
        put(&repo.root, "crates/other/src/lib.rs", b"// later\n");
        git(&repo.root, &["add", "-A"]);
        git(&repo.root, &["commit", "-q", "-m", "later crate change"]);
        let notes = check(&repo.root, false).unwrap();
        assert!(has_note(&notes, "crates/other/src/lib.rs"), "{notes:#?}");
        assert_error(
            check(&repo.root, true),
            "crates, Cargo.lock or rust-toolchain.toml changed since",
        );
    }

    #[test]
    fn bundle_with_raw_uname_os_fails() {
        let raw = "Darwin host.example 25.6.0 Darwin Kernel Version 25.6.0 arm64";
        let repo = repo(true, |before, after, _| {
            before["os"] = json!(raw);
            after["os"] = json!(raw);
        });
        assert_error(check(&repo.root, false), "environment-before os is not");
    }

    #[test]
    fn bundle_with_undeclared_power_fails() {
        let repo = repo(true, |_, after, _| {
            after["power"] = json!("Now drawing from 'AC Power'");
        });
        assert_error(
            check(&repo.root, false),
            "environment-after power mode was not declared",
        );
    }

    #[test]
    fn bundle_with_user_path_fails() {
        // Assembled at run time so this source file carries no home path.
        let user_path = format!("{}{}", USER_PATH_MARKERS[0], "x");
        let repo = repo(true, |before, after, _| {
            before["load"] = json!(user_path);
            after["load"] = json!(user_path);
        });
        assert_error(check(&repo.root, false), "contains a user path (`/Users/`)");
    }

    fn write_environment(folder: &Path, os: &str, power: &str) {
        for name in ["environment-before.json", "environment-after.json"] {
            write(
                &folder.join(name),
                &json!({"os": os, "power": power, "dirty": "", "sha256": {}}),
            )
            .unwrap();
        }
    }

    fn host(system: &str, release: &str, machine: &str) -> Uname {
        Uname {
            system: system.into(),
            release: release.into(),
            machine: machine.into(),
        }
    }

    #[test]
    fn normalize_host_accepts_linux_and_darwin_uname() {
        let temp = temp_dir("claims-normalize").unwrap();
        let folder = temp.path();
        let power = "declared: AC power, default mode";
        for (raw, uname, expected) in [
            (
                "Linux h 6.8.0-1 #1 SMP PREEMPT_DYNAMIC Thu Jan 1 00:00:00 UTC 2026 x86_64 x86_64 x86_64 GNU/Linux",
                host("Linux", "6.8.0-1", "x86_64"),
                "Linux 6.8.0-1 x86_64",
            ),
            (
                "Darwin h.local 25.6.0 Darwin Kernel Version 25.6.0: Mon Jan 1 00:00:00 PST 2026; root:xnu-1/RELEASE_ARM64_T6000 arm64",
                host("Darwin", "25.6.0", "arm64"),
                "Darwin 25.6.0 arm64",
            ),
        ] {
            write_environment(folder, raw, power);
            normalize_host(folder, &uname).unwrap();
            for name in ["environment-before.json", "environment-after.json"] {
                let snapshot = read(&folder.join(name)).unwrap();
                assert_eq!(snapshot["os"], expected);
                assert!(host_os_is_normalized(expected));
            }
        }
        let darwin = "Darwin h.local 25.6.0 Darwin Kernel Version 25.6.0 arm64";
        write_environment(folder, darwin, power);
        assert!(normalize_host(folder, &host("Darwin", "25.5.0", "arm64")).is_err());
        write_environment(folder, darwin, power);
        assert!(normalize_host(folder, &host("Darwin", "25.6.0", "x86_64")).is_err());
        write_environment(folder, darwin, "AC Power");
        assert!(normalize_host(folder, &host("Darwin", "25.6.0", "arm64"))
            .unwrap_err()
            .contains("power was not declared"));
    }

    #[test]
    fn normalize_host_keeps_report_valid() {
        let temp = temp_dir("claims-normalize-report").unwrap();
        let folder = temp.path().join("run");
        let raw = "Darwin h.local 25.6.0 Darwin Kernel Version 25.6.0 arm64";
        let mut environment = snapshot("0123456789abcdef0123456789abcdef01234567");
        environment["os"] = json!(raw);
        let manifest = json!({
            "status": "exploratory-not-accepted",
            "workloads": [],
            "lanes": [],
            "bars": [2000],
            "samples": 1,
            "precision_floor_ms": 1.0,
            "diagnostic_workloads": [],
            "limitations": ["Fixture only."],
            "iterations": {},
            "bootstrap_seed": 1,
            "bootstrap_resamples": 10,
        });
        for (name, value) in [
            ("manifest.json", manifest),
            ("environment-before.json", environment.clone()),
            ("environment-after.json", environment),
            ("gates.json", json!([])),
            ("samples.json", json!([])),
            ("inputs/2000.json", input()),
        ] {
            write(&folder.join(name), &value).unwrap();
        }
        fs::create_dir_all(folder.join("outputs")).unwrap();
        let path = |p: &Path| p.to_str().unwrap().to_owned();
        normalize_host(&folder, &host("Darwin", "25.6.0", "arm64")).unwrap();
        let normalized = read(&folder.join("environment-before.json")).unwrap();
        assert_eq!(normalized["os"], "Darwin 25.6.0 arm64");
        assert!(normalized["os"].as_str().unwrap().starts_with("Darwin "));
        crate::benchmark_subject::run(&["report".into(), path(&folder)]).unwrap();
        let file = temp.path().join("bundle.json.gz");
        crate::benchmark_subject::run(&["archive".into(), path(&folder), path(&file)]).unwrap();
        let unpacked = temp.path().join("unpacked");
        crate::benchmark_subject::run(&["unpack".into(), path(&file), path(&unpacked)]).unwrap();
        let after = read(&unpacked.join("environment-after.json")).unwrap();
        assert_eq!(after["os"], "Darwin 25.6.0 arm64");
    }
}
