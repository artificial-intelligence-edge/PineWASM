//! How much code a call of a user function expands to.
//!
//! The analyzer inlines a function at each of its calls, so a call costs what the
//! function's code costs, however short the call is. [`definition_nodes`] measures
//! that code for the limit on all calls of a script
//! ([`MAX_EXPANSION_NODES`](crate::MAX_EXPANSION_NODES)).
use crate::{NAME_BYTES_PER_NODE, STATEMENT_NODES, TERNARY_NODES};
use pinewasm_syntax as ast;

/// A part of a function that is still to be counted. A list, not recursion: a call is
/// measured with the analyzer deep in the stack, and code may nest hundreds of levels.
enum Part<'a> {
    Block(&'a [ast::Stmt]),
    Expr(&'a ast::Expr),
}

/// How many nodes one call of `def` adds to the script: one for the call, one for each
/// parameter, and those of the body, with everything nested in it. A parameter that
/// takes its default adds the [`expression_nodes`] of that besides.
pub(crate) fn definition_nodes(def: &ast::FuncDef) -> usize {
    let names = def.params.iter().map(|param| param.name.name.len());
    1 + def.params.len()
        + names.sum::<usize>() / NAME_BYTES_PER_NODE
        + count(vec![Part::Block(&def.body)])
}

/// How many nodes `expr` counts for: one for each expression in it, more for a `?:`, and
/// what the blocks in it count.
pub(crate) fn expression_nodes(expr: &ast::Expr) -> usize {
    count(vec![Part::Expr(expr)])
}

fn count(mut parts: Vec<Part<'_>>) -> usize {
    let mut nodes = 0;
    while let Some(part) = parts.pop() {
        nodes += match part {
            Part::Block(block) => {
                for stmt in block {
                    push_statement(stmt, &mut parts);
                }
                block.len() * STATEMENT_NODES
            }
            Part::Expr(expr) => {
                push_operands(expr, &mut parts);
                if matches!(expr, ast::Expr::Ternary { .. }) {
                    TERNARY_NODES
                } else {
                    1
                }
            }
        };
    }
    nodes
}

/// Add what `stmt` holds to `parts`.
fn push_statement<'a>(stmt: &'a ast::Stmt, parts: &mut Vec<Part<'a>>) {
    match stmt {
        ast::Stmt::Assign { value, .. }
        | ast::Stmt::Reassign { value, .. }
        | ast::Stmt::Destructure { value, .. }
        | ast::Stmt::Expr { expr: value, .. } => parts.push(Part::Expr(value)),
        ast::Stmt::If(stmt) => {
            push_branches(
                &stmt.cond,
                &stmt.then_branch,
                stmt.else_branch.as_deref(),
                parts,
            );
        }
        ast::Stmt::Once(once) => {
            parts.extend(once.cond.as_ref().map(Part::Expr));
            parts.push(Part::Block(&once.body));
        }
        ast::Stmt::For(looped) => {
            parts.push(Part::Expr(&looped.start));
            parts.push(Part::Expr(&looped.end));
            parts.extend(looped.step.as_ref().map(Part::Expr));
            parts.push(Part::Block(&looped.body));
        }
        ast::Stmt::ForIn(looped) => {
            parts.push(Part::Expr(&looped.iterable));
            parts.push(Part::Block(&looped.body));
        }
        ast::Stmt::While(looped) => {
            parts.push(Part::Expr(&looped.cond));
            parts.push(Part::Block(&looped.body));
        }
        ast::Stmt::Switch(switch) => push_switch(switch, parts),
        ast::Stmt::Break { .. } | ast::Stmt::Continue { .. } => {}
    }
}

/// Add what `expr` holds to `parts`.
fn push_operands<'a>(expr: &'a ast::Expr, parts: &mut Vec<Part<'a>>) {
    match expr {
        ast::Expr::Int { .. }
        | ast::Expr::Float { .. }
        | ast::Expr::Bool { .. }
        | ast::Expr::Na { .. }
        | ast::Expr::Str { .. }
        | ast::Expr::Color { .. }
        | ast::Expr::Ident(_) => {}
        ast::Expr::Unary { operand: inner, .. }
        | ast::Expr::FieldAccess {
            receiver: inner, ..
        }
        | ast::Expr::Group { inner, .. } => parts.push(Part::Expr(inner)),
        ast::Expr::Binary { lhs, rhs, .. } => {
            parts.extend([Part::Expr(lhs), Part::Expr(rhs)]);
        }
        ast::Expr::Ternary {
            cond,
            then_e,
            else_e,
            ..
        } => parts.extend([Part::Expr(cond), Part::Expr(then_e), Part::Expr(else_e)]),
        ast::Expr::Call { args, .. } => {
            parts.extend(args.iter().map(|arg| Part::Expr(&arg.value)));
        }
        ast::Expr::MethodCall { receiver, args, .. } => {
            parts.push(Part::Expr(receiver));
            parts.extend(args.iter().map(|arg| Part::Expr(&arg.value)));
        }
        ast::Expr::History { target, offset, .. } => {
            parts.extend([Part::Expr(target), Part::Expr(offset)]);
        }
        ast::Expr::Tuple { elements, .. } => parts.extend(elements.iter().map(Part::Expr)),
        ast::Expr::If(value) => push_branches(
            &value.cond,
            &value.then_branch,
            value.else_branch.as_deref(),
            parts,
        ),
        ast::Expr::Switch(switch) => push_switch(switch, parts),
        ast::Expr::Loop(stmt) => push_statement(stmt, parts),
    }
}

fn push_branches<'a>(
    cond: &'a ast::Expr,
    then_branch: &'a [ast::Stmt],
    else_branch: Option<&'a [ast::Stmt]>,
    parts: &mut Vec<Part<'a>>,
) {
    parts.push(Part::Expr(cond));
    parts.push(Part::Block(then_branch));
    parts.extend(else_branch.map(Part::Block));
}

fn push_switch<'a>(switch: &'a ast::SwitchStmt, parts: &mut Vec<Part<'a>>) {
    parts.extend(switch.subject.as_ref().map(Part::Expr));
    for arm in &switch.arms {
        parts.extend(arm.label.as_ref().map(Part::Expr));
        parts.push(Part::Block(&arm.body));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        type_name_bytes, Analyzer, BuiltinRegistry, ImportedLibraries, Type, VARIABLE_NODES,
    };
    use pinewasm_hir::drawing::DrawKind;

    const PROLOGUE: &str = "//@version=6\nindicator(\"t\")\n";

    /// The size of the function that `source` defines.
    fn size(source: &str) -> usize {
        let parsed = pinewasm_parse::parse(&format!("//@version=6\nindicator(\"t\")\n{source}\n"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let mut definitions = parsed.program.items.iter().filter_map(|item| match item {
            ast::Item::FuncDef(def) => Some(def),
            _ => None,
        });
        definition_nodes(definitions.next().expect("a function"))
    }

    /// Each kind of statement and expression has the same part inside, `a + 1`, which
    /// counts three.
    #[test]
    fn everything_in_a_function_counts() {
        // How many statements the code has, the parts among its expressions, and the
        // other expressions.
        for (code, statements, parts, others) in [
            ("x = a + 1", 1, 1, 0),
            ("x := a + 1", 1, 1, 0),
            ("a + 1", 1, 1, 0),
            ("[x, y] = [a + 1, a + 1]", 1, 2, 1),
            ("once a + 1\n        a + 1", 2, 2, 0),
            ("if a + 1\n        a + 1", 2, 2, 0),
            (
                "if a + 1\n        a + 1\n    else if a + 1\n        a + 1\n    else\n        a + 1",
                5,
                5,
                0,
            ),
            (
                "x = if a + 1\n        a + 1\n    else\n        a + 1",
                3,
                3,
                1,
            ),
            ("for i = a + 1 to a + 1 by a + 1\n        a + 1", 2, 4, 0),
            ("for i in a + 1\n        a + 1\n        break", 3, 2, 0),
            ("while a + 1\n        a + 1\n        continue", 3, 2, 0),
            ("x = for i = 0 to a + 1\n        a + 1", 2, 2, 2),
            (
                "switch a + 1\n        a + 1 => a + 1\n        => a + 1",
                3,
                4,
                0,
            ),
            (
                "x = switch\n        a + 1 => a + 1\n        => a + 1",
                3,
                3,
                1,
            ),
            ("-(a + 1)", 1, 1, 2),
            ("a + 1 ? a + 1 : a + 1", 1, 3, TERNARY_NODES),
            ("g(a + 1, b = a + 1)", 1, 2, 1),
            ("g(a + 1).h(a + 1)", 1, 2, 2),
            ("g(a + 1).b", 1, 1, 2),
            ("(a + 1)[a + 1]", 1, 2, 2),
        ] {
            // The call, and the last line of the function with its value.
            let nodes = 1 + STATEMENT_NODES + 1 + statements * STATEMENT_NODES + 3 * parts + others;
            assert_eq!(size(&format!("f() =>\n    {code}\n    a")), nodes, "{code}");
        }
    }

    #[test]
    fn a_parameter_counts_with_its_name() {
        let one_line = 1 + STATEMENT_NODES + 1;
        assert_eq!(size("f() => 1"), one_line);
        assert_eq!(size("f(a, float b) => 1"), one_line + 2);
        // Its default counts only in a call that takes it.
        assert_eq!(size("f(a, b = 1, c = -1) => 1"), one_line + 3);
        let long = "a".repeat(10 * NAME_BYTES_PER_NODE);
        assert_eq!(size(&format!("f({long}) => 1")), one_line + 1 + 10);
    }

    /// What the calls in `source` count, without what [`definition_nodes`] says for each
    /// of its functions.
    fn added(source: &str) -> usize {
        added_by_calls(source, &[""])
    }

    /// [`added`], where only the functions that start with one of `called` are called.
    fn added_by_calls(source: &str, called: &[&str]) -> usize {
        let text = |span: pinewasm_span::Span| span.start as usize - PROLOGUE.len();
        let parsed = pinewasm_parse::parse(&format!("//@version=6\nindicator(\"t\")\n{source}\n"));
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        analyzer.analyze_script(&parsed.program);
        assert!(!analyzer.expansion_aborted, "{source}");
        let items = parsed.program.items.iter().map(|item| match item {
            ast::Item::FuncDef(def)
                if called
                    .iter()
                    .any(|name| source[text(def.span)..].starts_with(name)) =>
            {
                definition_nodes(def)
            }
            _ => 0,
        });
        analyzer.expansion_nodes - items.sum::<usize>()
    }

    /// The example and the table in `docs/language-support.md`.
    #[test]
    fn the_weights_are_the_documented_ones() {
        assert_eq!(
            size("f(x) =>\n    y = x\n    y += x * 2\n    y"),
            2 + 4 + 8 + 4
        );
        assert_eq!(expression("a ? b : c"), 4 + 3);
        assert_eq!(added("f() =>\n    y = 1\n    y\nf()"), 8);
        assert_eq!(size(&format!("f({}) => 1", "a".repeat(64))), 1 + 1 + 1 + 4);
        assert_eq!(size(&format!("f({}) => 1", "a".repeat(63))), 1 + 1 + 4);
        let overloads = "g(int a) => 1\ng(string a) => 2\ng(color a) => 3\n";
        let call = "f() =>\n    g(1)\nf()";
        assert_eq!(
            added_by_calls(&format!("{overloads}{call}"), &["f()", "g(int"]),
            3 + 8
        );
    }

    fn expression(code: &str) -> usize {
        size(&format!("f() => {code}")) - size("f() => a") + 1
    }

    /// Each function here is called once. One line of it can need several variables,
    /// or make an object with many fields.
    #[test]
    fn what_the_compiler_adds_to_a_function_counts() {
        let types = "type T\n    int a\n    int b = 1\n    int c\n";
        let label = DrawKind::Label.fields().len();
        let point = DrawKind::Point.fields().len();
        for (line, nodes) in [
            ("close + 1", 0),
            ("x = close", VARIABLE_NODES),
            ("var x = close", VARIABLE_NODES),
            (
                "for i in array.from(1, 2)\n        close",
                5 * VARIABLE_NODES,
            ),
            ("timeframe.change('D')", 4 * VARIABLE_NODES),
            ("[x, y] = [close, open]", 2 * VARIABLE_NODES),
            ("T.new()", 3),
            ("T.new(1, c = 2)", 3),
            ("label.new(bar_index, close)", label),
            // Each point is one object, and is kept in a variable.
            (
                "label.new(chart.point.now(close))",
                label + point + VARIABLE_NODES,
            ),
        ] {
            let body = format!("{types}f() =>\n    {line}\n    close\nf()");
            assert_eq!(added(&body), nodes, "{line}");
        }
        // A parameter of a call in a function is a variable of that function.
        assert_eq!(added("g(x) => x\nf() => g(1)\nf()"), VARIABLE_NODES);
        // The default of one counts where the call takes it, in a function and outside.
        let function = "g(x = close * 2 + 1) => x";
        assert_eq!(
            added(&format!("{function}\nf() => g(1)\nf()")),
            VARIABLE_NODES
        );
        assert_eq!(
            added(&format!("{function}\nf() => g()\nf()")),
            VARIABLE_NODES + 5
        );
        assert_eq!(
            added(&format!("{function}\ng(1)\ng()\ng()")),
            2 * (5 + size(function))
        );
        // A long name is copied for each variable, and that of a type for each value.
        let long = "A".repeat(10 * NAME_BYTES_PER_NODE);
        assert_eq!(
            added(&format!("f() =>\n    {long} = 1\n    2\nf()")),
            VARIABLE_NODES + 10
        );
        let named = VARIABLE_NODES + 3 * 10;
        for (declared, value, nodes) in [
            (
                format!("type {long}\n    int a\ntype B\n    {long} a\n    {long} b"),
                "B.new()".to_owned(),
                VARIABLE_NODES + 2 + 2 * 10,
            ),
            (format!("enum {long}\n    a"), format!("{long}.a"), named),
            (
                format!("type {long}\n    int a"),
                format!("{long}.new()"),
                named + 1,
            ),
        ] {
            let body = format!("{declared}\nf() =>\n    x = {value}\n    x\nf()");
            assert_eq!(added(&body), nodes, "{declared:.8}");
        }
        // Outside of functions only the fields of objects count.
        let outside = "x = close\ny = x > 1 ? 1 : 2\nfor i in array.from(1, 2)\n    close\n";
        assert_eq!(added(outside), 0);
        let objects = format!("{types}x = T.new()\nlabel.new(bar_index, close)");
        assert_eq!(added(&objects), 3 + label);
    }

    #[test]
    fn a_type_has_the_names_of_all_types_in_it() {
        let object = || Box::new(Type::Object("abc".into()));
        let member = || Box::new(Type::Enum("de".into()));
        for (ty, bytes) in [
            (Type::Float, 0),
            (*object(), 3),
            (*member(), 2),
            (Type::Array(object()), 3),
            (Type::Matrix(member()), 2),
            (Type::Map(object(), member()), 5),
            (Type::Map(Box::new(Type::String), object()), 3),
        ] {
            assert_eq!(type_name_bytes(&ty), bytes, "{ty:?}");
        }
    }

    /// The stack is short here, because a call is measured where the analyzer is deep
    /// in its own.
    #[test]
    fn deep_code_is_measured_without_recursion() {
        let sum = vec!["a"; 190].join(" + ");
        let mut code = String::from("f() =>\n");
        for depth in 1..=90 {
            code += &format!("{}if {sum} > 1\n", "    ".repeat(depth));
        }
        code += &format!("{}a\n    a", "    ".repeat(91));
        let parsed = pinewasm_parse::parse(&format!("//@version=6\n{code}\n"));
        let measure = move || {
            let Some(ast::Item::FuncDef(def)) = parsed.program.items.first() else {
                panic!("a function");
            };
            let nodes = definition_nodes(def);
            // Dropping the tree is recursive.
            std::mem::forget(parsed);
            nodes
        };
        let measured = std::thread::Builder::new()
            .stack_size(16 * 1024)
            .spawn(measure)
            .expect("spawn the thread")
            .join()
            .expect("it fits the stack");
        let condition = 2 * 190 + 1;
        let lines = 90 * (STATEMENT_NODES + condition) + 2 * (STATEMENT_NODES + 1);
        assert_eq!(measured, 1 + lines);
    }
}
