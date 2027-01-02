//! Validate a script operand before the interpreter or a compiled module
//! converts it to a duration. Host chart metadata has its own defaults.

/// Script timeframes are minutes or a count of seconds, days, weeks or
/// months. A unit alone means one. Preserve the compiler's existing case,
/// whitespace and empty-string conventions. Each consumer sets its own
/// maximum duration and decides what the empty string means.
pub fn check_script_timeframe(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let (digits, unit) = match trimmed.as_bytes().last() {
        Some(last) if last.is_ascii_alphabetic() => (
            &trimmed[..trimmed.len() - 1],
            Some(last.to_ascii_uppercase()),
        ),
        _ => (trimmed, None),
    };
    let count = if digits.is_empty() {
        Some(1)
    } else {
        // The same decimal reader the VM uses accepts a leading plus sign.
        crate::parse_i64_decimal_bytes(digits.as_bytes()).filter(|&count| count > 0)
    };
    if count.is_some() && matches!(unit, None | Some(b'S' | b'D' | b'W' | b'M')) {
        return Ok(());
    }
    // A selector can come from a long, computed input string. Keep its
    // diagnostic bounded even when the value itself is large.
    let mut shown = String::new();
    for ch in text.chars() {
        if shown.len() >= 96 {
            shown.push('…');
            break;
        }
        shown.extend(ch.escape_debug());
    }
    let advice = match (unit, count) {
        (Some(b'H'), Some(hours)) => {
            let minutes = i128::from(hours) * 60;
            format!("Use \"{minutes}\" for the number of minutes")
        }
        (Some(b'T'), Some(_)) => "Tick intervals have no duration in seconds".to_owned(),
        _ => {
            "Use a positive whole number of minutes, or a count followed by S, D, W or M".to_owned()
        }
    };
    Err(format!("invalid timeframe \"{shown}\". {advice}"))
}

/// Normalize the nonempty calculation period of an indicator. A period
/// written without its multiplier has multiplier one. Validate before
/// interpreting it as a duration so no malformed input defaults to daily.
pub fn indicator_period(text: &str) -> Option<String> {
    if text.is_empty() || text.len() > 32 {
        return None;
    }
    let unit = text.chars().last().filter(char::is_ascii_alphabetic);
    let digits = if unit.is_some() {
        &text[..text.len() - 1]
    } else {
        text
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = if digits.is_empty() {
        1
    } else {
        digits.parse::<u32>().ok()?
    };
    match (unit, n) {
        (None, 1..=1440) => Some(n.to_string()),
        (Some('T'), 1 | 10 | 100 | 1000)
        | (Some('S'), 1 | 5 | 10 | 15 | 30 | 45)
        | (Some('D'), 1..=365)
        | (Some('W'), 1..=52)
        | (Some('M'), 1..=12) => Some(format!("{n}{}", unit?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_timeframes_check_the_whole_numeral_and_unit() {
        for text in [
            "", " ", "1", "240", "D", "S", "1s", " W ", "2w", "+2W", "02W", "3m", "24M",
        ] {
            assert_eq!(check_script_timeframe(text), Ok(()), "{text:?}");
        }
        for text in [
            "H",
            "1h",
            "Daily",
            "abc",
            "0",
            "0W",
            "00S",
            "D2",
            "1 D",
            "++2W",
            "+W",
            "+0W",
            "-1",
            "1.5",
            "3DD",
            "1秒",
            "１",
            "9223372036854775808D",
        ] {
            let error = check_script_timeframe(text).unwrap_err();
            assert!(error.contains(text), "{text:?}: {error}");
        }
        assert!(check_script_timeframe("4H")
            .unwrap_err()
            .contains("\"240\""));
        assert!(
            check_script_timeframe(&"x".repeat(10_000))
                .unwrap_err()
                .len()
                < 256
        );
    }
}
