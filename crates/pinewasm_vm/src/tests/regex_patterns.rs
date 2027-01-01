//! `str.match` patterns by the rules of the regex tables in the Pine manual:
//! <https://www.tradingview.com/pine-script-docs/concepts/strings/#regex-syntax-reference>

use super::{compile, data_from_close, run_outcome};
use crate::{RunOptions, RuntimeError, RuntimeErrorKind};
use pinewasm_csil::PureFunc;
use pinewasm_mir::Value;
use pretty_assertions::assert_eq;

/// A run that calls can share, so that compiled patterns are reused.
fn new_vm() -> crate::Vm {
    let program = compile("indicator(\"S\")\nplot(close)\n");
    let data = data_from_close(&[1.0]);
    crate::Vm::new(&program, &data, &RunOptions::default()).expect("small VM state")
}

fn call(vm: &mut crate::Vm, text: &str, pattern: &str) -> Result<String, RuntimeError> {
    let args = [Value::String(text.into()), Value::String(pattern.into())];
    let mut budget = u64::MAX;
    match vm.call_pure(PureFunc::StrMatch, &args, 0, &mut budget)? {
        Value::String(matched) => Ok(matched),
        other => panic!("not a string: {other:?}"),
    }
}

/// Each case is a text, a pattern and the expected match.
fn check(cases: &[(&str, &str, &str)]) {
    let mut vm = new_vm();
    for &(text, pattern, expected) in cases {
        match call(&mut vm, text, pattern) {
            Ok(matched) => assert_eq!(matched, expected, "{pattern:?} on {text:?}"),
            Err(error) => panic!("{pattern:?} on {text:?}: {}", error.message),
        }
    }
}

/// Each case is a pattern and a part of its error message.
fn check_refused(cases: &[(&str, &str)]) {
    for &(pattern, part) in cases {
        let error =
            call(&mut new_vm(), "abc", pattern).expect_err(&format!("{pattern:?} is accepted"));
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported, "{pattern:?}");
        assert!(
            error.message.contains(part),
            "{pattern:?}: {}",
            error.message
        );
    }
}

const SYMBOL_LIST: &str =
    r"^ *(?:(?:\w+:)?\w+(?:\.\w+){0,2}!? *, *)*(?:\w+:)?\w+(?:\.\w+){0,2}!? *$";

#[test]
fn str_match_accepts_word_classes_and_the_symbol_list_of_the_manual() {
    let symbols = "AMEX:SPY, AMEX:GLD, NASDAQ:TLT, CME:BTC1!, NYMEX:CL1!, TVC:US10Y";
    let words = "one two three four five six seven eight";
    check(&[
        ("abcdefghijkl", r"\w{8}", "abcdefgh"),
        ("abcdefghijkl", r"\w{12}", "abcdefghijkl"),
        ("abcdefghijkl", r"\w{1,1000}", "abcdefghijkl"),
        (words, r"\w+ \w+ \w+ \w+ \w+ \w+ \w+ \w+", words),
        (symbols, SYMBOL_LIST, symbols),
        (&format!("{symbols}\n"), SYMBOL_LIST, symbols),
        ("BTC.D, CME_MINI:ES1!", SYMBOL_LIST, "BTC.D, CME_MINI:ES1!"),
        ("AAPL,", SYMBOL_LIST, ""),
        ("AAPL,,SPY", SYMBOL_LIST, ""),
        ("NASDAQ:AAPL", "^(?:BATS|NASDAQ|NYSE|AMEX):", "NASDAQ:"),
        ("NASDAQ:AAPL", "(?<=:).+", "AAPL"),
        (
            "It's time to sell some NASDAQ:AAPL!",
            r"[\w]+:[\w]+",
            "NASDAQ:AAPL",
        ),
    ]);
}

#[test]
fn str_match_classes_are_ascii_unless_unicode_mode_is_on() {
    check(&[
        ("Café 12", r"\w+", "Caf"),
        ("Café 12", r"(?U)\w+", "Café"),
        ("\u{FF11}", r"\d", ""),
        ("\u{FF11}", r"(?U)\d", "\u{FF11}"),
        ("\u{FF11}", "(?U)[0-9]", ""),
        ("\u{FF11}1", r"\D", "\u{FF11}"),
        ("\u{FF11}x", r"(?U)\D", "x"),
        ("\u{FE4F}_", r"\w", "_"),
        ("\u{FE4F}_", r"(?U)\w", "\u{FE4F}"),
        ("é-", r"\W", "é"),
        ("é-", r"(?U)\W", "-"),
        ("éa", r"[^\W]", "a"),
        ("1\u{FF11}", r"\d(?U)\d+", "1\u{FF11}"),
        ("\u{FF11}1", r"\d(?U)\d+", ""),
        ("\u{FF11}123", r"(?U:\d)123", "\u{FF11}123"),
        ("\u{FF11}\u{FF11}23", r"(?U:\d)\d", "\u{FF11}2"),
        ("\u{FF11}\u{FF11}1", r"(?U)\d(?-U)\d", "\u{FF11}1"),
        // Unicode-aware mode does not make quantifiers lazy.
        ("AAPL:150", r"(?U)\w+:\d+", "AAPL:150"),
        ("AAPL:150", r"(?U)\w+?", "A"),
    ]);
}

#[test]
fn str_match_horizontal_space_differs_from_white_space() {
    check(&[
        ("AAPL 150", r"\w+\h\d+", "AAPL 150"),
        ("a\tb", r"a\hb", "a\tb"),
        ("a\u{2003}b", r"a\hb", "a\u{2003}b"),
        ("a\u{2003}b", r"(?-U)a\hb", "a\u{2003}b"),
        ("a\u{2003}b", r"(?U)a[\h]b", "a\u{2003}b"),
        ("\n", r"\h", ""),
        ("\n", r"\H", "\n"),
        ("\u{2003}f", r"\H", "f"),
        ("\u{180E}", r"\h", "\u{180E}"),
        ("\n", r"\s", "\n"),
        ("\u{2003}", r"\s", ""),
        ("\u{2003}", r"(?U)\s", "\u{2003}"),
        (" \u{2003}x", r"\S", "\u{2003}"),
        (" \u{2003}x", r"(?U)\S", "x"),
    ]);
}

#[test]
fn str_match_end_anchors_allow_one_final_newline() {
    check(&[
        ("line1\nline2\n", "line2$", "line2"),
        ("line1\nline2\n", "line1$", ""),
        ("line1\nline2", "line1$", ""),
        ("line1\nline2", "line2$", "line2"),
        ("line2\n", "line2$", "line2"),
        ("line2\n\n", "line2$", ""),
        ("line2\n\n", r"line2\Z", ""),
        ("line2\n\n", "line2\n$", "line2\n"),
        ("line2\n", r"line2\Z", "line2"),
        ("line2\n", r"line2\z", ""),
        ("line2", r"line2\z", "line2"),
        ("ab\n", "ab$\n", "ab\n"),
        ("ab\n", "^ab$\n", "ab\n"),
        ("c\nab\n", "ab$\n", "ab\n"),
        ("ab\n", "(?s)ab.*?$", "ab"),
        ("ab\n", "(a$|b$)", "b"),
        ("c\nab\n", "(a$|b$)", "b"),
        ("aba", r"(a)b\1$", "aba"),
        ("foo bar\n", r"\w+\Z", "bar"),
        ("foo b!\n", r"(?s)\w+.*\z", "foo b!\n"),
        ("a1b\n2", "(?m)[123]$", "2"),
        ("1b2\n5", "(?m)[123]$", "2"),
        ("x\n", "(?m)x$", "x"),
        ("x\ny\n", "(?m)x$(?-m)", "x"),
    ]);
}

#[test]
fn str_match_accepts_a_quantifier_on_an_end_anchor() {
    for text in ["ab", "ab\n", "c\nab\n"] {
        check(&[
            (text, "a$?b", "ab"),
            (text, "ab$+", "ab"),
            (text, "ab$*", "ab"),
            (text, "ab${1}", "ab"),
            (text, r"ab\Z?", "ab"),
            (text, "ab(?:$)?", "ab"),
            (text, r"a\Z?b", "ab"),
        ]);
    }
}

#[test]
fn str_match_accepts_an_end_anchor_in_a_lookbehind() {
    // The three texts have no final newline, only a final one, and others
    // before it. A pattern must not work for one of them and stop on another.
    for (text, newline) in [("ab", ""), ("ab\n", "\n"), ("x\nab\n", "\n")] {
        check(&[
            (text, r"(?<=ab\Z)\n", newline),
            (text, r"(?<=ab$)\n", newline),
            (text, r"(?<=,|$)\n", newline),
            (text, r"(?<=(?:ab|,)$)\n", newline),
            (text, r"(?<=a|(b)$)\n", newline),
            (text, r"(?<!a$)\n", newline),
            (text, r"(?<!^|$)b", "b"),
            (text, r"(?<!b$)[ab]", "a"),
            (text, r"(?<=ab$)", ""),
        ]);
    }
    check(&[
        ("x\nab\n", r"ab(?<=b$)\n", "ab\n"),
        ("ab,\ncd,\n", r"\n(?<!,$)", "\n"),
        ("ab\n\n", r"(?<=ab$)\n", ""),
        ("ab\n\n", r"(?<=b\n$)\n", "\n"),
    ]);
}

#[test]
fn str_match_end_anchors_keep_large_patterns_in_parts() {
    for text in ["ab cd", "ab cd\n", "x\nab cd\n"] {
        for anchor in [r"\Z", "$"] {
            check(&[(
                text,
                &format!(r"\p{{L}}{{1,5}} \p{{L}}{{1,5}}{anchor}"),
                "ab cd",
            )]);
        }
    }
    check(&[("abc de", r"^\p{L}{1,4}(?:\Z| \p{L}{1,4}\Z)", "abc de")]);
}

/// The engine has no cheap form of `$` inside a group for a text with several
/// newlines that also ends in one. A result must never be wrong there, so the
/// call names the limit.
#[test]
fn str_match_end_anchors_can_reach_the_step_limit_in_lines_of_text() {
    let pattern = "^$|^(?:[A-Z]+[,\n]?)+$";
    let lines = "AAPL,MSFT\nGOOG,AMZN\nNVDA,TSLA?";
    check(&[
        (lines, pattern, ""),
        (&format!("{lines}\n"), "^(?:[A-Z]+[,\n]?)+$", ""),
        ("AAPL\nMSFT\n", pattern, "AAPL\nMSFT\n"),
    ]);
    let error = call(&mut new_vm(), &format!("{lines}\n"), pattern).unwrap_err();
    assert!(
        error.message.contains("100000 backtracking steps"),
        "{}",
        error.message
    );
}

#[test]
fn str_match_end_anchors_do_not_add_backtracking() {
    let letters = format!("{}?", "A".repeat(30));
    let long = "AAPL MSFT ".repeat(3_000);
    let list = "AAPL, MSFT, GOOG, AMZN, TSLA?";
    check(&[
        (&letters, "^$|^(?:[A-Z]+,? ?)+$", ""),
        (&letters, "^(?:[A-Z]+,? ?)+$|^$", ""),
        (&format!("{letters}\n"), "^$|^(?:[A-Z]+,? ?)+$", ""),
        (&format!("x\n{letters}"), "^$|^(?:[A-Z]+,? ?)+$", ""),
        (list, "^(?:[A-Z]+,? ?)*(?:$|;)", ""),
        (&long, "[A-Z]+(?:;|$)", ""),
        (&long, r"[A-Z]+(?:\d|$)", ""),
    ]);
}

#[test]
fn str_match_uses_the_compiled_form_that_fits_the_text() {
    let texts = [
        ("ab", "ab"),
        ("ab\n", "ab"),
        ("ab\n\n", ""),
        ("x\nab", "ab"),
        ("x\nab\n", "ab"),
        ("ab\nx\n", ""),
        ("éab", "ab"),
        ("éab\n", "ab"),
        ("é\nab\n", "ab"),
        ("xab\n", ""),
    ];
    // Every text follows every other text in one run.
    let mut vm = new_vm();
    for first in texts {
        for second in texts {
            for (text, expected) in [first, second] {
                let matched = call(&mut vm, text, r"\bab$").unwrap();
                assert_eq!(matched, expected, "{text:?}");
            }
        }
    }
    assert_eq!(vm.regex_memo.entries, 6);
}

#[test]
fn str_match_word_boundaries_follow_the_word_class() {
    let words = "a ".repeat(15_000) + "b";
    check(&[
        ("xabc abc!", r"\babc", "abc"),
        ("xabc", r"\babc", ""),
        ("xabc", r"\Babc", "abc"),
        ("abc", r"\Babc", ""),
        ("abc", r"abc\b", "abc"),
        // An accented letter is not a word character by default.
        ("éabc", r"\babc", "abc"),
        ("éabc", r"(?U)\babc", ""),
        ("éabc", r"\Babc", ""),
        ("éabc", r"(?U)\Babc", "abc"),
        ("abcé", r"abc\b", "abc"),
        ("é foo", r"(?<=\bf)oo", "oo"),
        ("foo", r"(?<=\bf)oo", "oo"),
        ("éa", r"\b+a", "a"),
        (&words, r"\bb\b", "b"),
    ]);
}

#[test]
fn str_match_ignores_the_case_of_ascii_letters_only() {
    check(&[
        ("A", "(?i)a", "A"),
        ("AbC", "(?i)ABC", "AbC"),
        ("É", "(?i)é", ""),
        ("É", "(?iU)é", "É"),
        // The Kelvin sign and the long s fold to ASCII letters in Unicode.
        ("\u{212A}", "(?i)k", ""),
        ("\u{212A}", "(?i)[a-z]", ""),
        ("\u{212A}", "(?iU)k", "\u{212A}"),
        ("\u{212A}", "(?iU)[a-z]", "\u{212A}"),
        ("\u{17F}K", "(?i)[^a-z]", "\u{17F}"),
        ("É", "(?i)[^é]", "É"),
        ("É", "(?iU)[^é]", ""),
        ("Q", "(?i)[p-r]", "Q"),
        ("q", "(?i)[P-R]", "q"),
        // This range covers parts of both letter cases.
        ("zb_B", "(?i)[Y-b]+", "zb_B"),
        ("aB", r"(?i)\p{Lower}+", "aB"),
        ("aB", r"(?i)\p{Lu}+", "aB"),
        ("aB", r"(?i)\p{IsUppercase}+", "aB"),
        ("éaB", r"(?i)\p{Lu}+", "aB"),
        ("éaB", r"(?iU)\p{Lu}+", "éaB"),
        ("aBc", "a(?i)b(?-i)c", "aBc"),
        ("aBC", "a(?i)b(?-i)c", ""),
        ("ac", "(?i)(?-i:a|b)c", "ac"),
        ("aC", "(?i)(?-i:a|b)c", "aC"),
        ("AC", "(?i)(?-i:a|b)c", ""),
        // A capturing group does not end a modifier. The others do.
        ("aB", "((?i)a)b", "aB"),
        ("aB", "(?:(?i)a)b", ""),
        ("aB", "(?s:(?i)a)b", ""),
    ]);
}

#[test]
fn str_match_references_ignore_the_case_of_all_letters() {
    check(&[
        ("aA", r"(?i)(a)\1", "aA"),
        ("aA", r"(?i)(?<x>a)\k<x>", "aA"),
        ("aA", r"(a)\1", ""),
        // Pine ignores the case of ASCII letters only. The engine cannot do
        // that for a reference, so these two match without `U` too.
        ("éÉ", r"(?i)(é|É)\1", "éÉ"),
        ("éÉ", r"(?i)(?<x>é)\k<x>", "éÉ"),
        ("éÉ", r"(?iU)(é)\1", "éÉ"),
        ("éÉ", r"(é)\1", ""),
    ]);
}

#[test]
fn str_match_unicode_properties() {
    check(&[
        ("жa", r"\p{IsLatin}", "a"),
        ("жa", r"\p{Script=Latin}", "a"),
        ("жa", r"\P{IsLatin}", "ж"),
        ("éa", r"\p{InBasicLatin}", "a"),
        ("aé", r"\P{InBasicLatin}", "é"),
        ("aé", r"\p{Block=Latin-1Supplement}", "é"),
        ("aé", r"[\p{InLatin-1Supplement}]", "é"),
        ("a\u{1F600}", r"\p{InEmoticons}", "\u{1F600}"),
        ("1é", r"\p{L}", "é"),
        ("1é", r"\pL", "é"),
        ("1é", r"\p{gc=L}", "é"),
        ("aB", r"\p{Lu}", "B"),
        ("a\u{663}", r"\p{N}", "\u{663}"),
        // Two negated properties in one class are alternatives.
        ("a", r"[\P{L}\P{N}]", "a"),
        ("x", r"[\p{L}&&[^\p{Lu}]]", "x"),
    ]);
}

#[test]
fn str_match_property_names_of_the_manual() {
    check(&[
        ("жa", r"\p{sc=Latin}", "a"),
        ("жa", r"\p{IsLatn}", "a"),
        ("aB", r"\p{IsLu}", "B"),
        ("aB", r"(?i)\p{gc=Lu}+", "aB"),
        ("1é", r"\p{IsAlphabetic}", "é"),
        ("1é", r"\p{IsLetter}", "é"),
        ("a!", r"\p{IsPunctuation}", "!"),
        ("a\u{FF11}", r"\p{IsDigit}", "\u{FF11}"),
        ("a\n", r"\p{IsControl}", "\n"),
    ]);
}

/// The first and the last character of each block, from the public list of
/// Unicode blocks, and the characters next to them.
#[test]
fn str_match_blocks_have_the_unicode_ranges() {
    let blocks = [
        ("BasicLatin", '\u{0}', '\u{7F}'),
        ("Latin-1Supplement", '\u{80}', '\u{FF}'),
        ("LatinExtended-A", '\u{100}', '\u{17F}'),
        ("LatinExtended-B", '\u{180}', '\u{24F}'),
        ("GreekandCoptic", '\u{370}', '\u{3FF}'),
        ("Greek", '\u{370}', '\u{3FF}'),
        ("Cyrillic", '\u{400}', '\u{4FF}'),
        ("Hebrew", '\u{590}', '\u{5FF}'),
        ("Arabic", '\u{600}', '\u{6FF}'),
        ("Thai", '\u{E00}', '\u{E7F}'),
        ("GeneralPunctuation", '\u{2000}', '\u{206F}'),
        ("SuperscriptsandSubscripts", '\u{2070}', '\u{209F}'),
        ("CurrencySymbols", '\u{20A0}', '\u{20CF}'),
        ("LetterlikeSymbols", '\u{2100}', '\u{214F}'),
        ("NumberForms", '\u{2150}', '\u{218F}'),
        ("Arrows", '\u{2190}', '\u{21FF}'),
        ("MathematicalOperators", '\u{2200}', '\u{22FF}'),
        ("MiscellaneousTechnical", '\u{2300}', '\u{23FF}'),
        ("BoxDrawing", '\u{2500}', '\u{257F}'),
        ("BlockElements", '\u{2580}', '\u{259F}'),
        ("GeometricShapes", '\u{25A0}', '\u{25FF}'),
        ("MiscellaneousSymbols", '\u{2600}', '\u{26FF}'),
        ("Dingbats", '\u{2700}', '\u{27BF}'),
        ("CJKSymbolsandPunctuation", '\u{3000}', '\u{303F}'),
        ("Hiragana", '\u{3040}', '\u{309F}'),
        ("Katakana", '\u{30A0}', '\u{30FF}'),
        ("CJKUnifiedIdeographs", '\u{4E00}', '\u{9FFF}'),
        ("HangulSyllables", '\u{AC00}', '\u{D7AF}'),
        ("HalfwidthandFullwidthForms", '\u{FF00}', '\u{FFEF}'),
        (
            "MiscellaneousSymbolsandPictographs",
            '\u{1F300}',
            '\u{1F5FF}',
        ),
        ("Emoticons", '\u{1F600}', '\u{1F64F}'),
        ("TransportandMapSymbols", '\u{1F680}', '\u{1F6FF}'),
    ];
    let mut vm = new_vm();
    for (name, first, last) in blocks {
        let before = (first > '\0').then(|| char::from_u32(first as u32 - 1).unwrap());
        let after = char::from_u32(last as u32 + 1);
        // The name has the same meaning in any letter case.
        for name in [name.to_owned(), name.to_lowercase()] {
            let pattern = format!(r"\p{{In{name}}}");
            for (c, inside) in [(first, true), (last, true)]
                .into_iter()
                .chain(before.into_iter().chain(after).map(|c| (c, false)))
            {
                let text = c.to_string();
                let matched = call(&mut vm, &text, &pattern).unwrap();
                assert_eq!(matched == text, inside, "{pattern} on {c:?}");
            }
        }
    }
}

#[test]
fn str_match_case_mode_does_not_extend_a_block() {
    check(&[
        ("k", r"(?iU)\p{InLetterlikeSymbols}", ""),
        ("s", r"(?iU)\p{InLatinExtended-A}", ""),
        ("ok", r"(?iU)\P{InLetterlikeSymbols}+", "ok"),
        ("\u{212A}", r"(?iU)\p{InBasicLatin}", ""),
        ("\u{212A}", r"(?iU)\p{ASCII}", ""),
        ("\u{B5}", r"(?iU)\p{InGreek}", ""),
        // In a class, case is ignored for all members together.
        ("k", r"(?i)[\p{InLetterlikeSymbols}]", ""),
        ("k", r"(?U)[\p{InLetterlikeSymbols}]", ""),
        ("xé", r"(?iU)[\p{InEmoticons}É]", "é"),
    ]);
    check_refused(&[
        (
            r"(?iU)[\p{InLatinExtended-A}]+",
            r"does not support `\p{InLatinExtended-A}` in a character class after `(?iU)`",
        ),
        (
            r"(?iU)[a\P{ASCII}]",
            r"does not support `\P{ASCII}` in a character class after `(?iU)`",
        ),
    ]);
}

#[test]
fn str_match_posix_classes_are_ascii_unless_unicode_mode_is_on() {
    check(&[
        ("é", r"\p{Lower}", ""),
        ("é", r"(?U)\p{Lower}", "é"),
        ("É", r"\p{Upper}", ""),
        ("É", r"(?U)\p{Upper}", "É"),
        ("éa", r"\p{ASCII}", "a"),
        ("éa", r"(?U)\p{ASCII}", "a"),
        ("é", r"\P{ASCII}", "é"),
        ("éa", r"\p{Alpha}", "a"),
        ("éa", r"(?U)\p{Alpha}", "é"),
        ("\u{FF11}1", r"\p{Digit}", "1"),
        ("\u{FF11}1", r"(?U)\p{Digit}", "\u{FF11}"),
        ("é_9", r"\p{Alnum}", "9"),
        ("é_9", r"(?U)\p{Alnum}", "é"),
        ("a$", r"\p{Punct}", "$"),
        // The dollar sign is a symbol in Unicode, not punctuation.
        ("$!", r"(?U)\p{Punct}", "!"),
        ("é ~", r"\p{Graph}", "~"),
        (" é!", r"(?U)\p{Graph}", "é"),
        ("é ~", r"\p{Print}", " "),
        ("\n\u{2003}é", r"(?U)\p{Print}", "\u{2003}"),
        ("\u{2003}\t", r"\p{Blank}", "\t"),
        ("\n\u{2003}", r"(?U)\p{Blank}", "\u{2003}"),
        ("a\u{85}\u{1}", r"\p{Cntrl}", "\u{1}"),
        ("a\u{85}\u{1}", r"(?U)\p{Cntrl}", "\u{85}"),
        ("xyzF", r"\p{XDigit}", "F"),
        ("\u{1D7D9}", r"\p{XDigit}", ""),
        ("\u{1D7D9}", r"(?U)\p{XDigit}", "\u{1D7D9}"),
        ("x\u{2003}\n", r"\p{Space}", "\n"),
        ("x\u{2003}\n", r"(?U)\p{Space}", "\u{2003}"),
        // The name has the same meaning in any letter case. An `Is` name is a
        // Unicode property.
        ("éa", r"\p{lower}+", "a"),
        ("éa", r"\p{alpha}+", "a"),
        ("éa", r"\p{IsLowercase}+", "éa"),
    ]);
}

#[test]
fn str_match_character_references() {
    check(&[
        ("a", r"\x61", "a"),
        ("a", r"\x{61}", "a"),
        ("a", r"\x{061}", "a"),
        ("a", r"\x{0061}", "a"),
        ("a", r"\x{000061}", "a"),
        (" 14", r"\x2014", " 14"),
        ("\u{2014}", r"\x2014", ""),
        ("\u{2014}", r"\u2014", "\u{2014}"),
        ("\u{1F5E}0", r"\u1F5E0", "\u{1F5E}0"),
        ("\u{1F5E0}", r"\u1F5E0", ""),
        ("\u{1F5E0}", r"\x{1F5E0}", "\u{1F5E0}"),
        ("1+1", r"\+", "+"),
        ("a\\b", r"\\", "\\"),
        ("a\tb", r"\t", "\t"),
        ("a\nb", r"\n", "\n"),
        // A referenced character has no other meaning.
        ("a.", r"\x2E", "."),
        ("a]", r"[\x5D]", "]"),
        // A backslash before punctuation only makes it literal.
        ("a<b>", r"\<b\>", "<b>"),
        ("a[^abc]b", r"\Q[^abc]\E", "[^abc]"),
    ]);
}

#[test]
fn str_match_character_classes() {
    check(&[
        ("xabc", "[abc]", "a"),
        ("a$", "[.+$]", "$"),
        ("ab|c", "a|b", "a"),
        ("Z", r"[\x{61}-\x{7A}\x{41}-\x{5A}]", "Z"),
        ("Q", "[a-z[A-Z]]", "Q"),
        ("-", "[-abc]", "-"),
        ("-", "[abc-]", "-"),
        ("abc\n dé", "[^abc\n ]", "d"),
        ("^", "[ab^c]", "^"),
        ("abdec", "[abc&&[cde]]", "c"),
        ("defg", "[a-z&&[^def]]", "g"),
        ("a-9", "[a-c-9]+", "a-9"),
        ("--", "[+--]+", "--"),
        ("ab]c", r"[\Q]\E]", "]"),
        ("a]", "[]a]+", "a]"),
        ("123abc", r"[\d\-a]+", "123a"),
        ("ab12", "(?i)[A-F&&[^b]]+", "a"),
        ("&~", "[&~]+", "&~"),
        // Two dashes are not a set difference.
        ("xyz", "[a-z--[x]]+", "xyz"),
        (":", "[a[:;]]", ":"),
    ]);
}

#[test]
fn str_match_groups_and_references() {
    check(&[
        ("acdeb acdea", r"(a|b)cde\1", "acdea"),
        ("acdeb bcdeb", r"(?<myGroup>a|b)cde\k<myGroup>", "bcdeb"),
        ("acdea", r"(?<myGroup>a|b)cde\1", "acdea"),
        // No group has this number, so nothing matches.
        ("aa", r"(?:a|b)\1", ""),
        ("aa", r"(?:a|b)\1?", "a"),
        ("aa2", r"(a)\12", "aa2"),
        (
            "abcdefghijj1",
            r"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\101",
            "abcdefghijj1",
        ),
        // The group opens later, but an earlier round has set it.
        ("aab", r"(?:\1b|(a))+", "aab"),
        ("abc", "(?s)(?>.+).+", ""),
        ("abc", "(?s)(?:.+).+", "abc"),
        ("acab", "a(?=b)", "a"),
        ("ab", "a(?!b)", ""),
        ("ab", "(?<=a)b", "b"),
        ("ab", "(?<!a)b", ""),
        ("cb", "(?<!a)b", "b"),
    ]);
}

#[test]
fn str_match_quantifiers() {
    check(&[
        ("xabc", "a?bc?", "abc"),
        ("xb", "a?bc?", "b"),
        ("a12b34b", "a.*b", "a12b34b"),
        ("a12b34b", "a.*?b", "a12b"),
        ("aab", "a*b", "aab"),
        ("xyabc", r"\w+abc", "xyabc"),
        ("xyabc", r"\w++abc", ""),
        ("xcab", "[abc]{2}", "ca"),
        ("abb", "a{1,}b{2,}", "abb"),
        ("ab", "a{1,}b{2,}", ""),
        ("xyzbbbbb", r"\w{1,5}b{2,4}", "xyzbbbbb"),
        ("aaaaa", "a{1,3}", "aaa"),
        ("aaaaa", "a{1, 3}", "aaa"),
        ("aaaaa", "a{1, 3}?", "a"),
        ("aaaaa", "(?x)a{ 1 , 3 } $", "aaa"),
        ("aaa", "a{0}", ""),
        // An extension that the manual does not list.
        ("aaa", "a{,3}", "aaa"),
        ("aaa", "a{,}", "aaa"),
        // Any other brace is an ordinary character.
        ("a{b}", "a{b}", "a{b}"),
        ("a{ 1}", "a{ 1}", "a{ 1}"),
    ]);
}

#[test]
fn str_match_keeps_some_escapes_that_the_manual_does_not_list() {
    check(&[
        ("a\rb", r"a\rb", "a\rb"),
        ("a\x0cb", r"a\fb", "a\x0cb"),
        ("a\x07b", r"a\ab", "a\x07b"),
        ("a\x1bb", r"a\eb", "a\x1bb"),
        ("a\x0bb", r"a\vb", "a\x0bb"),
        ("\r\x0c\x07\x1b\x0b", r"[\r\f\a\e\v]+", "\r\x0c\x07\x1b\x0b"),
        ("a\r\nb", r"a\Rb", "a\r\nb"),
        ("a\nb", r"a\Rb", "a\nb"),
        ("ab", r"\Ga", "a"),
        ("ab", r"\Gb", ""),
    ]);
}

#[test]
fn str_match_only_a_newline_ends_a_line() {
    for c in ['\r', '\x0b', '\x0c', '\u{85}', '\u{2028}'] {
        let text = format!("a{c}b");
        check(&[
            (&text, ".+", &text),
            (&text, "(?m)^b", ""),
            (&text, "(?m)a$", ""),
            (&format!("a{c}"), "a$", ""),
        ]);
    }
}

#[test]
fn str_match_modes() {
    check(&[
        ("ab\nc", ".+", "ab"),
        ("ab\nc", "(?s).+", "ab\nc"),
        // The manual says that this matches the whole text. It means `(?s)`,
        // by its own description of the two modifiers.
        ("ab\nc", "(?m).+", "ab"),
        ("ab\nc", "(?s:.)+", "ab\nc"),
        ("a\ny", "(?m)^[xyz]", "y"),
        ("a\ny", "^[xyz]", ""),
        ("a\nabc", "(?m)^abc", "abc"),
        ("foo bar", r"\A\w+", "foo"),
        (" foo", r"\A\w+", ""),
        ("a\nB", "(?mi)^b", "B"),
        ("a\nB", "(?mi)(?-mi)^b", ""),
    ]);
}

#[test]
fn str_match_comments_mode_ignores_white_space_and_comments() {
    let manual = "(?x)[a-f ] 1 2\n3 # this is a comment!";
    check(&[
        ("a123 f123", manual, "a123"),
        (" 123", manual, ""),
        ("ab", "(?x)a #match 'a' \nb #followed by 'b'", "ab"),
        ("x# #", r"(?x)\#\ \# #comment", "# #"),
        ("x# #", r"(?x)\Q# #\E #comment", "# #"),
        ("aa", "(?x)a +", "aa"),
        ("ab", "(?x: a # one\n b )", "ab"),
        ("a b", "(?x)a(?-x) b", "a b"),
        ("ab", "(?x)[ # a comment ] in a class\n a b ]+", "ab"),
    ]);
}

#[test]
fn str_match_names_the_syntax_it_does_not_support() {
    check_refused(&[
        (r"\p{InFoo}", r"does not support `\p{InFoo}`"),
        (r"\P{InTibetan}", r"does not support `\P{InTibetan}`"),
        (r"\p{Block=Foo}", r"does not support `\p{Block=Foo}`"),
        (r"\p{IsFoo}", r"does not support `\p{IsFoo}`"),
        (r"(a)\1\p{L}[\P{Foo}]", r"does not support `\P{Foo}`"),
        (r"a\Kb", r"does not support `\K`"),
        (r"\y", r"does not support `\y`"),
        (r"\0", r"does not support `\0`"),
        (r"a\E", r"does not support `\E`"),
        (r"[\b]", r"does not support `\b`"),
        (r"\b{start}a", r"does not support `\b{`"),
        (r"(?P<n>a)", "does not support `(?P`"),
        (r"(?~a)", "does not support `(?~`"),
        (r"(?(1)a)", "does not support `(?(`"),
        (r"(?#a)", "does not support `(?#`"),
        (r"(*FAIL)", "does not support `(*`"),
        (r"(?d)a", "does not support `(?d`"),
        (r"(?iu)a", "does not support `(?iu`"),
        (r"(?)a", "does not support `(?)`"),
        (r"(?-)a", "does not support `(?-)`"),
        (r"(a)\k<1>", r"does not support `\k<1>`"),
        (r"(a)\k<-1>", r"does not support `\k<-1>`"),
        ("[[:alpha:]]", "does not support `[:alpha:]`"),
        ("[[:^alpha:]]", "does not support `[:^alpha:]`"),
        ("(?i)[[:alpha:]]", "does not support `[:alpha:]`"),
        (r"[a-\d]", r"does not support `-\d`"),
        // Only the property names that the manual describes.
        (r"\p{Letter}", r"does not support `\p{Letter}`"),
        (r"\p{gc=Letter}", r"does not support `\p{gc=Letter}`"),
        (
            r"(?i)\p{Uppercase_Letter}",
            r"does not support `\p{Uppercase_Letter}`",
        ),
        (r"\p{Latin}", r"does not support `\p{Latin}`"),
        (r"\p{lu}", r"does not support `\p{lu}`"),
        (r"\p{Any}", r"does not support `\p{Any}`"),
        (r"\p{IsAny}", r"does not support `\p{IsAny}`"),
        (r"\p{Age=6.0}", r"does not support `\p{Age=6.0}`"),
        (r"\p{ L }", r"does not support `\p{ L }`"),
        (r"\p{^L}", r"does not support `\p{^L}`"),
        (
            r"\p{Script!=Latin}",
            r"does not support `\p{Script!=Latin}`",
        ),
        (r"\p{Script:Latin}", r"does not support `\p{Script:Latin}`"),
        (r"(?<=(?>a|bc))x", "does not support a lookbehind with"),
    ]);
}

/// The engine would read a wrong part of the text for such a reference, and
/// could stop the whole process.
#[test]
fn str_match_refuses_a_reference_inside_its_own_group() {
    check_refused(&[
        (r"(?:(\1|a)b)+", r"`\1` inside the group"),
        (r"(?:(\1?\w):)+", r"`\1` inside the group"),
        (r"(?i)(a|\1b)+", r"`\1` inside the group"),
        (r"(?:(?<n>\k<n>?\w),)+", r"`\k<n>` inside the group"),
        (r"(?:(?<n>\1?\w),)+", r"`\1` inside the group"),
        (r"(a)(b(?:c(?=\2)))+", r"`\2` inside the group"),
    ]);
    check(&[
        ("abab", r"(?:(a)b\1?)+", "aba"),
        ("aba", r"(a)(b\1)", "aba"),
        ("aba", r"(?<n>a)(b\k<n>)", "aba"),
    ]);
}

#[test]
fn str_match_explains_a_malformed_pattern() {
    check_refused(&[
        ("ab)", "no opening parenthesis"),
        ("(ab", "no closing parenthesis"),
        ("(?i", "no closing parenthesis"),
        ("(?x)( ?i)a", "nothing before it"),
        ("(?<n", "a group name has no end"),
        ("[a", "a character class has no end"),
        ("[f-a]", "less than its start"),
        ("[+-&&[^x]]", "less than its start"),
        ("a{3,1}", "less than its minimum"),
        ("a{99999999999999999999}", "too large a count"),
        ("a**", "follows another quantifier"),
        ("a{2}{2}", "follows another quantifier"),
        ("a+{2}", "follows another quantifier"),
        ("a*{2,}", "follows another quantifier"),
        ("a?{1,2}", "follows another quantifier"),
        ("a{2}*", "follows another quantifier"),
        ("a+?{2}", "follows another quantifier"),
        ("a+?+", "follows another quantifier"),
        ("(?x)a+ {2}", "follows another quantifier"),
        ("{2}", "nothing before it"),
        ("a|*", "nothing before it"),
        ("a(?=b)?", "such as a lookaround"),
        ("(?:(?!b))?", "such as a lookaround"),
        ("(?i)*", "invalid regex pattern"),
        ("a\\", "no character after it"),
        (r"\x6", "does not name a Unicode character"),
        (r"\x{110000}", "does not name a Unicode character"),
        (r"\uD83D", "does not name a Unicode character"),
        (r"\p{L", "no complete name"),
        (r"\p", "no complete name"),
        (&"(".repeat(65), "nested too deeply"),
    ]);
}

#[test]
fn str_match_names_the_limit_that_it_reached() {
    for (text, pattern, limit) in [
        ("abcdefgh", r"(?U)\w{8}", "262144 bytes"),
        ("abcdefgh", r"\w{8000}", "262144 bytes"),
        ("ABCDEFGHIJ", r"(?i)\p{Lu}{10}", "262144 bytes"),
        (&*"a".repeat(600), r"(\w+) \1", "100000 backtracking steps"),
    ] {
        let mut vm = new_vm();
        let error = call(&mut vm, text, pattern).unwrap_err();
        assert_eq!(error.kind, RuntimeErrorKind::Unsupported, "{pattern}");
        assert!(error.message.contains(limit), "{}", error.message);
        let again = call(&mut vm, text, pattern).unwrap_err();
        assert_eq!(again.message, error.message);
        assert_eq!(vm.regex_memo.entries, 1);
    }
    for pattern in ["a".repeat(16_385), r"\w".repeat(1_400)] {
        let error = call(&mut new_vm(), "a", &pattern).unwrap_err();
        assert_eq!(error.kind, RuntimeErrorKind::StringLimitExceeded);
        assert!(error.message.contains("16384"), "{}", error.message);
    }
}

#[test]
fn str_match_charges_each_compiled_form_once() {
    let mut vm = new_vm();
    let mut expected = 0;
    // A plain pattern has one form for every text.
    for text in ["a", "a\n", "é\n\n"] {
        call(&mut vm, text, r"\w").unwrap();
        expected = 3 * "[0-9A-Za-z_]".len() + r"\w".len();
        assert_eq!(vm.string_bytes_allocated, expected, "{text:?}");
        assert_eq!(vm.regex_memo.entries, 1);
    }
    // `$` has one form for each arrangement of newlines.
    for (text, translated) in [("a", r"\z"), ("a\n", "(?m:$)"), ("b\na\n", r"(?=\n?\z)")] {
        expected += 3 * translated.len() + "$".len();
        for _ in 0..2 {
            call(&mut vm, text, "$").unwrap();
            assert_eq!(vm.string_bytes_allocated, expected, "{text:?}");
        }
    }
    assert_eq!(vm.regex_memo.entries, 4);
    assert_eq!(vm.regex_memo.bytes, 2 + 3);
}

/// Every sample character against every predefined class, compared with a rule
/// written here in plain Rust.
#[test]
fn str_match_predefined_classes_match_exactly_their_characters() {
    type Rule = fn(char) -> bool;
    let classes: [(char, Rule); 4] = [
        ('d', |c| c.is_ascii_digit()),
        ('w', |c| c.is_ascii_alphanumeric() || c == '_'),
        ('s', |c| {
            matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
        }),
        ('h', |c| {
            matches!(
                c,
                ' ' | '\t' | '\u{A0}' | '\u{1680}' | '\u{180E}' | '\u{2000}'
                    ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
            )
        }),
    ];
    let samples = ('\0'..='\u{FF}')
        .chain('\u{1FFE}'..='\u{2060}')
        .chain("\u{17F}\u{663}\u{1680}\u{180E}\u{212A}\u{3000}\u{FE4F}\u{FF11}雲🦀".chars());
    let mut vm = new_vm();
    for c in samples {
        let text = c.to_string();
        for (name, rule) in classes {
            let negated = name.to_ascii_uppercase();
            for (pattern, expected) in [
                (format!(r"\{name}"), rule(c)),
                (format!(r"\{negated}"), !rule(c)),
                (format!(r"[\{name}]"), rule(c)),
                (format!(r"[^\{name}]"), !rule(c)),
                (format!(r"[\{negated}]"), !rule(c)),
                (format!(r"(?x) \{name} "), rule(c)),
                (format!(r"(?i)\{name}"), rule(c)),
            ] {
                let matched = call(&mut vm, &text, &pattern).unwrap();
                assert_eq!(matched == text, expected, "{pattern} on {c:?}");
            }
        }
    }
}

#[test]
fn str_match_quoted_characters_are_literals_in_every_mode() {
    let samples = ('\0'..='\u{7F}').chain("é🦀雲\u{85}\u{A0}\u{2003}\u{2028}\u{3000}".chars());
    let mut vm = new_vm();
    for c in samples {
        let text = c.to_string();
        let other = if c == 'x' { "y" } else { "x" };
        for mode in ["", "(?x)", "(?U)"] {
            for pattern in [format!(r"{mode}^\Q{c}\E\z"), format!(r"{mode}^[\Q{c}\E]\z")] {
                assert_eq!(call(&mut vm, &text, &pattern).unwrap(), text, "{pattern:?}");
                assert_eq!(call(&mut vm, other, &pattern).unwrap(), "", "{pattern:?}");
            }
        }
    }
}

#[test]
fn str_match_reads_patterns_from_scripts() {
    let source = r#"indicator("S")
pattern = bar_index % 2 == 0 ? "\\w{8}" : "(?U)\\w+"
string missing = na
if bar_index < 2
    log.info(str.match("abcdéfghijklm", pattern))
if barstate.islast
    log.info(str.match("AAPL 150", "\\w+\\h\\d+"))
    log.info(str.match(regex = "(?U)\\w+:\\d+", source = "AAPL:150"))
    log.info(str.match("Café 12", "\\w+"))
    log.info("[" + str.match("line1\nline2\n", "line2$") + "]")
    log.info(na(str.match(missing, "a")) and na(str.match("a", missing)) ? "na" : "text")
plot(close)
"#;
    let outcome = run_outcome(source, &[1.0, 2.0, 3.0], &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let messages: Vec<_> = outcome
        .logs
        .iter()
        .map(|log| log.message.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            "fghijklm",
            "abcdéfghijklm",
            "AAPL 150",
            "AAPL:150",
            "Caf",
            "[line2]",
            "na"
        ]
    );
}
