//! Resolve just the earlier declarations a linked library header needs.
//! Statements that demonstrate the library can use a different chart.
use crate::{ast, Analyzer, HashSet, Span};
use ast::NameUse;

impl Analyzer<'_> {
    pub(super) fn library_constants(&mut self, program: &ast::Program, library: Span) {
        // A constant title or flag may refer to earlier aliases. Walk backward
        // once, then type-check just those declarations in definition order.
        let mut needed = HashSet::new();
        let mut definitions = Vec::new();
        for item in program.items.iter().rev() {
            match item {
                ast::Item::Library(decl) if decl.span == library => {
                    for arg in &decl.args {
                        arg.value.for_each_ident(&mut |id| {
                            needed.insert(id.name.clone());
                        });
                    }
                }
                ast::Item::Stmt(stmt) if !needed.is_empty() => {
                    // A write between the definition and its use can invalidate
                    // a constant, also from inside a value expression. It still
                    // needs the earlier binding. A block's own variable of the
                    // same name is neither.
                    let mut writes = false;
                    let mut declared = Vec::new();
                    let mut reads = Vec::new();
                    stmt.for_each_outer_name(&mut |id, usage| match usage {
                        NameUse::Reassign => writes |= needed.contains(&id.name),
                        NameUse::Declare => declared.push(&id.name),
                        NameUse::Read => reads.push(&id.name),
                    });
                    let mut declares = false;
                    for name in declared {
                        declares |= needed.remove(name);
                    }
                    if writes || declares {
                        needed.extend(reads.into_iter().cloned());
                        definitions.push(stmt);
                    }
                }
                _ => {}
            }
        }
        for stmt in definitions.into_iter().rev() {
            let _ = self.analyze_stmt(stmt);
            self.names.end_statement();
        }
    }
}
