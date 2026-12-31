//! Support literal regions of a Pine regular expression on cache misses.

use crate::{RuntimeError, RuntimeErrorKind, Vm, MAX_REGEX_PATTERN_BYTES};

/// Emit a pattern with Pine's literal regions escaped for the regex engine.
/// Run once to measure, then again to fill an exactly sized, charged buffer.
/// The result says whether an unescaped opener was found.
fn translate_regex_quotes(pattern: &str, mut emit: impl FnMut(char)) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut changed = false;
    let mut quoted = false;
    let mut first = false;
    while let Some(c) = chars.next() {
        if !quoted {
            if c == '\\' && chars.next_if_eq(&'Q').is_some() {
                changed = true;
                quoted = true;
                first = true;
            } else {
                emit(c);
                // Consume escapes in pairs so a literal backslash before
                // Q cannot start a quoted region.
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        emit(escaped);
                    }
                }
            }
        } else if c == '\\' && chars.next_if_eq(&'E').is_some() {
            quoted = false;
        } else {
            // Keep the first digit distinct from a preceding backreference.
            // Escape punctuation and whitespace even inside classes and in
            // comments mode. A following quantifier still binds to one atom.
            if first && c.is_ascii_digit() {
                emit('\\');
                emit('x');
                emit('3');
            } else if r"\.+*?()|[]{}^$#-&~".contains(c) || c.is_whitespace() {
                // Escaping every punctuation mark would turn < and > into
                // the engine's word-boundary assertions.
                emit('\\');
            }
            emit(c);
            first = false;
        }
    }
    changed
}

impl Vm {
    pub(super) fn regex_pattern<'p>(
        &mut self,
        pattern: &'p str,
        pc: usize,
    ) -> Result<std::borrow::Cow<'p, str>, RuntimeError> {
        let mut bytes = 0;
        if !pattern.contains(r"\Q") || !translate_regex_quotes(pattern, |c| bytes += c.len_utf8()) {
            return Ok(std::borrow::Cow::Borrowed(pattern));
        }
        if bytes > MAX_REGEX_PATTERN_BYTES {
            return Err(self.fail(
                RuntimeErrorKind::StringLimitExceeded,
                format!("str.match pattern after quotation is {bytes} bytes, maximum is {MAX_REGEX_PATTERN_BYTES}"),
                pc,
            ));
        }
        self.reserve_string_bytes(bytes, pc)?;
        let mut translated = String::with_capacity(bytes);
        translate_regex_quotes(pattern, |c| translated.push(c));
        Ok(std::borrow::Cow::Owned(translated))
    }
}

#[cfg(test)]
mod tests {
    use super::translate_regex_quotes;
    use fancy_regex::Regex;

    #[test]
    fn quoted_scalars_are_literals_even_in_classes_and_free_spacing_mode() {
        let samples = ('\0'..='\u{7f}').chain("é🦀雲\u{85}\u{a0}\u{2003}\u{2028}\u{3000}".chars());
        for c in samples {
            for mode in ["", "(?x)"] {
                for source in [format!(r"{mode}^\Q{c}\E$"), format!(r"{mode}^[\Q{c}\E]$")] {
                    let mut pattern = String::new();
                    assert!(translate_regex_quotes(&source, |ch| pattern.push(ch)));
                    let regex = Regex::new(&pattern).unwrap();
                    assert!(regex.is_match(&c.to_string()).unwrap(), "{source:?}");
                    let other = if c == 'x' { "y" } else { "x" };
                    assert!(!regex.is_match(other).unwrap(), "{source:?}");
                }
            }
        }
    }
}
