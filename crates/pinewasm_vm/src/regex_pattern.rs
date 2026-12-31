//! Read a Pine regular expression by Pine's rules and write it for the regex
//! engine. The engine has a dialect of its own: Unicode classes by default,
//! `\h` as a hexadecimal digit and `(?U)` as lazy matching, for example. The
//! translator keeps every modifier itself and writes each item so that it
//! stands alone. Syntax that it does not know is refused, never passed on.

use crate::{
    RuntimeError, RuntimeErrorKind, Vm, MAX_REGEX_MEMO_BYTES, MAX_REGEX_MEMO_ENTRIES,
    MAX_REGEX_PATTERN_BYTES, REGEX_BACKTRACK_LIMIT, REGEX_DELEGATE_DFA_SIZE_LIMIT,
    REGEX_DELEGATE_SIZE_LIMIT,
};
use fancy_regex::{CompileError, Error as EngineError, Regex, RegexBuilder};
use std::collections::HashMap;
use std::sync::Arc;

/// Open groups at one time. The engine has the same limit.
const MAX_GROUP_DEPTH: usize = 64;
/// A class without members. Unlike `(?!)` it can carry a quantifier.
const NEVER: &str = r"[^\s\S]";
/// The end of the text, or just before one final newline.
const END: &str = r"(?=\n?\z)";
/// Comes before each property name that the engine looks up.
const PROPERTY: &str = r"\p{";
const WORD_BOUNDARY: &str =
    "(?:(?=[0-9A-Za-z_])(?<![0-9A-Za-z_])|(?<=[0-9A-Za-z_])(?![0-9A-Za-z_]))";
const NO_WORD_BOUNDARY: &str =
    "(?:(?=[0-9A-Za-z_])(?<=[0-9A-Za-z_])|(?![0-9A-Za-z_])(?<![0-9A-Za-z_]))";
const DIGIT: &str = "0-9";
const WORD: &str = "0-9A-Za-z_";
const SPACE: &str = r"\t-\r ";
const HORIZONTAL_SPACE: &str =
    r"\t \u{A0}\u{1680}\u{180E}\u{2000}-\u{200A}\u{202F}\u{205F}\u{3000}";

/// POSIX classes in Java notation: the name, the default ASCII set and the
/// set with `(?U)`.
const POSIX: [(&str, &str, &str); 13] = [
    ("Lower", "a-z", r"\p{Lowercase}"),
    ("Upper", "A-Z", r"\p{Uppercase}"),
    ("ASCII", r"\x00-\x7F", r"\x00-\x7F"),
    ("Alpha", "A-Za-z", r"\p{Alphabetic}"),
    ("Digit", DIGIT, r"\p{Nd}"),
    ("Alnum", "0-9A-Za-z", r"\p{Alphabetic}\p{Nd}"),
    ("Punct", r"!-/:-@\[-`{-~", r"\p{P}"),
    ("Graph", "!-~", r"[^\p{White_Space}\p{Cc}\p{Cn}]"),
    ("Print", " -~", r"\p{Zs}[^\p{White_Space}\p{Cc}\p{Cn}]"),
    ("Blank", r"\t ", r"\t\p{Zs}"),
    ("Cntrl", r"\x00-\x1F\x7F", r"\p{Cc}"),
    ("XDigit", "0-9A-Fa-f", r"\p{Nd}\p{Hex_Digit}"),
    ("Space", SPACE, r"\p{White_Space}"),
];

/// Unicode blocks by their name without spaces. The engine has no blocks.
/// The list in `docs/language-support.md` names the same blocks.
const BLOCKS: [(&str, &str); 32] = [
    ("BasicLatin", r"\u{0}-\u{7F}"),
    ("Latin-1Supplement", r"\u{80}-\u{FF}"),
    ("LatinExtended-A", r"\u{100}-\u{17F}"),
    ("LatinExtended-B", r"\u{180}-\u{24F}"),
    ("GreekandCoptic", r"\u{370}-\u{3FF}"),
    ("Greek", r"\u{370}-\u{3FF}"),
    ("Cyrillic", r"\u{400}-\u{4FF}"),
    ("Hebrew", r"\u{590}-\u{5FF}"),
    ("Arabic", r"\u{600}-\u{6FF}"),
    ("Thai", r"\u{E00}-\u{E7F}"),
    ("GeneralPunctuation", r"\u{2000}-\u{206F}"),
    ("SuperscriptsandSubscripts", r"\u{2070}-\u{209F}"),
    ("CurrencySymbols", r"\u{20A0}-\u{20CF}"),
    ("LetterlikeSymbols", r"\u{2100}-\u{214F}"),
    ("NumberForms", r"\u{2150}-\u{218F}"),
    ("Arrows", r"\u{2190}-\u{21FF}"),
    ("MathematicalOperators", r"\u{2200}-\u{22FF}"),
    ("MiscellaneousTechnical", r"\u{2300}-\u{23FF}"),
    ("BoxDrawing", r"\u{2500}-\u{257F}"),
    ("BlockElements", r"\u{2580}-\u{259F}"),
    ("GeometricShapes", r"\u{25A0}-\u{25FF}"),
    ("MiscellaneousSymbols", r"\u{2600}-\u{26FF}"),
    ("Dingbats", r"\u{2700}-\u{27BF}"),
    ("CJKSymbolsandPunctuation", r"\u{3000}-\u{303F}"),
    ("Hiragana", r"\u{3040}-\u{309F}"),
    ("Katakana", r"\u{30A0}-\u{30FF}"),
    ("CJKUnifiedIdeographs", r"\u{4E00}-\u{9FFF}"),
    ("HangulSyllables", r"\u{AC00}-\u{D7AF}"),
    ("HalfwidthandFullwidthForms", r"\u{FF00}-\u{FFEF}"),
    ("MiscellaneousSymbolsandPictographs", r"\u{1F300}-\u{1F5FF}"),
    ("Emoticons", r"\u{1F600}-\u{1F64F}"),
    ("TransportandMapSymbols", r"\u{1F680}-\u{1F6FF}"),
];

/// Where the newlines of a text are, as far as `$` and `\Z` can tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FinalNewline {
    /// The text does not end in a newline.
    Absent,
    /// The final newline is the only one.
    Only,
    /// Other newlines come before the final one.
    AfterOthers,
}

/// What a pattern can depend on in the text that it searches. `$` and `\b`
/// need slow lookarounds in general, but not for every text, so a pattern
/// with one of them has more than one translated form.
#[derive(Clone, Copy)]
struct TextShape {
    ascii: bool,
    end: FinalNewline,
}

impl TextShape {
    fn of(text: &str) -> Self {
        let end = match text.strip_suffix('\n') {
            None => FinalNewline::Absent,
            Some(rest) if rest.contains('\n') => FinalNewline::AfterOthers,
            Some(_) => FinalNewline::Only,
        };
        Self {
            ascii: text.is_ascii(),
            end,
        }
    }
}

/// The part of a [`TextShape`] that one translated form relied on.
#[derive(Clone, Copy, Default)]
struct UsedShape {
    ascii: Option<bool>,
    end: Option<FinalNewline>,
}

impl UsedShape {
    fn fits(self, text: TextShape) -> bool {
        self.ascii.is_none_or(|ascii| ascii == text.ascii)
            && self.end.is_none_or(|end| end == text.end)
    }
}

#[derive(Debug)]
enum PatternError {
    /// Syntax that has no known meaning in Pine, or none the engine can give.
    Unsupported(String),
    /// A pattern that is wrong in itself.
    Malformed(&'static str),
}

impl PatternError {
    fn message(&self) -> String {
        match self {
            Self::Unsupported(syntax) => {
                format!("`str.match` does not support `{syntax}` in a pattern")
            }
            Self::Malformed(reason) => format!("`str.match` invalid regex pattern: {reason}"),
        }
    }
}

fn unsupported(syntax: impl Into<String>) -> PatternError {
    PatternError::Unsupported(syntax.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// A character without a backslash. It can have a meaning.
    Raw(char),
    /// A character that stands for itself.
    Literal(char),
    /// A backslash and an ASCII letter or digit.
    Escape(char),
}

/// Pine's comments mode ignores ASCII white space.
fn is_ignored_space(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ')
}

/// Splits a pattern into tokens and resolves quoted regions, character
/// references and comments.
#[derive(Clone)]
struct Reader<'p> {
    rest: &'p str,
    quoted: bool,
}

impl<'p> Reader<'p> {
    fn advance(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn eat(&mut self, prefix: &str) -> bool {
        let rest = self.rest.strip_prefix(prefix);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn eat_digits(&mut self) -> &'p str {
        let after = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = &self.rest[..self.rest.len() - after.len()];
        self.rest = after;
        digits
    }

    /// The text up to `close`, which is consumed too.
    fn eat_through(&mut self, close: char) -> Option<&'p str> {
        let (inner, rest) = self.rest.split_once(close)?;
        self.rest = rest;
        Some(inner)
    }

    fn next(&mut self, comments_mode: bool) -> Result<Option<Token>, PatternError> {
        loop {
            if self.quoted {
                if self.eat(r"\E") {
                    self.quoted = false;
                    continue;
                }
                return Ok(self.advance().map(Token::Literal));
            }
            if self.eat(r"\Q") {
                self.quoted = true;
                continue;
            }
            let Some(c) = self.advance() else {
                return Ok(None);
            };
            if comments_mode && is_ignored_space(c) {
                continue;
            }
            if comments_mode && c == '#' {
                self.rest = self.rest.split_once('\n').map_or("", |(_, rest)| rest);
                continue;
            }
            if c != '\\' {
                return Ok(Some(Token::Raw(c)));
            }
            return match self.advance() {
                None => Err(PatternError::Malformed(
                    "a backslash has no character after it",
                )),
                Some('x') => self.code_point(2),
                Some('u') => self.code_point(4),
                Some(c) if c.is_ascii_alphanumeric() => Ok(Token::Escape(c)),
                Some(c) => Ok(Token::Literal(c)),
            }
            .map(Some);
        }
    }

    /// The digits of `\x61`, `\u2014` or `\x{2014}`.
    fn code_point(&mut self, digits: usize) -> Result<Token, PatternError> {
        let hex = if self.eat("{") {
            self.eat_through('}')
        } else {
            let hex = self.rest.get(..digits);
            self.rest = &self.rest[hex.map_or(0, str::len)..];
            hex
        };
        hex.filter(|hex| hex.chars().all(|c| c.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .and_then(char::from_u32)
            .map(Token::Literal)
            .ok_or(PatternError::Malformed(
                r"a \x or \u reference does not name a Unicode character",
            ))
    }
}

/// The active pattern modifiers.
#[derive(Clone, Copy, Default)]
struct Modifiers {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    unicode: bool,
    comments: bool,
}

struct Summary {
    /// The number of capturing groups.
    groups: usize,
    used: UsedShape,
}

struct Translator<'p, F> {
    reader: Reader<'p>,
    modifiers: Modifiers,
    /// The modifiers to restore at the end of each open group. A modifier
    /// inside a capturing, lookaround or atomic group stays active after it.
    open: Vec<Option<Modifiers>>,
    text: TextShape,
    /// Capturing groups in the whole pattern.
    groups: usize,
    /// Capturing groups opened so far.
    opened: usize,
    used: UsedShape,
    emit: F,
}

/// Translate `pattern` for texts of the shape `text`. `groups` is the number
/// of capturing groups in the whole pattern, which an earlier call counts.
fn translate(
    pattern: &str,
    text: TextShape,
    groups: usize,
    emit: impl FnMut(&str),
) -> Result<Summary, PatternError> {
    let mut translator = Translator {
        reader: Reader {
            rest: pattern,
            quoted: false,
        },
        modifiers: Modifiers::default(),
        open: Vec::new(),
        text,
        groups,
        opened: 0,
        used: UsedShape::default(),
        emit,
    };
    translator.pattern()?;
    Ok(Summary {
        groups: translator.opened,
        used: translator.used,
    })
}

fn swap_ascii_case(c: char) -> char {
    if c.is_ascii_lowercase() {
        c.to_ascii_uppercase()
    } else {
        c.to_ascii_lowercase()
    }
}

impl<F: FnMut(&str)> Translator<'_, F> {
    fn emit(&mut self, text: &str) {
        (self.emit)(text);
    }

    /// Write a character that stands for itself, inside or outside a class.
    fn emit_literal(&mut self, c: char) {
        // Escaping every punctuation mark would turn < and > into the
        // engine's word-boundary assertions.
        if r"\.+*?()|[]{}^$-&~:".contains(c) {
            self.emit("\\");
        }
        self.emit(c.encode_utf8(&mut [0; 4]));
    }

    fn next(&mut self) -> Result<Option<Token>, PatternError> {
        self.reader.next(self.modifiers.comments)
    }

    fn peek(&self) -> Result<Option<Token>, PatternError> {
        self.reader.clone().next(self.modifiers.comments)
    }

    fn pattern(&mut self) -> Result<(), PatternError> {
        while let Some(token) = self.next()? {
            match token {
                Token::Raw('.') => self.emit(if self.modifiers.dot_all {
                    "(?s:.)"
                } else {
                    "."
                }),
                Token::Raw('^') => self.emit(if self.modifiers.multiline {
                    "(?m:^)"
                } else {
                    "^"
                }),
                Token::Raw('$') if self.modifiers.multiline => self.emit("(?m:$)"),
                Token::Raw('$') | Token::Escape('Z') => self.end_of_text()?,
                Token::Raw(c @ ('|' | '*' | '+' | '?')) => self.emit(c.encode_utf8(&mut [0; 4])),
                Token::Raw('{') => self.braces()?,
                Token::Raw('[') => self.class()?,
                Token::Raw('(') => {
                    if self.open.len() == MAX_GROUP_DEPTH {
                        return Err(PatternError::Malformed("groups are nested too deeply"));
                    }
                    self.open_group()?;
                }
                Token::Raw(')') => {
                    let restore = self.open.pop().ok_or(PatternError::Malformed(
                        "a closing parenthesis has no opening parenthesis",
                    ))?;
                    self.modifiers = restore.unwrap_or(self.modifiers);
                    self.emit(")");
                }
                Token::Raw(c) | Token::Literal(c) => self.literal(c),
                Token::Escape(c) => self.escape(c)?,
            }
        }
        if self.open.is_empty() {
            Ok(())
        } else {
            Err(PatternError::Malformed(
                "an opening parenthesis has no closing parenthesis",
            ))
        }
    }

    fn literal(&mut self, c: char) {
        if !self.modifiers.ignore_case {
            self.emit_literal(c);
        } else if self.modifiers.unicode {
            self.emit("(?i:");
            self.emit_literal(c);
            self.emit(")");
        } else if c.is_ascii_alphabetic() {
            self.emit("[");
            self.emit_literal(c);
            self.emit_literal(swap_ascii_case(c));
            self.emit("]");
        } else {
            self.emit_literal(c);
        }
    }

    /// `$` without multiline mode, or `\Z`. The engine backtracks through a
    /// lookahead, so use it only when a plain anchor would be wrong.
    fn end_of_text(&mut self) -> Result<(), PatternError> {
        self.used.end = Some(self.text.end);
        match self.text.end {
            FinalNewline::Absent => self.emit(r"\z"),
            FinalNewline::Only => self.emit("(?m:$)"),
            FinalNewline::AfterOthers => {
                // The engine refuses a quantifier on a bare lookahead, also
                // when the lookahead is all that a group holds.
                if let Some(Token::Raw('*' | '+' | '?' | '{' | ')')) = self.peek()? {
                    self.emit("(?:");
                    self.emit(END);
                    self.emit("|");
                    self.emit(NEVER);
                    self.emit(")");
                } else {
                    self.emit(END);
                }
            }
        }
        Ok(())
    }

    /// `{n}`, `{n,}`, `{n,m}`, `{n, m}` or `{,m}`. Any other brace is literal.
    fn braces(&mut self) -> Result<(), PatternError> {
        let mut reader = self.reader.clone();
        let comments = self.modifiers.comments;
        let skip = |reader: &mut Reader<'_>, wanted: bool| {
            if wanted {
                reader.rest = reader.rest.trim_start_matches(is_ignored_space);
            }
        };
        skip(&mut reader, comments);
        let least = reader.eat_digits();
        skip(&mut reader, comments);
        let mut most = None;
        if reader.eat(",") {
            skip(&mut reader, true);
            most = Some(reader.eat_digits());
            skip(&mut reader, comments);
        }
        if !reader.eat("}") || least.is_empty() && most.is_none() {
            self.emit_literal('{');
            return Ok(());
        }
        let count = |digits: &str| {
            digits
                .parse::<u32>()
                .map_err(|_| PatternError::Malformed("a quantifier has too large a count"))
        };
        let least = if least.is_empty() { "0" } else { least };
        let lower = count(least)?;
        if let Some(most) = most.filter(|most| !most.is_empty()) {
            if count(most)? < lower {
                return Err(PatternError::Malformed(
                    "the maximum of a quantifier is less than its minimum",
                ));
            }
        }
        self.emit("{");
        self.emit(least);
        if let Some(most) = most {
            self.emit(",");
            self.emit(most);
        }
        self.emit("}");
        self.reader = reader;
        Ok(())
    }

    /// Read what follows `(`.
    fn open_group(&mut self) -> Result<(), PatternError> {
        if self.reader.rest.starts_with('*') {
            return Err(unsupported("(*"));
        }
        if !self.reader.rest.starts_with('?') {
            // Comments mode can put a space here. Without it the engine would
            // read `(` and `?` together.
            if let Some(Token::Raw('*' | '+' | '?')) = self.peek()? {
                return Err(PatternError::Malformed(
                    "a quantifier has nothing before it",
                ));
            }
            self.opened += 1;
            self.emit("(");
            self.open.push(None);
            return Ok(());
        }
        for opener in ["?=", "?!", "?<=", "?<!", "?>"] {
            if self.reader.eat(opener) {
                self.emit("(");
                self.emit(opener);
                self.open.push(None);
                return Ok(());
            }
        }
        if self.reader.eat("?<") {
            let name = self
                .reader
                .eat_through('>')
                .ok_or(PatternError::Malformed("a group name has no end"))?;
            self.opened += 1;
            self.emit("(?<");
            self.emit(name);
            self.emit(">");
            self.open.push(None);
            return Ok(());
        }
        self.modifier_list()
    }

    /// A list such as `(?i)`, or the start of a group such as `(?i:...)`.
    fn modifier_list(&mut self) -> Result<(), PatternError> {
        let list = self.reader.rest;
        let outer = self.modifiers;
        self.reader.advance();
        let mut enable = true;
        let mut empty = true;
        loop {
            let c = self.reader.advance();
            match c {
                Some('i') => self.modifiers.ignore_case = enable,
                Some('m') => self.modifiers.multiline = enable,
                Some('s') => self.modifiers.dot_all = enable,
                Some('U') => self.modifiers.unicode = enable,
                Some('x') => self.modifiers.comments = enable,
                Some('-') if enable => {
                    enable = false;
                    empty = true;
                    continue;
                }
                Some(')') if !empty => {
                    // Keeps a quantifier after the list an error.
                    self.emit("(?:)");
                    return Ok(());
                }
                Some(':') if !empty || enable => {
                    self.emit("(?:");
                    self.open.push(Some(outer));
                    return Ok(());
                }
                None => {
                    return Err(PatternError::Malformed(
                        "an opening parenthesis has no closing parenthesis",
                    ))
                }
                Some(_) => {
                    let read = list.len() - self.reader.rest.len();
                    return Err(unsupported(format!("({}", &list[..read])));
                }
            }
            empty = false;
        }
    }

    fn escape(&mut self, c: char) -> Result<(), PatternError> {
        match c {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' | 'p' | 'P' => {
                let fold = self.modifiers.ignore_case && self.modifiers.unicode;
                if fold {
                    self.emit("(?i:");
                }
                self.predefined_class(c)?;
                if fold {
                    self.emit(")");
                }
            }
            'b' | 'B' => {
                let brace = self.reader.rest.strip_prefix('{');
                if brace.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic())) {
                    return Err(unsupported(format!(r"\{c}{{")));
                }
                // The engine's own assertion uses the Unicode word characters.
                // In an ASCII text they are the same as Pine's.
                if !self.modifiers.unicode {
                    self.used.ascii = Some(self.text.ascii);
                }
                self.emit(match (self.modifiers.unicode || self.text.ascii, c) {
                    (true, 'b') => r"\b",
                    (true, _) => r"\B",
                    (false, 'b') => WORD_BOUNDARY,
                    (false, _) => NO_WORD_BOUNDARY,
                });
            }
            '1'..='9' => {
                let mut number = c as usize - '0' as usize;
                // A further digit belongs to the reference only while a group
                // with that number is open or closed already.
                while let Some(digit) = self.reader.rest.chars().next().and_then(|c| c.to_digit(10))
                {
                    let longer = number * 10 + digit as usize;
                    if longer > self.opened {
                        break;
                    }
                    number = longer;
                    self.reader.advance();
                }
                if number > self.groups {
                    self.emit(NEVER);
                } else {
                    self.open_reference();
                    self.emit(&format!(r"\{number})"));
                }
            }
            'k' => {
                let name = self
                    .reader
                    .rest
                    .strip_prefix('<')
                    .and_then(|rest| rest.split_once('>'))
                    .map(|(name, _)| name);
                let Some(name) = name.filter(|name| {
                    !name.starts_with(char::is_numeric)
                        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                }) else {
                    return Err(unsupported(match name {
                        Some(name) => format!(r"\k<{name}>"),
                        None => r"\k".into(),
                    }));
                };
                self.open_reference();
                self.emit(r"\k<");
                self.emit(name);
                self.emit(">)");
                self.reader.eat_through('>');
            }
            'A' | 'z' | 'G' | 'R' | 't' | 'n' | 'r' | 'f' | 'a' | 'e' | 'v' => {
                self.emit("\\");
                self.emit(c.encode_utf8(&mut [0; 4]));
            }
            _ => return Err(unsupported(format!(r"\{c}"))),
        }
        Ok(())
    }

    /// The engine has no reference that ignores the case of ASCII letters
    /// only: under `(?i)` it also ignores the case of other letters.
    fn open_reference(&mut self) {
        self.emit(if self.modifiers.ignore_case {
            "(?i:"
        } else {
            "(?:"
        });
    }

    /// `\d`, `\w`, `\s`, `\h`, `\p` and their negations, inside or outside a
    /// class.
    fn predefined_class(&mut self, c: char) -> Result<(), PatternError> {
        let set = match c.to_ascii_lowercase() {
            'p' => return self.property(c == 'P'),
            'h' => HORIZONTAL_SPACE,
            _ if self.modifiers.unicode => {
                self.emit("\\");
                self.emit(c.encode_utf8(&mut [0; 4]));
                return Ok(());
            }
            'd' => DIGIT,
            'w' => WORD,
            _ => SPACE,
        };
        self.emit(if c.is_ascii_uppercase() { "[^" } else { "[" });
        self.emit(set);
        self.emit("]");
        Ok(())
    }

    fn property(&mut self, negated: bool) -> Result<(), PatternError> {
        let rest = self.reader.rest;
        let name = if self.reader.eat("{") {
            self.reader.eat_through('}')
        } else {
            self.reader
                .advance()
                .map(|_| &rest[..rest.len() - self.reader.rest.len()])
        }
        .ok_or(PatternError::Malformed(r"a \p has no complete name"))?;
        let (key, value) = name.split_once('=').unwrap_or(("", name));
        let block = if key.eq_ignore_ascii_case("block") || key.eq_ignore_ascii_case("blk") {
            Some(value)
        } else {
            name.strip_prefix("In")
        };
        self.emit(if negated { "[^" } else { "[" });
        // Without Unicode mode, `(?i)` lets a class of one letter case match
        // the ASCII letters of the other.
        let folds = self.modifiers.ignore_case && !self.modifiers.unicode;
        if let Some(block) = block {
            let (_, set) = BLOCKS
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(block))
                .ok_or_else(|| {
                    unsupported(format!(r"\{}{{{name}}}", if negated { 'P' } else { 'p' }))
                })?;
            self.emit(set);
        } else if let Some((posix, ascii, unicode)) = POSIX
            .iter()
            .find(|(known, ..)| known.eq_ignore_ascii_case(name))
        {
            self.emit(if self.modifiers.unicode {
                unicode
            } else if folds && matches!(*posix, "Lower" | "Upper") {
                "A-Za-z"
            } else {
                ascii
            });
        } else {
            self.emit(PROPERTY);
            self.emit(name);
            self.emit("}");
            let value = value
                .get(..2)
                .filter(|is| is.eq_ignore_ascii_case("is"))
                .map_or(value, |_| &value[2..]);
            if folds
                && ["Lu", "Ll", "Lt", "Lowercase", "Uppercase"]
                    .iter()
                    .any(|cased| cased.eq_ignore_ascii_case(value))
            {
                self.emit("A-Za-z");
            }
        }
        self.emit("]");
        Ok(())
    }

    fn open_class(&mut self) {
        self.emit("[");
        if self.reader.eat("^") {
            self.emit("^");
        }
    }

    /// A class from after its `[` through its `]`, with the nested classes.
    fn class(&mut self) -> Result<(), PatternError> {
        let fold_unicode = self.modifiers.ignore_case && self.modifiers.unicode;
        if fold_unicode {
            self.emit("(?i:");
        }
        self.open_class();
        let mut depth = 1usize;
        // A `]` that comes first is literal.
        let mut first = true;
        while depth > 0 {
            let token = self
                .next()?
                .ok_or(PatternError::Malformed("a character class has no end"))?;
            match token {
                Token::Raw(']') if !first => {
                    self.emit("]");
                    depth -= 1;
                }
                Token::Raw('[') => {
                    self.refuse_bracketed_posix_class()?;
                    self.open_class();
                    depth += 1;
                    first = true;
                    continue;
                }
                Token::Raw('&') if self.peek()? == Some(Token::Raw('&')) => {
                    self.next()?;
                    self.emit("&&");
                }
                Token::Escape(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' | 'p' | 'P')) => {
                    self.predefined_class(c)?;
                }
                _ => self.class_range(token)?,
            }
            first = false;
        }
        if fold_unicode {
            self.emit(")");
        }
        Ok(())
    }

    /// `[[:alpha:]]` is a class name in other engines and a plain list of
    /// characters by Pine's rules. Refuse it, because either reading would
    /// surprise someone.
    fn refuse_bracketed_posix_class(&self) -> Result<(), PatternError> {
        let rest = self.reader.rest;
        let Some(name) = rest.strip_prefix(':') else {
            return Ok(());
        };
        let name = name.strip_prefix('^').unwrap_or(name);
        let after = name.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if after.len() < name.len() && after.starts_with(":]") {
            let name = &rest[..rest.len() - after.len()];
            return Err(unsupported(format!("[{name}:]")));
        }
        Ok(())
    }

    /// One character of a class, or the range that it starts.
    fn class_range(&mut self, token: Token) -> Result<(), PatternError> {
        let start = class_character(token)?;
        let mut end = start;
        let mut ahead = self.reader.clone();
        if ahead.next(self.modifiers.comments)? == Some(Token::Raw('-')) {
            match ahead.next(self.modifiers.comments)? {
                // The dash is literal here.
                None | Some(Token::Raw('[' | ']')) => {}
                Some(token) => {
                    end = class_character(token)?;
                    self.reader = ahead;
                }
            }
        }
        if end < start {
            return Err(PatternError::Malformed(
                "the end of a character range is less than its start",
            ));
        }
        self.emit_range(start, end);
        if self.modifiers.ignore_case && !self.modifiers.unicode {
            for (low, high) in [('a', 'z'), ('A', 'Z')] {
                let (low, high) = (low.max(start), high.min(end));
                if low <= high {
                    self.emit_range(swap_ascii_case(low), swap_ascii_case(high));
                }
            }
        }
        Ok(())
    }

    fn emit_range(&mut self, start: char, end: char) {
        self.emit_literal(start);
        if end != start {
            self.emit("-");
            self.emit_literal(end);
        }
    }
}

fn class_character(token: Token) -> Result<char, PatternError> {
    Ok(match token {
        Token::Raw(c) | Token::Literal(c) => c,
        Token::Escape('t') => '\t',
        Token::Escape('n') => '\n',
        Token::Escape('r') => '\r',
        Token::Escape('f') => '\x0c',
        Token::Escape('a') => '\x07',
        Token::Escape('e') => '\x1b',
        Token::Escape('v') => '\x0b',
        Token::Escape(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' | 'p' | 'P')) => {
            return Err(unsupported(format!(r"-\{c}")))
        }
        Token::Escape(c) => return Err(unsupported(format!(r"\{c}"))),
    })
}

/// The message for a pattern that the engine does not accept.
fn build_error_message(error: &EngineError) -> String {
    let reason = match error {
        // Leave out the position. It counts in the translated pattern.
        EngineError::ParseError(_, reason) => reason.to_string(),
        EngineError::CompileError(error) => match &**error {
            CompileError::InnerError(error) if error.size_limit().is_some() => {
                return format!(
                    "`str.match` pattern is too large: a compiled part exceeds the maximum of {REGEX_DELEGATE_SIZE_LIMIT} bytes"
                );
            }
            error => error.to_string(),
        },
        error => error.to_string(),
    };
    format!("`str.match` invalid regex pattern: {reason}")
}

/// The message for a search that stops before it has a result.
pub(super) fn search_error_message(error: &EngineError) -> String {
    match error {
        EngineError::RuntimeError(fancy_regex::RuntimeError::BacktrackLimitExceeded) => format!(
            "`str.match` stopped after {REGEX_BACKTRACK_LIMIT} backtracking steps, the maximum for one call"
        ),
        error => format!("`str.match` regex evaluation failed: {error}"),
    }
}

fn is_syntax_error(error: &EngineError) -> bool {
    matches!(error, EngineError::CompileError(error)
        if matches!(&**error, CompileError::InnerError(error) if error.syntax_error().is_some()))
}

/// The first `\p{...}` name in `pattern` that the engine does not know. Its
/// own error does not say which one it is.
fn unknown_property(pattern: &str, text: TextShape, groups: usize) -> Option<String> {
    let mut unknown = None;
    let mut is_name = false;
    let _ = translate(pattern, text, groups, |piece| {
        if is_name && unknown.is_none() {
            // A size limit of one byte stops the build right after the name
            // is resolved.
            let known = RegexBuilder::new(&format!(r"\p{{{piece}}}"))
                .delegate_size_limit(1)
                .build();
            if known.is_err_and(|error| is_syntax_error(&error)) {
                unknown = Some(piece.to_owned());
            }
        }
        is_name = piece == PROPERTY;
    });
    unknown
}

type Compiled = Result<Arc<Regex>, String>;

/// Compiled patterns of `str.match`. Most patterns are constants, so this
/// keeps the call on each bar cheap and still allows series patterns.
#[derive(Default)]
pub(super) struct RegexMemo {
    /// The compiled forms of each pattern, one for each kind of text that the
    /// pattern can tell apart.
    forms: HashMap<String, Vec<(UsedShape, Compiled)>>,
    /// Forms in the memo. Each has its own copy of the pattern in the budget.
    pub(super) entries: usize,
    /// UTF-8 bytes of the patterns and of the stored error messages. Compiled
    /// automata have separate builder size limits.
    pub(super) bytes: usize,
}

impl RegexMemo {
    fn get(&self, pattern: &str, text: TextShape) -> Option<&Compiled> {
        let forms = self.forms.get(pattern)?;
        let (_, compiled) = forms.iter().find(|(used, _)| used.fits(text))?;
        Some(compiled)
    }
}

impl Vm {
    /// The compiled form of `pattern` for a search in `text`.
    pub(super) fn regex(
        &mut self,
        pattern: &str,
        text: &str,
        pc: usize,
    ) -> Result<Arc<Regex>, RuntimeError> {
        if pattern.len() > MAX_REGEX_PATTERN_BYTES {
            return Err(self.fail(
                RuntimeErrorKind::StringLimitExceeded,
                format!(
                    "`str.match` pattern is {} bytes; maximum is {MAX_REGEX_PATTERN_BYTES}",
                    pattern.len()
                ),
                pc,
            ));
        }
        let text = TextShape::of(text);
        let compiled = match self.regex_memo.get(pattern, text) {
            Some(compiled) => compiled.clone(),
            None => self.compile_regex(pattern, text, pc)?,
        };
        compiled.map_err(|message| self.fail(RuntimeErrorKind::Unsupported, message, pc))
    }

    fn compile_regex(
        &mut self,
        pattern: &str,
        text: TextShape,
        pc: usize,
    ) -> Result<Compiled, RuntimeError> {
        let (used, compiled) = match translate(pattern, text, usize::MAX, |_| ()) {
            Ok(Summary { groups, used }) => {
                let translated = self.translated_regex(pattern, text, groups, pc)?;
                // RegexBuilder owns one pattern string and build() clones it
                // into the compiled representation. Charge both before either
                // allocation.
                self.reserve_string_bytes(translated.len().saturating_mul(2), pc)?;
                let compiled = RegexBuilder::new(&translated)
                    .backtrack_limit(REGEX_BACKTRACK_LIMIT)
                    .delegate_size_limit(REGEX_DELEGATE_SIZE_LIMIT)
                    .delegate_dfa_size_limit(REGEX_DELEGATE_DFA_SIZE_LIMIT)
                    .build()
                    .map(Arc::new)
                    .map_err(|error| {
                        let unknown = is_syntax_error(&error)
                            .then(|| unknown_property(pattern, text, groups))
                            .flatten();
                        match unknown {
                            Some(name) => unsupported(format!(r"\p{{{name}}}")).message(),
                            None => build_error_message(&error),
                        }
                    });
                (used, compiled)
            }
            Err(error) => (UsedShape::default(), Err(error.message())),
        };
        let memo_bytes = pattern
            .len()
            .saturating_add(compiled.as_ref().err().map_or(0, String::len));
        let bytes = self.regex_memo.bytes.saturating_add(memo_bytes);
        if self.regex_memo.entries < MAX_REGEX_MEMO_ENTRIES && bytes <= MAX_REGEX_MEMO_BYTES {
            self.reserve_string_bytes(memo_bytes, pc)?;
            self.regex_memo.bytes = bytes;
            self.regex_memo.entries += 1;
            self.regex_memo
                .forms
                .entry(pattern.to_owned())
                .or_default()
                .push((used, compiled.clone()));
        }
        Ok(compiled)
    }

    /// Measure the translated pattern, charge it, then write it.
    fn translated_regex(
        &mut self,
        pattern: &str,
        text: TextShape,
        groups: usize,
        pc: usize,
    ) -> Result<String, RuntimeError> {
        let mut bytes = 0;
        let _ = translate(pattern, text, groups, |piece| bytes += piece.len());
        if bytes > MAX_REGEX_PATTERN_BYTES {
            return Err(self.fail(
                RuntimeErrorKind::StringLimitExceeded,
                format!(
                    "`str.match` pattern is {bytes} bytes after translation for the regex engine; maximum is {MAX_REGEX_PATTERN_BYTES}"
                ),
                pc,
            ));
        }
        self.reserve_string_bytes(bytes, pc)?;
        let mut translated = String::with_capacity(bytes);
        let _ = translate(pattern, text, groups, |piece| translated.push_str(piece));
        Ok(translated)
    }
}
