//! Statements that give the result of a `request.*` call to nothing.
//!
//! A statement that is the call itself, in parentheses or not, is an error (`E0242`),
//! unless it is the last one of its block. Any other is a warning (`W0017`), and the
//! call still runs. The warning takes the place of `W0002`, so a statement has one of
//! the two.

use std::collections::HashSet;

use crate::registry::BuiltinFunctionKind;
use crate::Analyzer;
use pinewasm_span::{codes, Span};
use pinewasm_syntax::ast;

/// What [`Analyzer::unused_request`] has looked at.
struct Search {
    /// The library whose names the code uses, or `None` for the script.
    unit: Option<usize>,
    /// The functions that are searched already, so that each is read once.
    seen: HashSet<Span>,
}

impl Analyzer<'_> {
    /// The name of the `request.*` function that `expr` is a call of, in parentheses or
    /// not.
    pub(crate) fn bare_request<'e>(&self, mut expr: &'e ast::Expr) -> Option<&'e str> {
        while let ast::Expr::Group { inner, .. } = expr {
            expr = inner;
        }
        let ast::Expr::Call {
            callee, generic, ..
        } = expr
        else {
            return None;
        };
        let name = callee.name.as_str();
        // A library can export a function that takes the place of a built-in.
        (self.is_request(name) && self.library_call(name, *generic).is_none()).then_some(name)
    }

    /// Report a statement that is a call of the request `name` and not the last one of
    /// its block. Each call of a function repeats its body, but not the error.
    pub(crate) fn report_bare_request(&mut self, name: &str, span: Span) {
        let message = format!("the result of `{name}()` must be used");
        if self.unused_request_reports.insert((span, message.clone())) {
            self.error(
                codes::E0242,
                message,
                span,
                "assign the result to a variable, or remove the call",
            );
        }
    }

    /// The name of a `request.*` function whose result the value of `expr` is, or is
    /// calculated from with operators, `?:`, `[]`, or the last expression of a
    /// function that `expr` calls by its name.
    pub(crate) fn unused_request(&self, expr: &ast::Expr) -> Option<String> {
        let mut search = Search {
            unit: self.lib_ctx.last().map(|frame| frame.unit),
            seen: HashSet::new(),
        };
        self.request_in_value(expr, &mut search)
    }

    fn request_in_value(&self, expr: &ast::Expr, search: &mut Search) -> Option<String> {
        match expr {
            ast::Expr::Group { inner, .. } => self.request_in_value(inner, search),
            ast::Expr::Unary { operand, .. } => self.request_in_value(operand, search),
            ast::Expr::Binary { lhs, rhs, .. } => self
                .request_in_value(lhs, search)
                .or_else(|| self.request_in_value(rhs, search)),
            ast::Expr::Ternary { then_e, else_e, .. } => self
                .request_in_value(then_e, search)
                .or_else(|| self.request_in_value(else_e, search)),
            ast::Expr::History { target, .. } => self.request_in_value(target, search),
            ast::Expr::Tuple { elements, .. } => elements
                .iter()
                .find_map(|element| self.request_in_value(element, search)),
            ast::Expr::Call {
                callee, generic, ..
            } if !generic => self.request_in_call(&callee.name, search),
            _ => None,
        }
    }

    fn request_in_call(&self, name: &str, search: &mut Search) -> Option<String> {
        let (functions, unit) = match name.split_once('.') {
            None => match search.unit {
                None => (self.functions.get(name)?, None),
                Some(unit) => (self.lib_functions[unit].get(name)?, Some(unit)),
            },
            Some((alias, function)) => {
                let library = match search.unit {
                    None => self.libs.main_aliases.get(alias).copied(),
                    Some(unit) => self.libs.units[unit].imports.get(alias).copied(),
                };
                match library {
                    // A library can export a function that takes the place of a built-in.
                    Some(unit) if self.libs.units[unit].exported.contains(function) => {
                        (self.lib_functions[unit].get(function)?, Some(unit))
                    }
                    _ => return self.is_request(name).then(|| name.to_owned()),
                }
            }
        };
        let outer = std::mem::replace(&mut search.unit, unit);
        let mut found = None;
        // The definitions of an overloaded function can differ. All have to be requests.
        for definition in functions {
            found = if search.seen.insert(definition.span) {
                self.request_in_block(&definition.body, search)
            } else {
                None
            };
            if found.is_none() {
                break;
            }
        }
        search.unit = outer;
        found
    }

    /// The same for the value of a block: its last expression, or that of a branch or
    /// a loop that ends it.
    fn request_in_block(&self, block: &[ast::Stmt], search: &mut Search) -> Option<String> {
        match block.last()? {
            ast::Stmt::Expr { expr, .. } => self.request_in_value(expr, search),
            ast::Stmt::If(branch) => {
                self.request_in_block(&branch.then_branch, search)
                    .or_else(|| {
                        let otherwise = branch.else_branch.as_ref()?;
                        self.request_in_block(otherwise, search)
                    })
            }
            ast::Stmt::Switch(switch) => switch
                .arms
                .iter()
                .find_map(|arm| self.request_in_block(&arm.body, search)),
            ast::Stmt::For(looped) => self.request_in_block(&looped.body, search),
            ast::Stmt::ForIn(looped) => self.request_in_block(&looped.body, search),
            ast::Stmt::While(looped) => self.request_in_block(&looped.body, search),
            _ => None,
        }
    }

    /// Whether the built-in `name` is a `request.*` function.
    fn is_request(&self, name: &str) -> bool {
        // A call through an object named `request` has its own error.
        if self.starts_with_namespace_object(name) {
            return false;
        }
        // The registry does not list the constructor of a footprint.
        name == "request.footprint"
            || self.registry.lookup_function(name).is_some_and(|function| {
                matches!(
                    function.kind,
                    BuiltinFunctionKind::Security
                        | BuiltinFunctionKind::SecurityLowerTf
                        | BuiltinFunctionKind::Request(_)
                )
            })
    }
}
