//! Documentation stays local to an editor snapshot. Keys are declaration byte
//! offsets, never bare names, so an inner declaration can shadow an outer one.
use super::{
    ast, DocumentAnalysis, Item, LineIndex, LocalSymbol, LocalSymbolKind as Kind, Span, Token,
};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(super) struct Documentation {
    descriptions: HashMap<u32, String>,
    library: Option<(Span, String)>,
    // Direct constructor results and method receivers whose type isn't in
    // the public symbol detail. Do not change the symbols payload for hover.
    pub(super) receivers: HashMap<u32, String>,
    // Names declared by a statement of their own. A tuple or a loop header
    // introduces its names together, so a comment above it names none of them.
    pub(super) single_declarations: HashSet<u32>,
}

impl Documentation {
    pub(super) fn attach<'a>(
        &mut self,
        index: &'a LineIndex,
        tokens: &[Token],
        program: &'a ast::Program,
        symbols: &[LocalSymbol],
    ) {
        let mut blocks = adjacent_blocks(index, tokens);
        if blocks.is_empty() {
            return;
        }
        for item in &program.items {
            match item {
                Item::Library(library) => {
                    let mut keyword = library.span;
                    keyword.end = keyword.start + 7; // library
                    if let Some(text) = blocks
                        .remove(&keyword.start)
                        .and_then(|mut b| b.take("description", ""))
                    {
                        self.library = Some((keyword, text));
                    }
                }
                Item::FuncDef(f) => {
                    if let Some(block) = blocks.remove(&f.span.start) {
                        self.bind(block, &f.name, "function", f.params.iter().map(|p| &p.name));
                    }
                }
                Item::TypeDef(t) => {
                    if let Some(block) = blocks.remove(&t.span.start) {
                        self.bind(block, &t.name, "type", t.fields.iter().map(|p| &p.name));
                    }
                }
                Item::EnumDef(e) => {
                    if let Some(block) = blocks.remove(&e.span.start) {
                        self.bind(block, &e.name, "enum", e.variants.iter().map(|p| &p.name));
                    }
                }
                _ => {}
            }
        }
        for symbol in symbols.iter().filter(|s| {
            s.kind == Kind::Variable && self.single_declarations.contains(&s.span.start)
        }) {
            if let Some(text) = blocks
                .remove(&symbol.full_span.start)
                .and_then(|mut b| b.take("variable", ""))
            {
                self.descriptions.insert(symbol.span.start, text);
            }
        }
    }

    /// Whether the script declares a method `name` for receivers of type `owner`.
    pub(super) fn has_method(&self, symbols: &[LocalSymbol], owner: &str, name: &str) -> bool {
        symbols.iter().any(|s| {
            s.kind == Kind::Method
                && s.name == name
                && self
                    .receivers
                    .get(&s.span.start)
                    .is_some_and(|receiver| receiver == owner)
        })
    }

    fn bind<'a>(
        &mut self,
        mut block: Block<'a>,
        name: &ast::Ident,
        tag: &'a str,
        children: impl Iterator<Item = &'a ast::Ident>,
    ) {
        let mut sections = Vec::new();
        if let Some(description) = block.take(tag, "") {
            sections.push(description);
        }
        let (key, title) = if tag == "function" {
            ("param", "Parameters")
        } else {
            ("field", "Fields")
        };
        let mut members = Vec::new();
        for child in children {
            if let Some(text) = block.take(key, &child.name) {
                members.push(format!("- `{}` {text}", child.name));
                self.descriptions.insert(child.span.start, text);
            }
        }
        if !members.is_empty() {
            sections.push(format!("**{title}**\n{}", members.join("\n")));
        }
        if tag == "function" {
            if let Some(text) = block.take("returns", "") {
                sections.push(format!("**Returns**\n\n{text}"));
            }
        }
        if !sections.is_empty() {
            self.descriptions
                .insert(name.span.start, sections.join("\n\n"));
        }
    }
}

impl DocumentAnalysis {
    pub(crate) fn library_description_at(&self, offset: u32) -> Option<(Span, &str)> {
        let (span, text) = self.documentation.library.as_ref()?;
        (span.start <= offset && offset <= span.end).then_some((*span, text))
    }

    pub(crate) fn local_documentation(&self, symbol: &LocalSymbol) -> Option<&str> {
        self.documentation
            .descriptions
            .get(&symbol.span.start)
            .map(String::as_str)
    }

    pub(crate) fn call_documentation(&self, symbol: &LocalSymbol) -> Option<&str> {
        let text = self.local_documentation(symbol)?;
        // The parse-only resolver doesn't select a user overload by argument
        // type. Keep the generic hover on calls when that choice is ambiguous.
        (!self
            .symbols
            .iter()
            .any(|s| s.kind == symbol.kind && s.name == symbol.name && s.span != symbol.span))
        .then_some(text)
    }

    pub(crate) fn local_hover_at(&self, offset: u32) -> Option<(&LocalSymbol, Option<&str>)> {
        let (_, token) = self.identifier_at(offset)?;
        let mut symbol = self.local_symbol_at(offset)?;
        if self.documentation.descriptions.is_empty() {
            return Some((symbol, None));
        }
        if let Ok(index) = self
            .symbols
            .binary_search_by_key(&token.start, |s| s.span.start)
        {
            symbol = &self.symbols[index];
        } else if matches!(symbol.kind, Kind::Field | Kind::EnumMember | Kind::Method) {
            // Member names can be reused in unrelated types. Only show a
            // member's documentation when the receiver identifies its owner.
            let Some(member) = self.member_for_hover(offset, symbol) else {
                return Some((symbol, None));
            };
            symbol = member;
        } else if symbol.kind == Kind::Function {
            return Some((symbol, self.call_documentation(symbol)));
        }
        Some((symbol, self.local_documentation(symbol)))
    }

    fn member_for_hover(&self, offset: u32, member: &LocalSymbol) -> Option<&LocalSymbol> {
        let (qualified, span) = self.dotted_name_at(offset)?;
        let (name, field) = qualified.split_once('.')?;
        if field != member.name {
            return None;
        }
        let receiver = self.resolve_local(name, span.start)?;
        let types = &self.documentation.receivers;
        let owner = match receiver.kind {
            Kind::Type => &receiver.name,
            Kind::Variable | Kind::Parameter => {
                types.get(&receiver.span.start).unwrap_or(&receiver.detail)
            }
            _ => return None,
        };
        let mut matching = self.symbols.iter().filter(|s| {
            s.name == member.name
                && match s.kind {
                    Kind::Method => types.get(&s.span.start) == Some(owner),
                    Kind::Field | Kind::EnumMember => s.container.as_ref() == Some(owner),
                    _ => false,
                }
        });
        let first = matching.next()?;
        matching.next().is_none().then_some(first)
    }
}

#[derive(Default)]
struct Block<'a> {
    entries: HashMap<(&'a str, &'a str), String>,
    current: Option<(&'a str, &'a str)>,
}

impl<'a> Block<'a> {
    fn comment(&mut self, text: &'a str) {
        if let Some(tagged) = text.strip_prefix('@') {
            let (tag, rest) = word(tagged);
            let (name, description) = match tag {
                "field" | "param" => word(rest),
                "description" | "function" | "type" | "enum" | "variable" | "returns" => ("", rest),
                _ => {
                    // Skip a tag the editor does not show, and the lines that
                    // continue it. The descriptions before it still count.
                    self.current = None;
                    return;
                }
            };
            let key = (tag, name);
            self.current = None;
            // For repeated tags in one block, this editor shows the first
            // @param for each name and the last of every other tag.
            if tag == "param" && self.entries.contains_key(&key) {
                return;
            }
            self.current = Some(key);
            self.entries.insert(key, description.to_owned());
        } else if let Some(entry) = self.current.and_then(|key| self.entries.get_mut(&key)) {
            entry.push('\n');
            entry.push_str(text);
        }
    }

    fn take(&mut self, tag: &'a str, name: &'a str) -> Option<String> {
        let text = self.entries.remove(&(tag, name))?;
        let text = text.trim();
        (!text.is_empty()).then(|| inert_markdown(text))
    }
}

/// Comments are untrusted input. Keep emphasis, lists and code spans, but let
/// no link, image, HTML, table or fence start from the text.
///
/// A code span counts only when it closes on its own line. A Markdown block
/// can end between two lines, and the opening backtick is then plain text to
/// the renderer. Inside a line only a table could split a span, at a `|`, so
/// no line may form the delimiter row that every table needs.
fn inert_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for (number, line) in text.split('\n').enumerate() {
        if number > 0 {
            out.push('\n');
        }
        if line.contains('-')
            && line
                .chars()
                .all(|c| matches!(c, '-' | ':' | '|' | ' ' | '\t'))
        {
            out.push('\\');
        }
        push_inert_line(&mut out, line);
    }
    out
}

fn push_inert_line(out: &mut String, line: &str) {
    let run_length = |at: usize| line[at..].bytes().take_while(|b| *b == b'`').count();
    // The last run of each length shows whether a span can still close, so
    // an unclosed run is not searched for.
    let mut last_run = HashMap::new();
    let mut at = 0;
    while let Some(next) = line[at..].find('`') {
        let start = at + next;
        let length = run_length(start);
        last_run.insert(length, start);
        at = start + length;
    }
    let mut at = 0;
    while let Some(c) = line[at..].chars().next() {
        if c == '`' {
            let length = run_length(at);
            let body = at + length;
            if last_run.get(&length).is_some_and(|last| *last > at) {
                let mut end = body;
                while let Some(next) = line[end..].find('`') {
                    end += next;
                    let closing = run_length(end);
                    end += closing;
                    if closing == length {
                        break;
                    }
                }
                out.push_str(&line[at..end]);
                at = end;
            } else {
                out.extend(std::iter::repeat_n("\\`", length));
                at = body;
            }
            continue;
        }
        let rest = &line[at + c.len_utf8()..];
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '[' | ']' | '~' | '@' => out.extend(['\\', c]),
            // Editors turn `https://` and `www.` into links on their own.
            ':' if rest.starts_with("//") => out.push_str("\\:"),
            '.' if line.as_bytes()[..at]
                .last_chunk::<3>()
                .is_some_and(|w| w.eq_ignore_ascii_case(b"www")) =>
            {
                out.push_str("\\.");
            }
            _ => out.push(c),
        }
        at += c.len_utf8();
    }
}

fn word(text: &str) -> (&str, &str) {
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(word, rest)| (word, rest.trim_start()))
}

fn adjacent_blocks<'a>(index: &'a LineIndex, tokens: &[Token]) -> HashMap<u32, Block<'a>> {
    let mut blocks = HashMap::new();
    let mut pending = Block::default();
    for (start, line) in index.lines() {
        let content = line.trim_start();
        let Ok(offset) = u32::try_from(start + line.len() - content.len()) else {
            break;
        };
        if let Some(comment) = content.strip_prefix("//") {
            // A line in a multiline string may itself look like a comment.
            let next = tokens.partition_point(|t| t.span.end <= offset);
            if tokens.get(next).is_none_or(|t| t.span.start >= offset) {
                pending.comment(comment.trim());
                continue;
            }
        }
        if !pending.entries.is_empty() && !content.is_empty() {
            blocks.insert(offset, std::mem::take(&mut pending));
        } else {
            pending = Block::default();
        }
    }
    blocks
}
