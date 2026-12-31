//! The text functions of `str.*`, for the run and for the compiler alike.
//!
//! The run calls them on each bar. The compiler calls them where a script needs
//! the text before the first bar, such as `title=str.upper("a")`. Both must give
//! the same text, so there is only this one copy of each rule. Neither metering
//! nor `na` arguments are handled here: the callers do that first.

/// Defensive upper bound (in bytes) on any string a single VM operation will
/// build. This cap is generous for ordinary scripts while ensuring
/// string-growing ops (`str.repeat`, `+`/`StrConcat`,
/// `str.replace[_all]`, …) can never allocate unboundedly — e.g. a doubling
/// loop like `s := s + s` yields `na` instead of exhausting memory.
pub const MAX_STRING_LEN: usize = 1_000_000;

/// `str.upper`: only ASCII letters change.
pub fn upper(source: &str) -> String {
    source.to_ascii_uppercase()
}

/// `str.lower`: only ASCII letters change.
pub fn lower(source: &str) -> String {
    source.to_ascii_lowercase()
}

/// `str.trim`: strip spaces, tabs, and newlines from both ends.
pub fn trim(source: &str) -> &str {
    source.trim_matches([' ', '\t', '\n', '\r'])
}

/// `str.length`: Unicode code points, not bytes.
pub fn length(source: &str) -> i64 {
    source.chars().count() as i64
}

/// `str.pos`: the code-point index of the first occurrence, or `None` (`na`).
pub fn position(source: &str, target: &str) -> Option<i64> {
    source.find(target).map(|at| length(&source[..at]))
}

/// `str.tonumber` grammar: an optional sign, decimal digits with a single
/// optional `.`. `None` is `na`. Leading/trailing spaces are tolerated.
pub fn parse_number(source: &str) -> Option<f64> {
    let t = source.trim();
    // Reject exponents and other forms the Rust parser accepts but this
    // grammar does not: only
    // [+-]?digits(.digits)? with at most one dot.
    let mut chars = t.chars().peekable();
    if matches!(chars.peek(), Some('+' | '-')) {
        chars.next();
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    for c in chars {
        match c {
            '0'..='9' => saw_digit = true,
            '.' if !saw_dot => saw_dot = true,
            _ => return None,
        }
    }
    if !saw_digit {
        return None;
    }
    t.parse().ok()
}

/// `str.substring(source, begin[, end])` over Unicode code points. `begin`
/// is inclusive and `end` exclusive. An omitted or oversized end uses the length.
///
/// # Errors
/// Rejects a begin outside the text and an end before the begin.
pub fn substring(source: &str, begin: f64, end: Option<f64>) -> Result<String, String> {
    let chars: Vec<char> = source.chars().collect();
    let len = chars.len() as i64;
    let b = begin as i64;
    if b < 0 || b > len {
        return Err(format!("str.substring begin_pos {b} is outside [0, {len}]"));
    }
    let e = end.map_or(len, |value| value as i64);
    if e < b {
        return Err(format!(
            "str.substring end_pos {e} is smaller than begin_pos {b}"
        ));
    }
    Ok(chars[b as usize..e.min(len) as usize].iter().collect())
}

/// `str.replace`: replace the `occurrence`-th (0-based) non-overlapping
/// occurrence of `target`. A missing occurrence or empty target returns the
/// source unchanged. A single replacement grows the string by at most
/// `replacement.len() - target.len()`; a result past [`MAX_STRING_LEN`]
/// is `None` (`na`), so a `var` string cannot grow without bound across bars.
pub fn replace_nth(
    source: &str,
    target: &str,
    replacement: &str,
    occurrence: f64,
) -> Option<String> {
    if target.is_empty() || occurrence < 0.0 {
        return Some(source.to_string());
    }
    let occ = occurrence as usize;
    let mut count = 0;
    let mut search_from = 0;
    while let Some(rel) = source[search_from..].find(target) {
        let at = search_from + rel;
        if count == occ {
            // Only cap once a match is actually found: a missing occurrence
            // returns the source unchanged (no growth), so the cap must not
            // pre-empt that case with `na`.
            if replacement.len() > target.len()
                && source
                    .len()
                    .saturating_add(replacement.len() - target.len())
                    > MAX_STRING_LEN
            {
                return None;
            }
            let mut out = String::with_capacity(source.len());
            out.push_str(&source[..at]);
            out.push_str(replacement);
            out.push_str(&source[at + target.len()..]);
            return Some(out);
        }
        count += 1;
        search_from = at + target.len();
    }
    Some(source.to_string())
}

/// `str.repeat(source, count[, separator])`. `count = 0` → empty string;
/// negative counts are treated as 0. A large count that would exceed
/// [`MAX_STRING_LEN`] is `None` (`na`) rather than allocating unboundedly.
///
/// The loop below runs `count` times, so `count` must be bounded by the size
/// cap before it starts. The cap bounds it only when a repeat contributes at
/// least one byte: with an empty source and separator the projection is zero
/// for every count, so that case returns the (empty) result directly.
pub fn repeat(source: &str, count: f64, separator: &str) -> Option<String> {
    if count < 0.0 || (source.is_empty() && separator.is_empty()) {
        return Some(String::new());
    }
    let n = count as usize;
    if n == 0 {
        return Some(String::new());
    }
    // Defensive cap: strings are bounded at MAX_STRING_LEN bytes; refuse
    // to build anything wildly larger.
    let approx = source
        .len()
        .saturating_mul(n)
        .saturating_add(separator.len().saturating_mul(n));
    if approx > MAX_STRING_LEN {
        return None;
    }
    let mut out = String::with_capacity(approx);
    for i in 0..n {
        if i > 0 {
            out.push_str(separator);
        }
        out.push_str(source);
    }
    Some(out)
}

/// The bytes of the text that [`repeat`] would make without its cap.
pub fn repeated_len(source: &str, count: f64, separator: &str) -> usize {
    // A negative count and NaN become 0.
    let n = count as usize;
    source
        .len()
        .saturating_mul(n)
        .saturating_add(separator.len().saturating_mul(n.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repeated_length_is_that_of_the_text() {
        for (count, expected) in [
            (-1.0, 0),
            (0.0, 0),
            (0.5, 0),
            (f64::NAN, 0),
            (1.0, 2),
            (2.5, 5),
            (3.0, 8),
        ] {
            assert_eq!(repeated_len("ab", count, "-"), expected, "{count}");
            let text = repeat("ab", count, "-").expect("a short text");
            assert_eq!(text.len(), expected, "{count}");
        }
        assert_eq!(repeated_len("", f64::INFINITY, ""), 0);
        assert_eq!(repeated_len("a", f64::INFINITY, ""), usize::MAX);
        assert_eq!(repeated_len("ab", 9e18, "-"), usize::MAX);
        assert_eq!(repeat("ab", 9e18, "-"), None);
    }

    #[test]
    fn positions_count_code_points() {
        assert_eq!(length("aé😀b"), 4);
        assert_eq!(position("aé😀b", "b"), Some(3));
        assert_eq!(position("abc", ""), Some(0));
        assert_eq!(position("abc", "z"), None);
        assert_eq!(substring("aé😀b", 1.0, Some(3.0)).unwrap(), "é😀");
        assert_eq!(substring("abc", 3.5, None).unwrap(), "");
        assert_eq!(substring("abc", 1.0, Some(99.0)).unwrap(), "bc");
        assert!(substring("abc", 5.0, None).is_err());
        assert!(substring("abc", 2.0, Some(1.0)).is_err());
    }

    #[test]
    fn case_and_ends_change_only_the_documented_characters() {
        assert_eq!(upper("éa"), "éA");
        assert_eq!(lower("ÉA"), "Éa");
        assert_eq!(trim(" \t\r\na b\n "), "a b");
        assert_eq!(trim("\u{a0}a"), "\u{a0}a");
    }

    #[test]
    fn one_occurrence_is_replaced() {
        for (target, occurrence, expected) in [
            ("X", 0.0, "a-bXc"),
            ("X", 1.9, "aXb-c"),
            ("X", 2.0, "aXbXc"),
            ("X", -1.0, "aXbXc"),
            ("", 0.0, "aXbXc"),
        ] {
            let text = replace_nth("aXbXc", target, "-", occurrence);
            assert_eq!(text.as_deref(), Some(expected), "{target} {occurrence}");
        }
        assert_eq!(replace_nth("a", "a", &"b".repeat(1_000_001), 0.0), None);
    }

    #[test]
    fn numbers_have_no_exponent() {
        assert_eq!(parse_number(" -1.5 "), Some(-1.5));
        assert_eq!(parse_number("+2"), Some(2.0));
        for text in ["", "+", ".", "1e3", "1.2.3", "inf"] {
            assert_eq!(parse_number(text), None, "{text}");
        }
    }
}
