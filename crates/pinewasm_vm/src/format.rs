//! str.* helpers: pure string formatting and parsing for
//! `str.tostring`/`str.format`/`str.*` builtins — no `Vm` state.

use pinewasm_mir::Value;

/// Default numeric format `str.tostring` uses when no format is
/// given: up to 8 fractional digits, trailing zeros trimmed (`"#.########"`).
pub(crate) fn default_num_string(v: f64) -> String {
    if !v.is_finite() {
        return "NaN".to_string();
    }
    // Round to 8 decimals, then trim trailing zeros and a bare '.'.
    let mut s = format!("{v:.8}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    // Normalize "-0" to "0".
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

/// Stringify a non-`na` scalar `Value` for `str.tostring`/`str.format`.
/// `format` (when `Some`) applies to numeric values: `format.mintick`,
/// `format.percent`, `format.volume`, or a `#`/`0`/`.`/`,` numeric pattern.
pub(crate) fn tostring_value(value: &Value, format: Option<&str>, mintick: f64) -> String {
    match value {
        Value::Na | Value::DisplacedTable(_) => "NaN".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Int(i) => match format {
            None => i.to_string(),
            Some(f) => format_number_int(*i, f, mintick),
        },
        Value::Float(v) => match format {
            None => default_num_string(*v),
            Some(f) => format_number(*v, f, mintick),
        },
        // Colors are not `Stringable` (the checker rejects them as
        // `str.tostring`/`str.format` args), so this is unreachable; render
        // the hex form defensively rather than panicking on an invalid CSIL.
        Value::Color { r, g, b, t, .. } => Value::color_hex(*r, *g, *b, *t),
        // Arrays and matrices are written by the VM, which owns the heap
        // (`Vm::collection_string`); render the handle form defensively for
        // any other caller rather than panicking on an invalid CSIL.
        Value::Ref(_) => value.render(),
    }
}

/// Apply a numeric format string/constant to a value.
///
/// Supported subset:
/// - `format.mintick` → round to the instrument's mintick, trailing zeros
///   trimmed;
/// - `format.percent` → multiply by 100 and append `%` (2 decimals);
/// - `format.volume` → K/M/B/T abbreviation;
/// - anything else → a `DecimalFormat`-style pattern (see `format_pattern`).
pub(crate) fn format_number(v: f64, format: &str, mintick: f64) -> String {
    if !v.is_finite() {
        return "NaN".to_string();
    }
    match format {
        // `format.inherit`/`format.price` use the chart's default formatting:
        // fall back to the default numeric string. (`format.price`'s exact
        // price-scale precision is not implemented.)
        "format.inherit" | "format.price" => default_num_string(v),
        "format.mintick" => default_num_string((v / mintick).round() * mintick),
        "format.percent" => format!("{:.2}%", v * 100.0),
        "format.volume" => format_volume(v),
        pattern => format_pattern_with_rounding(v, pattern, true),
    }
}

/// `format_number` for an exact `i64`. Pattern formatting keeps every digit
/// (`Value::Int` guarantees exact semantics and Java's `MessageFormat`
/// formats longs exactly — a round-trip through `f64` would corrupt values
/// beyond 2^53). The inherently fractional `format.*` constants
/// (mintick/percent/volume) keep their `f64` semantics.
pub(crate) fn format_number_int(i: i64, format: &str, mintick: f64) -> String {
    match format {
        "format.inherit" | "format.price" => i.to_string(),
        "format.mintick" | "format.percent" | "format.volume" => {
            format_number(i as f64, format, mintick)
        }
        pattern => format_integer(i, pattern, false),
    }
}

/// K/M/B/T abbreviation used by `format.volume` (3 significant
/// digits).
pub(crate) fn format_volume(v: f64) -> String {
    let abs = v.abs();
    let (scaled, suffix) = if abs >= 1e12 {
        (v / 1e12, "T")
    } else if abs >= 1e9 {
        (v / 1e9, "B")
    } else if abs >= 1e6 {
        (v / 1e6, "M")
    } else if abs >= 1e3 {
        (v / 1e3, "K")
    } else {
        (v, "")
    };
    if suffix.is_empty() {
        default_num_string(scaled)
    } else {
        format!("{scaled:.3}{suffix}")
    }
}

/// Apply an ICU `DecimalFormat`-style numeric pattern (the subset shared by
/// `str.tostring` formats and `{N,number,…}` placeholders). Fractional digits
/// come from the `0`/`#` slots after the `.` (`0` always prints, trailing `#`
/// trims); integer-part `0`s zero-pad; a `,` in the integer part enables
/// thousands grouping (group size = digit slots after the last `,`, so Java's
/// `#,##,###` still groups by 3); `%` multiplies by 100; any other characters
/// are literal prefix/suffix text. The minus sign renders before the prefix
/// (`-$1.34`), matching Java's default negative subpattern.
pub(crate) fn format_pattern(v: f64, pattern: &str) -> String {
    format_pattern_with_rounding(v, pattern, false)
}

fn format_pattern_with_rounding(v: f64, pattern: &str, ties_away: bool) -> String {
    let spec = DecimalPattern::parse(pattern, !ties_away, v.is_sign_negative());
    let mut value = v * f64::from(spec.scale);
    if let Some(sci) = spec.scientific {
        let rounded = sci.float(value.abs(), spec.max_frac);
        return sci.render(&spec, value.is_sign_negative(), &rounded);
    }
    if spec.fixed_decimal && v.is_finite() {
        // Scaling can overflow a finite number. Affixes still apply, but
        // grouping and minimum digit counts do not apply to infinity.
        if value.is_infinite() {
            let mut out = spec.start(value.is_sign_negative(), '∞'.len_utf8());
            out.push('∞');
            spec.append_affix(&mut out, spec.suffix);
            return out;
        }
        let magnitude = value.abs();
        if magnitude >= 288_230_376_151_711_744.0 {
            let whole = message_whole_digits(magnitude);
            return spec.render(value.is_sign_negative(), &whole, &"0".repeat(spec.min_frac));
        }
        // Pad a short decimal instead of exposing its binary remainder.
        if spec.max_frac > 0 && magnitude.fract() != 0.0 {
            let shortest = magnitude.to_string();
            if let Some((_, tail)) = shortest.split_once('.') {
                if tail.len() < spec.max_frac {
                    let rounded = format!("{magnitude:.prec$}", prec = tail.len().min(1074));
                    let (whole, digits) = rounded.split_once('.').expect("positive precision");
                    let mut fraction = digits.to_owned();
                    fraction.extend(std::iter::repeat_n(
                        '0',
                        spec.min_frac.saturating_sub(digits.len()),
                    ));
                    return spec.render(value.is_sign_negative(), whole, &fraction);
                }
            }
        }
    }
    if ties_away && spec.max_frac <= 15 {
        let scaled = value.abs() * 10_f64.powi(i32::try_from(spec.max_frac).unwrap_or(15));
        if scaled.is_finite() && scaled.fract() == 0.5 {
            // Move a decimal tie one representable value away from zero;
            // preserve the ordinary formatter for non-ties and large values.
            value = if value.is_sign_negative() {
                value.next_down()
            } else {
                value.next_up()
            };
        }
    }

    // MessageFormat retains HALF_EVEN; tostring adjusts ties above.
    // then split into sign / integer digits / fraction digits.
    // A finite binary64 value has at most 1,074 fractional decimal
    // digits. A wide user pattern must not become a formatter precision
    // outside Rust's range. Pad mandatory zeros separately.
    let rounded = format!("{value:.prec$}", prec = spec.max_frac.min(1074));
    let (negative, magnitude) = match rounded.strip_prefix('-') {
        Some(m) => (true, m),
        None => (false, rounded.as_str()),
    };
    let (int_digits, frac_digits) = match magnitude.split_once('.') {
        Some((i, f)) => (i, f),
        None => (magnitude, ""),
    };
    spec.render(negative, int_digits, frac_digits)
}

/// Whole floats from 2^58 up. Within the signed integer range, the
/// decimal formatter drops units when adjacent doubles are 64 apart
/// and tens when they are 512 apart. Exact integers have their own path.
fn message_whole_digits(magnitude: f64) -> String {
    let exact = format!("{magnitude:.0}");
    let len = exact.len();
    let keep = if magnitude < 9_223_372_036_854_775_808.0 {
        len - if magnitude < 2_305_843_009_213_693_952.0 {
            1
        } else {
            2
        }
    } else {
        // Find the shortest decimal strictly inside half the smaller
        // adjacent gap. The decimal and the midpoint can map to the same
        // float, so compare their integer digits before rounding.
        let radius = (magnitude - magnitude.next_down()) / 2.0;
        let lower = format!("{radius:0len$.0}");
        // 10^len - radius. The radius is an integral power of two,
        // so only its nonzero last digit needs the extra one.
        let upper: Vec<_> = lower
            .bytes()
            .enumerate()
            .map(|(i, c)| b'9' - (c - b'0') + u8::from(i + 1 == len))
            .collect();
        (1..=16)
            .find(|&i| {
                let tail = &exact.as_bytes()[i..];
                lower.as_bytes()[i - 1] != b'0'
                    || tail < &lower.as_bytes()[i..]
                    || tail > &upper[i..]
            })
            .unwrap_or(17)
    };
    let prefix: u64 = exact[..keep].parse().expect("at most 18 whole digits");
    let rounded = prefix + u64::from(exact.as_bytes()[keep] >= b'5');
    format!("{rounded}{}", "0".repeat(len - keep))
}

/// `format_pattern` for an exact `i64`: the digits come straight from the
/// integer, never through `f64` (which would corrupt values beyond 2^53).
pub(crate) fn format_pattern_int(i: i64, pattern: &str) -> String {
    format_integer(i, pattern, true)
}

fn format_integer(i: i64, pattern: &str, message: bool) -> String {
    let spec = DecimalPattern::parse(pattern, message, i < 0);
    // Preserve the existing str.tostring percent fallback at the i64 limit.
    if !message && spec.scale == 100 && i.checked_mul(100).is_none() {
        return format_pattern_with_rounding(i as f64, pattern, true);
    }
    // A percent or per-mille factor can take a valid integer beyond i64.
    // The number of whole digits is bounded by 19 + 3.
    let digits = u128::from(i.unsigned_abs()) * u128::from(spec.scale);
    if let Some(sci) = spec.scientific {
        // Integer exponential formatting rounds ties to even without
        // converting to a float. A scaled i64 has at most 22 digits.
        let precision = sci.precision(spec.max_frac).min(21);
        return sci.render(&spec, i < 0, &format!("{digits:.precision$e}"));
    }
    spec.render(i < 0, &digits.to_string(), &"0".repeat(spec.min_frac))
}

/// A decimal mantissa followed by E and one or more exponent zeros.
/// Keep malformed patterns and quoted text out of the scientific path.
#[derive(Clone, Copy)]
struct Scientific {
    integer_slots: usize,
    exponent_width: usize,
}

impl Scientific {
    fn parse(core: &str) -> Option<(&str, Self)> {
        let (mantissa, exponent) = core.split_once('E')?;
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if exponent.is_empty()
            || !exponent.bytes().all(|b| b == b'0')
            || (whole.is_empty() && fraction.is_empty())
            || !whole.trim_start_matches('#').bytes().all(|b| b == b'0')
            || !fraction.trim_start_matches('0').bytes().all(|b| b == b'#')
        {
            return None;
        }
        Some((
            mantissa,
            Self {
                integer_slots: whole.len(),
                exponent_width: exponent.len(),
            },
        ))
    }

    // Rust's exponential format puts one digit ahead of the point.
    fn precision(self, fraction_slots: usize) -> usize {
        self.integer_slots + fraction_slots - 1
    }

    fn float(self, magnitude: f64, fraction_slots: usize) -> String {
        let shortest = format!("{magnitude:e}");
        let Some((digits, power)) = shortest.split_once('e') else {
            return shortest;
        };
        // Only round if digits must be dropped. A wide pattern should
        // pad the decimal digits, never expose the binary remainder.
        let precision = self.precision(fraction_slots);
        if digits.len().saturating_sub(2) > precision {
            // In US MessageFormat a whole-valued double rounds an
            // exact decimal midpoint up (125.0 -> 1.3E2). The same
            // magnitude as a long rounds to even (125 -> 1.2E2).
            // Keep this to exact integers with a single discarded 5.
            let rounded = if magnitude < 9_007_199_254_740_992.0
                && magnitude.fract() == 0.0
                && digits.len() == precision + 3
                && digits.ends_with('5')
            {
                magnitude.next_up()
            } else {
                magnitude
            };
            return format!("{rounded:.precision$e}");
        }
        // The smallest subnormals can have a single round-tripping
        // digit. Keep two when the extra digit preserves the exponent.
        if magnitude.is_subnormal() && digits.len() == 1 && precision > 0 {
            let pair = format!("{magnitude:.1e}");
            if pair.split_once('e').is_some_and(|(_, e)| e == power) {
                return pair;
            }
        }
        shortest
    }

    fn render(self, spec: &DecimalPattern<'_>, negative: bool, rounded: &str) -> String {
        let mut out = spec.start(negative, rounded.len() + self.exponent_width);
        if let Some((mantissa, exponent)) = rounded.split_once('e') {
            let mut power = exponent.parse::<i64>().expect("decimal exponent from Rust");
            let mut digits = mantissa.replace('.', "");
            digits.truncate(digits.trim_end_matches('0').len());

            // An optional integer slot in a multi-slot pattern selects
            // engineering notation. Compute the group after rounding,
            // including when the last kept digit carried into a new group.
            let mut whole = spec.min_int;
            if self.integer_slots > 1 && self.integer_slots > whole {
                let group = i64::try_from(self.integer_slots).expect("slots fit in a string");
                whole = usize::try_from(power.rem_euclid(group)).expect("within group") + 1;
            }
            if !digits.is_empty() {
                power += 1 - i64::try_from(whole).expect("slots fit in a string");
            }
            let minimum = whole.max(spec.min_int + spec.min_frac);
            digits.extend(std::iter::repeat_n(
                '0',
                minimum.saturating_sub(digits.len()),
            ));
            let (integer, fraction) = digits.split_at(whole);
            out.push_str(integer);
            if spec.show_point || !fraction.is_empty() {
                out.push('.');
                out.push_str(fraction);
            }
            out.push('E');
            if power < 0 {
                out.push('-');
            }
            let exponent = power.unsigned_abs().to_string();
            out.extend(std::iter::repeat_n(
                '0',
                self.exponent_width.saturating_sub(exponent.len()),
            ));
            out.push_str(&exponent);
        } else if rounded == "inf" {
            // A finite argument can overflow when scaled by % or ‰.
            out.push('∞');
        } else {
            return "NaN".to_string();
        }
        spec.append_affix(&mut out, spec.suffix);
        out
    }
}

struct DecimalPattern<'a> {
    scientific: Option<Scientific>,
    fixed_decimal: bool,
    prefix: &'a str,
    suffix: &'a str,
    scale: u16,
    message: bool,
    explicit_negative: bool,
    show_point: bool,
    max_frac: usize,
    min_frac: usize,
    min_int: usize,
    group: Option<usize>,
}

// Only unquoted pattern characters can delimit a numeric field or scale
// a value. Two adjacent apostrophes leave the quoting state unchanged.
fn decimal_parts(pattern: &str, message: bool) -> (&str, &str, &str, u16, bool) {
    let mut quoted = false;
    let mut start = pattern.len();
    let mut end = 0;
    let mut scale = 1;
    let mut repeated_scale = false;
    for (at, ch) in pattern.char_indices() {
        match ch {
            '\'' if message => quoted = !quoted,
            _ if quoted => {}
            '#' | '0' | '.' | ',' => {
                start = start.min(at);
                end = at + 1;
            }
            '%' | '‰' if ch == '%' || message => {
                repeated_scale |= scale != 1;
                scale = if ch == '%' { 100 } else { 1000 };
            }
            _ => {}
        }
    }
    let end = end.max(start);
    (
        &pattern[..start],
        &pattern[start..end],
        &pattern[end..],
        scale,
        !repeated_scale && !quoted,
    )
}

impl<'a> DecimalPattern<'a> {
    fn parse(pattern: &'a str, message: bool, negative: bool) -> Self {
        let split = if message && pattern.contains(';') {
            boundary(pattern, ';')
        } else {
            None
        };
        let positive = split.map_or(pattern, |at| &pattern[..at]);
        let (mut prefix, core, mut suffix, scale, mut valid) = decimal_parts(positive, message);
        let mut explicit_negative = false;
        // The second subpattern selects only the negative affixes. Both
        // signs use the same scale, grouping and precision.
        if let Some(at) = split.filter(|_| negative) {
            let (before, body, after, _, valid_negative) =
                decimal_parts(&pattern[at + 1..], message);
            valid &= valid_negative;
            if !body.is_empty() && (prefix, suffix) != (before, after) {
                (prefix, suffix) = (before, after);
                explicit_negative = true;
            }
        }
        let (core, scientific) = if message && valid {
            Scientific::parse(core).map_or((core, None), |(base, sci)| (base, Some(sci)))
        } else {
            (core, None)
        };
        let (int_pat, frac_pat) = match core.split_once('.') {
            Some((i, f)) => (i, f),
            None => (core, ""),
        };
        let digit_slots = |s: &str| s.chars().filter(|c| matches!(c, '0' | '#')).count();
        // A message pattern with no integer slots and only optional
        // fraction slots still prints one fraction digit: .## gives .0
        // for zero and 1.0 for one. With #.## the integer supplies it.
        let mut min_frac = frac_pat.chars().filter(|c| *c == '0').count();
        if message
            && int_pat.is_empty()
            && !frac_pat.is_empty()
            && frac_pat.bytes().all(|c| c == b'#')
        {
            min_frac = 1;
        }
        let mut min_int = int_pat.chars().filter(|c| *c == '0').count();
        if scientific.is_some() && !int_pat.is_empty() && core.contains('.') && min_frac == 0 {
            min_int = min_int.max(1);
        }
        // Keep the previous fallback for unrecognized number patterns.
        let fixed_decimal = message
            && valid
            && scientific.is_none()
            && !core.is_empty()
            && !suffix.starts_with('E')
            && !int_pat.ends_with(',')
            && int_pat
                .trim_start_matches(['#', ','])
                .bytes()
                .all(|b| matches!(b, b'0' | b','))
            && frac_pat.trim_start_matches('0').bytes().all(|b| b == b'#');
        DecimalPattern {
            scientific,
            fixed_decimal,
            prefix,
            suffix,
            scale,
            message,
            explicit_negative,
            max_frac: digit_slots(frac_pat),
            min_frac,
            show_point: message
                && core.ends_with('.')
                && frac_pat.is_empty()
                && int_pat.ends_with(['#', '0']),
            min_int,
            group: int_pat
                .rsplit_once(',')
                .map(|(_, tail)| digit_slots(tail))
                .filter(|g| *g > 0),
        }
    }

    fn append_affix(&self, out: &mut String, text: &str) {
        if !self.message || !text.contains(['\'', '¤']) {
            out.push_str(text);
            return;
        }
        let mut chars = text.chars().peekable();
        let mut quoted = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\'' if chars.next_if_eq(&'\'').is_none() => quoted = !quoted,
                // Use the same US currency as the named currency style.
                '¤' if !quoted => out.push_str(if chars.next_if_eq(&'¤').is_some() {
                    "USD"
                } else {
                    "$"
                }),
                _ => out.push(ch),
            }
        }
    }

    fn start(&self, negative: bool, width: usize) -> String {
        let mut out = String::with_capacity(1 + self.prefix.len() + width + self.suffix.len());
        if negative && !self.explicit_negative {
            out.push('-');
        }
        self.append_affix(&mut out, self.prefix);
        out
    }

    /// Assemble sign, literal prefix, zero-padded/grouped integer digits,
    /// the fraction trimmed down to the `0` slots, and the literal suffix.
    /// `int_digits`/`frac_digits` are bare ASCII digit strings.
    fn render(&self, negative: bool, int_digits: &str, frac_digits: &str) -> String {
        // Trim trailing fraction zeros down to min_frac (the `#` slots).
        let mut frac = frac_digits;
        while frac.len() > self.min_frac && frac.ends_with('0') {
            frac = &frac[..frac.len() - 1];
        }

        // Zero-pad the integer digits to min_int, then insert separators.
        let mut int_str = "0".repeat(self.min_int.saturating_sub(int_digits.len()));
        if !(self.message && self.min_int == 0 && self.min_frac > 0 && int_digits == "0") {
            int_str.push_str(int_digits);
        }
        if let Some(g) = self.group {
            int_str = group_separated(&int_str, g);
        }

        let mut out = self.start(negative, int_str.len() + 1 + frac.len());
        out.push_str(&int_str);
        if self.show_point || !frac.is_empty() {
            out.push('.');
            out.push_str(frac);
            out.extend(std::iter::repeat_n(
                '0',
                self.min_frac.saturating_sub(frac.len()),
            ));
        }
        self.append_affix(&mut out, self.suffix);
        out
    }
}

/// Insert `,` separators into a bare digit string every `group` digits,
/// counting from the right (`group_separated("1234567", 3)` → `"1,234,567"`).
pub(crate) fn group_separated(digits: &str, group: usize) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / group);
    let mut remaining = digits.len();
    for c in digits.chars() {
        out.push(c);
        remaining -= 1;
        if remaining > 0 && remaining % group == 0 {
            out.push(',');
        }
    }
    out
}

/// A missing argument is shown as NaN. A pattern applied to an
/// incompatible type remains visible in the resulting text.
pub(crate) fn message(fmt: &str, subs: &[Value], mintick: f64) -> Option<String> {
    let result = format_placeholders(fmt, subs, |out, value, pattern| {
        if matches!(pattern, Some(Pattern::Utc(_))) && !matches!(value, Value::Int(_) | Value::Na) {
            return Ok(false);
        }
        if let Value::String(text) = value {
            if text.len() > MAX_STRING_LEN.saturating_sub(out.len()) {
                return Err(());
            }
        }
        append_scalar(out, value, pattern, mintick);
        if out.len() > MAX_STRING_LEN {
            return Err(());
        }
        Ok(true)
    })
    .ok()?;
    (result.len() <= MAX_STRING_LEN).then_some(result)
}

#[derive(Clone, Copy)]
pub(crate) enum Pattern<'a> {
    Number(&'a str),
    Utc(&'a str),
}

// Both a plain numeric substitution and an explicit number modifier
// use grouped thousands and up to three decimals. The default for
// str.tostring is independent.
const MESSAGE_NUMBER: &str = "#,##0.###";

const MAX_CHOICE_DEPTH: usize = 16;

/// Substitute plain, numeric, UTC timestamp and choice placeholders in a format string
/// with stringified args (see `placeholder` for the `MessageFormat`
/// subset). Apostrophes quote literal text (`'{'` is a `{`, `''` an
/// apostrophe), and `{{`/`}}` escape literal braces. A `{` that opens no valid
/// field (an out-of-range index, a malformed body, an unsupported type or no
/// closing brace) is literal text, and the scan continues with the next
/// character. Java throws on most of those; copying the brace keeps rendering
/// total and still fills the fields inside a JSON-like group. `na` args
/// stringify to `"NaN"`.
/// The callback returns false without writing when the argument type
/// cannot use the pattern. Keep the complete original field in that case.
pub(crate) fn format_placeholders<E>(
    fmt: &str,
    subs: &[Value],
    mut append: impl FnMut(&mut String, &Value, Option<Pattern<'_>>) -> Result<bool, E>,
) -> Result<String, E> {
    let mut out = String::with_capacity(fmt.len());
    format_into(&mut out, fmt, subs, &mut append, 0)?;
    Ok(out)
}

/// Every closed `{` outside quoted text with its `}`, in opening order. One
/// pass finds them all, so nested groups that turn out to be literal are not
/// scanned again. Two successive apostrophes leave the quote state unchanged.
fn brace_pairs(fmt: &str) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut open = Vec::new();
    let mut quoted = false;
    for (at, byte) in fmt.bytes().enumerate() {
        match byte {
            b'\'' => quoted = !quoted,
            _ if quoted => {}
            b'{' => {
                open.push(pairs.len());
                pairs.push((at, usize::MAX));
            }
            b'}' => {
                if let Some(index) = open.pop() {
                    pairs[index].1 = at;
                }
            }
            _ => {}
        }
    }
    pairs.retain(|(_, close)| *close != usize::MAX);
    pairs
}

// A choice may itself contain placeholders. Use one output buffer, and
// bound rescans and stack growth even for deeply nested input text.
fn format_into<E>(
    out: &mut String,
    fmt: &str,
    subs: &[Value],
    append: &mut impl FnMut(&mut String, &Value, Option<Pattern<'_>>) -> Result<bool, E>,
    depth: usize,
) -> Result<(), E> {
    let bytes = fmt.as_bytes();
    let mut pairs = brace_pairs(fmt).into_iter().peekable();
    // Closing braces of the enclosing choice fields that stay literal. They
    // count toward the nesting limit, which bounds how often their arms are
    // parsed again.
    let mut literal_choices: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'}' if literal_choices.last() == Some(&i) => {
                literal_choices.pop();
                out.push('}');
                i += 1;
            }
            // In format strings an apostrophe starts or ends a quoted
            // section: text between two apostrophes is copied literally, so `'{'` writes a
            // `{`, and `''` writes one apostrophe, inside or outside a quoted
            // span (Java `MessageFormat`). An unclosed span runs to the end.
            b'\'' if i + 1 < bytes.len() && bytes[i + 1] == b'\'' => {
                out.push('\'');
                i += 2;
            }
            b'\'' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                            out.push('\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let ch_len = utf8_len(bytes[i]);
                    out.push_str(&fmt[i..i + ch_len]);
                    i += ch_len;
                }
            }
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                out.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') && literal_choices.last() != Some(&(i + 1)) => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                while pairs.next_if(|(open, _)| *open < i).is_some() {}
                if let Some((_, end)) = pairs.next_if(|(open, _)| *open == i) {
                    let body = &fmt[i + 1..end];
                    if let Some((value, pattern)) = placeholder(body)
                        .and_then(|(index, pattern)| subs.get(index).map(|value| (value, pattern)))
                    {
                        if !append(out, value, pattern)? {
                            out.push_str(&fmt[i..=end]);
                        }
                        i = end + 1;
                        continue;
                    }
                    if let Some((index, style)) = choice(body) {
                        let depth = depth + literal_choices.len();
                        let arm = (depth < MAX_CHOICE_DEPTH)
                            .then(|| choose(style, subs.get(index)?))
                            .flatten();
                        if let Some(arm) = arm {
                            format_into(out, arm, subs, append, depth + 1)?;
                            i = end + 1;
                            continue;
                        }
                        literal_choices.push(end);
                    }
                }
                out.push('{');
                i += 1;
            }
            _ => {
                // Copy one UTF-8 character.
                let ch_len = utf8_len(bytes[i]);
                out.push_str(&fmt[i..i + ch_len]);
                i += ch_len;
            }
        }
    }
    Ok(())
}

// Named styles use the same English UTC formatter as explicit patterns.
// A custom pattern keeps whitespace and quoted literals as written.
fn time_pattern<'a>(kind: &str, style: Option<&'a str>) -> &'a str {
    let pattern = style.unwrap_or_default();
    let keyword = pattern.trim();
    if !["", "short", "medium", "long", "full"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(keyword))
    {
        return pattern;
    }
    match (kind.eq_ignore_ascii_case("date"), keyword) {
        (true, s) if s.eq_ignore_ascii_case("short") => "M/d/yy",
        (true, s) if s.eq_ignore_ascii_case("long") => "MMMM d, yyyy",
        (true, s) if s.eq_ignore_ascii_case("full") => "EEEE, MMMM d, yyyy",
        (true, _) => "MMM d, yyyy",
        (false, s) if s.eq_ignore_ascii_case("short") => "h:mm a",
        (false, s) if s.eq_ignore_ascii_case("long") => "h:mm:ss a z",
        (false, s) if s.eq_ignore_ascii_case("full") => "h:mm:ss a zzzz",
        (false, _) => "h:mm:ss a",
    }
}

// Find the next separator outside nested substitutions and quoted text.
// Two successive apostrophes leave the quote state unchanged.
fn boundary(text: &str, separator: char) -> Option<usize> {
    let mut quoted = false;
    let mut nested = 0usize;
    for (at, ch) in text.char_indices() {
        match ch {
            '\'' => quoted = !quoted,
            _ if quoted => {}
            _ if nested == 0 && ch == separator => return Some(at),
            '{' => nested += 1,
            '}' => nested = nested.checked_sub(1)?,
            _ => {}
        }
    }
    None
}

// Check every limit, but only substitute the selected text. A number
// below the first limit takes the first arm. A strict boundary at n
// follows an inclusive boundary at n.
fn choose<'a>(mut style: &'a str, value: &Value) -> Option<&'a str> {
    let number = match value {
        Value::Int(n) => *n as f64,
        Value::Float(n) => *n,
        Value::Na => f64::NAN,
        _ => return None,
    };
    let mut last = None;
    let mut selected = None;
    loop {
        let at = boundary(style, '|').unwrap_or(style.len());
        let arm = &style[..at];
        let (op, symbol) = arm
            .char_indices()
            .find(|(_, ch)| matches!(ch, '#' | '≤' | '<'))?;
        let limit = match arm[..op].trim() {
            "-∞" => f64::NEG_INFINITY,
            "∞" | "+∞" => f64::INFINITY,
            s => s.parse::<f64>().ok()?,
        };
        let strict = symbol == '<';
        if limit.is_nan() || last.is_some_and(|prev| prev >= (limit, strict)) {
            return None;
        }
        last = Some((limit, strict));
        if selected.is_none() || number > limit || (!strict && number == limit) {
            selected = Some(&arm[op + symbol.len_utf8()..]);
        }
        if at == style.len() {
            return if number.is_nan() {
                Some("NaN")
            } else {
                selected
            };
        }
        style = &style[at + 1..];
    }
}

/// The argument index of a field body and the text after its comma, if any.
/// Stop at the first character that cannot belong to an index, so a long
/// literal group is not searched for a comma.
fn field_index(body: &str) -> Option<(usize, Option<&str>)> {
    let end = body
        .find(|ch: char| ch != '+' && !ch.is_ascii_digit())
        .unwrap_or(body.len());
    let index = body[..end].parse().ok()?;
    match &body[end..] {
        "" => Some((index, None)),
        rest => Some((index, Some(rest.strip_prefix(',')?))),
    }
}

/// The index and style of a `choice` field body.
fn choice(body: &str) -> Option<(usize, &str)> {
    let (index, spec) = field_index(body)?;
    let (kind, style) = spec?.split_once(',')?;
    kind.trim()
        .eq_ignore_ascii_case("choice")
        .then_some((index, style))
}

/// Parse one `{…}` placeholder body (the text between the braces) for
/// `format_placeholders`. Supports `N`, `N,number`, and `N,number,style`
/// where style is `integer`/`currency`/`percent` (Java's en-US keyword
/// formats, expressed as their `DecimalFormat` patterns) or a custom pattern
/// (see `format_pattern`). Java trims and lowercases the type and style when
/// matching keywords but keeps a custom pattern's whitespace as literal text
/// (`{0, number, #}` renders `" 3"`); we do the same. Returns `None` — leave
/// the text verbatim — for malformed or out-of-range indices and for
/// unknown modifiers. Named date and time styles use English UTC patterns.
fn placeholder(body: &str) -> Option<(usize, Option<Pattern<'_>>)> {
    let (index, spec) = field_index(body)?;
    let Some(spec) = spec else {
        return Some((index, None));
    };
    let (ty, style) = match spec.split_once(',') {
        Some((ty, style)) => (ty, Some(style)),
        None => (spec, None),
    };
    let ty = ty.trim();
    if ty.eq_ignore_ascii_case("date") || ty.eq_ignore_ascii_case("time") {
        return Some((index, Some(Pattern::Utc(time_pattern(ty, style)))));
    }
    if !ty.eq_ignore_ascii_case("number") {
        return None;
    }
    let pattern = match style {
        // Bare `{N,number}` (or an empty style): Java's en-US default
        // number format.
        None => MESSAGE_NUMBER,
        Some(style) => match style.trim() {
            "" => MESSAGE_NUMBER,
            s if s.eq_ignore_ascii_case("integer") => "#,##0",
            s if s.eq_ignore_ascii_case("currency") => "$#,##0.00",
            s if s.eq_ignore_ascii_case("percent") => "#,##0%",
            _ => style,
        },
    };
    Some((index, Some(Pattern::Number(pattern))))
}

/// Append a scalar while keeping all digits of an integer.
pub(crate) fn append_scalar(
    out: &mut String,
    value: &Value,
    pattern: Option<Pattern<'_>>,
    mintick: f64,
) {
    let pattern = match pattern {
        Some(Pattern::Utc(style)) => {
            if let Value::Int(ms) = value {
                out.push_str(&crate::session::format_message_time(*ms, style));
                return;
            }
            None
        }
        Some(Pattern::Number(style)) => Some(style),
        None => Some(MESSAGE_NUMBER),
    };
    match (value, pattern) {
        (Value::String(s), _) => out.push_str(s),
        (Value::Float(v), Some(pattern)) => out.push_str(&format_pattern(*v, pattern)),
        (Value::Int(i), Some(pattern)) => out.push_str(&format_pattern_int(*i, pattern)),
        _ => out.push_str(&tostring_value(value, pattern, mintick)),
    }
}

/// Byte length of the UTF-8 character whose leading byte is `b`.
pub(crate) fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// `str.tonumber` grammar: an optional sign, decimal digits with a single
/// optional `.`. Returns `Value::Float` or `na` (never `Int`, so the result
/// is always a float). Leading/trailing spaces are tolerated.
pub(crate) fn parse_pine_number(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() {
        return Value::Na;
    }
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
            _ => return Value::Na,
        }
    }
    if !saw_digit {
        return Value::Na;
    }
    match t.parse::<f64>() {
        Ok(v) => Value::from_f64(v),
        Err(_) => Value::Na,
    }
}

/// `str.substring(source, begin[, end])` over Unicode code points. `begin`
/// is inclusive and `end` exclusive. `str.substring` rejects
/// invalid starts and reversed ranges; an omitted or oversized end uses len.
pub(crate) fn str_substring(source: &str, begin: f64, end: Option<f64>) -> Result<Value, String> {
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
    Ok(Value::String(
        chars[b as usize..e.min(len) as usize].iter().collect(),
    ))
}

/// Defensive upper bound (in bytes) on any string a single VM operation will
/// build. This cap is generous for ordinary scripts while ensuring
/// string-growing ops (`str.repeat`, `+`/`StrConcat`,
/// `str.replace[_all]`, …) can never allocate unboundedly — e.g. a doubling
/// loop like `s := s + s` yields `na` instead of exhausting memory.
pub(crate) const MAX_STRING_LEN: usize = 1_000_000;

/// `str.replace_all`: replace every non-overlapping occurrence. An empty
/// target is a no-op (avoids an infinite match). A result that would exceed
/// the defensive size cap yields `na` rather
/// than allocating unboundedly — otherwise `s := str.replace_all(s, "a", "aa")`
/// in a loop doubles the string every iteration.
pub(crate) fn str_replace_all(source: &str, target: &str, replacement: &str) -> Value {
    if target.is_empty() {
        return Value::String(source.to_string());
    }
    // Project the grown length without allocating (only grows when the
    // replacement is longer than the target).
    if replacement.len() > target.len() {
        let matches = source.matches(target).count();
        let growth = matches.saturating_mul(replacement.len() - target.len());
        if source.len().saturating_add(growth) > MAX_STRING_LEN {
            return Value::Na;
        }
    }
    Value::String(source.replace(target, replacement))
}

/// `str.replace`: replace the `occurrence`-th (0-based) non-overlapping
/// occurrence of `target`. A missing occurrence or empty target returns the
/// source unchanged. A single replacement grows the string by at most
/// `replacement.len() - target.len()`; a result past the defensive size cap
/// yields `na` so a `var` string cannot grow without bound across bars.
pub(crate) fn str_replace_nth(
    source: &str,
    target: &str,
    replacement: &str,
    occurrence: f64,
) -> Value {
    if target.is_empty() || occurrence < 0.0 {
        return Value::String(source.to_string());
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
                return Value::Na;
            }
            let mut out = String::with_capacity(source.len());
            out.push_str(&source[..at]);
            out.push_str(replacement);
            out.push_str(&source[at + target.len()..]);
            return Value::String(out);
        }
        count += 1;
        search_from = at + target.len();
    }
    Value::String(source.to_string())
}

/// `str.repeat(source, count[, separator])`. `count = 0` → empty string;
/// negative counts are treated as 0. A large count that would exceed a
/// defensive size cap yields `na` rather than allocating unboundedly.
///
/// The loop below runs `count` times, so `count` must be bounded by the size
/// cap before it starts. The cap bounds it only when a repeat contributes at
/// least one byte: with an empty source and separator the projection is zero
/// for every count, so that case returns the (empty) result directly.
pub(crate) fn str_repeat(source: &str, count: f64, separator: &str) -> Value {
    if count < 0.0 || (source.is_empty() && separator.is_empty()) {
        return Value::String(String::new());
    }
    let n = count as usize;
    if n == 0 {
        return Value::String(String::new());
    }
    // Defensive cap: strings are bounded at MAX_STRING_LEN bytes; refuse
    // to build anything wildly larger.
    let approx = source
        .len()
        .saturating_mul(n)
        .saturating_add(separator.len().saturating_mul(n));
    if approx > MAX_STRING_LEN {
        return Value::Na;
    }
    let mut out = String::with_capacity(approx);
    for i in 0..n {
        if i > 0 {
            out.push_str(separator);
        }
        out.push_str(source);
    }
    Value::String(out)
}

#[cfg(test)]
mod repeat_saturating_sum_tests {
    use super::{str_repeat, MAX_STRING_LEN};
    use crate::Value;

    #[test]
    fn two_nonempty_contributors_refuse_an_overflowing_sum() {
        // Both supported pointer widths (32 and 64) have an exactly
        // representable power of two whose doubled byte count overflows usize.
        let n = 1usize << (usize::BITS - 1);
        let count = n as f64;
        assert_eq!(count as usize, n, "the regression count must remain exact");
        assert_eq!(str_repeat("x", count, ","), Value::Na);
    }

    #[test]
    fn cap_and_separator_policy_remain_conservative() {
        let count = MAX_STRING_LEN / 2;
        let Value::String(result) = str_repeat("x", count as f64, ",") else {
            panic!("the conservative projected length equals the cap");
        };
        assert_eq!(result.len(), count * 2 - 1);
        assert!(result.starts_with("x,x") && result.ends_with(",x"));
        assert_eq!(str_repeat("x", (count + 1) as f64, ","), Value::Na);
        // Exact output length would equal the cap here, but the established
        // projection counts n separators rather than n-1 and must still refuse.
        assert_eq!(str_repeat("", (MAX_STRING_LEN + 1) as f64, "-"), Value::Na);
        assert_eq!(
            str_repeat("x", MAX_STRING_LEN as f64, ""),
            Value::String("x".repeat(MAX_STRING_LEN))
        );
    }

    #[test]
    fn empty_and_zero_results_do_not_change() {
        for count in [f64::INFINITY, f64::MAX, i64::MAX as f64] {
            assert_eq!(str_repeat("", count, ""), Value::String(String::new()));
        }
        for count in [0.0, -1.0, 0.5, f64::NAN] {
            assert_eq!(str_repeat("x", count, ","), Value::String(String::new()));
        }
        assert_eq!(str_repeat("ab", 3.0, "-"), Value::String("ab-ab-ab".into()));
        assert_eq!(str_repeat("", 3.0, "-"), Value::String("--".into()));
    }
}
