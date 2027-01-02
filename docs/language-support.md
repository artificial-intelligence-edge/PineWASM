# PineWASM Language Reference

PineWASM compiles and executes a documented subset of Pine Script® source; the coverage matrix lists the scope.
This document is the normative reference for the core language semantics
implemented by the current compiler.
It is intentionally scoped: it explains syntax, typing, execution-facing
semantics, and diagnostics, but it is not an exhaustive inventory of every
builtin overload. This guide describes the behavior implemented by
PineWASM. For each claim, the coverage matrix links the relevant
tests and identifies the cases they cover. This
document describes PineWASM's implementation in project-maintained terms;
it is not an official or replacement reference for the third-party language.
The authoritative, test-linked inventory of supported, partial, and unavailable
language surfaces is [`pine-v6-coverage.md`](pine-v6-coverage.md). If a coverage
claim here and that matrix ever disagree, use the matrix and its linked current
tests; this reference should then be corrected.

Sources are UTF-8 text. All spans in diagnostics are **UTF-8 byte offsets**
into the source buffer (half-open ranges `[start, end)`), not character or
UTF-16 offsets.

## Contents

- [Grammar](#grammar)
- [Lexical structure](#lexical-structure)
- [Expressions and precedence](#expressions-and-precedence)
- [History references](#history-references)
- [Statements and scoping](#statements-and-scoping)
- [Built-ins](#built-ins)
- [Worked example](#worked-example)
- [Diagnostic codes](#diagnostic-codes)
- [Current coverage boundaries](#current-coverage-boundaries)
- [PineWASM-specific semantic rules](#pinewasm-specific-semantic-rules)

## Grammar

EBNF-ish notation. `NEWLINE`, `INDENT`, and `DEDENT` are synthetic tokens
produced by the indentation-aware lexer (see
[Indentation](#indentation-and-blocks) below); terminals are quoted.

```
program          ::= { top-item } EOF
version-directive::= "//@version=" INTEGER            (* a line of its own, with any
                                                           indentation, also spelled as
                                                           `// @version = 6`, anywhere in the
                                                           script; like a comment line, it
                                                           is no part of the rules below.
                                                           A repeat is ignored with W0005 *)

top-item         ::= indicator-decl | strategy-decl | library-decl | import-decl
                   | func-def | method-def | enum-decl | type-decl | statement

indicator-decl   ::= "indicator" "(" [ call-arg { "," call-arg } ] ")" NEWLINE
                     (* semantics: const title plus the supported metadata /
                        runtime parameters; see the coverage matrix *)

strategy-decl    ::= "strategy" "(" [ call-arg { "," call-arg } ] ")" NEWLINE

library-decl     ::= "library" "(" [ call-arg { "," call-arg } ] ")" NEWLINE
                     (* semantics: a constant string title + optional overlay bool;
                        marks the script a *library* so `export` is allowed *)

import-decl      ::= "import" IDENT "/" IDENT "/" ( IDENT | INTEGER )
                     [ "as" IDENT ] NEWLINE
                     (* Publisher/LibName/Version [as alias]; resolves against
                        the provided source map only — never the network *)

enum-decl        ::= [ "export" ] "enum" IDENT NEWLINE INDENT enum-member+ DEDENT
enum-member      ::= IDENT [ "=" STRING ] NEWLINE       (* optional title *)

type-decl        ::= [ "export" ] "type" IDENT NEWLINE INDENT type-field+ DEDENT
type-field       ::= [ "varip" ] field-type IDENT [ "=" expr ] NEWLINE
field-type       ::= type-base [ "[" "]" ]
type-base        ::= "int" | "float" | "bool" | "string" | "color"
                   | "array" "<" field-type ">"
                   | "matrix" "<" field-type ">"
                   | "map" "<" field-type "," field-type ">"
                   | dotted-type
                     (* dotted-type names a UDT/enum in fields; declaration
                        annotations additionally recognize drawing types.
                        T[] is array<T> sugar *)
dotted-type      ::= IDENT { "." IDENT }

func-def         ::= [ "export" ] IDENT "(" [ param { "," param } ] ")" "=>"
                     ( statement                       (* single-line body *)
                     | NEWLINE block )                 (* multi-line body   *)
                     (* top-level only; the body's last statement is the
                        return value; monomorphized per call site.
                        `export` is only valid in a library script *)
method-def       ::= [ "export" ] "method" method-name
                     "(" param [ "," param { "," param } ] ")" "=>"
                     ( statement | NEWLINE block )
                     (* the first parameter must carry a receiver type; like
                        any parameter it may have a qualifier and a default.
                        An importer can call an exported method *)
method-name      ::= IDENT | "type" | "int" | "float" | "bool" | "string"
param            ::= [ qualifier ] [ field-type ] IDENT [ "=" expr ]
qualifier        ::= "const" | "input" | "simple" | "series"

statement        ::= assignment
                   | reassignment
                   | destructuring
                   | if-statement
                   | once-statement
                   | switch-statement
                   | for-statement
                   | while-statement
                   | break-statement
                   | continue-statement
                   | expression-statement
                     (* assignment, reassignment, destructuring,
                        expression-statement and the indicator, strategy and
                        library declarations end at NEWLINE, or at a ","
                        followed by another statement on the same line
                        (`a = 1, b = 2`); a "," right before NEWLINE just
                        ends the statement. An inline body (after `=>` in a
                        function, method or switch arm) may likewise be a
                        comma-separated list whose last statement is the
                        value *)

assignment       ::= [ "var" | "varip" ] [ type-annot ] IDENT "=" expr NEWLINE
reassignment     ::= assign-target ":=" expr NEWLINE
assign-target    ::= IDENT { "." IDENT }             (* variable or UDT field *)
destructuring    ::= "[" IDENT { "," IDENT } "]" "=" expr NEWLINE
                     (* the RHS must be a tuple-producing call, `if`, `switch`
                        or loop; the target count must match the tuple
                        arity — E0225 otherwise *)
expression-statement ::= expr NEWLINE

type-annot       ::= field-type

if-statement     ::= if-form
if-form          ::= "if" expr NEWLINE block
                     [ "else" ( if-form               (* "else if ..." chain *)
                              | NEWLINE block ) ]
once-statement   ::= "once" [ expr ] NEWLINE block      (* contextual; version 6 only *)
switch-statement ::= switch-form
switch-form      ::= "switch" [ expr ] NEWLINE
                     INDENT { switch-arm } DEDENT
switch-arm       ::= [ expr ] "=>" ( statement            (* inline body *)
                                   | NEWLINE block )       (* block body *)

for-statement    ::= for-counted | for-in
for-counted      ::= "for" [ "int" ] IDENT "=" expr "to" expr [ "by" expr ] NEWLINE block
                     (* the optional `int` is dropped: the counter's type
                        comes from the bounds and step *)
for-in           ::= "for" for-in-pattern "in" expr NEWLINE block
for-in-pattern   ::= IDENT                            (* element only        *)
                   | "[" IDENT "," IDENT "]"          (* [index, element]    *)
                   (* the iterable must be an array, a matrix (by rows) or
                      a map (`[key, value]` form only); E0235 otherwise.
                      An array loop desugars to a counted loop over
                      array.size with array.get per iteration — see the
                      notes below *)
while-statement  ::= "while" expr NEWLINE block
break-statement  ::= "break" NEWLINE
continue-statement ::= "continue" NEWLINE

block            ::= INDENT { statement } DEDENT

expr             ::= ternary-expr
ternary-expr     ::= or-expr [ "?" expr ":" expr ]     (* right-associative *)
or-expr          ::= and-expr  { "or"  and-expr }
and-expr         ::= eq-expr   { "and" eq-expr }
eq-expr          ::= rel-expr  { ( "==" | "!=" ) rel-expr }
rel-expr         ::= add-expr  { ( "<" | "<=" | ">" | ">=" ) add-expr }
add-expr         ::= mul-expr  { ( "+" | "-" ) mul-expr }
mul-expr         ::= unary     { ( "*" | "/" | "%" ) unary }
unary            ::= ( "-" | "+" | "not" ) unary | postfix
postfix          ::= primary { "(" [ call-arg { "," call-arg } ] ")"  (* call *)
                             | "[" expr "]" }                  (* no consecutive history suffixes *)
call-arg         ::= [ IDENT "=" ] expr    (* named arg when `IDENT =` leads;
                                              a positional arg after a named
                                              one is a parse error *)
primary          ::= NUMBER | STRING | "true" | "false" | "na"
                   | generic-ctor | name | "(" expr ")"
                   | if-form          (* if used as a value *)
                   | switch-form      (* switch used as a value *)
                   | for-statement    (* loop used as a value *)
                   | while-statement  (* loop used as a value *)
                  | tuple            (* only legal as the last statement of a
                                        function body, of an if or switch
                                        branch used as a value or of a loop
                                        used as a value, as a statement in a
                                        local block, or as the expression of
                                        request.security or
                                        request.security_lower_tf *)
tuple            ::= "[" expr { "," expr } "]"
name             ::= IDENT { "." IDENT }
generic-ctor     ::= ctor-base "<" generic-type { "," generic-type } ">"
ctor-base        ::= "array.new" | "matrix.new" | "map.new"
                     (* the `<...>` type-argument list is parsed ONLY after one
                        of these registered constructor bases; everywhere else
                        `<`/`>` are the comparison operators. An all-scalar
                        list rewrites to the typed constructor name —
                        `array.new<float>` -> `array.new_float`,
                        `map.new<string, float>` -> `map.new_string_float`. A
                        list that names a dotted-type keeps the base name and
                        carries its type arguments on the call; semantic
                        analysis validates them. A bad/missing/wrong-arity
                        type argument is E0234. *)
generic-type     ::= "int" | "float" | "bool" | "string" | "color"
                   | dotted-type
```

Notes on the grammar:

- **Dotted names and fields.** In primary position,
  `IDENT ("." IDENT)*` folds into one syntactic path whose span covers the
  whole path. Semantic analysis distinguishes namespace members
  (`ta.sma`, `color.red`), imported-library members, UDT field reads
  (`point.x`), and method calls from the receiver type. A field read may also
  follow an object-valued expression, e.g. `array.get(points, 0).price`. A UDT field is written
  with `:=` (`point.x := 1.0`); namespace members are never assignable, and a
  dotted target using declaration `=` is rejected. An unresolved path gets the
  appropriate unknown-name/member diagnostic. A dot not followed by an
  identifier (`x.5`) is `E0110`.

- **Collection method-call syntax.** A postfix call whose callee is a
  dotted `receiver.method` where `receiver` is an array/matrix/map-typed
  *variable* is a method call: it desugars to the namespace form with the
  receiver as the first argument (`a.push(x)` ≡ `array.push(a, x)`,
  `m.get(k)` ≡ `map.get(m, k)`, `mat.get(r, c)` ≡ `matrix.get(mat, r, c)`),
  resolving to the *same* registry builtin and lowering to byte-identical CSIL.
  Syntactically these are indistinguishable from a namespaced builtin name
  (both fold into a dotted identifier), so the distinction is made during
  semantic analysis: the namespace form wins whenever the dotted name is
  itself a registered builtin; otherwise, if the prefix resolves to a
  collection variable, it is a method call. An unknown method on a collection
  variable is `E0235` (with a did-you-mean over that type's methods). On any
  other collection receiver, such as `line.all`, a call result or a value in
  parentheses, it is `E0237` with the same did-you-mean. Objects
  have methods too (see [Methods](#methods)). A method-style call on any other
  value, for whose type no method is declared, falls through to the normal
  unknown-function handling.
- **`for … in`.** `for element in arr` / `for [index, element] in arr`
  iterates an `array<T>`. It desugars to a counted loop over
  `array.size(arr)`: the iterable is evaluated **once** into a hidden temp (so
  a side-effecting iterable runs once). The loop end is re-evaluated before
  each iteration, as in the counted `for`, so a body that resizes the array or
  matrix is walked to its updated size
  ([`for_in_over_a_resized_array_or_matrix_walks_the_updated_size`](../crates/pinewasm_vm/src/tests.rs)).
  Each iteration binds `element` via `array.get(temp, i)` (and, in
  the tuple form, `index = i`). `break`/`continue` and nesting work exactly as
  in the counted `for`. An empty array iterates zero times because an
  `array.size(temp) > 0` guard skips the counted loop when `end = -1`.
  A matrix iterates by rows: `for row in m` and
  `for [index, row] in m` bind each row, top to bottom, as a new array
  (`matrix.row(temp, i)`, bounded by `matrix.rows(temp)`). A row the body
  uses only as the receiver of builtin `array.*` calls and methods that
  neither return, store nor view it (not `array.concat`, `array.slice` or
  `array.from`)
  cannot outlive its iteration, so the loop refills one hidden row array with
  `array.clear` and `matrix.get` instead, and holds one row against the
  collection budget
  ([`for_in_over_matrix_binds_rows`](../crates/pinewasm_semantics/src/tests.rs),
  [`for_in_over_a_matrix_reuses_one_row_when_the_row_stays_in_its_iteration`](../crates/pinewasm_vm/src/tests.rs),
  [`for_in_over_matrix_visits_rows_in_order`](../crates/pinewasm_vm/src/tests.rs)).
  A map iterates by entries in insertion order with `for [key, value] in m`;
  each iteration binds the value its entry had at loop entry, so a value the
  body replaces for a later key is not seen by that key's iteration
  ([`for_in_over_a_map_binds_each_value_from_the_entry_snapshot`](../crates/pinewasm_vm/src/tests.rs)).
  This rule is PineWASM's own. Looping over
  `m.keys()` and calling `m.get(k)` reads live values instead
  ([`for_in_over_a_map_keys_array_reads_live_values_with_map_get`](../crates/pinewasm_vm/src/tests.rs)).
  The keys are snapshotted with `map.keys`; the values are snapshotted with
  `map.values` only when the body may write a map (a `map.put`, `remove`,
  `clear` or `put_all`, or a user function or other call the analyzer cannot
  see into). Otherwise each value is read with `map.get`, which then equals
  the snapshot, and the loop holds one copy of the keys, not two snapshots,
  against the collection budget
  ([`for_in_over_map_binds_keys_and_values`](../crates/pinewasm_semantics/src/tests.rs),
  [`for_in_over_a_map_holds_one_snapshot_against_the_budget`](../crates/pinewasm_vm/src/tests.rs),
  [`for_in_over_a_map_snapshots_values_only_when_the_body_may_write_a_map`](../crates/pinewasm_vm/src/tests.rs),
  [`for_in_over_map_visits_entries_in_insertion_order`](../crates/pinewasm_vm/src/tests.rs)).
  Adding or removing a map's entries while looping through it is detected:
  each iteration first compares `map.size` with the snapshot and stops with a
  runtime error when they differ
  ([`for_in_over_map_stops_when_the_body_adds_or_removes_entries`](../crates/pinewasm_vm/src/tests.rs),
  [`for_in_over_a_map_the_body_resizes_stops_in_vm_and_wasm`](../crates/pinewasm_aot/tests/differential.rs)).
  A change in the last iteration, or a remove and re-put that keeps the size,
  is not detected. Replacing an existing key's value is allowed; the loop
  still binds the value from the entry snapshot.
  A map has no single-binding form (`E0235`,
  [`for_in_over_map_without_key_binding_is_e0235`](../crates/pinewasm_semantics/src/tests.rs)).
  Any other iterable is `E0235`.
- The **version directive** may appear on any line of its own, including after
  imports or executable statements and inside a block. Its indentation means
  nothing, as for any comment line. A repeated directive is ignored with
  warning `W0005` (the first one applies). A `//@version=` comment trailing a
  statement on the same line is treated as a plain comment. A malformed
  directive (e.g. `//@version=abc`) is `E0110`. Blanks (spaces, tabs and no-break
  spaces) after `//` and around `=`, and capital letters, are accepted: `// @version=6`,
  `//@version = 6` and `//@Version=6` are version lines too (*assumed*). In
  these spellings only a whole number of at most nine digits may follow the
  `=`; anything else, such as `// @version = 1.2` or a long time stamp, is a
  plain comment. They count only in a source that has no line that starts
  with exactly `//@version=`, so a comment such as `// @version = 2` can still
  state the release number of a script. A script whose only such line is a
  release number below 6 needs `//@version=6` as well. A source without any version line
  compiles as version 6 with warning `W0013`. A version below `6` is
  rejected with `E0249`, because PineWASM implements only version 6
  semantics. Rewrite older source with [`pinewasm migrate`](migration.md). A version above `6`
  compiles with warning `W0003` and version-6 semantics.
  The same rules hold for every library that the script imports, directly or
  through another library, except that only a line that starts with exactly
  `//@version=` states the version of a library. `// @version = 2` in a library
  is a comment about its release. The message then names the library and points
  into its source.
- `indicator(...)` is a top-level declaration item. Its required title is a
  constant string expression (`E0204`/`E0205`/`E0206`), and the supported optional
  parameters are accepted by name and type-checked. Some are presentation metadata, while
  `max_bars_back` and the `max_*_count` limits affect runtime storage; the
  coverage matrix records the status of each parameter. A script has at most
  one declaration (`E0213`), and a declaration inside a block is `E0214`.
- `strategy(...)` is the strategy analog of `indicator(...)`: a
  top-level declaration item whose first argument is a constant string title
  and whose remaining arguments are the supported strategy parameters
  (`initial_capital`, `default_qty_type`, `commission_type`, `slippage`,
  `pyramiding`, `process_orders_on_close`, …), const-folded into metadata.
  A script may declare **either** `indicator(...)` **or** `strategy(...)`,
  never both — the two are mutually exclusive top-level declarations
  (`E0240`). A duplicate `strategy(...)` is `E0213`. See runtime.md's
  broker-emulator section for the honored vs. metadata parameters.
- **Minimum output.** An indicator or strategy must create a plot visual,
  drawing, alert trigger, or Pine log. A strategy can also satisfy this
  rule by placing an order. A call in a conditional block
  counts, even if the block never runs. A hidden plot counts too.
  `alertcondition()` creates a trigger only in an indicator, but it counts
  in a strategy too (*assumed*). An unused helper, a risk rule, a
  cancellation or a `runtime.error()` alone leaves the script without an
  output (`E0255`). See the [output tests](../crates/pinewasm_compiler/tests/minimum_output.rs).
- **Order primitives.** A strategy places orders with
  `strategy.entry/order/exit/close/close_all` and cancels pending orders with
  `strategy.cancel/cancel_all`. These calls can execute conditionally
  inside `if`/`switch` blocks and require a `strategy(...)` declaration.
  Using one in an
  indicator (or with no strategy decl) is `E0241`. The broker emulator fills
  them — market orders at the next bar's open, limit/stop orders intrabar
  against the bar's OHLC, or against lower bars with `use_bar_magnifier` — and reports the resulting trades, signed position,
  and per-bar equity in `RunOutcome.strategy`. Stop-limit activation, trailing
  exits, OCA groups, named/reserved partial exits, and strategy execution over
  appended realtime ticks are implemented. When a repeated call
  changes a waiting order, an active trail with the same activation keeps its
  best price, and an activated stop-limit order with the same prices stays
  activated. A
  `strategy.exit` call with `from_entry` changes only the exits of the entries
  it names, so a long and a short entry can share one exit id. An exit fills
  once for each entry order. With the default `close_entries_rule="FIFO"` a fill
  closes the oldest trades, while the waiting exits stay with their own entry
  orders. See
  [`stop_limit_activates_before_limit_and_persists_across_bars`](../crates/pinewasm_vm/src/tests.rs),
  [`strategy_short_trailing_exit_ratchets_across_bars`](../crates/pinewasm_vm/src/tests.rs),
  [`a_repeated_trailing_exit_keeps_its_best_price`](../crates/pinewasm_vm/src/tests/strategy_replaced_orders.rs),
  [`a_repeated_stop_limit_order_stays_activated`](../crates/pinewasm_vm/src/tests/strategy_replaced_orders.rs),
  [`one_exit_id_serves_a_long_and_a_short_entry`](../crates/pinewasm_vm/src/tests/strategy_shared_exit_ids.rs),
  [`an_exit_that_has_filled_does_not_close_another_part`](../crates/pinewasm_vm/src/tests/strategy_order_rules.rs),
  [`an_exit_waits_for_its_own_entry_while_the_oldest_trade_closes`](../crates/pinewasm_vm/src/tests/strategy_order_rules.rs),
  [`strategy_oca_cancel_none_and_reduce_apply_to_entry_order_groups`](../crates/pinewasm_vm/src/tests.rs),
  [`separately_reserved_partial_exits_survive_each_others_fills`](../crates/pinewasm_vm/src/tests.rs),
  and
  [`strategy_with_realtime_ticks_executes_against_the_appended_feed`](../crates/pinewasm_vm/src/tests.rs).
  The fill-rule assumptions table remains in [`runtime.md`](runtime.md), and
  [`ir.md`](ir.md) specifies the `ORDER` opcode.
- **Strategy getters.** The broker state is readable back into the
  script through the `strategy.*` getter series — the position
  (`strategy.position_size`/`position_avg_price`/`position_entry_name`), money
  and margin (`strategy.equity`/`openprofit`/`netprofit`/`grossprofit`/
  `grossloss`, `strategy.initial_capital`, `strategy.margin_liquidation_price`,
  `strategy.opentrades.capital_held`), trade counts and retention
  (`strategy.closedtrades`/`wintrades`/`losstrades`/`eventrades`/`opentrades`,
  `strategy.closedtrades.first_index`), and the derived metrics
  (`strategy.avg_trade`/`avg_winning_trade`/`avg_losing_trade`,
  `strategy.max_drawdown`/`max_runup`/`max_contracts_held_all`). The corresponding
  percent series are `strategy.avg_trade_percent`,
  `avg_winning_trade_percent`, `avg_losing_trade_percent`,
  `netprofit_percent`, `grossprofit_percent`, `grossloss_percent`,
  `openprofit_percent`, `max_drawdown_percent`, and `max_runup_percent`.
  Numeric values are builtin `series float`/`series int` reads, while
  `position_entry_name` is a `series string`; all read a per-bar broker
  snapshot, so history (`strategy.position_size[1]`) and `na` on empty metrics
  behave like any other series. They require a `strategy(...)` declaration
  (`E0241`). See ir.md's `READ_BUILTIN` for the getter opcode reuse.
- **Per-trade accessors, risk rules, and conversions.** The broker retains
  its closed trades and open lots, read through indexed accessor functions:
  `strategy.closedtrades.<field>(trade_num)` and
  `strategy.opentrades.<field>(trade_num)` (`trade_num` is a `series int`,
  0 = oldest; an out-of-range index reads `na`, never a panic). Fields cover
  `entry_price`/`exit_price`/`size`/`profit`/`commission`, the bar-index and
  time of entry/exit, and the entry/exit id/comment; `profit_percent`,
  `max_runup_percent`, and `max_drawdown_percent` divide the corresponding
  account-currency value by entry notional and multiply by 100.
  `max_runup`/`max_drawdown` track per-bar marked excursions. The strategy-wide
  `strategy.max_drawdown_percent` and `max_runup_percent` are
  [percentages of equity](runtime.md#drawdown-and-run-up-percentages) instead.
  `strategy.default_entry_qty(fill_price)` estimates the declaration's default
  order quantity at a prospective fill price.
  `strategy.risk.max_position_size` caps the opened same-direction exposure,
  `strategy.risk.allow_entry_in` restricts entry
  direction, and the drawdown/intraday/loss-day halt rules are enforced by the
  broker. `strategy.convert_to_account`/`strategy.convert_to_symbol` are
  host-rate currency interfaces (identity by default). All require a
  `strategy(...)` declaration (`E0241`). The accessors and conversions are
  `CALL_PURE` tags; risk rules are `ORDER` primitives. See runtime.md
  and ir.md.
- **Libraries, `export`, and `import`.** A script may declare
  `library("Title", overlay?, dynamic_requests?)` instead of `indicator(...)`/`strategy(...)`; the
  three script kinds are mutually exclusive (`E0240`), and a duplicate is
  `E0213`. Only in a `library(...)` script may a top-level definition carry the
  `export` modifier — `export dbl(float x) => x * 2` — which marks it callable by an
  importer; `export` in an indicator/strategy is `E0243`, and so is a library
  that exports nothing. `library()` takes `title`, `overlay` and
  `dynamic_requests` by position or by name. Every reachable library must
  have a declaration. Its title must fold to a nonempty identifier made
  of ASCII letters, digits or underscores with a non-digit first character.
  Its two flags must be constant booleans. One that the compiler does not
  know keeps its default, with warning `W0018`. A library that sets
  `dynamic_requests = false` cannot call `request.*` directly in an
  exported function or method, including an unused export (`E0242`).
  See [libraries](libraries.md) and its [request policy](libraries.md#request-policy).
  An `import Publisher/LibName/Version [as alias]` statement makes another
  library's exports available under `alias` (defaulting to the library name when
  `as` is omitted): `alias.dbl(21)` calls the exported `dbl`. The alias
  [may be the name of a built-in namespace](https://www.tradingview.com/pine-script-reference/v6/#op_import),
  such as `math` or `ta`. A function or method that the library exports then
  takes the place of the built-in function with that name: after
  `import me/M/1 as math`, `math.round(x)` calls the library's `round` if it
  exports one. The built-in is not used even if the call does not fit the
  library's function, or if an exported method is for another receiver type. The
  call is then an error (*assumed*). Everything else in the namespace stays the
  built-in: functions that the library does not export, constants such as
  `math.pi`, the type `chart.point` unless the library exports a type or enum
  `point`, and a variable such as `ta.tr` written without parentheses
  (*assumed*). A generic constructor, such as `array.new<float>()`, is always the
  built-in. A variable or a type of the script comes before a library with the
  same name, as with any other alias: if the library exports `max` and `ta` is
  also an array, `ta.max()` is the method of that array. A method call on a value, such as `a.sum()`, does not
  depend on the alias; as always, a method that a library exports for the
  value's type comes before the built-in method. In a script that imports a
  library as `math`, no `math.*` call is calculated at compile time, so
  `math.max(1, 2)` is not accepted there where a length must be a literal. An
  alias counts only in the source that has the `import`. Imports resolve
  **only** against a caller-provided source map (`compile_with_libraries`,
  docs/browser.md) — never the network; an import path absent from the map is
  `E0243`. This also holds for an import inside a library, whether or not anything
  uses it, and also when its alias has the name of a built-in namespace such as
  `ta`: the error is on the import in that library, with a second label on the
  script's import that led there first. Calling a private (non-exported) function
  through an alias, or an unknown exported name, is `E0243`. A duplicate `import`
  alias is `E0243` in the script and in a library, whether or not anything uses it
  (no binding silently wins); the second import gets only this error, also if its
  path is absent. The script and each library may import a given library version
  only once (`E0243`), but two of them may share a dependency. Each library is
  compiled as an **independent
  unit in its own namespace**: an exported function's body and its parameter
  defaults resolve their free names — sibling/private helper calls, top-level
  library globals, and the library's own imports — against the *library's*
  namespace, never the importer's. An importer that defines a same-named
  function or global therefore
  cannot hijack a library-internal name (no silent wrong value), and a
  library-internal name never leaks into the importer. A library global is
  analyzed once (its init runs before any call site), giving it library-scoped
  state shared across sites. An imported function or method that depends
  on a [library input or global object](libraries.md#top-level-statement-pruning)
  reports `E0243` when expanded. The compiler checks direct input calls even
  in unused exports. An importer can pass the value of its own input. The exported function still inlines at each call
  site exactly like a local one (per-call-site instantiation, so a `series`
  argument recomputes per bar and `var`/`ta.*` state is per site) — linking adds
  no CSIL opcode. Imports resolve **transitively** (a library may itself `import`
  another; deduplicated by path) and an import **cycle** terminates. A duplicate
  import **path** in the caller-provided library map is `E0243` (the last entry
  never silently wins), matching the duplicate-alias rule.
  **Diagnostic attribution.** Each library is parsed under its **own** source id
  — `libraries[i]` is source id `i + 1`; the main source is `0` — so a library's
  parse *and* semantic diagnostics carry the library's own source id and byte
  offsets and are never clamped onto the main buffer (a host maps the marker to
  the right library editor; see docs/browser.md). A library that fails to parse
  or declares a version below 6 also emits a summary `E0243` anchored to the
  `import` statement that names it, which is in another library when the import is
  indirect. A library that is too large, fails to parse, declares a version below
  6, has an invalid `library()` declaration, requests data in an export although it
  turns dynamic requests off, repeats a function definition, has an invalid
  parameter declaration, or has an unresolved import, a duplicate import alias or
  the same import twice stops the compile before the script is analyzed; the
  script's own version and unresolved imports are still reported. A library path
  that the caller supplies twice stops it before any import is read. The editor,
  `pinewasm check` and the language query also mark the script's import line for
  an error in any used library (see
  [language-server.md](language-server.md#libraries-and-workspaces)). The results
  of `compile_with_libraries` have no such extra error.
  **Overloads and methods.** Every overload of a library function links, and
  `alias.f(...)` picks among the *exported* ones like a local call (see
  [Functions](#functions-user-defined)). A library's methods link too: its own
  bodies call any of them, and an importer calls an exported method on a value
  of its receiver type (`x.m(...)`, also off a call result) or through the alias
  with the receiver first (`alias.m(x, ...)`, where the receiver's type picks
  the method). The importer's own methods are searched first. In
  `alias.m(x, ...)` an `int` receiver takes a `float` method when no `int` method
  can take the call; `x.m(...)` needs a method on `int`. An imported
  method's body runs in the library's namespace, like an exported function's.
  A library's repeated definitions are `E0224` at the library's definition,
  whether or not the importer calls them: a second function with the same
  signature, or a second method with the same receiver type and signature. A
  method overloaded by its other parameters links every overload, and a call
  picks one by its arguments, as for an overloaded function.
  A matching method on a collection, a drawing or a footprint object overrides
  the built-in.
  When the declared parameters cannot bind the call or their known types
  disagree, the compiler tries the methods of the other imported libraries that
  have this name, and then the built-in. For a name that no built-in method
  has, only the first namespace that has it counts. For example, a method
  `get(array<int> a, string key)` leaves `a.get(0)` available.
  Computed arguments can disambiguate a function or a method even when
  several types are unknown before analysis. Each argument runs once, in the
  selected signature's parameter order. A bare `na` and a ternary such as
  `cond ? na : na` take their type from the selected parameter. Neither can
  distinguish the types of overloads on its own. A ternary with one typed arm
  can.
  An error in an argument or in the chosen method body ends analysis of
  that call.
  Exported types and enums link through the library alias. A method
  can have an exported library type as its receiver. The compiler
  checks the type of a library's `overlay` flag but it has no runtime effect.
- Calls chain only directly off an identifier: `(f)(x)` is a parse error.
- **Named arguments.** Registry-bound built-ins, declaration calls, scalar
  requests, `request.security_lower_tf`, and user functions accept
  `name = value` after positional arguments
  (`ta.sma(close, length = 14)`, `indicator(title = "X")`,
  `matrix.new<float>(rows = 2, columns = 3)`). A positional argument
  following a named one is a parse error. Semantic analysis binds arguments by
  position first, then by the canonical parameter name. Drawing constructors
  and members bind their parameter names (`table_id` on table
  members, `id` elsewhere; see **Drawing objects** under
  [Series](#series)). The type casts bind `x` (`float(x = 7)`), `timestamp`
  binds each overload's names (`dateString`, `timezone`, `year`, ...),
  `alertcondition`'s `message` may skip `title`, a named `timezone` may skip
  `str.format_time`'s `format`, a single `log.*` argument may be named
  `message` or `formatString`, and the `footprint.*`/`volume_row.*`
  accessors bind `id` (and `price`). Called as a method (`fp.poc()`), an
  accessor takes its object as `id`. Functions that repeat their last parameter
  take the repeated values by position.
  `request.footprint` binds `ticks_per_row`, `va_percent` and
  `imbalance_percent`; a few bespoke host interfaces remain explicitly
  positional. The generic
  `array.new<UDT>`, `array.new<MyEnum>` and drawing array constructors bind
  `size` and `initial_value` by name
  ([`typed_and_object_array_constructors_bind_named_arguments`](../crates/pinewasm_vm/src/tests.rs)). Generic
  matrix constructors bind their supported names. Collection functions and
  their methods also bind names, as in `array.sort(order = order.ascending, id = a)`
  and `a.sort(order = order.ascending)`
  ([collection tests](../crates/pinewasm_compiler/tests/v6_collection_binding.rs)).
  A parameter bound twice (once
  positionally and once by name, or the same name twice) and an unknown
  parameter name are both `E0228` (unknown names carry a did-you-mean over the
  signature). Most drawing members, such as `line.set_x1`, check the number of
  arguments first, so an extra argument there is `E0238`, also when it repeats a
  name. A named argument that leaves an earlier required parameter
  unbound is `E0204`. Named binding is a purely front-end rewrite to the
  positional form, so a named call and the equivalent positional call produce
  identical HIR/MIR/CSIL and identical runtime output. The exception is a value
  that the compiler calculates itself. It reads `math.min(5, 3)` there, but not
  `math.min(number0 = 5, number1 = 3)`, and the same goes for `nz`, `int` and the
  other built-ins under
  [Calculated fixed arguments](#calculated-fixed-arguments). So
  `max_bars_back(close, math.min(number0 = 5, number1 = 3))` is `E0219`. A
  function that can read the argument at run time, such as `ta.rsi` its length or
  `ta.sar` its steps, does so for the named form, with the same results
  ([`fixed_arguments_need_calls_without_names`](../crates/pinewasm_compiler/tests/v6_named_binding_completion.rs)).
- `var` always declares with `=`; `var x := 1` is a parse error (`E0110`,
  "`var` declares with `=`, not `:=`"). Conversely, `x := 1` always
  *parses* — whether `x` exists is a semantic question (`E0217`), not a
  parse error.
- **Type annotations.** A declaration may be prefixed with a scalar or
  `color` type, `array<T>`/`T[]`, a drawing-object type, a UDT name, or an enum
  name. The annotation fixes the variable's declared type and supplies the
  expected type for `na`: `float x = na`, `Point p = na`, `Signal s = na`.
  It may follow `var` or `varip`; an annotated declaration always uses `=`,
  while later reassignment uses `:=`. The declared type governs later `:=`
  checks (see [Type annotations](#type-annotations) under Semantics for the
  `E0226` compatibility rules). `matrix<T>` and `map<K, V>` annotations are
  accepted too; that section lists forms that tests cover.
- **`varip` declares an intrabar-persistent variable.** It parses
  exactly like `var` (including `varip int x = 1` and the `varip x := e`
  parse error). Drawing and table IDs are disallowed, including through
  collections (see [Type annotations](#type-annotations)). A `varip` slot is
  excluded from realtime-tick rollback, so it persists across ticks (see
  [Realtime execution](runtime.md)). On historical bars `varip` and `var`
  are indistinguishable.
- Statements end at the newline; extra tokens after a complete statement
  (e.g. `plot(x) plot(y)`) are a parse error (`E0110`).
- The **ternary conditional** `cond ? a : b` is the loosest-binding
  expression form and is right-associative: `a ? b : c ? d : e` is
  `a ? b : (c ? d : e)`. The then-branch is a full expression delimited by
  the `:` separator, so `a ? b ? c : d : e` is `a ? (b ? c : d) : e`.
  `:=` always lexes as one token, never as `:` `=`. A `?` without a
  matching `:` and a `:` outside a ternary (including `x ?: y`, which is
  missing its then-branch) are parse errors (`E0110`) with targeted
  messages. Ternary nesting counts against the depth cap below.
- Expression nesting is capped at depth 200; deeper nesting is rejected
  with `E0110` rather than overflowing the parser stack. A declared type has
  the same cap on its own axis: 200 nested `<...>` argument lists (see
  *Nesting limits* below).
- **`if`/`switch` as expressions.** The same `if`/`switch` forms appear both
  as statements and, when consumed as a value, as expressions (`x = if cond
  ... else ...`, `y = switch subject ... => ...`). The two share syntax; the
  parser decides by position (an `if`/`switch` in expression position is an
  expression). A block-form value `if`/`switch` (or a loop used as a value)
  at the tail of a statement or of a type field default is terminated by
  its closing `DEDENT`, so no trailing `NEWLINE` is required after it, and
  the next statement or field parses normally (a block-form field default is
  then the one `E0236`). When such a value is a history offset or the last
  element of a tuple, the closing `]` follows the block and ends the
  expression. The construct around it may take the token it needs next (a `:`, another `]`,
  a `to`, an arm's `=>`), but anything else after that `]` on its line, such
  as `+ 1` or `, y = 2`, is one parse error (`E0110`): assign the value to a
  variable first. A block construct's header (an `if`/`while`/`once` condition, a
  `switch` subject, a `for` bound or step, a `for ... in` collection) cannot
  end in such a block, because no body could follow it: that is one parse
  error (`E0110`) at the header expression. The construct is kept with an
  empty body, also when it is the value of an assignment (`x = for i =
  ...`), and the next statement still parses. An `else` (or `else if`)
  line after such an `if` condition is that `if`'s else-branch, and is not
  reported again. A `for` header goes on instead when the line after a
  block-form bound starts with `to` or `by` (no line can start with those):
  that is the end bound or the step, and the indented block after that line
  is the loop's body. A cut-off header that is itself
  a conditional's branch, a history offset, a tuple element, an arm label,
  an enum member title or part of another header is reported once, as a
  header. See [the `if`/`switch` conditional
  forms](#if-and-switch-as-expressions) under Semantics for value rules.
- **What may follow such a block.** Where a token has to come after the
  expression (the `:` of a ternary after its then-branch, the `]` of a
  history offset or a tuple), that token may start the line after the
  block (`x = c ? if d` ... block ... `: 3`). After the `:` the expression
  continues as written; after the `]` it ends. When the next line starts with anything else, the block has
  ended the statement: that is one parse error (`E0110`), "expected `:`"
  or "expected `]`" after the block, at the block-form expression, and the
  next line still parses as the next statement. A conditional or a history
  offset inside another is reported once, not once per level. Any other
  line after the block is a line of its own, even one that starts with an
  operator: `* 2`, `? 1 : 2`, `.abs()` and `, y = 2` are each a parse error
  on that line, and `+ 1` or `-1` there is an expression statement of its
  own. No line starts with `else`, `to`, `by`, `:`, `,`, `)` or `]`, so a
  line that does, directly after a broken one and its block, is skipped as
  the rest of it, without an error of its own. Inside parentheses a line
  break does not end the line, so a
  block-form `if`, `switch` or loop cannot start there (`f(if c` ...); that
  is one parse error at the first token where the header had to end the
  line, with a note saying why, and the next statement still parses. An
  `if` whose header is broken (trailing text after the condition, or a
  condition that does not parse), as a statement or as a value, is skipped
  with its blocks and its `else if` and `else` lines, so those are not
  reported again; so is a broken `else` header with any `else` lines after
  it.
- **A header with no block.** When the line after a block header (an
  `if`, `else`, `switch`, loop, function, `enum` or `type` line, or a
  `switch` arm's `=>`) is not indented, that is one parse error (`E0110`),
  "expected indented block", at the start of that line. The line is not part
  of the construct, so it is parsed as the next statement, member or arm
  instead of being skipped. A line that cannot start with its first token (an
  `else` or a `)`, say) is skipped with its block, and that token is not
  reported a second time. `once` is a keyword only when an indented block
  follows its line; without one, the line is read as an ordinary statement.
- **`switch`.** A `switch` has an optional subject on its opening line; each
  arm is `label => body` (or `=> body` for the lone `default`). The body is a
  single inline statement (`=> expr`, `=> x := 1`) or an indented block. A
  `switch` arm's `=>` is the `FatArrow` token; a missing `=>` is a parse
  error (`E0110`), and later arms/statements still parse. An arm label that
  ends in a block-form `if`, `switch` or loop has used up its line end, so
  unless `=>` comes right after that block, it is one parse error
  (`E0110`) at the label. The arm is kept with an empty body, and the next
  arm still parses. A `=>` at the start of the line after such a label's
  block opens that label's body. This is a kept ambiguity: a default arm
  (`=> ...`) written directly after a label that lost its `=>` is read as
  that label's body, not as the default arm, and no error is reported.
- **`once`.** `once` followed by an optional Boolean condition and an
  indented block is an effect statement. Outside that header it remains an
  ordinary identifier (`once = 1`); it is not globally reserved. A Once block
  in a script whose version is below 6 is a parse error (`E0110`). See
  [Once statements](#once-statements) for activation and rollback behavior.
- **Destructuring vs. tuple expressions.** A statement that begins with `[` is
  a **destructuring declaration** (`[a, b] = expr`) when a `=` follows the
  closing `]`, and a **tuple-expression statement** (a function body's trailing
  `[hi, lo]` return value) otherwise. The `target[offset]` history postfix
  needs a preceding primary, so a `[` at a statement or primary start is never a
  history reference. A destructuring pattern's targets are plain identifiers (a
  namespaced or non-identifier target is a parse error), and it uses `=`, not
  `:=` (an `E0110` parse error otherwise). A tuple expression is only
  *semantically* legal as the last statement of a function body, of an `if` or
  `switch` branch used as a value or of a loop used as a value, as a statement in
  a local block, where its values are dropped, or as the expression of a
  supported `request.security` or `request.security_lower_tf` call (`E0225`
  elsewhere, also for `[a, b] = [1, 2]`), but it always parses so those positions
  can consume it. See [Tuples](#tuples) under Semantics.
- **Function definitions.** A `name(p1, p2) => …` header at the top level is a
  user-defined function definition (the `=>` after the balanced parameter list
  is what distinguishes it from a call: `f(x)` is a call, `f(x) => …` is a
  definition). The body is a single inline statement (`=> expr`) or a NEWLINE
  followed by an indented block; the body's **last statement** supplies the
  return value. Parameters may carry an optional qualifier and type plus an
  optional default (`series float src`, `simple int n = 14`, `p = 1`). A
  definition **inside a block** is `E0224` (definitions are
  top-level only). See [Functions](#functions-user-defined) under Semantics for
  per-call-site instantiation.

### Indentation and blocks

Blocks are delimited by indentation, Python-style:

- The lexer tracks a stack of indentation widths and emits `INDENT` /
  `DEDENT` tokens at line starts, plus a `NEWLINE` at the end of every
  logical line that carried at least one real token.
- A **tab counts as 4 columns**; spaces count as 1. The canonical style is
  4-space indentation per block level.
- Blank lines and comment-only lines produce no tokens and never affect
  indentation.
- A dedent must land exactly on an enclosing block's width; anything else is
  `E0100` (inconsistent indentation). For example, dedenting from 8 columns
  to 4 when the enclosing levels are 0 and 8 is an error.

## Lexical structure

**Identifiers** — `[A-Za-z_][A-Za-z0-9_]*`. Namespaced built-in references
join identifiers with `.` (`ta.sma`); see the grammar notes. User variables
cannot contain dots.

**Keywords** — `if`, `else`, `true`, `false`, `and`, `or`, `not`, `var`,
`varip`, `int`, `float`, `bool`, `string`, `na`, `for`, `to`, `by`, `in`,
`while`, `break`, `continue`, `switch`, `enum`, `type`, and `method` (the exact
set of `TokenKind::keyword_from_str` in
`crates/pinewasm_syntax/src/token.rs`). These cannot be used
as identifiers, with two exceptions. `method` is a keyword only in `method name(`
and is otherwise an ordinary name (`method = input.string(...)`). `type`, `int`,
`float`, `bool` and `string` can also name a variable, a parameter, a loop
counter or a field (`type = 3`). The four scalar type names `int`/`float`/`bool`/`string`
introduce type-annotated declarations (`float x = na`); `varip` declares a
run-once persistent slot whose current value survives realtime rollback, while
remaining identical to `var` on historical bars — verified by
[`varip_counts_ticks_var_counts_bars`](../crates/pinewasm_vm/src/tests.rs).
`na` doubles as the callee of
the `na(x)` builtin: `na` immediately followed by `(` parses as a call,
any other `na` is the literal, and `na = 1` / `na := 1` are targeted
parse errors ("cannot assign to `na`").

`once` is recognized contextually from an ordinary identifier when it heads
an indented effect block; it does not add a globally reserved token. See
[Once statements](#once-statements).

**Comments** — `//` to end of line. Ordinary comments produce no tokens.
`//@version=N` and `//@strategy_alert_message <message>` annotations are
recognized on lines of their own at any indentation. The version line has other
spellings too; see the notes on the version directive in the
[grammar](#grammar). The alert annotation accepts a space, a tab, or the older
`=` separator.

**Number literals** — decimal only:

```
NUMBER   ::= DIGITS [ "." [ DIGITS ] ] [ EXPONENT ]
EXPONENT ::= ( "e" | "E" ) [ "+" | "-" ] DIGITS
```

- *Int-form* (`0`, `42`) has no decimal point and has type `int`;
  *float-form* contains a decimal point or exponent (`1.5`, `8.`, `10e10`,
  `2.5e-3`). A leading digit is required, so `.5` is not a number literal.
  A trailing dot is consumed only when the following byte cannot begin an
  identifier and is not another dot; this keeps the member separator in
  `1.member` distinct.
- An int-form literal must fit a signed 64-bit integer
  (`9223372036854775807` at most); anything larger is a parse error
  (`E0110`, "integer literal out of range"). The value is carried exactly
  as an `i64` from the parser to the runtime — literals above 2⁵³ do not
  round (e.g. `9007199254740993 % 2` is `1`). Float-form literals are not
  range-checked.
- There are no hex/binary number literals or digit separators.
- A history offset is any `int` or `float` value: `close[1]`, `close[1.0]` or
  `close[n]`. A fraction rounds down, so `close[1.8]` is `close[1]`. A string or
  `bool` offset is `E0210`. See [History references](#history-references).

**String literals**: single- or double-quoted, or triple-quoted multiline:

```
STRING ::= '"' { character | escape } '"'
         | "'" { character | escape } "'"
         | '"""' { character | newline | escape } '"""'
         | "'''" { character | newline | escape } "'''"
escape ::= "\n" | "\t" | "\"" | "\'" | "\\"
```

- A multiline string (`"""..."""` or `'''...'''`) keeps every line break and
  all leading spaces of its lines as text, from column zero (a CRLF break
  becomes `\n`). A missing closing
  delimiter is `E0102`.

- `\n`, `\t`, `\"`, `\'`, and `\\` have special meanings. A backslash before
  an unsupported character leaves that character alone, so `"a\qb"`
  produces `"aqb"`. Write `"\\s"` to keep a backslash before `s`. This
  applies to regex patterns and paths, for example `"\\d+"` and
  `"C:\\Users\\logs"`. Each backslash pair contributes one backslash.
  The closing quote must match the opening quote; the other quote kind may
  appear unescaped. A source-wrapped single-line string may continue over a
  physical newline at any indentation inside parentheses or square brackets.
  Elsewhere, the next line must have an indentation that is not divisible by four.
  Each wrapped line contributes one space, regardless of its source indentation.
  An ordinary statement newline or end of input before the closing quote is
  `E0102` (unterminated string literal).

A [Pine string](https://www.tradingview.com/pine-script-docs/concepts/strings/)
holds at most 40,960 characters. PineWASM counts Unicode code points, as
`str.length` does; the manual does not name the unit, so this is assumed.
The limit applies when the script evaluates a string and is independent of the
[run's allocation budget](runtime.md#string-length-and-the-allocation-budget).

**Empty and unavailable strings.** A [string declaration](https://www.tradingview.com/pine-script-reference/v6/#type_string)
such as `string s = na` initializes `s` to `""`. The same rule applies to
persistent declarations, the literal cast `string(na)` and an omitted
string-valued `else`. The result compares equal to `""` and can be
concatenated with other text.

An explicit missing branch, unavailable history or a missing array element
can still yield an unavailable string. Both equality and inequality then
return false, and concatenation propagates the missing value. `na(s)`
returns true for both empty and unavailable strings. Use `s == ""` to
distinguish the two.

**String operators and the `str.*` namespace.** The `+` operator
concatenates two strings (series-capable, na-propagating; `string + number`
is `E0207`). The compiler joins constant strings itself only up to 65,536
bytes, and only within the text limit below. Any other is joined when the
script runs, so a value that depends on
it is an error where it must be known at compile time, such as `E0205` for a
title or an input default. The calls below follow the same rule. Equality (`==`/`!=`) works on strings, but strings have **no**
lexicographic ordering, so `<`/`<=`/`>`/`>=` on strings are rejected
(`E0207`). The `str.*` namespace is implemented on the pure-builtin engine:
`str.tostring`, `str.tonumber`, `str.format`, `str.length`, `str.substring`,
`str.replace`, `str.replace_all`, `str.contains`, `str.startswith`,
`str.endswith`, `str.pos`, `str.upper`, `str.lower`, `str.trim`, `str.repeat`,
`str.match`, `str.split`, and `str.format_time`. Most propagate `na`. The
`str.contains`, `str.startswith` and `str.endswith` tests return `false` for an
unavailable string instead, and
[some text functions](runtime.md#pure-builtins-and-na) return text. The
`str.trim` function returns empty text for `na`, and `str.tostring(na)`
produces `"NaN"`. A missing format string produces `na`, while a missing
substitution renders as `NaN`. String length and position count Unicode
**code points**. The case conversions `str.upper` and `str.lower` change
ASCII letters only.

The indexed fields in `str.format` and formatted `log.*` messages share
the same rules. A numeric `{0}` groups thousands and rounds to at most
three fractional digits. For example, `str.format("{0}", 1234.56789)`
returns `"1,234.568"`. A negative number that rounds to zero keeps its sign,
so `{0}` with `-0.0001` gives `"-0"`. Zero itself gives `"0"`, also where a
calculation leaves a negative zero. Use `str.tostring` for its separate
numeric defaults, which round to eight digits and never give `"-0"`.
A `number` pattern that has no `0` before the point and requires a digit after
it prints no leading zero: `str.format("{0,number,#.00}", 0.25)` gives `".25"`.
`str.tostring(0.25, "#.00")` gives `"0.25"`.
The formatter also supports `number` patterns, English `date` and `time`
fields in UTC for integer milliseconds, and `choice` fields with up to
16 levels of nesting. Date and time patterns use the fields of
`str.format_time` listed below. A `{` that does not open a valid field is
literal text, and the fields after it still work: `"{\"qty\":{0}}"` fills
`{0}`. Two closing braces in a row, `}}`, write one brace, so put a space
between the closing braces of nested JSON groups or double each one.

A field also accepts an array of int, float, bool or string. Each array takes
one argument position. For example, `str.format("{0}", array.from(2, 3))`
returns `"[2, 3]"`. Every numeric element follows the default above or the
`number` pattern of the field. A `date`, `time` or `choice` field with an
array stays literal. The formatter charges work for each use of an array. The
message has the same 40,960-character limit as any string. See
[coverage](pine-v6-coverage.md) for the limits.

`str.match` returns the first matched substring, or empty text. It reads a
pattern by the rules in the
[Pine manual](https://www.tradingview.com/pine-script-docs/concepts/strings/#regex-syntax-reference)
and translates it for Rust's `fancy-regex` engine. Double the backslashes in
Pine string literals.

- `\d`, `\w`, `\s`, `\b` and their negations use ASCII characters. After `(?U)`
  they use Unicode characters. `(?U)` never makes a quantifier lazy.
- `\h` matches a tab, a space and the Unicode horizontal spaces, with and
  without `(?U)`.
- `$` and `\Z` match at the end of the text and before one final `\n`. `\z`
  matches only at the end. After `(?m)`, `$` matches before every `\n` and at the
  end of the text.
- `(?i)` ignores the case of ASCII letters. With `(?U)` it ignores the case of
  all letters.
- `(?x)` ignores white space and comments, also inside a character class.
- `\p{L}` and `\p{gc=L}` name a category by its short name. `\p{IsLatin}` and
  `\p{Script=Latin}` name a script. `\p{IsL}` also names a category, and
  `\p{IsAlphabetic}` a property. The known properties are `Alphabetic`,
  `Assigned`, `Control`, `Digit`, `Emoji`, `Hex_Digit`, `Ideographic`,
  `Join_Control`, `Letter`, `Lowercase`, `Noncharacter_Code_Point`,
  `Punctuation`, `Uppercase` and `White_Space`. `\p{InBasicLatin}` and
  `\p{Block=BasicLatin}` name a block. The POSIX names `Lower`, `Upper`,
  `ASCII`, `Alpha`, `Digit`, `Alnum`, `Punct`, `Graph`, `Print`, `Blank`,
  `Cntrl`, `XDigit` and `Space` use ASCII characters, or Unicode characters
  after `(?U)`.
- Text between `\Q` and `\E` is literal.
- A reference to a group that the pattern does not have matches nothing.

The known blocks are `BasicLatin`, `Latin-1Supplement`, `LatinExtended-A`,
`LatinExtended-B`, `GreekandCoptic` (also `Greek`), `Cyrillic`, `Hebrew`,
`Arabic`, `Thai`, `GeneralPunctuation`, `SuperscriptsandSubscripts`,
`CurrencySymbols`, `LetterlikeSymbols`, `NumberForms`, `Arrows`,
`MathematicalOperators`, `MiscellaneousTechnical`, `BoxDrawing`,
`BlockElements`, `GeometricShapes`, `MiscellaneousSymbols`, `Dingbats`,
`CJKSymbolsandPunctuation`, `Hiragana`, `Katakana`, `CJKUnifiedIdeographs`,
`HangulSyllables`, `HalfwidthandFullwidthForms`,
`MiscellaneousSymbolsandPictographs`, `Emoticons` and
`TransportandMapSymbols`.

A pattern with another block, another property name such as `\p{Letter}`, or
syntax that the manual does not list, such as `(?P<name>...)`, `(?#...)`, `\K`
or `[[:alpha:]]`, stops the script with an error that names it. So do a
quantifier after another quantifier (`a{2}{2}`) or after a lookaround, and
these forms, which the regex engine cannot search:

- a reference inside the group that it refers to, such as `(a|\1b)+`;
- `\p{ASCII}` or a block with letters that have another case outside the block,
  such as `\p{InBasicLatin}`, in a character class after `(?iU)`. They work
  outside a class;
- a lookbehind whose alternatives or repeats have different lengths and contain
  an atomic group. The same can happen with `$`, `\Z`, `\b`, a reference or
  another lookaround there.

Some extensions stay available: `{,m}` for at most `m` times, and the escapes
`\G`, `\R`, `\r`, `\f`, `\a`, `\e` and `\v`.

The manual leaves some points open. These rules are **assumed**, pinned by
tests: the exact characters of `\s` (tab to carriage return, and space) and of
`\h` (tab, U+0020, U+00A0, U+1680, U+180E, U+2000 to U+200A, U+202F, U+205F and
U+3000); only `\n` ends a line; `(?m)` does not change `.`, although one example
in the manual says so; block and POSIX names have the same meaning in any
letter case; `\12` means group 12 only when that many groups are open or
closed before it, and otherwise group 1 and the character `2`; a modifier such
as `(?i)` inside `(?:...)` ends with that group, but inside any other group it
stays active after the group. One difference remains: a reference such as
`\1` after `(?i)` ignores the case of all letters, not only of ASCII letters.

Three limits apply, and the error names the one that a call reached. The
pattern can have 16 KiB, before and after translation. Each compiled part can
have 256 KiB. A search can take 100,000 backtracking steps. Unicode classes are
large, so `(?U)\w{8}` and `(?i)\p{Lu}{10}` reach the second limit, while
`\w{8}` does not. In a text that has several newlines and ends in one, `$` or
`\Z` inside a group or alternative needs more steps. The same holds for `\b` in
a text with non-ASCII characters. There, a pattern with nested repeats,
such as `^$|^(?:[A-Z]+[,\n]?)+$`, can reach the third limit.

`str.tonumber` accepts ASCII digits, an optional leading sign and at most
one decimal point. Padding and exponents give `na`. Call `str.trim` first
when surrounding whitespace is expected. `str.split(source,
separator) → array<string>` builds a fresh heap `array<string>` (an empty
separator splits into characters; consecutive/trailing separators yield
empty-string elements — assumed, pinned by test), riding `CALL_COLLECTION` like
`array.from`. `str.format_time(time, format, timezone) → string` formats an
epoch-ms int against the time axis + timezone handling (fixed offsets and
IANA names). Omitted arguments use the ISO pattern and exchange time zone.
The formatter evaluates the offset and name at the supplied instant.

| Fields | Meaning |
| --- | --- |
| `G`, `y`, `Y` | Era, year, ISO week-year. Two year letters keep two digits. |
| `M`, `L`, `d`, `D` | Month, day of month and day of year. Three month letters select an English abbreviation and four select the full name. |
| `E`, `u`, `w`, `W`, `F` | English weekday, Monday-based weekday number, ISO week, Sunday-based calendar row and weekday occurrence in the month. |
| `H`, `k`, `h`, `K`, `a` | Hours starting at 0 or 1 on a 24-hour or 12-hour clock, and AM or PM. |
| `m`, `s`, `S` | Minutes, seconds and milliseconds. Numeric runs set the minimum width. |
| `Z`, `X`, `XX`, `XXX` | Numeric offset and ISO offset forms. ISO forms use `Z` for zero. |
| `z`, `zzzz` | Abbreviation and English display name. Where no name is available, use the short name or a GMT offset. |

Single quotes protect literal text and doubled quotes write an apostrophe.
Unrecognized fields and `X` runs longer than three remain literal. English
zone names and calendar week rules can differ across locales.

The `format.mintick`,
`format.percent`, `format.volume`, and `format.inherit` display constants are
usable as `str.tostring`'s format argument.

**Text functions on constants.** The compiler works out `str.upper`,
`str.lower`, `str.trim`, `str.repeat`, `str.replace`, `str.substring`,
`str.length`, `str.pos`, `str.contains`, `str.startswith`, `str.endswith`,
`str.tonumber` and `string(x)` of a string itself when all arguments are
constants. The result is the one that the run gives. It can be a title, an
input text, default, limit or option, a part of an `active` condition, or the
timeframe of `request.security_lower_tf`:
`input.int(1, group=str.repeat("=", 5) + " G")`. The checks of a constant apply
to it as they do to a literal, so `linewidth=str.length("")` is `E0219`. A
result of more than 65,536 bytes is left to the run. So is one over the 40,960
characters of a string, where the run stops, and a call that gives
`na` or an error in the run, such as `str.pos("abc", "z")` or
`str.substring("abc", 5)`, and `str.trim` or the `begin` of `str.substring` with
an `na` that another call gives, as in `str.trim(str.upper(na))`. Where the value
must be known at compile time, each of these is an error, but for
[some titles](#pinewasm-specific-semantic-rules). `str.format`,
`str.replace_all`, `str.match` and `str.tostring` of a number give a `simple`
string, which is not a constant.

These places do not use the results:

- The symbol and the timeframe of `request.security`. A string that a text
  function has a part in is
  [read each time the call runs](runtime.md#prices-selected-on-each-execution). A
  timeframe that can never be valid, such as `str.upper("bad")`, is still `E0242`.
  Other `request.*` calls that need a literal refuse such a call.
- The fixed numbers of `ta.*` calls and of `max_bars_back()`. They take the
  [calculations listed for them](#calculated-fixed-arguments) only, so
  `ta.rma(close, str.length("abc"))` is `E0219`. A length that the run can work out,
  as in `ta.sma(close, str.length("abc"))`, is checked there.
- An `active` condition that also reads an input, when the function reads or makes
  more than 64 bytes of text. The input then stays enabled (`W0011`).

**Text limit.** The compiler handles at most 16,777,216 bytes of constant text
for one script (`MAX_CONST_TEXT_PER_SCRIPT`), apart from the text of its source.
Strings of up to 64 bytes do not count, and a name for a string needs no text of
its own. These do:

- The texts that the text functions above read and make. They have a limit of
  their own of the same size, because many of them are only for the run. What is
  over the limit is left to the run.
- The strings that the compiler joins, and two of one length that it compares.
  What is over the limit is left to the run.
- The copies that a program needs: a literal in a function for each call, the
  default of a field for each new object, the options of an input, the symbol and
  the timeframe of a request, and every title for `str.tostring` of an enum. An
  option counts for a few bytes besides its text, so a list of numbers counts too.
  The first copy over the limit is `E0205`.
- What the host gets to work out a value from the inputs, for each `active`
  condition and each argument of an output, with 80 bytes for each part of it. Over
  the limit, a condition is `E0205`, and an argument takes its value from the run.
- The literals in the code that a request depends on, and the declarations of its
  inputs, when it runs as a program. Over the limit it is `E0244`.

`str.tostring` of an enum value that is not known at compile time chooses among
all titles of the enum. Each choice is code, so a title counts for 1,024 bytes
more there, however short it is. About 16,000 of them fit in a script, such as 160
calls for an enum of 100 members.

Each value of a request holds the symbol and the timeframe, or how the run works
them out. Where the symbol is a choice among 100 names, about 280 values fit with
names of 64 characters, and about 370 with names of 11.

**The `color.*` constructor/accessor functions.** Also on the pure-builtin
engine, all operating on the `color` value type (runtime `Value::Color { r,
g, b, t }`, transparency `t` in `0..=100`; see `docs/runtime.md`):

- `color.new(color, transp) → color` — the color with its transparency
  replaced by `transp` (`0..=100`, **clamped**; 0 opaque, 100 transparent). A
  `color.new(c, 0)` value is bit-identical to the equivalent named constant,
  so it plots the same.
- `color.rgb(red, green, blue, transp = 0) → color` — a color from `0..=255`
  RGB channels and `0..=100` transparency. Each argument accepts an int **or a
  float** (for example `color.rgb(math.random(0, 255), …)`). RGB channels
  round to the nearest integer; transparency retains its fractional percentage.
  Every argument is **clamped** into range,
  so an out-of-range channel saturates rather than wrapping or panicking.
- `color.from_gradient(value, bottom_value, top_value, bottom_color,
  top_color) → color` — linear interpolation of all four RGBA channels by
  `value`'s position in `[bottom_value, top_value]`, **clamped** to the
  endpoints outside that range (no extrapolation). The midpoint blends 50/50.
- `color.r/g/b(color) → float` (channel `0..=255`) and `color.t(color) → float`
  (transparency `0..=100`). For a constant color `color.t` is a whole number:
  `color.t(color.new(color.red, 50.7))` is 50, also where a call that the
  compiler works out gives the 50.7.

All are na-propagating (an `na` color or numeric argument yields `na`). The
argument types are checked (`E0205` on a non-color where a color is required,
and vice-versa).

**Boolean literals** — `true`, `false`, type `bool`.

**The `na` literal** — the keyword `na` denotes the not-available value.
It has no type of its own: it **adopts the type its context expects**,
and the inference is deliberately local and simple. It can take a type other
than `bool` in an `if` or `switch` branch beside a typed branch, as an argument
for a user function parameter with a declared type, as an argument of a type's
`new`, and beside a typed value in `array.from`. Other common positions are:

- **A builtin function argument** — `na` adopts the parameter's declared
  type (float for the numeric parameters of `plot`, `ta.*`, and the
  `math.*`/`nz` family): `plot(na)` is a float `na`; `nz(na)` is `0.0`.
  The object of a drawing function works the same way: `line.delete(na)`
  deletes an `na` line, which does nothing. A `chart.point` argument of
  `line.new`, `label.new` and `box.new` can be a bare `na` when the call
  shows that it takes points: `label.new(point=na)`, or `line.new(p, na)` and
  `line.new(na, second_point=p)` with a point `p`. Without a named point, a
  first positional `na`, as in `line.new(na, na)`, selects the form with
  coordinates.
  The `series` of `plotshape` and `plotchar` and the values of a formatted
  `log.*` message accept several types. A bare `na` is a float there, so the
  marker is not drawn and the message shows `NaN`. The size of an array
  constructor and the index arguments of the array functions are ints. Some
  parameters still refuse a bare `na` with `E0220`, such as the lengths of
  `ta.*`, the fields of `timestamp`, the session and time zone of `time` and
  `time_close`, and the ID of a collection.
- **An arithmetic operand** — `na` adopts the other operand's type.
  `close + na` is float and `1 + na` is int. Both yield `na`.
  Comparisons with the literal `na` on either side fail with `E0207`.
  Use `na(x)` to test for a missing value. Logical operators require a
  boolean, so `na and x` and `not na` fail with `E0220`.
- **The value of a `:=` reassignment** — `na` adopts the target
  variable's declared type: `x := na` stores an `na` of `x`'s nullable
  type. Boolean variables reject this with `E0220`.
- **A type-annotated declaration** — the annotation supplies the type the
  initializer's bare `na` adopts: `float x = na` types `x` as float, `int n
  = na` as int. This is how to declare an `na`-initialized
  variable (see [Type annotations](#type-annotations)).
- **A ternary branch** — the condition of `cond ? a : b` requires bool;
  a bare `na` condition is rejected. An `na` branch adopts the *other*
  branch's nullable type (boolean branches reject `na` with `E0220`)
  (`close > 0 ? close : na` is float, `c ? na : 2` is int). When **both**
  branches are `na`, the surrounding context's expected type applies, as
  for a parenthesized `na`: `plot(c ? na : na)` is float, while
  `x = c ? na : na` is `E0220` on each side. A nested ternary with only `na`
  branches counts as `na`: `c ? 1 : d ? na : na` is int.
- **A value that nothing reads** — a bare `na` may stand as a statement, and may
  end a branch of an `if` or `switch` statement, a loop body, or a function that
  is called as a statement. It does nothing. It warns where another discarded
  value warns (`W0002`, see [Statements](#statements-and-scoping)). In a function that is
  called as a statement, a bare `na` beside a branch with a value still takes the
  type of that value. Beside a boolean branch of an `if` or a ternary it is
  `E0220`, and beside a tuple `E0225`.

Where no type is expected — an *unannotated* declaration `x = na`, a `var`
initializer without an annotation, unary `-na`, an
`if` condition — the literal is rejected with
`E0220` (with a note pointing to type annotations, e.g. `float x = na`). At
runtime the literal is the ordinary `na` value and follows every na
rule in [`runtime.md`](runtime.md).

## Expressions and precedence

Binding powers, loosest to tightest (higher binds tighter):

| Level | Operators            | Meaning                        | Operand types → result       |
|------:|----------------------|--------------------------------|------------------------------|
| 0     | `cond ? a : b`       | ternary conditional            | `bool, T, T → T` (mixed int/float branches → float) |
| 1     | `or`                 | logical or                     | `bool, bool → bool`          |
| 3     | `and`                | logical and                    | `bool, bool → bool`          |
| 5     | `==` `!=`            | equality                       | numeric/numeric or same type (bool/string/color/enum/line/label) → `bool` |
| 7     | `<` `<=` `>` `>=`    | comparison                     | numeric, numeric → `bool`    |
| 9     | `+` `-` (binary)     | addition, subtraction          | numeric, numeric → numeric   |
| 11    | `*` `/` `%`          | multiplication, division, remainder | numeric, numeric → numeric |
| 13    | unary `-`, `+`, `not` | negation, identity, logical not | `int → int` / `float → float`, `bool → bool` |
| —     | postfix `f(...)`, `e[n]` | call, history reference    | see below                    |

- All binary operators are left-associative; the ternary `?:` is
  right-associative (see
  [the ternary conditional operator](#the-ternary-conditional-operator)).
- Unary `-` binds tighter than `*`, `/`, and `%`: `-a * b` is `(-a) * b`.
- Unary `+` is a numeric identity (`+x == x`, `+close` reads `close`); it binds
  like unary `-` and folds away at compile time (no runtime op). A non-numeric
  operand is `E0207`.
- `not` binds at the same level as the other prefix operators, after
  history references and before every binary operator. `not a == b` reads
  as `(not a) == b`. Write `not (a > b)` to negate a comparison.
- **`and`/`or` short-circuit:** the rhs is evaluated only when
  the lhs does not decide the result alone (`false and …` and `true or …`
  skip it), so `array.size(a) == 0 or array.get(a, array.size(a) - 1) != x`
  never faults on an empty array. Both operands contribute to the result
  qualifier. A read of a persistent variable on the skipped side can make
  the result a series, even though no write on that side runs.
  An operand is never `na`: a bool without data is `false` — see
  [PineWASM-specific semantic rules](#pinewasm-specific-semantic-rules) and
  [`runtime.md`](runtime.md#na-semantics).
- Postfix call and history bind tightest and may chain syntactically
  (semantic restrictions on history targets apply, see below).
- Parentheses group as usual.
- Operand type errors are reported as `E0207`.

### The ternary conditional operator

`cond ? a : b` evaluates to `a` when `cond` is true and to `b` when it is
false **or `na`** (an `na` condition is treated as false, consistent with
`if` — an assumed rule). It is an expression and is usable anywhere
an expression is: function arguments, history targets, `:=` values, plot
values, and inside other ternaries.

- **Typing.** `cond` must be `bool` (`E0207` otherwise; there is no
  implicit float→bool conversion). The branch types unify: identical
  types stand; a mixed int/float pair coerces the int side to float
  through an explicit `IntToFloat` node; an `na` literal branch adopts
  the other branch's type (see [the na literal](#lexical-structure));
  anything else is `E0207` ("branches have mismatched types"). The result
  qualifier is the join of the condition and both branches.
- **Lazy evaluation.** Only the selected arm runs. A
  ternary with a non-literal arm lowers to real branch blocks: each arm
  stores its value in a hidden non-persistent result slot, and the join
  reads it back (see [`ir.md`](ir.md)). An error or side effect in the
  unselected arm therefore never happens: `i < array.size(a) ?
  array.get(a, i) : na` is safe, pinned by
  [`ternary_size_guard_skips_out_of_bounds_get`](../crates/pinewasm_vm/src/tests.rs)
  and [`ternary_does_not_advance_unselected_ta_state`](../crates/pinewasm_vm/src/tests.rs).
  When both arms are literals (optionally under a unary operator), the
  cheaper `SELECT` opcode is kept; evaluating literals is total and
  side-effect free, so the result is the same. A literal-bound integer
  equality guarding `ta.valuewhen` selects one arm at compile time, so an
  unreachable invalid occurrence is not analyzed. A persistent integer
  whose later assignment can change the decision keeps the runtime branch.
  An invalid occurrence guarded only by that initial value requires proof
  that the assignment cannot run (`E0252`).
- **`W0004` fires for series-controlled ternary branches.** A
  series-materializing construct inside an arm
  (`c ? ta.sma(close, 2) : x`, `c ? (close - open)[1] : x`) records nothing
  on bars where the other arm is selected, exactly like an `if`/`switch`
  expression branch, pinned by
  [`series_ternary_branch_history_sites_warn_w0004`](../crates/pinewasm_semantics/src/tests.rs).
  An input- or simple-controlled condition selects the same arm on every
  bar and does not warn. A stateful call in an arm also warns `W0009`.

### `if` and `switch` as expressions

`switch` tests its labels in source order. Once a label matches, the
remaining labels have no effect. This includes any statements inside
functions they call. A guard in an earlier arm can therefore protect
an array lookup in a later test. The same rule applies to statements,
single values and [tuple results](../crates/pinewasm_aot/tests/differential.rs).

The `if` and `switch` forms double as **value-producing expressions**. An
`if`/`switch` consumed as a value is an expression; in statement position it
keeps its statement behavior.

```text
x = if close > open
    close
else
    open

label = switch bar_index
    0 => "first"
    1 => "second"
    => "other"       // default arm

sign = switch          // subjectless: arms are bool conditions
    close > open =>  1
    close < open => -1
    =>               0
```

- **Branch values.** Each branch is an indented block whose **last statement**
  supplies the value (leading statements run for effect first). A nested
  `if`/`switch` written in statement position as that last statement is
  treated as a nested value form. A last declaration or reassignment supplies
  the value that it stores, and a last tuple declaration `[a, b] = f()` the
  [tuple](#tuples) of its values. A branch that is empty or does not end in a
  value is `E0227`.
- **Type unification.** Branch/arm values unify exactly like the ternary:
  identical types stand; a mixed int/float pair widens the int side to float;
  an `na`-literal branch adopts a sibling's type; anything else is `E0207`.
  An omitted `else` in an [`if` expression](https://www.tradingview.com/pine-script-docs/language/conditional-structures/)
  supplies `false` for a Boolean, `""` for a string and `na` otherwise.
  An unmatched `switch` supplies `false` for a Boolean and `na` otherwise.
  These defaults apply to each tuple component. When every branch is `na`
  and no outer type is expected, the value has no type (`E0220`).
- **`if` conditions** must be `bool` (`E0208`).
- **`switch` matching.** With a subject, each case label must be
  constant-comparable to the subject and is compared with `==`; a label whose
  type is not comparable to the subject is `E0207`. Subjectless `switch` arms
  are `bool` conditions (`E0208` otherwise). The **subject is evaluated
  exactly once** (into a hidden temp), then reused for every comparison. At
  most one `default` arm, which must follow every labeled arm (`E0225`); there is **no fallthrough** — arms are
  tested top to bottom and the first match wins.
- **Lazy evaluation.** Like the ternary, `if`/`switch` expressions are
  **lazy**: they lower to real branch blocks, so
  only the taken branch's value and side effects run. A `ta.*` call or
  compound history in a branch therefore *does* trigger `W0004` (it skips bars
  where the branch is not taken), just like an `if` statement branch. See
  [PineWASM-specific semantic rules](#pinewasm-specific-semantic-rules).
- **Desugaring.** An `if`/`switch` expression allocates a hidden
  non-persistent result slot; each branch stores its (unified, coerced) value
  into the slot, and the expression reads the slot at offset 0. A `switch`
  desugars to an if/else-if chain on the `==` comparisons. This reuses the
  existing hidden-slot (`%hN`) machinery and adds **no new opcodes**.

### Numeric types and promotion

"Numeric" above means `int` or `float`. The rules:

- **`int OP int` is statically `int`** for `+ - * / %`. Integer arithmetic on
  whole values is exact 64-bit and *checked*: any overflow produces `na` at runtime rather than
  wrapping (assumed behavior, pinned by tests).
- **`int / int` is statically `int` and keeps its fraction** (`7 / 2` is `3.5`,
  `-7 / 2` is `-3.5`), whatever the operands' qualifiers. Version 6 source keeps the
  fraction unconditionally. To discard the fraction, use `int(a / b)` (truncates toward zero) or
  `math.floor`/`math.round`. The quotient is accepted in
  an `int` variable or argument; the VM preserves the fraction until an operation
  explicitly discards it. Anything that can only use a whole number reads
  the whole part (truncated toward zero): an array or matrix index or
  size, a length, a value stored in an `int` array, matrix,
  map or object field, a drawing coordinate, a precision, a table cell (see
  "Integer-only consumers" below). A history offset rounds down instead (see
  [History references](#history-references)). A constant folded for an integer-only
  setting (an `input.int` default) is whole in the same way. Native WebAssembly lowers the quotient
  exactly in some shapes and carries any other kept quotient as float code,
  on the chart tier and in standalone export alike
  (local regression tests); on the chart
  tier, a script that formats such a value as text stays interpreter-hosted. The
  length of a builtin such as `ta.hma` or `ta.rma` takes any `simple int`, such
  as `ta.rma(src, len / 2)` or `ta.hma(src, math.round(math.sqrt(len)))`, and
  follows the selected inputs (see
  [Parameters read on each call](#parameters-read-on-each-call)). A calculated
  length reads the whole part, so `7 / 2` as a length is `3`. `ta.wma`,
  `ta.mom` and `ta.roc` also take a length that changes between bars, such as
  `bar_index % 3 + 2`.
  Documented runtime-length forms, including `ta.sma`, follow their own
  current-bar integer-length rules below.
- **Division or remainder by zero produces `na`**, for both int and float
  operands.
- **`%` follows the Rust remainder rule**: the result takes the sign of
  the dividend (`-7 % 3` is `-1`, `-7.5 % 2` is `-1.5`). Negative-operand
  semantics beyond these examples are **assumed**.
- **Mixed int/float operands promote the int side to float**, and the
  operation is float (`7.0 / 2` is `3.5`). The checker inserts an
  explicit coercion node (visible as `IntToFloat` in HIR dumps); the same
  coercion applies wherever a float is required but an int is given —
  `plot(...)` values, mixed comparisons, and mixed equality.
- **Main-program comparisons on two ints compare exactly as i64.** Float comparisons
  treat values as equal when IEEE equality holds or
  `abs(lhs - rhs) <= 1e-10`, so `<` and `>` are false and `<=` and `>=` are
  true inside that tolerance. This applies to script comparisons and the
  supported finite-literal equality guards used by persistent-write analysis;
  it does not round the operands to nine decimal places. The
  [comparison test](../crates/pinewasm_aot/tests/float_comparison_tolerance.rs)
  checks all six operators on 48 finite operand pairs in both the bytecode
  interpreter and standalone Wasm. The
  [persistent-write tests](../crates/pinewasm_compiler/tests/persistent_write_qualifiers.rs)
  separately check how constant equality and inequality guards affect whether a
  write is reachable.
  Typed operands with missing values produce `false` for all six comparison operators.
- **Requested-context comparisons.** Admitted same-timeframe and
  higher-timeframe numeric expression trees use the same float tolerance.
  The [requested-comparison tests](../crates/pinewasm_compiler/tests/requested_float_comparison_policy.rs)
  separately cover all six operators, missing operands and publication clocks.
  The requested-expression tree holds `f64` values, so it does not preserve every
  large-integer comparison that is exact in the main program.
- **Crossing and sign built-ins have separate numeric rules.** The
  `ta.cross`, `ta.crossover`, `ta.crossunder` and `math.sign` built-ins use
  raw float results at `-5e-11` and `5e-11`, while script comparisons use the
  `1e-10` tolerance and treat each as equal to zero. See
  [`cross_and_sign_policy_is_tested_separately_from_comparison_operators`](../crates/pinewasm_aot/tests/cross_comparison_policy.rs)
  for the fixed VM/native vectors; other builtin boundary combinations are not
  covered by tests.
- **Equality requires matching types after promotion**: int==int (exact),
  float==float, bool==bool, string==string, color==color, two members of one
  enum, line==line and label==label (true for the same ID). `1 == 1.0` works
  via promotion; `true == 1` is `E0207`.
- **Unary `-`** maps int → int (checked; negating the most negative i64
  yields `na`) and float → float.

## History references

`expr[n]` reads the value an eligible target had `n` bars ago (`n = 0` is
the current bar). Variables and supported computed expressions can have
history regardless of their value qualifier:

- The offset is **numeric**: either a **non-negative integer literal**
  (`close[1]`, `x[0]`, `bar_index[2]`) — the compile-time fast path, which
  reaches up to 5000 bars back with nothing declared, or 10,000 on `open`,
  `high`, `low`, `close` and `time` ([the manual's limits](https://www.tradingview.com/pine-script-docs/writing/limitations/#maximum-bars-back)), with `E0233` beyond, and
  makes the history buffers of the script at least that deep (at most
  5000) — or an
  `int`- or `float`-typed expression (`close[n]` with `n` a numeric
  variable, `close[bar_index - 1]`, `close[1.5]`) resolved at run time;
  fractional values round down, as the
  [reference](https://www.tradingview.com/pine-script-reference/v6/) says for
  `[]`, so `close[1.8]` is `close[1]` and `close[-0.5]` is `close[-1]`. A
  nonnumeric offset such as `close["x"]` is `E0210`. For a dynamic offset the
  referenced bar is `current_bar - n`. A negative offset (future bar), an
  offset beyond the available history, or an `na` offset is unavailable:
  Boolean history yields `false`, while non-Boolean history yields `na`
  (the negative/`na` cases remain **assumed**, pinned by test). A non-negative
  dynamic offset has the same limits of 5000 and 10,000 bars, without a declaration;
  past them it is a structured runtime error. `close[bar_index]` and a loop over
  `close[i]` therefore need no `max_bars_back`. A variable or a calculation read
  further back than its buffer starts the run again with a larger one on a
  historical bar, and stops it on a live bar, where only a larger
  `max_bars_back` helps (see
  [runtime.md](runtime.md#max_bars_back-how-far-history-reaches)). See
  `READ_BUILTIN_DYNAMIC`/`READ_USER_SLOT_DYNAMIC` in [ir.md](ir.md).
- **Identifier targets take a fast path.** A plain identifier naming a
  built-in series or a user variable (parenthesized identifiers are
  unwrapped, so `(close)[1]` works) compiles to a direct offset read of
  that series — no extra storage.
- **Compound targets are materialized implicitly.** History on supported
  computed expressions — `(close - open)[1]`, `(1 + 2)[1]`, `(-2.0)[1]`,
  `float(2)[1]`, `(close[1])[2]` — allocates a **hidden series slot** for the syntactic
  site: the expression is evaluated, stored into the hidden slot for the
  current bar, and the slot is read back at offset `n` (a literal read, or
  a dynamic `READ_USER_SLOT_DYNAMIC` when `n` is a numeric expression —
  `(close - open)[i]`). Hidden slots carry compiler-generated names (`%h0`,
  `%h1`, ...) that no source identifier can collide with; they appear in
  slot tables and debug dumps but never participate in name lookup, and
  they are never persistent. Computed `const`, `input` and `simple` targets
  use the same mechanism. A computed target that folds to a variable read
  still captures that variable at the expression site; it does not read a
  later assignment through the variable's final per-bar slot value.
  Drawing `.all` accessors also materialize their fresh array at the site,
  so literal and dynamic offsets refer to the array captured on that bar.
- **Composition** requires grouping. `close[1][2]` is rejected at the second
  bracket (`E0110`). When evaluated on every bar, `(close[1])[2]` behaves
  like `close[3]`. The hidden slot holds `close[b-1]` on bar `b`, so reading
  it at offset 2 yields `close[b-3]`. Each grouped site gets its own slot
  within the expression depth limit.
- History written directly on a literal, a built-in value without direct-history
  capability, or an enum member (`2[1]`, `(2)[1]`, `color.red[0]`) is `E0209`.
  This does not reject a computed expression merely because its value is constant.
  The seven `chart.is_*` chart-type predicates are Simple context variables with
  direct history; their history results are Series, including offset zero.
  `chart.bg_color` and `chart.fg_color` remain Input colors without direct history.
- Unavailable non-Boolean history yields `na` — e.g. `close[1]` is
  `na` on bar 0, and a materialized site's warm-up mirrors the composed
  offset (`(close[1])[2]` is `na` until bar 3). Boolean history yields `false`
  when its referenced value is unavailable.
- A history read is always a `series` value regardless of the target's
  qualifier.
- **Sites that don't execute every bar warn with `W0004`.** A materialized
  history site in an `if` branch records only bars that reach it.
  A history offset reads the last value committed as of the requested
  bar. If a branch runs on bars 0 and 2, both `[1]` and `[2]` on bar 2
  see bar 0. An explicit `na` is a recorded value. Before any value is
  available, Boolean history gives `false` and other history gives `na`.
  See the [execution model](https://www.tradingview.com/pine-script-docs/language/execution-model/#time-series-in-scopes)
  and [`compound_history_in_a_branch_carries_its_last_commit`](../crates/pinewasm_vm/src/tests.rs).
  A site inside a **`var` initializer** is the limiting case: the
  initializer executes only once, so the hidden slot records that evaluation.
  The variable retains the initial history result unless reassigned; that
  result depends on the offset and value type. `W0004` fires with run-once wording
  ([`compound_history_in_var_initializer_warns_w0004`](../crates/pinewasm_semantics/src/tests.rs)).
  Skipping a direct history read leaves an independently stored series
  intact. Skipping an entire function call can skip the stores for its
  parameters and locals as well.

## Statements and scoping

**Assignment / declaration** — `x = expr` declares a new variable and
initializes it. The initializer runs **every bar**; on bars where control
flow skips the statement the variable's cell for that bar stays `na`.

- Declaring the same name twice **in the same scope** is `E0211` (use `:=`
  to change an existing variable).
- A declaration may shadow a built-in variable (`float close = open`): the
  name then refers to the variable for the rest of its scope, with warning
  `W0006`. If the script also uses the name for the built-in, in any scope,
  the declaration is `E0211`. Reads the
  compiler adds itself, such as `chart.point.now()`'s `close`, still read
  the built-in.
- A variable or parameter that holds a built-in object may have the name of a
  namespace (`var label = label.new(...)`). It
  [does not hide](https://www.tradingview.com/pine-script-docs/language/variable-declarations/)
  the values of that namespace: `label.x` is the object's field if the
  type has one, and otherwise the built-in variable, constant or drawing list
  with that whole name (`label.style_label_left`, `label.all`). The type and the
  namespace may differ (*assumed*): `line = label.new(...)` leaves
  `line.style_dashed` readable. A variable of a user-defined type does hide the
  namespace, so `syminfo.mintick` is `E0211` after `syminfo = MyType.new()`.
- Assigning a genuinely `void` call (for example, `x = array.clear(a)`) is
  `E0212`; `plot` and `hline` instead return compile-time handles that may be
  bound and passed to `fill`. Pine infers these distinct ID types and has
  no annotation keywords for them. A `fill` needs two IDs of the same
  kind. A variable that holds an ID can be reassigned with `p := na`. A `fill`
  then draws nothing on each bar where one of its two variables holds `na`, and
  nothing at all if it has no color argument. The value of `?:`, `if` or
  `switch` cannot be an ID (`E0220`), also where a branch is the call itself, as
  in `cond ? plot(high) : na`. A history reference such as `p[1]` is not checked. A plot can still have missing samples, so
  `p = plot(na)` returns a valid ID.
- Without an explicit annotation, a variable's type and qualifier are inferred
  from its initializer.
- A variable named `_` is unused: any number may be declared, several in
  one scope, in a tuple (`[_, b, _] = f()`), as a loop counter or as a
  function parameter. Its
  initializer still runs, but the variable never enters a scope, so reading
  it is `E0201` and reassigning it is `E0217`. A helper called as a statement
  may end with a `_` declaration; where a value is needed, such a tail is
  `E0227`. An item called `_` in a last [tuple declaration](#tuples) does keep
  its value in the result.
- A helper called as a statement may end in a void effect call
  (`strategy.*`, `log.*`, `alert`, `runtime.error`), in `max_bars_back` or in a
  call to a user function, method or library function, which is then also
  called as a statement; using its result is `E0212`.

**`var` declaration** — `var x = expr` declares exactly like `=` (same
scoping, duplicate, and built-in collision rules; `E0211` on redeclare) but
makes the variable **persistent**:

- **Carry-forward**: at the start of each bar after the first, the
  variable's current cell starts as the previous bar's final value instead
  of `na`.
- **Initialize-once**: the initializer expression is evaluated only the
  *first time the declaration statement actually executes*. If the
  declaration sits inside an `if` branch, that may be a later bar; bars
  before the first initialization have an unwritten slot. Unavailable history
  yields `false` for Boolean results and `na` otherwise. Once initialized,
  the value persists and is never re-initialized
  — the runtime tracks a per-slot "ever written" flag (see
  [`runtime.md`](runtime.md)).
- The *whole* initializer runs only on first initialization: a called
  helper's body, the branches of an `if` or `switch` expression, loops, a
  chained method call's receiver and `timeframe.change(...)`'s hidden state
  all run once, under a hidden guard with the same persistence as the
  variable. An initializer that leaves a loop around the declaration through
  `continue` or `break` before completing has not initialized the variable, so
  it runs again. A `continue` or `break` of a loop inside the initializer does
  not have this effect. When the initializer is itself a loop that never
  reaches its value, the variable is initialized with `na`, or with `false` for
  a `bool`, and the loop does not run again. Exception:
  an initializer that contains a `plot`/`hline` handle call
  (`var p = plot(close)`, `var h = hline(1.0)`, `var x = f(plot(close))`)
  gets no guard: its output, its arguments and every statement it hoists
  run on every bar, and only the variable's own store runs once.
- A `var` or `varip` initializer reads an earlier operand before a helper to
  its right can mutate an array, map or matrix. The same initialization
  rules apply to both. A method on a collection stored in an
  object field also evaluates its arguments in order, so in
  `holder.items.set(index(), value())`, `index()` runs before `value()`.
- A series-materializing construct inside an initializer
  (`var x = ta.sma(close, 2)`, `var d = (close - open)[1]`) executes only
  when the variable initializes, and the compiler warns `W0004` at the site.
  This includes such constructs reached through a helper called from a
  `var` or `varip` initializer.
  The variable retains that computed result unless reassigned; it is not
  necessarily `na` (see
  [History references](#history-references) and the diagnostics table).
- `var x := expr` is a parse error: `var` declares with `=`.
- Initialize-once and carry-forward semantics are PineWASM's own model of
  `var`; the conditional-first-execution nuance (a `var` inside a
  branch initializing on the first bar the branch runs) is **assumed** and
  pinned by tests. `varip` shares this machinery, adding intrabar
  persistence (see below).

A write below a read can change the next value that the read sees. For
example, a function can pass a local `var` to a helper before reassigning
it. On the next bar the helper receives the updated value. The same rule
applies to methods and to a library's top-level `var`. A changing timeframe
in `timeframe.change` and an enum member in `str.tostring` are read on each
execution. In a loop, `color.t` and an enum title can also change between
iterations of one bar.

When an argument must stay fixed, the compiler checks later assignments
before accepting the initial value. This includes a `request.security` symbol
that starts as `""` and a `matrix.sort` field. A possible change can produce
`E0252` at the argument. A write the compiler proves unreachable, such as
one guarded by a helper parameter bound to `false`, leaves the value fixed.

### Type annotations

A declaration may name the variable's type explicitly with a leading scalar
or `color` type, `array<T>`/`T[]`, drawing-object type, UDT name, or enum name.
The annotation combines with `=` and optionally `var` or `varip`, for example
`int count = 0`, `float x = na`, `var array<float> samples = na`,
`var line guide = na`, `Point p = na`, or `Signal s = na`. `matrix<T>` and
`map<K, V>` annotations are accepted too; they are described after the rules
below.

- The annotation **is** the declared type used for every later `:=` check
  and for history typing — it does not depend on the initializer.
- The initializer must be compatible with the annotation:
  - the same type is accepted as-is;
  - a **`float` annotation accepts an `int` initializer**, coercing it with
    `IntToFloat` (`float x = 3` stores `3.0`) — this is the only widening,
    matching the `:=` rule;
  - a bare `na` initializer adopts the annotated type, including reference and
    nominal types, which is how to declare an
    `na`-initialized variable;
  - any other disagreement — `int n = 1.5`, `bool b = 1`, `string s = 3`,
    `float f = true` — is **`E0226`**.
- An annotated header uses `=`; `int n := 1` is a parse error. `varip` is
  reserved and cannot be an identifier. A scalar type keyword can still name a
  variable (`int = 3`).

**`matrix<T>` and `map<K, V>` annotations** are implemented. Most of the tests
below stop at semantic analysis or at compilation. Other tests run a script, for
example with a `map<Side, float>` variable
([`enum_collections_store_and_return_enum_members`](../crates/pinewasm_vm/src/tests.rs))
and with a `matrix<int>` parameter
([`matrix_optional_bounds_evaluate_the_receiver_once`](../crates/pinewasm_vm/src/tests.rs)).
The rules above are stated for them only where one of these tests covers the
case:

- **Accepted:** a `matrix<float>` variable declaration and a
  `var map<string, float>` declaration
  ([`matrix_and_map_annotations_resolve_to_collection_types`](../crates/pinewasm_semantics/src/tests.rs));
  a `map<string, float>` field of a user-defined type and a `matrix<float>`
  function parameter
  ([`matrix_and_map_types_in_fields_and_parameters`](../crates/pinewasm_semantics/src/tests.rs));
  and a function with `matrix<float>` and `map<string, float>` parameters
  ([`generic_matrix_and_map_function_parameters_survive_v5_conversion`](../crates/pinewasm_migrate/tests/golden.rs)).
- **Rejected:** a `matrix<int>` annotation on a `matrix<float>` initializer
  ([`mismatched_matrix_annotation_is_an_error`](../crates/pinewasm_semantics/src/tests.rs));
  a non-matrix argument to a `matrix<float>` parameter
  ([`declared_user_parameter_types_reject_wrong_argument_types`](../crates/pinewasm_compiler/tests/v6_call_binding.rs));
  an unknown map value type, which is `E0236`
  ([`unknown_map_value_type_is_e0236`](../crates/pinewasm_semantics/src/tests.rs));
  and a map key type that is a user-defined type or a collection, which is
  `E0234`
  ([`non_scalar_map_key_annotation_is_e0234`](../crates/pinewasm_semantics/src/tests.rs)).
- **Also accepted:** a `map<MyEnum, V>` variable or field annotation
  ([`map_enum_key_annotation_is_accepted`](../crates/pinewasm_semantics/src/tests.rs)).

Other annotation forms have no test, so no claim is made for them; examples
are a user-defined type as the element or value type (`matrix<MyType>`) and a bare
`na` initializer (`matrix<float> m = na`). The
constructors behind these annotations accept enum element, key, and value
types: `matrix.new<MyEnum>()`
([`matrix_new_accepts_enum_element_type`](../crates/pinewasm_semantics/src/tests.rs)),
`map.new<MyEnum, V>()`
([`map_new_accepts_enum_key_type`](../crates/pinewasm_semantics/src/tests.rs)),
and `map.new<K, MyEnum>()`
([`map_new_accepts_enum_value_type`](../crates/pinewasm_semantics/src/tests.rs)),
with run-time values pinned by
[`enum_collections_store_and_return_enum_members`](../crates/pinewasm_vm/src/tests.rs).
`for … in` iterates a matrix by rows and a map by entries
([`for_in_over_matrix_binds_rows`](../crates/pinewasm_semantics/src/tests.rs),
[`for_in_over_map_binds_keys_and_values`](../crates/pinewasm_semantics/src/tests.rs)).

**`varip`** — an intrabar-persistent declaration. It is a reserved
keyword (never an identifier) and parses exactly like `var`: `varip x = e`,
`varip int x = 1`, and the `varip x := e` parse error all mirror the `var`
forms. It lowers to a persistent slot, so on historical bars it is
indistinguishable from `var` (initialize-once + carry-forward). On a
realtime bar, a `varip` slot's current cell persists across ticks while a
plain `var` rolls back to its bar-start value each tick. See
[Realtime execution](runtime.md).

A `varip` declaration rejects `line`, `label`, `box`, `linefill`, `polyline`
and `table` IDs (`E0226`). The rule applies to inferred types and explicit
annotations, even when initialized to `na`. It also applies to
array and matrix elements and map values, including drawing fields reached
through a collection's user-defined element types. A direct user-defined
object reference is allowed. `chart.point`, `footprint` and `volume_row` IDs
are allowed both directly and in collections. PineWASM also accepts its
compile-time `plot` and `hline` handles for `fill()`.

A user-defined type can mark individual fields with `varip`, as in
`varip int updates = 0`. The modifier goes before the field type.
A marked field persists across ticks even when a plain `var` holds its
owner. A `varip` reference can keep the object alive while ordinary fields
return to their bar-start values, or to their construction values in an object
made on the open bar ([example](runtime.md)). Drawing and table IDs are ineligible for
marked fields, including in collection elements. Chart points are eligible.
Use the interpreter for per-field rollback. The
[objects guide](https://www.tradingview.com/pine-script-docs/language/objects/)
illustrates these rules with a bar and tick counter.

**Reassignment** — `x := expr` assigns a new value to an **existing**
variable:

- The target must resolve to a user variable in the current or an enclosing
  scope within its permitted function frame — `:=` never declares. An `if`
  branch can update an outer binding in that frame; lookup is innermost-first,
  so a shadowing inner declaration takes precedence. A function or method
  cannot rebind a global, or one of its own parameters (`E0217`; assign a
  local copy instead), but may still mutate the contents of a referenced
  array or object. A caller's bindings are not visible to it at all. The rule
  also holds for a body that [no call reaches](#uncalled-functions).
- Reassigning an undeclared name is `E0217` ("declare it first with `=`");
  reassigning a built-in series (`close := 1`) or a function name
  (`plot := 1`) is `E0217` with a tailored message.
- **Type rule**: the value's type must equal the variable's type, except
  that an `int` value may be assigned to a `float` variable (the checker
  inserts an explicit `IntToFloat` coercion). Anything else is `E0218`.
  The variable's declared type never changes.
- **Qualifier rule**: reassignment joins the current qualifier, the value's
  qualifier, and conditions controlling writes outside the variable's own
  declaration scope. Input/simple controls retain that strength; series
  controls retain `series` and their intermittent-call warnings. A condition
  around the block that declares the variable does not count, because the
  variable starts again whenever that block runs. There are two exceptions. A
  persistent variable takes that condition too. So does a variable in a loop
  that assigns to a variable from before the loop: every `:=` there gives
  `series`.
- For inferred persistent value scalars (`var`/`varip`), active independent
  stable writes before every read have a minimum `simple` qualifier.
  Source-identified carried reads, history, series values and series controls
  remain `series`; a read preceding a later active write is qualified before
  earlier consumers are checked. Series strength is never erased by a later
  literal assignment. Reference values retain their existing rules. An explicit
  qualifier still constrains the initializer and each write; it does not prove
  that a persistent read is fixed at an earlier use.
- This persistent summary is bounded. Unsupported closed guards retain the
  previous early qualifier and series-on-write treatment, and helper/loop
  handling is not a general interprocedural solver. Some Boolean recurrence
  diagnostics remain conservatively `series`. The summary does not know the types
  of variables. A guard that reads a built-in constant behind a variable with the
  name of its namespace (`label.style_none` after `label = label.new(...)`) is
  therefore a series guard here. Exact source cases
  and runtime offset cases are covered in
  [persistent write regressions](../crates/pinewasm_compiler/tests/persistent_write_qualifiers.rs).
- When a complete summary proves a potentially carried read before a later write
  in the main program, an
  explicitly qualified `var`/`varip` value scalar also has `series` strength
  before consumers are checked. Its annotation cannot preserve a literal or
  input origin for a fixed display setting. Input initializers still register
  their IDs, defaults and order and execute normally; fields that admit series
  values, such as plot colors, retain per-bar values. The
  [local fixedness regressions](../crates/pinewasm_compiler/tests/persistent_fixedness.rs) cover these producer/consumer
  boundaries separately from the other admission tests.
- Helper guard facts are deliberately narrow. A unique, local, non-exported
  helper with no parameters and one expression can supply Boolean
  literal/group/`not` truth or a numeric comparison. Both comparison operands
  must be supported numeric literals or direct, unshadowed bare numeric built-in
  series leaves (grouping is allowed), with at least one series leaf. Arithmetic,
  dotted names and calls are not comparison operands in this proof.
  A series dependency is not proof that the comparison changes truth value
  between bars. Parameters, captures, methods, generic forms, duplicate
  definitions, transitive calls, statements and excessive nesting stay opaque.
  Helper truth is used for conditions, not general scalar constant folding;
  known-false and lazy conditions retain their effect on reachable writes
  ([`false_lazy_and_opaque_helper_controls_keep_their_safe_values_and_offsets`](../crates/pinewasm_compiler/tests/persistent_fixedness.rs)).
- Works on both plain and `var` variables. Reassigning a plain variable
  still only writes the current bar's cell; persistence comes from `var`.

**Expression statement** — an expression on its own line. Effect calls
(`plot(...)`) are the intended use. A pure or otherwise meaningfully
value-producing expression whose result is discarded produces warning `W0002`.
Side-effect-first calls whose return value is optional — drawing
creation and `array.pop`/`array.shift`/`array.remove` — may stand alone without
the warning. A call that returns a tuple may stand alone too, without a warning
(see [Tuples](#tuples)): it runs, and nothing reads its values. The last expression of an `if`, `switch`,
`for` or `while` block is that block's value, not a discarded one, and never
gives `W0002`. A tuple `[a, b]` is the exception: it warns at the end of such a block
too when nothing uses the value of the block. Only the last tuple of a function
that is called as a statement does not warn.

**Unused requests** — a statement that is a `request.*` call, such as
`request.security(syminfo.tickerid, "D", close)` on its own line, is an error
(`E0242`), also in parentheses. This is so at the top level of a script, and in a
block or a function body where another statement follows it. It also holds in a
body that [no call reaches](#uncalled-functions)
([`a_request_statement_is_an_error`](../crates/pinewasm_compiler/tests/unused_requests.rs)).
The last statement of a block or a function body is its value, so a request may
stand there.

Where a request is accepted and nothing reads its result, the call still runs,
and the compiler warns with `W0017` in place of `W0002`. This is so at the end of
an `if`, `switch`, `for`, `while` or `once` block whose value nothing reads, and
for a statement that calculates its value from the call with an operator, `?:` or
`[]`, as `request.security(...) + 1` and `request.security(...)[1]` do. It is also
so for a statement that calls a function by its name, such as `f()` or
`alias.f()`, when the last expression of the function is a request or one of
these, also a request of a tuple
([`an_unused_request_at_the_end_of_a_block_is_one_warning`](../crates/pinewasm_compiler/tests/unused_requests.rs),
[`a_value_that_comes_from_a_request_is_one_warning`](../crates/pinewasm_compiler/tests/unused_requests.rs)).
Any other unused value keeps `W0002`: a variable that holds the result, a method
call such as `x.f()`, and a call that has the request as an argument, such as
`math.max(request.security(...), 1)`. Assign the result to `_` to run a request
without the error or the warning. A request of a tuple such as `[open, close]` cannot be a
statement (`E0225`); write `[_, _] = request.security(...)`.

**`if` / `else if` / `else`** — the condition must be `bool` (`E0208`;
there is no implicit float→bool conversion, so `if close` is an error).
Each branch body is an indented block. `else if` chains desugar to an
`else` branch containing a nested `if`.

**Scoping rules:**

- There is one global scope; every `if` branch introduces a new nested
  scope.
- Variables declared inside a branch **do not leak**: they are not visible
  after the block ends.
- **Shadowing is allowed**: a branch may declare a variable with the same
  name as one in an enclosing scope; the inner declaration wins inside the
  block.
- Redeclaring within the *same* scope is `E0211` (see above).
- Name lookup searches scopes innermost-first.
- Plot-family calls and `alertcondition()` are global-scope-only. Using one in
  an `if` branch, loop, or user function is `E0254`; compute a
  conditional series locally and pass that value to one top-level plot call. A
  user function is checked also when [no call reaches it](#uncalled-functions).
  A `plot()` or `hline()` call at the top level may stand inside an operand of
  `and` or `or` or a branch of `?:` as an argument of a function, as in
  `cond ? f(plot(high)) : 0`, but its ID cannot be the operand or the value of the
  branch. It runs on every bar and draws its value there, also where the operand
  is skipped; its arguments run after the left operand or the condition.
  A `plot()` or `hline()` call in the condition of a `switch` arm is different.
  After the first arm, such a call does not run on a bar where an earlier arm
  matched, and its output is empty there. Make the call on a line of its own before the `switch`.
- A scope may declare at most 1,200 variables, and a script may use at most 64
  plot counts (one per plotted value series, plus one per color argument in
  the series form; see the [coverage matrix](pine-v6-coverage.md)). Going over
  either limit is `E0253`. The variables in a `for` or `for...in` header count
  in the loop body, and the parameters of a function do not count in its body
  (both **assumed**).

**`for` loop** — `for counter = start to end [by step]` runs its indented
body once for each value the counter takes.

- **A counted loop at the end of a value block** works out its start, end and
  step after the statements above it, and in a branch only when the branch runs
  ([`a_loop_that_ends_a_block_works_out_its_header_after_the_statements_above_it`](../crates/pinewasm_vm/src/tests.rs)).
  Its value follows the [rules for loop values](#loop-values).
- **Bounds and evaluation timing.** `start`, `end` and `step` must be numeric
  (`E0222`). The loop evaluates them in that order. The initial bounds set
  the direction. Each subsequent check evaluates the end again, including
  any function call and its effects. A `continue` reaches this check. A
  `break` exits immediately. Changing a variable in the body can shorten
  or extend the loop. See the [function and effect tests](../crates/pinewasm_compiler/tests/for_bounds.rs).
- **Stateful calls in the end.** A stateful call such as `ta.ema` or
  `ta.pivot_point_levels` can run once before the loop when the compiler can
  show that every check would use the same value. This includes an EMA with a
  length computed from an input, and one of a field of an object, also in a
  function or method, when nothing in the loop writes a field. Any other call
  produces `E0222`. That includes one whose source or length the loop
  changes, one that reads a collection, and one of a `var` that the function
  itself updates. To use its initial value explicitly, store the result
  before the loop. The [pivot width restrictions](#pivot-widths)
  also apply in helper functions called from the end. See the
  [pivot and length tests](../crates/pinewasm_compiler/tests/pivot_widths.rs).
- **The counter is a fresh loop-local variable.** It lives in a new scope for
  the body only (the same scoping as an `if` branch — see below), does not
  leak past the loop, and may shadow an outer name. Assigning to the counter
  with `:=` inside the body is **`E0217`** ("cannot reassign the loop
  counter"): the loop controls it.
- **The counter's type** is `int` when `start` and the explicit or implicit
  step are `int`; a fractional `end` remains fractional in the comparison
  without widening that counter. A float start or step widens the counter.
- **Step and direction.** An explicit `by step` is a positive magnitude; the
  initial bounds select addition when `start <= end` and subtraction when
  `start > end`. The last eligible `end` value is inclusive. With no `by`,
  the magnitude is 1. A zero or negative explicit step compiles but aborts
  at runtime on the first executed bar with a `UserError` saying the step
  must be greater than zero.
- An `na` bound makes the loop's comparison false, so the loop exits
  (assumed).

**`while` loop** — `while cond` runs its body while `cond` is `true`. The
condition must be `bool` (`E0208`, like `if`; a condition without data is
false and stops the loop) and is re-checked every iteration. A user function or
method that the condition calls runs again for every check, and its effects
happen in source order with the rest of the condition
([`a_function_in_the_condition_runs_before_every_iteration`](../crates/pinewasm_compiler/tests/while_condition.rs),
[`effects_in_the_condition_run_once_per_test_in_source_order`](../crates/pinewasm_compiler/tests/while_condition.rs)).
A `while true`
runs until the per-bar instruction budget cuts it with a structured
`InstructionLimitExceeded` error — never a hang (pinned by
[`infinite_while_true_hits_the_instruction_budget`](../crates/pinewasm_vm/src/tests.rs)).

**`break` / `continue`** — valid only inside a loop body (**`E0223`**
otherwise, including inside an `if` that is not itself inside a loop). They
affect the **innermost** enclosing loop: `break` exits it, `continue` skips
to its next step (the counter advance for a `for`, the condition re-check for
a `while`).

<a id="loop-values"></a>

**Loops used as values.** A `for`, `for...in` or `while` loop can stand on the
right of `=`, `:=` or `+=`, on the right of a tuple declaration, and at the end
of a function, a branch or another loop:

```pine
x = for i = 0 to 2
    i * 3
plot(x) // 6
[last, twice] = for v in array.from(1, 2, 3)
    [v, 2 * v]
```

The [Pine manual](https://www.tradingview.com/pine-script-docs/language/loops/#keywords-and-return-expressions)
gives the rules:

- The value is what the last statement of the body gave in the latest iteration
  that ran it. A `break` or `continue` before that statement keeps the earlier
  value ([`break_and_continue_keep_the_latest_value`](../crates/pinewasm_compiler/tests/loop_values.rs)).
- When no iteration ran it, the value is `na`, also for a string, or `false`
  for a `bool`
  ([`without_a_finished_value_the_result_is_missing`](../crates/pinewasm_compiler/tests/loop_values.rs)).
- The last statement can be an expression, a tuple, a declaration, a tuple
  declaration, a reassignment, an `if`, a `switch` or another loop. Each iteration evaluates
  it once. If it has no value, a loop used as a value is `E0227`
  ([`a_body_without_a_value_is_refused`](../crates/pinewasm_compiler/tests/loop_values.rs)).
  The same body is allowed where nothing uses the value.
- A loop that initializes a `var` or `varip` variable ends after its first
  iteration, as the manual's
  [note](https://www.tradingview.com/pine-script-docs/language/loops/#structure-and-syntax)
  says. To run every iteration, reassign the variable with `:=`, or put the
  loop in a function
  ([`a_loop_that_initializes_a_var_ends_after_one_iteration`](../crates/pinewasm_compiler/tests/loop_values.rs)).

The manual does not settle these points, so they are **assumed**:

- The value is always a `series`, also when every iteration gives the same
  constant.
- A `continue` ends the first iteration, so it also ends a loop that
  initializes a `var`. A loop inside the body of that loop, or inside an `if` or
  `switch` that initializes the variable, runs all its iterations.
- A trailing `if` or `switch` with a branch that ends in `break` or `continue`
  has no value (`E0227`), as in any other value position. So does a tuple with
  an element that is a call without a value.
- A loop cannot return a plot or hline ID, a `text.format_*` value, a
  `display.*` value, a style of `plot()` or `hline()`, a `backadjustment.*` or
  `settlement_as_close.*` option, or a `barmerge.*` setting (`E0220`). It may run
  no iteration, and these types have no missing value.
- An `na` that a loop returns takes its type from the variable that the loop
  initializes. It cannot take it from another branch of an `if` or `switch`
  around the loop, as a plain `na` can (`E0220`). Write the type there, for
  example `int(na)`.

**Loop body scoping and history (assumed).** A loop body is a nested scope,
exactly like an `if` branch: declarations do not leak, shadowing is allowed,
and a `:=` inside the body joins `series` onto the reassigned variable (a
loop-carried variable is path/time-dependent). This matches the
branch-local behavior of `if` statements; the precise loop-local history
semantics are **assumed**.

<a id="stateful-calls-in-a-loop-body"></a>

**Stateful calls in a loop body.** The Pine manual gives two rules. A call
written in a loop has [one scope with one history](https://www.tradingview.com/pine-script-docs/language/user-defined-functions/#function-scopes),
which every iteration uses. And a history
[holds one value for each bar](https://www.tradingview.com/pine-script-docs/language/execution-model/#time-series-in-scopes),
not one for each iteration. So these can run in a loop:

- the history of an expression, `(close + i)[1]`
  ([`the_history_of_an_expression_holds_one_value_per_bar`](../crates/pinewasm_compiler/tests/loop_state.rs)),
- `ta.sma`, `ta.wma`, `ta.change`, `ta.highest` and `ta.lowest`, also with a
  length that the loop changes
  ([`a_loop_repeats_a_window_without_advancing_it`](../crates/pinewasm_compiler/tests/loop_state.rs),
  [`a_length_can_follow_the_loop`](../crates/pinewasm_compiler/tests/loop_state.rs),
  [`a_length_that_the_loop_changes_is_read_in_every_iteration`](../crates/pinewasm_compiler/tests/loop_state.rs)).

Each iteration uses its own value for the current bar and the stored values of
the bars before it. The example plots the same value as `ta.sma(close, 2)` above
the loop:

```pine
float x = na
for i = 0 to 1
    x := ta.sma(close, 2)
plot(x)
```

The manual does not say which iteration's value a bar keeps. PineWASM keeps the
value of the last one that ran the call, as for a variable that the loop
declares (**assumed**;
[`past_bars_keep_the_value_of_their_last_iteration`](../crates/pinewasm_compiler/tests/loop_state.rs)).
A bar on which the loop does not run the call records nothing, as in an `if`
branch
([`a_bar_on_which_the_loop_does_not_run_records_nothing`](../crates/pinewasm_compiler/tests/loop_state.rs)).
Each such call warns `W0004`. So does a call in the loop of a function that
reads the history of its own parameter or local variable
([`a_loop_warns_once_at_a_call_that_reads_its_own_history`](../crates/pinewasm_compiler/tests/loop_state.rs)).

In a loop, `ta.wma`, `ta.highest` and `ta.lowest` read their length each time
they run, also when it is constant. This has three effects:

- A length calculated from an input, such as `ta.wma(close, n / 2)`, follows the
  selected input, as it does outside a loop.
- An illegal length from an input stops the run where the call runs. The message
  does not name the input.
- Each call reserves a window for the whole run (up to 100,000 bars), not for its
  length. A script with hundreds of these calls in loops can reach the memory
  limit of the run. A constant `ta.sma` length in a loop does not have this cost.

A `var` in a function that the loop calls is not a history. It advances in every
iteration
([`a_function_called_in_a_loop_has_one_scope`](../crates/pinewasm_compiler/tests/loop_state.rs)).

Every other stateful call in a loop body is a compile error (**`E0222`**):
`ta.ema`, `ta.rsi`, `ta.cum`, `ta.barssince`, `ta.pivothigh`,
`ta.pivot_point_levels`, `timeframe.change`, `math.sum`, `fixnan` and the rest
of the [engine-backed built-ins](#engine-backed-stateful-built-ins--fixnan-mathsum-and-the-ta-batch).
Their state advances when they run, so a loop would count one bar several times
([`a_call_whose_state_advances_on_every_run_is_refused`](../crates/pinewasm_compiler/tests/loop_state.rs)).
Call them before the loop. They are accepted at global scope, inside an `if`
branch, and in the expression of a `request.security` call, which runs on the
requested bars and not in the loop. That expression cannot depend on what the
loop changes ([Requests in loops](runtime.md#requests-in-loops)). See
[PineWASM-specific semantic rules](#pinewasm-specific-semantic-rules).

The built-in variables such as `ta.obv`, `ta.vwap` and `ta.tr`, written without
parentheses, are not calls. They have
[one value per bar](#variable-style-stateful-built-ins--taobv-tavwap-and-friends), so
a loop body, a `while` condition and the end of a `for` can read them, also with a
changing offset as in `ta.obv[i]`
([`a_loop_reads_the_value_of_the_bar_on_every_pass`](../crates/pinewasm_compiler/tests/bar_variables.rs)).

A `while` condition is tested before every iteration, so a stateful call in it
must not run for every check, whichever call it is. Some conditions need statements of their own, for
example those that call a user method, a built-in method on an object's field,
`timeframe.change`, `ta.vwap(source)` without an anchor, or a user
function with a parameter or more than one line. In
such a condition, a stateful call or compound history runs once per bar, before
the loop, and every check uses that value
([`a_stateful_call_the_loop_cannot_change_runs_once_per_bar`](../crates/pinewasm_compiler/tests/while_condition.rs)).
It is `E0222` when its arguments can change during the loop. After `and` or `or`,
in an arm of `?:`, in a branch, or as the end of a `for`, it is also `E0222` when
anything else that this expression, branch or `for` reads can change, or when it
has an effect such as `array.push`, which every check repeats
([`a_stateful_call_that_would_run_for_every_check_is_e0222`](../crates/pinewasm_compiler/tests/while_condition.rs)).
A call in the initializer of a `var` runs only once in all, so it is accepted.
An argument read from an array, matrix, map or object, or from a trade of the
strategy, counts as one that can change. The value that a variable had on an
earlier bar, such as `x[1]`, cannot
([`a_stateful_call_may_read_an_earlier_bar_of_a_variable_the_loop_assigns`](../crates/pinewasm_compiler/tests/while_condition.rs)).

One form is not covered yet. A `ta.*` call written in the condition itself, or as
the body of a one-line function without parameters, still runs for every check,
and may then advance more than once per bar, when the condition needs no
statements of its own, or when the call comes after `and`, `or` or `?:` and
nothing that those statements read changes in the loop. A pivot with fixed
widths records one more value for each check there. One whose widths are
[read on each execution](#pivot-widths) keeps one value per bar, so
each check gets the pivot for its own widths
([`a_pivot_that_a_check_changes_is_refused_in_a_function_of_the_condition`](../crates/pinewasm_compiler/tests/pivot_widths.rs)).

### Unused code

The compiler removes code that no output of the script depends on, as the
[Pine manual describes](https://www.tradingview.com/pine-script-docs/writing/profiling-and-optimization/).
In this script the loop does not run, and it uses none of the instruction limit:

```pine
//@version=6
indicator("Unused loop")
int k = 0
for i = 1 to 100000000
    k += i
plot(close)
```

This also works inside functions and in the expression of a `request.security`
call. A `var` that is only used to calculate its own next value is unused too.
Some unused code stays and runs:

- Work that can stop the script, for example `array.get` with a bad index, a
  field of an `na` object, or a history offset that is calculated. The error is
  still reported (*assumed*).
- `ta.*` calls, requests, `math.random`, date and time functions, text that is
  built or compared, drawings and every collection call. A `for ... in` loop
  reads the size of its array, so it stays as well.
- Every value that a requested expression returns, also a tuple element that the
  script never reads.
- Every write of a variable that is used somewhere, also when a later line always
  replaces the value.
- A statement that calls `input.*` itself. `for i = 1 to input.int(100)` stays.
  With `n = input.int(100)` and `for i = 1 to n`, only the first line stays. An
  unused input is always shown to the host.
- `while` loops, and `for` loops that may never end. A `for` loop stays when its
  counter is a float or can hold a fraction, when its step is not a positive int
  literal, or when its body changes a variable that its end reads (*assumed*). A
  start that comes from an array element, an object field or a request counts as
  one that can hold a fraction. An array size does not.

See the [tests](../crates/pinewasm_compiler/tests/unused_code.rs) and the
[full list](ir.md#unused-code).

### Once statements

`once [condition]` introduces an indented effect block. An omitted condition
is `true`; an explicit condition must be Boolean (`E0208`). The block has its
own scope and no result value. It may be the final statement of a helper,
but a caller cannot bind its `void` result
([`helper_call_sites_have_independent_flags_and_void_results`](../crates/pinewasm_compiler/tests/once.rs)).

Each syntactic instance has its own persistent activation flag. It executes
when first reached with a true condition, then remains inactive after that
execution commits. Ordinary realtime rollback also restores the activation:
an open-bar execution can run again on the next update, and only an
execution committed on the closing update deactivates it for later bars.
Effects retain their own policies: `varip` changes, emitted logs and fired
alerts survive the rollback. A new run starts with fresh activation flags.

The [compiler tests](../crates/pinewasm_compiler/tests/once.rs) cover omitted,
delayed and nested conditions, independent helper call sites, run resets,
errors, carried write qualifiers and open/closing ticks. The
[native test](../crates/pinewasm_aot/tests/once.rs) exercises standalone
activation. Coverage is limited to the helper, loop, and recalculation cases
exercised by the linked tests. Existing
restrictions on stateful calls inside loops still apply.

## Functions (user-defined)

A top-level `name(p1, p2) => body` defines a user function. The headline
semantic is **per-call-site instantiation** (auto-instantiation): a function is an AST *template*, and every call site
**inlines** a fresh copy of it during semantic analysis. There is no call
frame at runtime and no function or call node in HIR/MIR/CSIL — the compiler
expands the call before any later stage sees it (see
[`runtime.md`](runtime.md)).

At each call site the expansion:

1. **Evaluates every argument exactly once** into a hidden temp bound to the
   parameter — so `dbl(ta.sma(close, 2))` for `dbl(x) => x + x` computes the
   `ta.sma` once and adds the temp to itself (verified by
   [`function_arguments_are_evaluated_once`](../crates/pinewasm_semantics/src/tests.rs)).
   A parameter reads its temp's slot, so history on a parameter (`p[1]`) works.
2. **Analyzes the body in a fresh scope** where the parameters resolve to those
   temps; leading statements run for effect and the last statement supplies the
   return value (which the caller reads). Names in the body resolve where the
   function is defined, not where it is called: its own parameters and locals
   first, then the globals declared above the definition. A caller's
   parameters and locals stay invisible, even though the body is inlined among
   them, so `g(x) => f()` cannot change what `x` means in `f() => x`, and a
   name that only a caller declares is unknown in the body (`E0201`). A global
   declared below the definition is invisible too, even when every call comes
   after it: `f() => y` then `y = 3.0` then `plot(f())` is `E0201`, and a body
   that names a built-in shadowed only by a later global reads the built-in,
   so a call of it makes the script both shadow and use it (`E0211`). See
   [`function_lexical_scope.rs`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs).
3. Gives **every stateful construct in the body fresh per-site state**:
   `ta.*` call sites, materialized history, `var` declarations, and
   `if`/`switch` result slots are all allocated anew for that instantiation.
   Two call sites of a function containing `var c = 0` therefore keep
   **independent counters**, and two call sites of a function containing
   `ta.sma` keep **independent windows** (verified in the semantics tests and
   the [`golden_user_defined_functions`](../crates/pinewasm_compiler/tests/pipeline.rs)
   end-to-end run). Each call site gets independent state, as described above.

Other rules:

- **Parameters** may be untyped identifiers or carry a qualifier
  (`const`/`input`/`simple`/`series`) and declared type. The declared type is
  checked at every call: an argument of another type is **`E0205`**
  (`` `f` argument `a` must be int, found float ``), except that an `int`
  argument widens to a `float` parameter. The type decides, not the value:
  `int / int` is statically `int`, so `f(7 / 2)` binds an `int` parameter
  and the parameter holds 3.5, while `f(7 / 2.0)` and `f(3.5)` are `E0205`
  ([`an_int_quotient_is_an_int_argument_and_keeps_its_fraction`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs),
  [`a_float_is_not_an_int_argument`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs)).
  Per-call-site inlining derives the effective qualifier of an untyped
  parameter from the argument. **Default values** (`p = 1`) let a call omit trailing arguments.
  A typed parameter's default must have the declared type too, with the same
  widening. A call that omits the argument evaluates the default and reports
  a mismatch as `E0205` at the default (`` `f` default for parameter `a` must
  be int, found float ``). A default that no call evaluates is checked when
  it is built from literals alone (`int a = 2.5`, `string s = 1`,
  `int a = 7 / 2.0`): such a definition is `E0205` also when `f` is never
  called, or always called with the argument, in a library as in a script,
  and so is a method's receiver default, which no call can omit
  ([`a_mistyped_default_is_an_error_at_the_definition`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs),
  [`a_method_receiver_default_is_checked_though_no_call_can_omit_it`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs),
  [`a_library_default_is_checked_whether_or_not_the_importer_calls_it`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs)).
  That check runs after the statements, so its error follows the script's
  other errors. Any other default (one that uses `na`, names a variable, a
  built-in or a function, or applies an operator to operands it does not
  take) has no type until a call evaluates it, so a function that is never
  called without that argument is not checked for it; neither is a default
  whose parameter declares a type that does not exist
  ([`a_default_that_names_a_value_is_checked_where_a_call_omits_it`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs),
  [`a_default_that_is_not_well_typed_is_left_to_the_call_that_evaluates_it`](../crates/pinewasm_compiler/tests/typed_user_parameters.rs)).
  A default is part of the definition: it resolves names as the body does,
  never in the caller's scope, and it is evaluated at each call that omits
  the argument. Arguments the caller writes resolve in the caller's scope.
  Wrong argument count is **`E0224`**, and so is omitting a parameter that
  has no default: in `f(a = 1.0, b) => a + b`, the call `f(5.0)` has an
  allowed count but binds `a`, so it reports `` `f` is missing required
  argument `b` ``.
- **Parameter qualifiers.** An untyped parameter inherits the argument's
  qualifier. A typed value parameter without a qualifier is `series`, unless a
  use in the function body requires `simple`
  ([the Pine manual](https://www.tradingview.com/pine-script-docs/language/user-defined-functions/#qualifier-keywords)
  describes the rule). A use outside the function cannot narrow a returned
  value. For example, `pass(int n) => n` returns a series even for a literal,
  so `ta.ema(close, pass(3))` is `E0219`. Use `pass(simple int n) => n` or
  `pass(n) => n` to forward an EMA length. A place that requires `const`
  accepts neither a `series` nor a `simple` value, so a typed parameter needs a
  written `const` there. A place that requires `input`, such as the `freq` of
  `alert()`, needs `const` or a parameter without a type. An exported parameter
  has a type and cannot be `const`, so it cannot go to either place. These rules
  also apply to value method receivers.
  See the [parameter tests](../crates/pinewasm_compiler/tests/inferred_parameter_qualifiers.rs).

  The rule limits where a value may go. It does not change the value or how it
  is worked out. A length passed through `f(int len) => ta.sma(close, len)`
  behaves as if it were written in the call: `f(n + 1)` follows the selected
  input. `f(int len) => ta.rsi(close, len)` does too, because `ta.rsi` makes
  the parameter `simple`.

  A written `series int` is stricter. It cannot supply a length that must be
  `simple`, such as that of `ta.ema` or `ta.rsi`, even when a literal or an
  input is its value (`E0219`). Where a `series int` length is allowed, the
  call reads a calculated length when it runs.
- **Recursion is `E0224`.** Direct (`f` calls `f`) or mutual (`a` calls `b`
  calls `a`) recursion cannot be inlined and is rejected, also when
  [no call reaches](#uncalled-functions) the functions. Functions may call
  other **acyclic** functions, which are expanded transitively.
- **Calls do not depend on definition order.** Every definition is collected
  before analysis, so a call may name a function or method defined below it,
  at the top level or in another body.
- **Overloads.** Several definitions may share a name when their parameter
  counts, declared types or qualifiers differ. A call picks the one whose
  parameters can bind its arguments (positional, named and defaulted); when more
  than one can, the declared parameter types decide against the argument types.
  A mismatch disqualifies, and an exact match outranks an `int` argument for a
  `float` parameter. An argument whose type does not follow from the source, such
  as `f(ta.sma(close, 2))` or `f(g())`, is evaluated first, and its result
  decides. It still runs once, and the arguments run in the order of the
  parameters. The type and the qualifier are those that PineWASM gives the
  argument. They differ from the Pine reference for some built-ins: for
  example, the average of an `array<int>` is `float` here. The choice is never a guess: candidates
  that declare different types for a bare `na` or for `cond ? na : na` are
  `E0224` ("cannot tell which overload"), and assigning that argument to a typed
  variable first resolves it. A tie is `E0224` too. Then pass an argument that
  only one overload takes, or change an overload. One overload may call another
  of the same name; that is not recursion. A call no overload can take is
  `E0224`. Inputs in the arguments get their ids in the order of the parameters,
  before those in a default that the call leaves out. If the overloads order the
  named parameters differently, that is the order of the first overload with
  parameters for all arguments. An overloaded method numbers the inputs in
  calculated named arguments as they are written.
- **Overloads by qualifier.** `f(simple int x)` and `f(series int x)` are two
  overloads. The type decides first. Qualifiers are compared only among
  overloads that match the argument types equally well.
  - An overload cannot take an argument with a stronger qualifier than it
    declares (`const` < `input` < `simple` < `series`). Of those that can, the
    closest one wins: `f(1)` picks `simple`, and `f(bar_index)` picks `series`
    (*assumed*). With several such arguments, one overload must be the closest
    for each of them. Otherwise the call is `E0224`, and assigning one of the
    arguments to a `series` variable first can resolve it.
  - An overload whose parameter has a type and no qualifier takes any argument, as
    a `series` one does, also where its function needs a `simple` value. So
    `f(int x)` and `f(series int x)` are the same signature, and `f(int x)` and
    `f(simple int x)` are two overloads. With `f(int n) => ta.ema(close, n)` and
    `f(simple int n)`, the call `f(bar_index)` picks the first one, and the error
    comes from its `ta.ema`.
  - A variable without a qualifier keyword counts as `series` when a `:=`
    assigns to it anywhere in its scope, before or after the call (*assumed*),
    also in code that never runs, such as `if false`. So does a value that is
    worked out from such a variable, and the result of a function that uses one.
    A variable of a function is an exception where every `:=` to it is in the
    block of its declaration and it is not `var` or `varip`. After the last `:=`
    it has the strongest qualifier among the values that it was given.
  - Inside a function or method, a scalar, color or enum parameter with a written
    qualifier has that qualifier for the choice. This includes a method's
    receiver.
  - A parameter without a written qualifier has the qualifier of the argument of
    this call, and so has a local variable that gets its value from it. With
    `h(int n) => f(n)`, the call `h(1)` picks `f(simple int x)` and
    `h(bar_index)` picks `f(series int x)` in the same script. If the parameter
    has a type, it is at least `simple`, because it cannot supply a `const` or an
    `input` argument. Outside the function, a returned value that depends on such
    a typed parameter is `series`, as under "Parameter qualifiers" above. So
    `f(pass(3))` with `pass(int n) => n` picks `f(series int x)`.
  - A bare `na` counts as `const`. `cond ? na : na` has no known qualifier, so
    the call is `E0224`.
  - A qualifier makes no other overload on an optional parameter, on an array,
    matrix, map, object or enum parameter.
  - There is no way back to another type: with `f(simple int x)` and
    `f(series float x)`, the call `f(bar_index)` is `E0206`. The same holds for
    `f(simple int x)` and `f(x)`: the parameter with the type matches `bar_index`
    more closely, but cannot take it.
- **Names of built-ins.** A function may have the name of a built-in variable
  that is not also a built-in function: `open`, `high`, `low`, `close`, `volume`,
  `hl2`, `hlc3`, `ohlc4`, `hlcc4`, `bar_index`, `last_bar_index`,
  `last_bar_time`, `time_tradingday`, `timenow`, `bid` and `ask`. `high()` then
  calls the function. `high` without parentheses stays the built-in variable, also
  inside the function, and there is no warning (*assumed*). The name of a built-in
  function (`time`, `year`, `nz`, `plot`) or of a cast (`int`, `color`, `label`)
  is `E0211`.
- **Definitions are top-level only** (`E0224` inside a block); a **duplicate
  parameter name**, or a second definition with the **same name and
  signature** (parameter count, declared types and qualifiers, as above), is
  `E0224`. Overloads that differ only in the type of an optional parameter are
  accepted. The same types with a default in only one definition, as in
  `f(int x, int y)` and `f(int x, int y = 5)`, are the same signature.
- **Plot-family calls inside a function body are `E0254`; an
  `indicator(...)` declaration there is `E0214`.** Output declarations are
  global-scope-only, so use them at the top level.
- **Instantiation-size guard.** Each call adds the code of its function to the
  script, so a deep or fan-out call chain, or many calls of a long function,
  can inline to a huge program. A hard cap on the size of all expanded code
  (`MAX_EXPANSION_NODES` = 1 048 576 nodes) cuts it, reported once as a structured
  `E0224` ("code expansion exceeded the …-node limit"). The first place that the
  error names is outside of all functions. For each call, these count:

  | In the function | Nodes |
  | --- | --- |
  | the call, and each parameter | 1 |
  | each statement, however deep it is nested | 3 |
  | each `?:` | 4 |
  | each other expression: a value, an operator, a call, … | 1 |
  | each variable | 8 |
  | each field of a new object or drawing | 1 |
  | each overload, where a call has to choose among several | 1 |
  | 64 bytes of names, of variables and of their types | 1 |

  So `y += x * 2` counts 8 nodes: a statement and five expressions. The variables
  include hidden ones, such as the counter of a `for ... in` and the parameters of a
  function that is called in this one. The default of a parameter counts in the calls
  that take it. Outside of functions only the fields of objects count. A script over
  the limit has to call its large functions fewer times, or move what is the same in
  each call out of them (verified by
  [`the_weights_are_the_documented_ones`](../crates/pinewasm_semantics/src/expansion_size.rs),
  [`expansion_guard_reports_a_structured_error_on_a_bomb`](../crates/pinewasm_semantics/src/tests.rs),
  [`the_expansion_limit_counts_every_node`](../crates/pinewasm_semantics/src/tests.rs),
  [`the_expansion_limit_names_the_outermost_call`](../crates/pinewasm_semantics/src/tests.rs),
  [`the_expansion_limit_holds_for_objects`](../crates/pinewasm_semantics/src/tests.rs) and
  [`nothing_in_a_function_is_free`](../crates/pinewasm_semantics/src/tests.rs)).
  A script within the limit can still be too large to check, when many of its
  instructions have many values at hand, as the fields of a large object. That is
  `E0224` too ("the script expands to a program that is too large to check", verified by
  [`a_program_too_large_to_check_is_not_a_compiler_bug`](../crates/pinewasm_compiler/tests/compile_resource_limits.rs)).
- **Static colors in large scripts.** For `plotarrow`, `plotcandle` and `plotbar`
  the compiler also works out which of their colors are the same on every bar. It
  follows a color through variables and function calls, for at most 262,144
  expression nodes of a script (`MAX_SHADOW_NODES`), and it takes at most 4,194,304
  steps to find the `var`s that the script changes (`MAX_COLOR_SEARCH`). In a script
  over one of these limits, an output with a color that comes from a variable or a
  function call has no record of its static colors in the program. Its style names
  the color in `unsupported` instead. No script is refused, and each bar keeps its
  color (verified by
  [`over_the_limit_only_a_color_that_needs_no_variable_is_proven`](../crates/pinewasm_semantics/src/rendering_inline_provenance.rs)
  and [`compile_resource_limits.rs`](../crates/pinewasm_compiler/tests/compile_resource_limits.rs)).
- **Nesting limits.** One expression's tree may be at most 200 levels tall
  (`MAX_EXPR_DEPTH`), counting every way of adding a level: parentheses,
  call arguments, prefix operators, ternaries, each further term of an
  operator chain (`a + b + c ...`) and each further link of a postfix chain
  (`a.b().c() ...`, `a[1].b()[1] ...`). An assignment such as `x = a + a + ...`
  therefore holds up to 198 terms; a longer one is `E0110`
  ("expression is nested too deeply"). Argument lists and tuple elements are
  siblings and do not count. A declared type may nest at most 200 `<...>`
  argument lists (`MAX_TYPE_DEPTH`), wherever it is written (a `type` field,
  a parameter, a method receiver, a variable annotation): each `array<...>`,
  `matrix<...>` and `map<...>` counts one level, the two arguments of a map
  sit at the same level, and the `T[]` sugar adds an array level without
  counting. A deeper type is `E0110` ("type is nested too deeply"); holding
  an inner collection in a field of a user-defined type avoids it.
  Across a whole call path the analyzer allows 200
  units of nesting (`MAX_ANALYSIS_NESTING`): one per expression level, two
  per method call and per `if`/`for`/`while`/`switch` block, summed through
  the user functions inlined along the way. Each `else if` link of a statement
  chain is charged one unit, so links and the expressions they hold share the
  one budget; a flat chain of up to 197 arms still compiles, and a chain of
  198 or more, which base accepted up to 199, is `E0224`.
  A `switch` generates the same chain in both statement and value positions.
  Its first label is covered by the block's two units. After it, every third
  label adds one unit for that arm and all following arms. The default adds
  none. A top-level `x = switch bar_index` with integer labels and literal
  results can hold 594 labels and a default. Inline arm bodies also count
  toward the parser's 200-level block limit, just like indented bodies.
  An `if ... else if` used as a value (`x = if ...`) is charged as a nested
  `if` expression, so it is limited well below the statement form; a 120-arm
  value chain is `E0224`. More is `E0224`
  ("code is nested too deeply"). The expression and analysis limits keep the
  compiler inside the browser package's 1 MiB stack (the measured worst
  accepted inputs compile there; native release builds need more stack, so the test thread is 2 MiB), where an overflow is a trap that the host
  cannot recover from; assigning part of a long expression to a variable
  avoids either. The type limit is the same guard on its own axis: measured
  natively, parsing a type at its cap needs about a third of the stack that
  parsing an expression at its cap does, and a type at its cap compiles at
  the bottom of 90 nested blocks on that 2 MiB thread (all verified by
  [`long_expression_chains.rs`](../crates/pinewasm_compiler/tests/long_expression_chains.rs)).
- **`W0004` inheritance.** Calling a function that contains a stateful
  construct from inside a **conditional branch** warns `W0004`: the
  instantiation inherits the branch's conditional context, so the inlined
  stateful site skips bars where the branch does not execute. The same call at
  the top level does not warn (verified by
  [`calling_a_stateful_function_from_a_branch_warns_w0004`](../crates/pinewasm_semantics/src/tests.rs)).
  The warning also applies when a series-controlled branch skips a call
  that reads a parameter's or local variable's history, such as `f(x) => x[1]`.
  A skipped call stores no new value for them. Reading `close[1]` inside
  the function uses the chart's history and needs no such warning
  ([`conditional_function_history_warns_once_at_the_skipped_call`](../crates/pinewasm_semantics/src/tests.rs),
  [`function_history_distinguishes_the_call_from_the_read`](../crates/pinewasm_semantics/src/tests.rs)).
  When a series condition can skip a call on the right of `and` or `or`,
  `W0008` points to the call that would skip those stores. For example,
  given `f(x) => x[1]`, move `f(close)` before `enabled and f(close) > 0`
  and use its saved result. A fixed offset that rounds down to zero or
  less needs no earlier bar. An input default of zero can still be overridden
  ([`lazy_function_history_warns_once_at_the_skipped_call`](../crates/pinewasm_semantics/src/tests.rs),
  [`imported_history_warnings_point_to_the_skipped_call_in_its_own_source`](../crates/pinewasm_compiler/tests/libraries.rs)).

### Uncalled functions

The names in a body that no call reaches are checked. The
[Pine manual](https://www.tradingview.com/pine-script-docs/language/user-defined-functions/)
gives the limits of a function as limits of its body. That they also hold for
a function that is never called is **assumed**. The compiler reports, with the
same messages as for a call:

- a `:=` or compound assignment to a parameter, a global, or another name that
  cannot be assigned (`E0217`);
- a plot-family call or `alertcondition()` (`E0254`) and `indicator(...)`
  (`E0214`; a call that uses it as a value reports `E0212` instead);
- a statement that is a `request.*` call and not the last one of its block
  (`E0242`);
- an unknown value or function (`E0201`, `E0202`), an unknown member of an
  enum, a drawing namespace or a type (`E0239`, `E0238`, `E0237`), and a
  function that an imported library does not export (`E0243`);
- recursion (`E0224`). A call of a name with several overloads is left out, and
  so are a call through an import alias and a method call, except on a parameter
  with a declared type. A method call that could mean a built-in or imported
  method of the same name is left out too, as in
  `method sum(array<float> a) => a.sum()`, and so is one on an `int` that could
  mean an `int` or a `float` method.

A name that PineWASM does not support counts as unknown, also when it is valid
Pine. An unused function with such a name therefore refuses the script, and in
a library it refuses every importer.

These names are not reported:

- a method of a built-in variable or constant (`close.m()`, `line.all.size()`)
  when some method has that name;
- a member of a variable that is named like a type, an enum or a drawing
  namespace, or of an import that is named like a drawing namespace;
- an output, `indicator` or recursion through a function in a call `name(...)`,
  when the same script or library also has a method `name`. A method can be
  called like a function, so the call can mean the method;
- names under the alias of a library that was not supplied. The import itself is
  `E0243`, and inside an imported library it stops the compile before this check.

A body that a call reaches can still be refused for the first two. For example,
`close.m()` needs a method `m` for a `float`. The body is also refused for a method that calls the built-in method of
its own name with the same parameters, and where `name(...)` means a method but
an output, `indicator` or a function has that name too.

This covers functions and methods, those that only another uncalled function
calls, and every function of a linked library, whether or not it is exported
or used. Each body is reported by its calls or by this check, never by both.
The check runs after the statements, so its errors follow the script's other
errors. A function that is called with refused arguments counts as not called.

Everything else is checked only in a body that a call reaches, mostly because
it needs the types of the arguments: types and names of types (`Nope x = na`,
`array.new<Nope>()`), argument counts, fields and methods of a value, a
function used as a value or a value used as a function, strategy state in an
indicator, a second declaration of a name in one scope, and a built-in
shadowed by a later global. Names in a parameter's default are read by a call
that omits the argument. `max_bars_back()` in a function has its arguments
checked, and raises the history limit, only when the function is called
([`a_parameter_reassigned_in_an_uncalled_function_is_an_error`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`a_global_only_call_in_an_uncalled_function_is_an_error`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`an_unknown_value_in_an_uncalled_function_is_an_error`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`recursion_among_uncalled_functions_is_an_error`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`a_method_that_calls_the_built_in_method_of_its_name_is_left_to_a_call`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`a_call_that_can_mean_a_method_of_the_script_is_left_to_a_call`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`a_method_of_a_built_in_value_is_left_to_a_call`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`the_names_of_a_library_that_was_not_supplied_are_not_reported`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`a_library_is_checked_whether_or_not_its_functions_are_used`](../crates/pinewasm_compiler/tests/uncalled_functions.rs),
[`what_depends_on_a_type_is_left_to_a_call`](../crates/pinewasm_compiler/tests/uncalled_functions.rs)).

## Enums (user-defined)

A top-level `enum Name` followed by an indented member list defines an
enumeration:

```
enum Signal
    buy = "Buy signal"
    sell = "Sell signal"
    neutral
```

Each member is referenced by dot notation, `Signal.buy`, and is a value of the
distinct type `Signal`. An optional `= "title"` string supplies the member's
display title (for an `input.enum` dropdown); when omitted, the title
defaults to the member name (`neutral`'s title is `"neutral"`). A title
that is not a string literal (`a = 3`, or a block-form `if`, `switch` or
loop) is one parse error (`E0110`) at that value; the whole value is
skipped, block lines included, the member is kept without a title, and the
members after it still parse. A title that goes on after its string
(`a = "x" + "y"`) is reported at what follows the string. An `=` with no title after it (`a =`) is the
same error, at the line end, and the member is kept too.

Semantics:

- **Distinct value type.** An enum value is *nominally* typed: `Signal` is not
  `int` and not any other enum, even one with identical members. The checker
  permits only `==` / `!=` and `switch` between values of the **same** enum
  type; comparing an enum to an `int` or to a different enum is **`E0207`**.
- **Runtime representation.** A member lowers to its zero-based declaration
  index as a constant integer, carrying the enum type through the checker. `==`
  / `!=` and `switch` therefore reduce to integer comparison in the VM — no new
  opcode or heap object is involved (an enum value is not a reference value).
- **`switch` over an enum subject** matches each arm's member label against the
  subject; a `default` (`=>`) arm covers the rest (see the switch rules under
  [Statements](#statements-and-scoping)).
- **Persistence.** A `var`-declared enum variable persists its member across
  bars like any `var`, and is restored on realtime-tick rollback like any
  scalar (see [`runtime.md`](runtime.md)).
- **Member names and titles.** Each must be unique across members of the
  same enum. A member may repeat its own name as its title. Comparisons
  are case-sensitive. A collision reports `E0239` at both declarations.
- **Errors (`E0239`).** A **duplicate enum name**, a **duplicate member** within
  one enum, an enum with the **name of a built-in type or namespace** (`enum
  ta`; unlike a user-defined type, an enum may not take one), or a reference to
  a **member that does not exist** on the enum is `E0239`. An `enum` with no members is a parse error.

Verified end-to-end (member equality, distinct-member inequality, `switch`
selection, `default` arms, and `var` persistence across bars) by the
[enum VM tests](../crates/pinewasm_vm/src/tests.rs) and the
[`enums.pine`](../tests/compile-pass/enums.pine) fixture.

An enum member is also usable as the `defval` of an
[`input.enum(...)`](#the-input-interface--host-overrides-and-controls)
declaration.

Enum names are valid type annotations, including `Signal s = na`; the
annotation supplies the nominal enum type and governs later reassignment —
verified by the enum/type-annotation rows in the coverage matrix.

## User-defined types

A top-level `type Name` followed by an indented list of typed field declarations
defines a **record** — a user-defined type whose instances carry a fixed set of
named fields:

```
type Point
    float x
    int   y = 5
    string label
    Point next
    array<float> samples
```

A **variable** holding a user-defined object may have the name of a built-in
namespace. After `Point ta = Point.new()`, `ta.x` is the field of the object.
Reading or calling a built-in member of that namespace through the name, such as
`ta.sma(close, 9)` or `ta.tr`, is `E0211` as long as the variable is in scope, even
if the object has a field or method of that name. This rule does not apply to
function parameters, and a scalar variable named `barstate` can coexist with
`barstate.isfirst`.

Each field declares a type, a name, and an optional `= default` value. Field
types may be a scalar (`int`/`float`/`bool`/`string`), `color`, `array<T>`, or a
bare name referring to another declared type or enum — **including the owning
type itself**, so self-referential structures (a linked-list `Node next`) are
legal. A `map<K, V>` field is accepted too, with a compile-time test only (a
`map<string, float>` field in
[`matrix_and_map_types_in_fields_and_parameters`](../crates/pinewasm_semantics/src/tests.rs));
a `matrix<T>` field has no test, so no claim is made for it (see
[Type annotations](#type-annotations)). Field order is the runtime slot order.

- **Type names.** A user-defined type can share the name of a drawing or an
  order-flow type. For example, after `type line`, the annotation `line`,
  `line.new(...)` and `line.copy(...)` refer to that record in its own script
  or library. A line returned by a different library keeps its drawing
  methods. A type name in a library's signature means what it means in that
  library, so an exported `f(line x)` takes a drawing also when the caller
  declares `type line`. The drawing registry `line.all` still lists drawings. Declaring a
  type named `int`, `float`, `bool`, `string` or `color` is an error (`E0236`).
- **Reference values on the heap.** An object is a `Value::Ref` handle into the
  per-run heap (`HeapObj::Object`), exactly like an `array`/`map`/`matrix`.
  Assignment copies the *handle*, so two variables can alias one object and
  observe each other's mutations; a `var`-held object persists across bars and
  rolls back on a discarded realtime tick. An **unassigned object variable is
  `na`**.
- **Construction.** `Name.new(...)` builds an instance. Arguments may be
  **positional** or **named** (`Point.new(3.0, y = 7)`); an omitted field takes
  its declared default, or `na` when it has none (`false` for a `bool` field,
  which is never `na`). A declared default is a literal (a sign before a
  number included), `na`, a built-in variable or constant, or an enum member;
  a function call or other expression, including a block-form `if`,
  `switch` or loop, is `E0236`. The variables include `strategy.*` variables
  such as `strategy.equity`, the lists of drawings such as `box.all`, and the
  [`ta.*` variables](#variable-style-stateful-built-ins--taobv-tavwap-and-friends)
  with `ta.tr`. `Name.new()` reads the variable when it runs. A `ta.*` default
  is worked out once on every bar, ahead of the script, so it has the same value
  in an `if` block, a loop or a function as outside, without a warning. A
  `strategy.*` default needs a `strategy(...)` declaration (`E0241`). In a
  library, only a `Name.new()` that uses such a default needs one, in the script
  that imports the library. `Name.copy(obj)`, or `obj.copy()`, is a
  **shallow copy**: a NEW handle whose field values are copied from `obj`
  (independent of the original).
- **A variable with the name of its type.** After `var foo = foo.new()`,
  `foo.run()` calls the method `run` on the variable, and a list named `foo` has
  its built-in methods (`foo.push(foo.new())`). `foo.new(...)` and `foo.copy(obj)`
  always stay the functions of the type, so write `foo.copy(foo)` to copy the
  variable: `foo.copy()` is an error. Without a variable of that name in scope,
  `foo.run()` is `E0237`.
  This holds for types that a script or library declares. If the type has the
  name of a built-in namespace (`type math`), only a variable that holds such an
  object has its methods, not a parameter or a list. With a variable named like a
  drawing type, `footprint` or `volume_row`, `label.m()` still means the
  namespace.
- **Field access.** `obj.field` reads a field; `obj.field := value` writes one.
  Both chain through nested objects (`outer.child.x`, `node.next.next.val`). A
  field write coerces `value` to the field type (an `int` widens to a `float`
  field). A field read is `series`, because a field can be reassigned on any
  bar, so it cannot be passed where PineWASM requires a `simple` value (a
  `ta.ema` length is `E0219`). A `ticker.*` argument may be `series`:
  `ticker.new("NASDAQ", s.symbol)` returns a per-bar `series string`,
  which in turn cannot fill a `simple string` parameter (with constant or input
  arguments the result is `simple string`, never `const`). A value computed from a field
  (a variable reassigned under `if s.fast`, or `s.fast ? 20 : 50`) is `series`
  as well. Object fields have **no per-bar history**: `[]`
  written directly on a field (`obj.field[1]`, `arr.get(0).field[n]`) is
  `E0209`; bind the field to a variable and take that variable's history
  instead. `[]` after a call takes the history of the call's result, so it
  stays valid when the call reads a field: a drawing getter
  (`line.get_x1(id)[1]`), a user function or a method.
- **Errors.** A **duplicate type name** (or a name already taken by an enum), a
  **duplicate field**, or an **unknown field type** is `E0236`. A
  **construction/write field-type mismatch**, an **unknown field**, or a call of
  an unsupported method (`Name.foo`) is `E0237`. Reading or writing a field of an
  **`na` object** is a structured runtime error (`NaFieldAccess`), never a panic.
  A `type` with no fields is a parse error.

Verified end-to-end (positional and named construction, defaults, field
read/write across bars via `var`, aliasing vs `copy` independence, a two-level
nested type, a self-referential linked-list walk, and the `na`-object structured
error) by the [UDT VM tests](../crates/pinewasm_vm/src/tests.rs), the
[UDT semantics tests](../crates/pinewasm_semantics/src/tests.rs), and the
[`udt.pine`](../tests/compile-pass/udt.pine) fixture.

UDT names are valid annotations, including `Point p = na`. Remaining UDT
boundaries are `input`-of-UDT, complete `matrix<MyType>` operation coverage
(the tested subset is listed under
[Collections of UDTs](#collections-of-udts)), and per-field history
(`obj.field[1]` is `E0209`); see the coverage matrix's UDT row.

### Methods

A **method** is a function whose first, explicitly-typed parameter is the
**receiver** it associates with:

```
method length(Point this) =>
    math.sqrt(this.x * this.x + this.y * this.y)

method move(Point this, dx, dy) =>       // multi-line body; mutates + returns this
    this.x := this.x + dx
    this.y := this.y + dy
    this
```

- **Declaration.** The `method` keyword precedes the name. The first parameter
  carries an explicit receiver type such as `float`, `array<float>` or a UDT
  name. The remaining parameters use the same optional
  qualifier/type/default syntax as plain-function parameters. Single-line
  (`=> expr`) and multi-line (indented block) bodies are both allowed.
- **Call.** `obj.f(args)` resolves to the method registered for `obj`'s type and
  **inlines** it with the receiver prepended as the first argument — reusing the
  plain-function per-call-site instantiation machinery. A method body's `var` /
  `ta.*` therefore gets **fresh per-call-site state**, and reference semantics on
  the receiver object flow through (a mutating method's field writes are visible
  to the caller).
- **Built-in values.** Given `method twice(float x) => 2 * x`, both
  `close.twice()` and `(close).twice()` pass the current close as the
  receiver. Dotted values such as `math.pi` and `ta.vwap` also work.
  A registered namespace function or import alias keeps its meaning.
- **Lists of drawings.** Built-in array methods and your own methods can be
  called directly on `line.all`, `label.all`, `box.all`, `linefill.all`,
  `polyline.all` and `table.all`. Examples are `line.all.size()`,
  `box.all.last()` and `label.all.first().delete()`. The list is read once,
  before the arguments run. If a function parameter `line` holds an object of
  your own type, `line.all` is read as a field of that object. (A variable of
  your own type cannot have that name.) A parameter or a variable `line` that
  holds a drawing has no such field, so `line.all` is still the list.
- **Chaining.** A method can operate on a call result, for example
  `obj.a().b()` or `close.twice().twice()`.
- **Function form.** `f(obj, args)` calls the method as a function, with the
  receiver as its first argument, when no function of that name exists. The
  receiver is evaluated once and its type picks the method, as for
  `obj.f(args)`, and an `int` also reaches a `float` method (see below). A
  receiver of a type with no such method is `E0237`. This also works on the right
  of a tuple destructure (`[a, b] = f(obj)`).
- **Built-in objects.** The `footprint.*` and `volume_row.*` functions are also
  methods of their objects: `fp.poc().up_price()` reads
  `volume_row.up_price(footprint.poc(fp))`. A method that the script or an
  imported library declares for the type wins over the built-in one when it can
  take the arguments
  ([`a_user_method_wins_over_the_accessor`](../crates/pinewasm_compiler/tests/footprint_methods.rs),
  [`a_user_method_with_other_parameters_leaves_the_accessor`](../crates/pinewasm_compiler/tests/footprint_methods.rs)).
- **Dispatch** keys on the receiver's concrete type, so the same method name may
  be declared on two different types without collision (`(type, name)` is the
  key). Methods of one name on the same type may also differ in their other
  parameters, or in the qualifier of a scalar receiver. A call picks one as for
  [functions](#functions-user-defined).
- **An `int` receiver of a `float` method.** Given
  `method half(float x) => x / 2`, the calls `half(3)` and `half(n)` for an `int`
  `n` widen the receiver to `float`, as a plain function widens an `int`
  argument, and so does `alias.half(n)` for a library's method. The dot form does
  not: `n.half()` and `bar_index.half()` are `E0202`, and `(n + 2).half()` is
  `E0237`. Write `half(n)` or `float(n).half()`
  ([`the_dot_form_needs_a_method_on_int`](../crates/pinewasm_compiler/tests/method_receiver_widening.rs)).
  In the function form a method that declares an `int` receiver goes first. The
  `float` one is used when the `int` one cannot take the other arguments, by
  their number, names or types. An argument whose type does not follow from the
  source, such as `ta.sma(close, 5)`, is evaluated first when the `int` and the
  `float` methods declare different types for it. Only `int` to `float` widens:
  an `array<int>` does not reach a method on `array<float>`.
- **Receiver qualifier.** A qualifier before the receiver's type, as in
  `method m(simple float x)`, limits the receiver as it limits any other
  parameter: a stronger value is `E0206`. It also helps to choose among
  overloads that differ in it.
- **Errors.** An unknown method on an object receiver is `E0237` (with a
  did-you-mean over that type's methods); a `method` whose receiver names an
  unknown type is `E0237`. A second method with the same signature for one
  receiver type is `E0224`.

### Collections of UDTs

An `array<MyType>` and a `map<K, MyType>` may hold **user-defined-type values**,
lifting the scalar-only element restriction through UDT indirection (a
`matrix<MyType>` can too; its narrower test coverage is the last bullet
below):

```
objs = array.new<Point>()
array.push(objs, Point.new(3.0, 4.0))
p = array.get(objs, 0)
p.x := 99.0                 // reference semantics: visible through the array

m = map.new<string, Point>()
map.put(m, "a", Point.new(1.0, 2.0))
```

- **Construction.** `array.new<MyType>(size = 0, initial_value = na)` and
  `map.new<K, MyType>()` — the element/value type names a collected UDT. An
  unknown type name in `array.new<T>()` is `E0234`
  ([`array_of_unknown_udt_is_e0234`](../crates/pinewasm_semantics/src/tests.rs)).
  An enum name is accepted in `array.new<MyEnum>()`
  ([`array_new_accepts_enum_element_type`](../crates/pinewasm_semantics/src/tests.rs))
  and in `map.new<K, MyEnum>()`
  ([`map_new_accepts_enum_value_type`](../crates/pinewasm_semantics/src/tests.rs)).
  An enum element is the member's index on the `int` lane at run time, while
  its static type stays the enum, so an element of another type is `E0234`
  ([`enum_collection_element_of_another_type_is_e0234`](../crates/pinewasm_semantics/src/tests.rs)).
- **Reference semantics.** Elements are object references; a field mutation of an
  element retrieved with `array.get` / `map.get` is visible through the
  collection.
- **Matrices.** `matrix.new<MyType>(...)` builds a `matrix<MyType>` (see
  [Collections (matrices)](#collections-matrices) for its arguments). For
  user-defined cells, the value tests that run from source cover construction,
  `matrix.get`/`matrix.set`, `matrix.rows`/`matrix.columns`, and sorting by a
  field
  ([`matrix_new_udt_and_sort_field_overloads`](../crates/pinewasm_vm/src/tests.rs));
  no claim is made for the other matrix operations over user-defined cells.

Methods and the array and map forms above are verified end-to-end by
[`golden_udt_methods`](../crates/pinewasm_compiler/tests/pipeline.rs),
[`golden_collections_of_udts`](../crates/pinewasm_compiler/tests/pipeline.rs),
the [user-defined type semantics tests](../crates/pinewasm_semantics/src/tests.rs), and the
[`udt_methods.pine`](../tests/compile-pass/udt_methods.pine) fixture.

## Tuples

A **destructuring declaration** `[a, b, c] = expr` declares two or more
variables at once, binding each to one element of a tuple the RHS produces.
Tuples are a **compile-time concept only** — there is no tuple runtime value and
no tuple type. Supported tuple producers include:

- a **tuple-returning `ta.*` call** (`ta.macd`, `ta.bb`, `ta.kc`, `ta.dmi`,
  `ta.supertrend`, or the three-argument `ta.vwap` band overload — see
  [the `ta` namespace](#tuple-returning-ta-functions)), or
- a **user function whose body's last statement is a tuple expression**
  (`... => [hi, lo]`) or a call to another tuple-returning user function or
  `ta.*` function, optionally parenthesized (`outer(x) => inner(x)` forwards
  `inner`'s tuple), including an `if`/`switch` value tail;
- a **user function whose body's last statement is a tuple declaration**: after
  `f(x) =>` and `[a, b] = g(x)`, the result of `f` is `[a, b]`
  ([`a_function_gives_the_tuple_that_it_declares_last`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs));
- an **`if` or `switch` value structure** whose local blocks end in tuple
  expressions, in such calls or in tuple declarations
  ([`branches_and_arms_mix_with_plain_tuples`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs));
- a tuple from **`request.security`**, of floats, ints and bools on the chart's own
  symbol and of floats for another one, including a direct `ta.macd(...)` request
  expression (see `runtime.md`).

Rules:

- **Declaration only.** A destructuring pattern always *declares* its targets
  with `=` (never `:=`); each target follows the ordinary declaration rules
  (`E0211` on a redeclaration in the same scope, `W0006` when it shadows a
  built-in variable). The
  targets get slots like any variable, so history on a destructured target
  works: `[m, u, l] = ta.bb(close, 20, 2.0)` then `u[1]` reads the previous
  bar's upper band.
- **Arity must match.** The number of targets must equal the tuple's arity;
  `[a] = ta.bb(...)` (one target, a 3-tuple), `[a, b, c, d] = ta.bb(...)`, and a
  scalar RHS (`[a, b] = close`, a 1-tuple) are all **`E0225`** with the expected
  and found counts. Each element of the tuple `ta.*` functions is
  `series float`.
- **Tuple expressions are position-restricted.** A tuple `[e0, e1, ...]` is
  legal as the final value of a function, of a conditional local block or of a
  [loop body](#loop-values), inside a supported `request.security`
  expression, or as a statement in a local block. A direct literal declaration
  `[a, b] = [1, 2]` is rejected; use a tuple-returning function or structure.
  Anywhere else — a tuple statement in the global scope, a bare
  `plot([a, b])`, a nested operand `[a, b] + 1`, a
  scalar declaration `x = [a, b]` — is **`E0225`**. A tuple-returning `ta.*`
  call used as a scalar value, and a tuple-bodied user function used as a scalar
  value, are likewise `E0225`: they must be destructured. A forwarding function
  used as a scalar (`plot(outer(close))`) names itself in that `E0225`. A
  tuple-returning call, `ta.*` functions included, is forwarded as the last
  expression of a function or of a conditional value block, but not from an
  argument, operand, tuple element or ternary branch; those stay `E0225`.
- **A tuple may go unread.** A call to a tuple-returning user function, method,
  library function or `ta.*` function may be a statement of its own. It runs,
  each element from left to right, and nothing reads its values. The branches
  of a function's last `if` or `switch` still have to return tuples of one size
  (`E0225`) with elements of matching types (`E0207`). A branch that ends in a
  loop can end it in a tuple too, but is not compared in such a statement, because nothing uses the
  [value of the loop](#loop-values). A branch that ends in a tuple declaration
  beside a branch that ends in such a call or a loop is not compared either, but
  it gives an `na` of the other branches its type
  ([`a_declaration_gives_an_na_of_another_branch_its_type`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs)).
- **A tuple declaration as the last statement.** In a function, a branch, a
  `switch` arm or a loop that gives a value, `[a, b] = f()` gives the tuple
  `[a, b]`, as `x = f()` gives `x`. The manual says that a call returns the
  [result of the final statement](https://www.tradingview.com/pine-script-docs/language/user-defined-functions/),
  but for tuples it describes only a list of expressions, so this is **assumed**.
  The number and the types of the items are checked as for a plain tuple. An item
  called `_` gives its value too (**assumed**,
  [`an_unnamed_item_keeps_its_value`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs)).
  An `if`, `switch` or loop that gives a tuple, declared or plain, cannot
  initialize a single variable (`E0212`).
- **A tuple that nothing reads.** A tuple `[a, b]` can end a local block whose
  value is not used, such as an `if` before the real result of a function. It can
  also stand before the last statement of a block (**assumed**). Its items run
  once, from left to right, and are dropped with the warning `W0002`. The
  branches need not agree, and an `na` needs no type
  ([`an_unread_tuple_in_a_block_is_dropped_with_a_warning`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs)).
  The last tuple of a function that is called as a statement is different. It
  does not warn, and its branches have to agree as described above
  ([`the_last_tuple_of_a_helper_called_as_a_statement_stays_silent`](../crates/pinewasm_compiler/tests/tuple_declaration_results.rs)).
- **An element without a value.** An element may be a call that returns
  nothing, such as `array.push` or a setter: `f(x) => [array.push(a, x), x]`.
  It runs in its place, before the elements to its right. The target it is
  destructured into has no value, so reading it is an error (`E0205` or
  `E0212`); name it `_`.
- **`request.*` tuples.** A function can return a tuple from
  `request.security` or `request.security_lower_tf` directly. The last
  expression of an `if` or `switch` branch can also forward it. Even a
  one-element tuple keeps its shape. A scalar request still yields one value.
  The expression can be a tuple in brackets, or a function that returns one.
  `request.security_lower_tf` gives an array for each of its values. A bare
  tuple request as a statement is rejected with `E0225`.
- **Limit.** A tuple-returning method, or an imported library function, used
  as a scalar value reports a type error (`E0205`) instead of `E0225`.
- **Lowering (no runtime tuple).** A tuple `ta.*` call lowers to **one**
  multi-result `CALL_TA` that pushes its N results left to right, followed by
  one store per target (see [`ir.md`](ir.md)); a user tuple function's result is
  N independent element expressions, each stored into its target's slot as an
  ordinary declaration. Either way, each syntactic `ta.*` call site still owns
  its own per-call-site state, so two sites of the same tuple function — or two
  call sites of a tuple-returning user function — keep **independent** windows
  and recursions (per-call-site instantiation, exactly like scalar `ta.*`).
- **Conditional returns.** Corresponding components unify independently
  (int/float widens to float); incompatible types and different tuple sizes
  are rejected. All components share the joined qualifier. One selected block
  fills component slots, so conditions and branch effects run once. An omitted
  `else` supplies `false` for each bool component, `""` for each string
  component and `na` for any other. An unmatched `switch` supplies `false` for
  each bool component and `na` for any other. Nested conditional function tails
  and direct `if`/`switch` destructuring are covered by the
  `conditional_tuple_*` semantic and VM tests.

## Built-ins

### Series

The OHLCV series and the derived averages have type `float`; `bar_index`
and the time/calendar series have type `int`. All carry
qualifier `series` and cannot be assigned to with `:=`; a declaration may
shadow one (see Declarations).

| Name        | Description                                        |
|-------------|----------------------------------------------------|
| `open`      | Bar open price (`float`)                           |
| `high`      | Bar high price (`float`)                           |
| `low`       | Bar low price (`float`)                            |
| `close`     | Bar close price (`float`)                          |
| `volume`    | Bar volume (`float`)                               |
| `bar_index` | Zero-based index of the current bar (`int`)        |
| `hl2`       | `(high + low) / 2` (`float`)                        |
| `hlc3`      | `(high + low + close) / 3` (`float`)               |
| `ohlc4`     | `(open + high + low + close) / 4` (`float`)        |
| `hlcc4`     | `(high + low + close + close) / 4` (`float`)       |
| `time`      | Bar open time, epoch ms (`int`)                    |
| `time_close`| Bar close time, epoch ms (`int`). Without a supplied close, a `1D` bar [ends with its session](runtime.md#exchange-time-zones-and-sessions). Within a same-symbol request this reads the [requested closing time](runtime.md#requested-expressions-that-run-as-programs) when the clock is known.                   |
| `timenow`   | The app's [clock](runtime.md#the-clock-that-timenow-reads), or else the last bar's close time (`int`) |
| `last_bar_index` | `bar_index` of the run's last bar (`int`)     |
| `last_bar_time`  | `time` of the run's last bar (`int`)          |
| `year` `month` `dayofmonth` | Calendar fields of `time` (`int`)  |
| `dayofweek` | Day of week, 1 = Sunday … 7 = Saturday (`int`)     |
| `hour` `minute` `second` | Intraday fields of `time` (`int`)    |

The time axis comes from `MarketData.time` (bar open times, epoch ms) or,
when absent, a synthesized daily sequence from 2020-01-01Z; the calendar
series decompose `time` in the exchange timezone (`syminfo.timezone`, a
fixed offset or an IANA name whose daylight-saving changes are followed;
an unknown name is refused). `timenow` never reads the system clock. It is the
last bar's close, unless the app supplies a time in the `timeNow` run option or on a
live tick (see [`runtime.md`](runtime.md#the-clock-that-timenow-reads)).
The `dayofweek.*` constants (`dayofweek.sunday = 1`, …, `.saturday = 7`)
are `const int`.

The **function** forms `time(timeframe[, session][, timezone])` and
`time_close(timeframe[, session][, timezone])` (`series int`) return the
enclosing `timeframe` bucket's OPEN (`time`) or CLOSE (`time_close`) epoch-ms
time — distinct from the bare `time`/`time_close` *variables*, which read the
chart bar's own open/close time. They are modeled with the same higher-timeframe
RESAMPLE machinery as `request.security` (the `READ_TIME_TF` opcode): the chart
feed is bucketed to `timeframe` and each chart bar reports its own enclosing
bucket's open time, or that bucket's close for `time_close`. So over a daily feed
`time("1D")` equals the bar's own open, while `time("1W")` is a step function
that repeats each weekly bucket's open across its seven days. The `timeframe`,
`session`, and `timezone` arguments are runtime strings. An invalid session
returns `na`. An invalid timeframe stops the run, and so does an unknown timezone
when the call reads session hours in it. `bars_back` offsets the chart bar before
rebucketing and `timeframe_bars_back` offsets the selected higher-timeframe bucket
([Exchange time zones and sessions](runtime.md#exchange-time-zones-and-sessions)
says how each counts across days and past the last bar). Session
strings are evaluated in the requested timezone (fixed offset or IANA; an
unknown name stops the run) and `time_close`
clips to the active session boundary when needed (see `docs/runtime.md`). The
session-type constants `session.regular` and `session.extended` are not hours:
passed as `session`, they stand for the symbol's own session, as if the argument
were omitted.

**Context accessors: `timeframe.*` / `syminfo.*` / `session.*`.** More
builtin-series reads (no new opcode). The `timeframe.*` and `syminfo.*`
variables are **per-run constants**. The `session.is*` predicates can change
from bar to bar, because they follow the trading day and its sessions.
`BuiltinSeries` grew an `is_string()` partition beside `is_int()`/`is_bool()`.

- `timeframe.period`/`.main_period` (`string`), `.multiplier` (`int`), and the
  unit predicates `.isdaily`/`.isweekly`/`.ismonthly`/`.isdwm`/`.isintraday`/
  `.isminutes`/`.isseconds`/`.isticks` (`bool`) all derive from the chart
  timeframe (`MarketData.timeframe`, default `"1D"`). For chart metadata
  of `T`, `1T`, `10T`, `100T` or `1000T`, both `.isticks` and `.isintraday`
  are true. The multiplier is a tick count. Inside `request.security`
  all but `.main_period` derive from the requested timeframe. The functions
  `timeframe.in_seconds(tf)` (`int`; e.g. `"1W"` → 604800, and a month
  2,628,003 seconds, so `"3M"` → 7884009) and
  `timeframe.from_seconds(seconds)` (`string`) are pure builtins.
  In a script, write a positive whole number of minutes or a count with
  `S`, `D`, `W` or `M`. A unit alone stands for one. Use `"240"` for
  four hours. Existing case folding is preserved, so `"60m"` still means
  60 months in PineWASM. See the [runtime guide](runtime.md).
  `timeframe.from_seconds` rounds up to a timeframe a chart can use: a week is
  `"1W"`, 90 seconds is `"2"`, 1.5 days is `"2D"`, an exact number of
  2,628,003-second months under a year is that many months (`"3M"`), a year is
  `"12M"`, and `na` gives `"0D"` (see [`runtime.md`](runtime.md)).
  Request comparisons use a 30-day month. The interpreter and standalone
  WebAssembly modules use the exchange calendar to find the closing time
  of a weekly or monthly chart bar, and the session to find that of a `1D` bar.
- `syminfo.basecurrency`/`.currency`/`.description`/`.country`/`.industry`/
  `.sector`/`.type`/`.root`/`.prefix`/`.session`/`.timezone`/`.volumetype`/
  `.main_tickerid` (`string`) and `.mintick`/`.pointvalue`/`.mincontract`
  (`float`), `.minmove`/`.pricescale` (`int`) are host-or-default reads off the
  `SymInfo` table (see `docs/browser.md`). `syminfo.cftc_code` (`string`) is
  not in the Pine reference, but published scripts use it. It gives the host's code of
  the Commodity Futures Trading Commission, or `na`, and can be
  [requested for a symbol](runtime.md#the-cftc-code-of-a-symbol).
- `session.isfirstbar`/`.isfirstbar_regular`/`.islastbar`/`.islastbar_regular`/
  `.ismarket`/`.ispremarket`/`.ispostmarket` return `series bool` values.
  The first and last bar flags follow the trading day. A host daily close can
  mark an early close. A sparse feed can have no last bar for a given day.
  With both visible and regular schedules the VM distinguishes premarket,
  regular trading and postmarket, including split and overnight schedules.
  Without a regular schedule the regular flags use the chart session. A feed
  without dates then keeps the single-session behavior. See the
  [runtime guide](runtime.md). The first four flags and the integer
  `time_tradingday` are `E0244` in a `request.security` expression. The
  `const string` values of `session.regular` and `session.extended` are
  `"regular"` and `"extended"`. They can be compared directly with
  `syminfo.session` or passed to `ticker.new` and `ticker.modify`.
  `timeframe.change(tf)` (`series bool`) is `false` on the first
  call and `true` when `time(tf)` opens a new bucket on a later call. Thus
  calendar months, quarters and years start on the first trading day, weeks
  start on Monday, and fixed widths follow the exchange clock (from the open of
  a day session such as `0930-1600`, for a width under a day), as
  `request.security` resamples. A day opens at the exchange's midnight, not
  at a session open the evening before. On a timeframe no longer than the
  chart's, every bar after the first is a change. Hosts must set
  `MarketData.timeframe`. `tf` is a `series string`. A literal, `const`,
  input or computed one all lower onto `time(tf)`. With no argument,
  `timeframe.in_seconds()` measures the chart timeframe, or inside a request
  the requested one. An empty string does the same (assumed), so an
  `input.timeframe("")` left as it is has the length of the chart timeframe.
  `timeframe.change()` uses the same timeframe as `timeframe.change("")`
  (*assumed*: the reference names no default).

**Drawing-style constants.** The drawing namespaces contribute a set
of enum-like *style* constants — `xloc.*`, `yloc.*`, `extend.*`,
`line.style_*`, `label.style_*`, `size.*`, `text.align_*`,
and `text.wrap_*`. Each is modelled as an opaque **`const string`** token.
Most have a short value (`line.style_solid` is `"sol"`, `xloc.bar_index` is
`"bi"`, `size.small` is `"small"`). Distinct members of one namespace hold
distinct values and round-trip through the checker, CSIL, and VM
(`line.style_solid ≠ line.style_dashed`).
These constants are consumed by the drawing-object model below.

**Drawing objects.** The stateful drawing namespaces — `chart.point`,
`line`, `label`, `box`, `table`, `polyline`, and `linefill` — are **heap
reference objects** (the same object model as UDTs). The member surfaces are
namespace-specific: line/label/box provide construction, field getters/setters,
copy, and delete; tables provide cell creation/mutation, clear/merge, and
delete; polylines provide construction/delete; and linefills provide
construction, line/color access, color mutation, and delete. `chart.point`
offers `from_index(index, price)`, `from_time(time, price)`, and `now(price)`
coordinate constructors. `line.new`, `label.new` and `box.new` take either
coordinates or `chart.point` arguments. The type of a positional first argument
selects the form, so any expression that gives a `chart.point` works there: a
variable, `p.copy()`, `p[1]`, a function, method or library call, or
`cond ? p : na`. A named point argument, such as `point = p`, also selects the
point form. Without a named point argument, a bare `na` in first place is a
missing coordinate (**assumed**).
A point argument that is `na` when the script runs, such as `p[1]` on the first
bar, is a structured runtime error, so guard it where it can be missing.
Exact signatures and fields are tracked by the
coverage matrix. Live drawing objects are tracked in per-kind registries and
serialized into `RunResult.drawings` for hosts
to render (see [browser.md](browser.md)); `chart.point` is a coordinate object
and is not registered/serialized. The indicator `max_lines_count`,
`max_labels_count`, `max_boxes_count`, and `max_polylines_count` parameters set
the corresponding oldest-first live-object caps, up to 500 (100 for polylines; a
greater value is held there with `W0019`); table and linefill lifetime
details are recorded in the matrix. Conditional creation simply does not create
on skipped bars, and realtime rollback undoes a rolled-back tick's drawing
creations/mutations/deletions.

- **Errors (`E0238`).** A call to an unknown drawing member, a getter/setter for
  an unknown field, or a wrong-arity or wrong-receiver-type drawing call, is
  `E0238`. Some calls report a wrong argument count with another code. It is
  `E0204` for the setters that take a point, for the setters whose value is
  optional (see **Setter defaults** below) and for every `table.cell_set_*` call.
  It is `E0204` or `E0237` for the `new` constructors other than
  `chart.point.new`, and `E0237` for `copy`
  ([test](../crates/pinewasm_compiler/tests/v6_drawing_calls.rs)). Getters, setters, `delete`, `line.get_price`, `table.clear`, and
  `table.merge_cells` bind named arguments by their parameter names
  (`table_id` on table members, `id` elsewhere). With the right number of
  arguments, an unknown or repeated name is `E0228`, and a named `table.clear`
  call that leaves `start_column` or `start_row` unbound is `E0204`. With a wrong
  number, most members report `E0238` before they check the names. An `na`
  object is no error, except for `table.cell` (see below). A bare `na` as the object follows the same rules as a variable that
  holds `na`.

See `tests/compile-pass/drawings.pine`.

**Drawings that are `na`.** A script can declare `var line l = na`, create the
line on a later bar and call its setters on every bar:

```pine
var line l = na
if bar_index == 1
    l := line.new(0, close, bar_index, close)
line.set_x2(l, bar_index + 5)
```

- A setter on an `na` line, label, box, linefill or polyline does nothing.
- A setter of a whole table, such as `table.set_bgcolor`, does nothing on an
  `na` table. `table.set_position` has two gaps, on every table: it
  does not remove another table that is already at the new position, and it does
  not check the text of the position.
- A getter and `line.get_price` return `na`. `delete` does nothing.
- These rules also hold for a deleted or evicted drawing, because `na(id)` is
  true for it.
- A copy of an id that was never assigned is `na`, and no drawing is created.
- A copy of a deleted or evicted line, label or box is a new live drawing with
  the fields of the old one. `na(id)` of the old one stays true. A linefill and
  a polyline follow the same rule (*assumed*). A deleted or replaced table keeps
  no fields, so its copy is `na` (*assumed*).
- The arguments of the call still run, once each and in parameter order.
  They run before the drawing is tested and before the first field is written.
- `table.cell` on a table that was never assigned stops the run with
  `NaFieldAccess`. `table.cell_set_*`, `table.clear` and `table.merge_cells` do
  nothing there, with any coordinates.
- On a deleted table, `table.cell` and `table.clear` do nothing when their
  coordinates are inside the table, and stop the run with
  `CollectionIndexOutOfBounds` when they are outside. `table.cell_set_*` and
  `table.merge_cells` do nothing with any coordinates. For a table that another
  table replaced, see **Replacement receivers** below.
- An object of a user-defined type and a `chart.point` still stop the run with
  `NaFieldAccess`. If `t` is `na`, `t.ln.set_x1(3)` stops at the read of `t.ln`.

The object can come from any expression: a variable, its history, an element of
a collection, a field, a function result or a bare `na`
([tests](../crates/pinewasm_compiler/tests/na_drawing_setters.rs)).

**Compound and point-taking setters.** Beyond the single-field
`set_<field>`, the drawing namespaces offer setters that touch several fields at
once. They evaluate the receiver **exactly once** (a hidden slot captures the
handle, so a `<ns>.new(...)` receiver is never re-registered). They calculate
all of their values, from left to right in parameter order, before they write
the first field. A value that reads the same drawing sees it as it was before
the call, so `l.set_xy2(x, l.get_price(x))` extends a line along its slope
([tests](../crates/pinewasm_compiler/tests/v6_drawing_setter_values.rs)).

- **Compound coordinate setters** — `line.set_xy1(id, x, y)`/`set_xy2`,
  `label.set_xy(id, x, y)`, `box.set_lefttop(id, left, top)`/`set_rightbottom`
  write two adjacent coordinate fields; `line.set_xloc(id, x1, x2, xloc)`,
  `label.set_xloc(id, x, xloc)` and `box.set_xloc(id, left, right, xloc)` write
  the x-coordinates plus the `xloc.*` token.
- **`chart.point`-taking setters** — `line.set_first_point(id, point)`/
  `set_second_point`, `label.set_point(id, point)`, `box.set_top_left_point`/
  `set_bottom_right_point` read the point's `index`→x-field and `price`→y-field.
- **`line.get_price(id, x)`** returns the interpolated price on the line at bar
  `x`: `y1 + (x - x1) * (y2 - y1) / (x2 - x1)` (extrapolating outside the
  segment). The line must use `xloc.bar_index` at the time of the call. For a
  line that uses `xloc.bar_time` the call stops the run with a runtime error, as the
  [reference](https://www.tradingview.com/pine-script-reference/v6/#fun_line.get_price)
  says. An `na` or deleted line gives `na`, whichever `xloc` it had.
- **Box text/extent & label metadata** — the `box` schema now carries
  `extend`/`xloc`/`text`/`text_color`/`text_size`/`text_halign`/`text_valign`/
  `text_font_family`/`text_wrap`/`text_formatting`, and `label` carries
  `tooltip`/`text_font_family`/`text_formatting`; their single-field setters (`box.set_text`,
  `label.set_tooltip`, …) surface in the corresponding `drawings.*` DTO.
- **Setter defaults** — a setter called without a value that Pine documents as
  optional writes the documented default: `label.set_text_formatting(id)`,
  `box.set_text_formatting(id)` and `table.cell_set_text_formatting(table, column,
  row)` write `text.format_none`, `label.set_size(id)` and
  `table.cell_set_text_size(table, column, row)` write `size.normal`,
  `table.set_frame_width(table)` and `table.set_border_width(table)` write 0, and
  the three table colors become `na` (no color). See the
  [focused test](../crates/pinewasm_compiler/tests/v6_drawing_default_contracts.rs).

A point setter reads its point only when the drawing is there. Then an `na`
point is the runtime error `NaFieldAccess`, never a panic. An `na` point in
`line.new`, `label.new` or `box.new` is the same error. Both are *assumed*.

**Additional drawing namespaces.** Three further stateful namespaces
reuse the same heap-reference-object model, live registry, GC, and
`RunResult.drawings` serialization as `line`/`label`/`box`:

- **`table`** — `table.new(position, columns, rows, bgcolor?, frame_color?,
  frame_width?, border_color?, border_width?)` constructs a grid anchored to a
  chart `position.*`; `table.set_<field>(...)` mutates a table-level attribute
  (`position`/`bgcolor`/`frame_color`/`frame_width`/`border_color`/
  `border_width`); `table.delete(id)` removes it. Serialized under
  `drawings.tables`.
  - **Replacement receivers.** Creating a new table at an occupied position
    displaces the earlier table and makes its aliases `na`-observable. The VM
    retains a runtime-only distinction: a `table.cell` call on that
    displaced receiver completes without modifying the replacement table.
    `table.cell_set_*`, `table.clear`, `table.merge_cells` and the table-level
    setters do nothing on it either (*assumed*). Arguments still evaluate
    normally, but the cell coordinates are not checked. For a never-initialized
    `table t = na` and for a table that `table.delete` removed, see **Drawings
    that are `na`** above. Zero-column tables raise PineWASM's own bounds error.
    [Direct-source tests](../crates/pinewasm_compiler/tests/table_displaced_cell.rs)
    cover the full-cell call and marker, and
    [setter tests](../crates/pinewasm_compiler/tests/na_drawing_setters.rs) the
    other functions; the
    [VM lifetime tests](../crates/pinewasm_vm/src/tests/table_displacement.rs)
    cover copied aliases, ordinary unavailable-value cases and rollback.
    Displaced table handles keep their identity inside collections. The
    [collection identity test](../crates/pinewasm_compiler/tests/retired_table_identity.rs)
    checks that two displaced aliases remain separately
    findable by `array.indexof`, that `na()` is true for them, and that
    a literal `na` query does not match them. Local tests extend identity
    propagation through aliases, maps, matrices, fields, copies and helper
    returns, and check `array.includes`/`lastindexof`. This is a bounded
    identity test; other collection and receiver cases are not covered. The
    standalone table-position-replacement refusal is unchanged.
  - **Per-cell grid.** A table also has a 2D cell grid, stored
    out-of-line keyed by the table handle and bounded by its declared
    `columns × rows`. `table.cell(table, column, row, text?, width?, height?,
    text_color?, text_halign?, text_valign?, text_size?, bgcolor?, tooltip?,
    text_font_family?, text_formatting?)` defines a cell, writing supplied
    attributes and resetting omitted attributes to defaults
    ([`cell_replacement_resets_all_omitted_attributes`](../crates/pinewasm_compiler/tests/v6_drawing_default_contracts.rs));
    each `table.cell_set_<attr>(table, column, row,
    value)` mutates one attribute of an existing cell; `table.clear(table,
    start_column, start_row, end_column?, end_row?)` removes an inclusive cell
    range (end defaults to start); and `table.merge_cells(table, start_column,
    start_row, end_column, end_row)` marks a rectangular span merged. An
    out-of-range `(column, row)` is a structured runtime error — never a panic.
    An `na`, deleted or displaced table follows the rules above. The populated
    cells serialize under
    `drawings.tables[i].cells` as `{ column, row, merged?, attrs }` entries in
    `(column, row)` order.
- **`polyline`** — `polyline.new(points, curved?, closed?, xloc?, line_color?,
  fill_color?, line_style?, line_width?)` where `points` is an
  `array<chart.point>` (constructed with `array.new<chart.point>()` and
  `array.push`). Getters/setters cover every field; serialized under
  `drawings.polylines` (the `points` field carries the array handle).
- **`linefill`** — `linefill.new(line1, line2, color)` shades between two
  existing `line` objects; `linefill.get_line1`/`get_line2`/`get_color` and
  `linefill.set_color` derive from the `line1`/`line2`/`color` fields.
  Serialized under `drawings.linefills`.

These namespaces surface through the `RunResult.drawings` DTO for an embedding
host to consume. See `tests/compile-pass/drawings.pine`.

**Drawing-typed variables.** The six registered drawing type names plus
`chart.point` (`line`, `label`, `box`, `table`, `linefill`, `polyline`,
`chart.point`) are usable as explicit variable-declaration **type annotations**,
alongside the scalar `int`/`float`/`bool`/`string` keywords:

```
line l = na              // na-typed declaration: l is a line
l := line.new(0, o, 1, c)  // matching constructor — type-checks
box b = box.new(1, 10.0, 4, 40.0)  // typed decl from the constructor
var label lb = na        // retain a label across bars
```

A drawing annotation resolves to the object type `Type::Object(<kind>)` (the same
type `<kind>.new(...)` produces), so a bare `na` initializer adopts it (no
`E0220`) and a later `:=` from the matching constructor type-checks; a wrong-type
initializer is `E0226` and a wrong-type reassignment is `E0218`. Only the seven
known drawing type names are recognized in the annotation position.

**Named drawing-array constructors.** `array.new_line()`, `array.new_label()`,
`array.new_box()`, `array.new_table()`, and `array.new_linefill()` are thin
aliases of the generic `array.new<line>()` etc. — each produces a fresh empty
`array<drawing>`, into which the matching `<kind>.new(...)` objects can be pushed
(reference semantics preserved through the array).

Non-finite input values (NaN/±Inf in the market data) read as `na`.

### Functions

The registry contains output/effect functions, stateful builtins (the
slot-based `ta.change`/`ta.sma` pair and the engine-backed batch), collection
and drawing operations, request interfaces, and pure builtins. Calls declared
`void` cannot be used as values (`E0212`); calls such as `plot` return typed
handles specifically so later global-scope calls such as `fill` can refer to
them. Unknown functions (e.g. `sma(...)`)
are `E0202`; calling a non-function value (including a namespaced
constant, `math.pi(2)`) is `E0203`; naming a function
without calling it is `E0216`.

```
indicator(title: const string, ...) → declaration
```

Top-level script metadata declaration. The title must be a constant string
expression (`E0205`, or `E0206` for a string that is not constant, such as an
input), and so must `shorttitle` when given (see [rule 13](#pinewasm-specific-semantic-rules)
for a constant that the compiler does not know). A bool setting whose constant
value the compiler does not know keeps its default, with warning `W0018`;
the supported optional parameters are accepted and type-checked,
with runtime/display effects tracked individually in the coverage matrix. At
most one script-kind declaration is allowed (`E0213`/`E0240`), and it must be
top level (`E0214`). A script without `indicator(...)`, `strategy(...)`, or
`library(...)` compiles with warning `W0001`.

```
plot(series: series numeric, title?: const string, ...) → plot
```

Records one output sample per bar into a plot slot and returns a compile-time
`plot` handle usable by `fill`. `series` accepts numeric values up to the
`series` qualifier; an `int` is widened to float. The full supported style,
color, display, offset, and format parameters are preserved as host metadata;
the matrix is authoritative for each parameter's rendering effect. `title`,
when given, must be a constant string expression: a literal, a variable that holds
one and is not reassigned before the call, or a calculation from constants such as
`"a" + "b"` or a text function on constants.
Plot-family calls are global-scope-only and produce
`E0254` in a local block. Plot slots are numbered in declaration order.

### The `ta` namespace — stateful built-in functions

The registry is data-driven: a `ta.*` function is a table entry (name,
signature, per-parameter rules), not new checker or VM code paths beyond
the shared machinery below. Two lowering strategies coexist (see
[`ir.md`](ir.md)): the original **slot-based** pair below, and the
**engine-backed** batch in the
[next subsection](#engine-backed-stateful-built-ins--fixnan-mathsum-and-the-ta-batch).
The slot-based functions are:

```
ta.change(source: series int, length = 1) → series int
ta.change(source: series float, length = 1) → series float
ta.change(source: series bool, length = 1) → series bool
```

For numbers, `ta.change(source, length)` subtracts the value `length` bars
ago from the current value. A missing endpoint yields `na`. Integer
subtraction happens before any conversion for plotting. For booleans,
the result is true when two available values differ. A missing observation
yields false, including during the first `length` bars. A color source
is rejected. The length can be fixed, input-backed or different on every
bar, and the source keeps its type in each case.

```
ta.sma(source: series numeric, length) → series float
```

The arithmetic mean of the last `length` non-`na` source observations at
this call site. Missing sources add no observation; before enough present
observations exist the result is `na`, and a missing source after warm-up
retains the established mean. Dynamic lengths select from the retained
present-observation history, so growth can use observations from before a
long missing run. These finite cases are covered by the
[source-observation regressions](../crates/pinewasm_compiler/tests/sma_missing_observations.rs).
`length` is required. Repeated execution on the same bar replaces that bar's
current observation, so [a loop can repeat the call](#stateful-calls-in-a-loop-body).

Shared rules:

- **Source.** `ta.change` keeps the source type. `ta.sma` converts integer
  sources with an explicit `IntToFloat` node. Both return series values.
- **Length.** `length` must resolve to an integer in `1..=100000`.
  Literal and input-backed lengths are selected for each run; host overrides
  resize the next run without recompilation, and aliases/helper parameters
  preserve that dependency. `ta.sma` also accepts runtime integer expressions
  through `WINDOW_MEAN_DYNAMIC`; invalid runtime values produce
  `InvalidTaLength`. Dynamic SMA history retains up to the maximum legal
  window length, while a fixed window retains its selected capacity.
  Chart and standalone WebAssembly run both natively. Each run-time average
  reserves about 1 MiB of a module's 256 MiB memory (a run-time `ta.vwma` is
  two averages, about 2 MiB). Bars, plots and trades share that memory, so a
  script near the limit can build and then stop with a memory error on a
  longer run. `ta.ema` takes any `simple int` length: a literal
  or a direct input selects an engine parameter, and an expression computed
  from inputs (`n + 1`, `n * 2`, an alias or helper parameter that holds one),
  like any other `simple int` expression, is evaluated when the call runs
  (`EMA_SIMPLE_DYNAMIC`), so it follows the selected inputs. The interpreter
  and standalone WebAssembly modules run that route natively; a chart-tier
  WebAssembly module uses the hosted VM. A direct integer input used as the
  length of a chart `ta.ema`, `ta.wma`, `ta.hma`, or `ta.rma` call is
  checked when execution reaches the call; for the other functions and int
  parameters see "Lengths checked when the call runs" below. In
  every other function a length calculated from int inputs with `+`, `-`,
  `*`, `%`, a sign, parentheses, an alias or a helper or library parameter
  (`ta.sma(close, n + 1)`, `ta.rsi(close, n * 2)`,
  `ta.highest(high, n + 2)`, `math.sum(close, a + b)`) follows the selected
  inputs too. The program carries the calculation, and each run evaluates it
  with checked integer arithmetic. The call reads a length from any other
  `simple` calculation when it runs, such as `ta.rsi(close, n / 2)` (see
  [Parameters read on each call](#parameters-read-on-each-call)). A selection that overflows, divides by
  zero or puts the length out of range rejects the run, or stops it at the
  call where the length is checked there. The same holds
  inside `request.security()` on the chart's own symbol. There, an expression
  with a length that the request itself cannot recalculate runs as a
  [program](runtime.md#requested-expressions-that-run-as-programs), which reads
  every length as the chart does. A few places still
  keep the length that the inputs' defaults give, and each one warns
  `W0010`:

  - a request for another symbol (its host series is chosen by a
    fixed key before the run), also when the run works the symbol out and finds
    another one than the chart's;
  - a length that the program cannot carry, such as `n / 2`, in a request whose
    symbol the run works out, also when that is the chart's own. Such a request
    never runs as a program;
  - such a length in a request for the chart's own symbol that stands in the
    end of a `for`, or in a loop that changes what the expression reads. A
    program cannot run there.

  `ta.sma`, `ta.change`, `ta.wma`, `ta.mom` and `ta.roc` read a length when the
  call runs if the program cannot carry its calculation: one that divides,
  rounds or casts (`n / 2`), of more than 32 operations, with a constant above
  2^53 - 1, or over a `series int` helper parameter. The run-time window of
  each function except `ta.change` is as long as the run (up to 100,000 bars),
  so many of these calls in a long run can reach the memory limit
  (`VmMemoryLimitExceeded`). A length that the program carries needs only its
  own window.

  Pass the input directly to keep such a length adjustable. Wrong argument counts
  are `E0204`, and non-numeric sources are `E0205`. See compatibility note 14.
- **Changing offsets.** `ta.change`, `ta.mom` and `ta.roc` accept a
  `series int` length. Omitting it on `ta.change` selects one bar.
  The interpreter and both native WebAssembly routes read the current
  offset when the call executes. A missing offset or a value outside
  1 through 100,000 raises `InvalidTaLength`. An invalid literal still
  fails at compile time. The two endpoints alone determine the result.
  All three count chart bars. In code that skips bars, the earlier value is
  the last one the call stored as of `length` bars ago, like
  [`source[length]`](#history-references) there. If the call runs on bars 0
  and 2, lengths 1 and 2 on bar 2 both compare with bar 0. So
  `cond and ta.change(close) > 0` compares with the last bar on which `cond`
  was true, and a missing value counts as a value. See the
  [execution model](https://www.tradingview.com/pine-script-docs/language/execution-model/#time-series-in-scopes),
  the [skipped call tests](../crates/pinewasm_compiler/tests/skipped_lags.rs) and the
  [variable offset tests](../crates/pinewasm_compiler/tests/runtime_lags.rs).
- <a id="a-length-that-is-missing-on-a-bar"></a>**A length that is missing on a
  bar.** `ta.sma`, `ta.wma`, `ta.vwma`, `ta.highest`, `ta.lowest`, `ta.range`,
  `ta.change`, `ta.mom` and `ta.roc` can read their length on each bar. If it is
  `na` on a bar where the call runs, the run stops on that bar with
  `InvalidTaLength`.

  `ta.median` and `ta.mode` accept a length that is `na`. The result of that bar
  is `na`, the run goes on, and the source of that bar still enters the window.

  An int calculation that overflows on a bar is `na` too. For every function, a
  number out of range stops the run, and a literal `na` as the argument is
  `E0220`.

  A length that the run calculates from int inputs with only `+`, `-`, `*` and
  `%`, as described above, keeps its own check, also for `ta.median` and
  `ta.mode`. A selected value that leaves it without a result rejects the run or
  stops it at the call. For `ta.median(close, 5 % m)` with `m = input.int(3)`,
  that is the selection 0. With `m = input.int(0)`, the length has no value to
  start with. It is then read on each bar, and the result is `na`.

  See the [missing length
  tests](../crates/pinewasm_compiler/tests/missing_ta_lengths.rs).
- <a id="a-pivot-width-that-is-missing-on-a-bar"></a>**A pivot width that is
  missing on a bar.** A width of `ta.pivothigh` or `ta.pivotlow` that is `na`
  on a bar counts as 0: that side needs no bars. With both widths missing, the
  result is the source value of the bar. With one missing, the other side keeps
  its width and its check. An int calculation that overflows on a bar is `na`
  too, so it counts as 0. A width worked out from an average is missing until
  the average has its first value, so this call gives `high` on those bars:

  ```pine
  w = math.round(ta.atr(14) / ta.sma(ta.tr, 50) * 5)
  width = math.max(3, math.min(10, w))
  plot(ta.pivothigh(width, width))
  ```

  To find no pivot on such a bar, test the width:
  `na(width) ? na : ta.pivothigh(width, width)`. That call is skipped on those
  bars, so their sources do not enter its window.

  Two [widths that are fixed for the run](#calculated-fixed-arguments) keep
  their own check. For `ta.pivothigh(5 % m, 1)` with `m = input.int(3)`, the
  selection 0 still stops the run.
- **Lengths checked when the call runs.** An int parameter of a chart `ta.*`
  call or `math.sum` that comes from inputs (a length, the `ta.linreg` offset,
  each length of `ta.macd`) is checked when execution reaches the call, not
  before, in two cases:

  - the inputs' defaults put it out of range;
  - the call can be skipped (it is in an `if` or `switch` branch, a `?:` arm,
    or after `and` or `or`), and the inputs' `minval` or `options` do not show
    that it stays at its minimum or more. The compiler does not look through
    `-`, `*` or a sign.

  An input of 0 can therefore turn off `len > 0 ? ta.sma(close, len) : close`,
  also as the default, in a helper or in a library function, and
  `on ? ta.sma(close, len) : na` accepts any `len` while `on` is false. A call
  that is reached with an illegal value raises `InvalidTaLength` on that bar,
  after the preceding effects. A literal or constant out of range is still
  `E0219`, also behind a guard.

  A length that the call reads when it runs is checked only there. Where a call
  keeps the length of the inputs' defaults, an illegal default is `E0219`, also
  behind a guard. `ta.ema`, `ta.rsi` and the other functions with a `simple int`
  length refuse an input held in a variable declared `series int`
  (`series int l = n`, `E0219`), whatever its default is.

  Every other parameter is checked before the first bar. So with
  `len = input.int(20, minval=1)`, a selection above 100000 rejects a run of
  `len <= 100 ? ta.sma(close, len) : close` although no bar makes the call.

  A request for the chart's own symbol follows the same rule: written inside the
  request, read through a name or in a helper, the length is checked when the
  requested call runs. A request for another symbol, or for one that the run works
  out, needs the length before the run. When the defaults give an illegal one there,
  `request.security("MARKET:ACME", "1D", s)` with `s = ta.sma(close, len)` is
  `E0244`, and a call written inside the request,
  `request.security("MARKET:ACME", "1D", ta.sma(close, len))`, is `E0219`.
- **Lengths with `math.max`, `math.min` and `nz`.** An int length written
  with these calls (`math.max(n, 2)`, `math.min(n, 50)`, `nz(n)`), in the call
  itself or through a name or a helper parameter, follows the selected inputs
  as well. An int input always has a value, so `nz(n)` is `n`. This is about calls
  without argument names.

  Most functions, such as `ta.rsi` and `ta.atr`, carry the calculation like any
  other, and so does a request for the chart's own symbol that does not run as a
  program. `ta.highest`, `ta.lowest`, `ta.median`, `ta.mode`, `ta.range` and
  `ta.ema` read the length each time the call runs. `ta.sma`, `ta.vwma` and
  `ta.wma` carry the calculation, but read the length when the call runs if one
  of these is true:

  - the calculation cannot be carried;
  - the inputs' defaults put the length out of range;
  - the length reads a `var` that a later `:=` changes;
  - the call is a `ta.sma` or `ta.vwma` in a `while` condition or in the end bound of a
    `for`;
  - the call can be skipped, and the compiler cannot show from `minval` or
    `options` that the length stays at 1 or more. It does not look through
    `-`, `*` or a sign.

  `ta.change`, `ta.mom` and `ta.roc` also read the length when the call runs
  if one of these is true.

  A length that is read when the call runs is also checked only then, so a
  selection of 0 can turn off `n > 0 ? ta.sma(close, nz(n)) : close`. A carried
  length follows the rule above: with `math.max(n, 1)` in that script,
  a selection above 100000 rejects the run even if no bar makes the call, while
  `n > 0 ? ta.rsi(close, math.min(n, 50)) : close` accepts a selection of 0.
  Without `nz`, `ta.wma` reads a length that uses `math.max` or `math.min` when
  the call runs only if the calculation cannot be carried.

  `nz` is carried only over inputs, constants and their `math.max` or
  `math.min`. A sign, `+`, `-`, `*` or `%` in its argument can overflow or
  divide by zero for another selection. `nz` then gives its replacement, which
  the carried calculation cannot do. The call reads such a length when it runs
  (`ta.rsi(close, nz(n + 1))`), and also one with `nz` in a calculation that
  divides, rounds or casts (`nz(n) / 2`).
- **One hidden slot per call site.** Each syntactic `ta.*` call site owns
  one hidden series slot (`%h0`, `%h1`, ... — the same
  machinery as materialized history): when the site executes, it stores the
  current `source` value into the slot's current-bar cell. `ta.change` reads
  that bar history, and so do `ta.mom` and `ta.roc` where a changing condition
  can skip them (`ta.roc` then uses a second slot for the earlier value).
  Elsewhere those two keep engine state. `ta.sma` separately tracks the slot's non-`na`
  observations. Two identical call sites keep independent state.
- **Not-every-bar execution warns (`W0004`).** A `ta.*` call inside an `if`
  branch should be executed on every bar for consistent results. A skipped
  call adds no SMA observation; `ta.change`, `ta.mom` and `ta.roc` compare
  with the last value the call stored as of `length` bars ago. For conditional SMA coverage see
  [`ta_sma_in_a_branch_warns_and_gap_bars_produce_na_windows`](../crates/pinewasm_vm/src/tests.rs).
  A `ta.*` call inside a **`var` initializer** also warns `W0004`, with
  run-once wording: the call executes when the variable initializes, and
  the variable retains that computed result unless reassigned. Whether the
  initial result is `na` depends on the call's inputs and warmup
  ([`ta_call_in_var_initializer_warns_w0004`](../crates/pinewasm_semantics/src/tests.rs)).
  The built-in variables such as `ta.obv` are not calls and never warn.

### Engine-backed stateful built-ins — `fixnan`, `math.sum`, and the `ta.*` batch

Every other stateful builtin is backed by the **VM-native ta engine**: each
syntactic call site owns a `TaStateId` into the program's `ta_states` table
and lowers to one `CALL_TA` instruction; the VM keeps the per-site state
(ring buffers for windows, scalars for recursive functions) and advances it
**only when the site executes** (see [`runtime.md`](runtime.md) and
[`ir.md`](ir.md)). Shared rules:

Signatures and formulas (nuances not pinned by tests are marked *assumed*):

| Function | Result | Semantics |
|---|---|---|
| `fixnan(source)` | int, float or color | Carries the last present value at this call site, with `na` until one exists. Color values retain fractional transparency. Numeric state uses an f64 cell, so integers beyond the exact f64 range can lose precision. |
| `math.sum(source, length)` | float | Sum of the last `length` non-`na` observations. The sum is `na` until the window fills. A later missing source leaves the sum unchanged. |
| `ta.ema(source, length)` | float | Exponential MA, `alpha = 2 / (length + 1)`; seeds with the sma of the first `length` non-na values (*assumed* seeding). |
| `ta.rma(source, length)` | float | Wilder's smoothing, `alpha = 1 / length`; same seeding. |
| `ta.wma(source, length)` | float | Linearly weighted MA: weights 1 (oldest) .. `length` (newest), denominator `length·(length+1)/2`. Integer lengths may vary by bar, including through library exports and helper parameters. A length with a compile-time value (a literal, a known binding, a [calculated fixed](#calculated-fixed-arguments) int, or a selected `input.int`) keeps the fixed form. Every other `int` length takes the run-time form: a calculation of inputs that the program cannot carry, such as `n / 2`, `math.round(math.sqrt(n))` or `nz(n + 1)`, a ternary or a function result. So the usual Hull average `ta.wma(2 * ta.wma(src, n / 2) - ta.wma(src, n), math.round(math.sqrt(n)))` follows the selected input. In this form the length is read on each execution and must be in 1..=100000 (else `InvalidTaLength` at that bar). Both forms use the most recent `length` present observations. A missing source leaves the window unchanged. The result is `na` until the window fills or if the result is non-finite. Each run-time call site reserves its window before bar 0. The window is sized for the number of bars in the run, up to the largest allowed length: about 0.5 MB of VM memory for 20,000 bars, and about 2.1 MB for more than 65,536 bars. Under the default `max_vm_bytes_per_run` (256 MiB) a run of more than 65,536 bars can hold at most 127 such call sites, and fewer in practice, because the bars and other state count too (for example 122 at 66,000 bars). A script with more fails with `VmMemoryLimitExceeded`. A shorter run can hold more. Chart and standalone WebAssembly run it natively and reserve about 1 MiB for each call site. |
| `ta.vwma(source, length)` | float | `sma(source · volume, length) / sma(volume, length)`, with independent non-`na` observation histories for numerator and denominator. A missing source skips its weighted observation but does not mask an otherwise present volume from the denominator; zero denominator → `na`. Integer lengths may vary by bar or come through user-defined fields; the dynamic form is two run-time averages, which chart and standalone WebAssembly run natively with about 2 MiB reserved for each call. The [independent-history tests](../crates/pinewasm_ta/tests/vwma_independent.rs) cover this rule. |
| `ta.hma(source, length)` | float | Hull MA: `wma(2·wma(source, length/2) − wma(source, length), floor(sqrt(length)))`. The fraction of `length/2` is dropped as well, so a length of 15 averages over 15, 7 and then 3 bars. `length` ≥ 2. Only a present source advances the inner and outer windows. |
| `ta.swma(source)` | float | Symmetric 4-bar weighted MA: `x[3]/6 + 2·x[2]/6 + 2·x[1]/6 + x[0]/6`. |
| `ta.alma(series, length, offset, sigma, floor = false)` | float | Arnaud Legoux MA: `m = offset·(length−1)` when `floor` is false, or `m = floor(offset·(length−1))` when true; `s = length/sigma`; gaussian weights `exp(−(i−m)²/(2s²))` over the window (i = 0 oldest), normalized. Both forms are value-tested. `offset` and `sigma` accept [`simple` numbers](#parameters-read-on-each-call), such as `ta.alma(src, 9, 1.7 / 2, 2 * 3)`. |
| `ta.rsi(source, length)` | float | `100·up/(up+down)` where up/down are `rma`s of the positive/negative parts of the bar-to-bar change. Bounded [0, 100]; all-flat windows (0/0) are `na` (*assumed*). Warm-up: `length` changes, i.e. `length + 1` source values. |
| `ta.atr(length)` | float | `rma` of the true range (`ta.tr(true)` form). No source argument; reads high/low/close directly. |
| `ta.tr(handle_na)` | float | `max(high − low, abs(high − close[1]), abs(low − close[1]))`. Without a previous close (bar 0 or a data hole): `high − low` when `handle_na` is true, `na` when false. |
| `ta.stdev(source, length, biased = true)` | float | Standard deviation from the window's mean. `biased = true` (the default) divides by `length` (population); `false` divides by `length − 1` (sample; `na` for `length` 1). The window counts the last `length` non-`na` observations, and a missing source holds the result. |
| `ta.dev(source, length)` | float | Mean **absolute** deviation from the window's sma. The window counts the last `length` non-`na` observations. |
| `ta.variance(source, length, biased = true)` | float | As `ta.stdev` without the square root. |
| `ta.highest(source = high, length)` / `ta.lowest(source = low, length)` | float | Highest/lowest of the latest `length` non-`na` source values observed where this call ran. Missing values and skipped bars leave earlier observations available. The first result can appear on bar `length - 1`, even with fewer observations. An empty window gives `na`. The one-argument and named-`length` forms read the default high/low series. Runtime integer lengths, including `math.max(nz(n, 0), 1)` and lengths that change on each bar, run in chart and standalone WebAssembly. |
| `ta.highestbars(source = high, length)` / `ta.lowestbars(source = low, length)` | **int** | Offset (≤ 0) of the highest/lowest bar in the window: 0 = current bar, −1 = one bar back, ... The one-argument and named-`length` forms read the default high/low series. The same window and warm-up as `ta.highest` and `ta.lowest` apply. The most recent equal extreme wins. Offsets count chart bars, so a gap can make the distance greater than `length - 1`. |
| `ta.mom(source, length)` | float | `source − source[length]` (endpoints only; middle `na`s do not poison). In code that skips bars, `source[length]` is the last value the call stored as of that bar. |
| `ta.roc(source, length)` | float | `100 · (source − source[length]) / source[length]`; a zero denominator is `na`. In code that skips bars, `source[length]` is the same value as for `ta.mom`. |
| `ta.cum(source)` | float | Running total of every non-na `source` value the site has seen; `na` input yields `na` without touching the total (*assumed*). |
| `ta.crossover(a, b)` / `ta.crossunder(a, b)` | **bool** | True when `a > b` on this bar and `a <= b` on the previous one (crossunder: mirrored). Plain false — never `na` — on the first bar or when any of the four values is `na` (*assumed*). |
| `ta.cross(a, b)` | **bool** | `crossover or crossunder`. |
| `ta.barssince(condition)` | **int** | Bars since the condition was last true (0 on a true bar); `na` until it has ever been true. |
| `ta.valuewhen(condition, source, occurrence)` | float, int, bool, or color, matching `source` | The `source` value captured on the `occurrence`-th most recent bar where `condition` was true (0 = most recent); `na` until enough occurrences exist, or `false` for a bool `source`. A captured `na` source stays `na`. The int path uses an f64 state cell, so integer values above 2^53 are not exact. |
| `ta.linreg(source, length, offset)` | float | Least-squares line over the window (x = 0 oldest .. length−1 newest), evaluated at `x = length − 1 − offset`. A negative `offset` continues the line past the window: -1 is one bar after the newest. `length` 1 has an undefined slope → `na` (*assumed*). |
| `ta.rising(source, length)` / `ta.falling(source, length)` | **bool** | True when the current value is greater/less than **every** one of the previous `length` values (compared with every value in the window, not bar-to-bar monotonicity). The comparison skips missing predecessors. During warm-up or when the current source is missing it returns false. |
| `ta.cci(source, length)` | float | `(source − sma) / (0.015 · dev)` using the newest `length` present prices for both averages. A missing current price or zero mean absolute deviation gives `na`. |
| `ta.cmo(source, length)` | float | `100 · (Σup − Σdown) / (Σup + Σdown)`, where `mom = ta.change(source)`, `up = mom >= 0 ? mom : 0` and `down = mom >= 0 ? 0 : −mom`. Each sum covers the last `length` non-`na` values of its own series, as in `math.sum`. A bar whose own or previous source is `na` has an `na` change. It adds a zero to the gains and nothing to the losses, so the result can change on that bar. The result is `na` until both sums have `length` values, which takes `length + 1` sources without gaps. An all-flat window (0/0) is `na`. |
| `ta.cog(source, length)` | float | Center of gravity: `−Σ source[i]·(i+1) / Σ source[i]` over the newest `length` present prices where i = 0 denotes the newest observation. A zero window sum gives `na`. |
| `ta.correlation(source1, source2, length)` | float | Pearson correlation coefficient over the newest `length` complete pairs. A missing value on either side skips the entire pair (*assumed* alignment). Zero variance on either side is `na`. |
| `ta.median(source, length)` | float | Median of the newest `length` present values. Even lengths average the two middle values (*assumed*). A length that is missing on a bar gives [`na` on that bar](#a-length-that-is-missing-on-a-bar). |
| `ta.mode(source, length)` | float | The most frequent of the newest `length` present values. Frequency ties — including all-distinct windows — resolve to the smallest value. A length that is missing on a bar gives [`na` on that bar](#a-length-that-is-missing-on-a-bar). |
| `ta.percentile_linear_interpolation(source, length, percentage)` | float | Linear interpolation between the two nearest ranks over positions `0 ..= length − 1` (the inclusive method — *assumed*); the result need not be a window member. `percentage` is a [`simple` number](#parameters-read-on-each-call) in 0..=100 (`E0219`). |
| `ta.percentile_nearest_rank(source, length, percentage)` | float | Nearest rank: the smallest window value with at least `percentage`% of the data at or below it — always a window member; percentage 0 selects the smallest value (*assumed*). |
| `ta.percentrank(source, length)` | float | `100 · count(previous length values ≤ current) / length` (warm-up: `length + 1` values). |
| `ta.range(source, length)` | float | Maximum minus minimum of the newest `length` present values. |
| `ta.mfi(source, length)` | float | `100 − 100/(1 + Σup/Σdown)` over per-bar flows `volume · source` gated by the sign of the source's change; an **na** change (the first bar, or right after an `na` source) contributes to **both** flows (a `na` change takes the else branch). The two sums skip missing flow pairs. Reads volume. A zero down-flow pins to 100; 0/0 is `na`. |
| `ta.wpr(length)` | float | Williams %R: `100 · (close − highest(high)) / (highest(high) − lowest(low))` over the window, in [−100, 0] when the bar has its own high and low. Reads high/low/close; no source argument. A flat window is `na`. Missing highs and lows follow the `ta.stoch` rule. A missing `close` gives `na` on its own bar only. |
| `ta.stoch(source, high, low, length)` | float | `100 · (source − lowest(low)) / (highest(high) − lowest(low))` — scalar, three runtime sources; a flat window is `na`. The windows count the last `length` non-`na` highs and the last `length` non-`na` lows separately. The result is `na` until both are full (*assumed*). `ta.highest` and `ta.lowest` can give a value before their windows are full. The formula written with them can therefore start earlier when the first highs or lows are missing, for example with `ta.rsi` as the source. A missing `source` holds the last non-`na` result, and gives `na` if there is none yet. Its bar still adds its high and low to the windows. When the bar's own high or low is missing, the result can leave the range 0 to 100. |
| `ta.sar(start, inc, max)` | float | Wilder's parabolic SAR: `na` on bar 0, trend seeded from the first close-to-close move, acceleration `start` growing by `inc` (capped at `max`) on new extremes, result clamped to the prior two bars' lows/highs, and reversal to the extreme point when price crosses the SAR. Reads high/low/close. `start`/`inc`/`max` accept [`simple` numbers](#parameters-read-on-each-call) and must be **positive** (*assumed*). A data hole is `na` and freezes the recursion (*assumed*). |
| `ta.tsi(source, short_length, long_length)` | float | True strength index in **[−1, 1]** (not scaled by 100): double ema smoothing — long then short — of the bar-to-bar change, divided by the same smoothing of its absolute value; 0/0 (an all-flat history) is `na`. |
| `ta.rci(source, length)` | float | Rank correlation index in [−100, 100]: Spearman's rank correlation between the source and the bar index over the window; tied prices share average ranks (*assumed*). A flat window (zero rank variance) is `na`. |
| `ta.bbw(source, length, mult)` | float | Bollinger Bands width in percent units: `((basis + dev) − (basis − dev)) / basis · 100` with `basis = sma(source, length)`, `dev = mult · stdev(source, length)` (population). The window counts the last `length` non-`na` observations as `ta.bb` does. A zero basis is `na`. The finite [BBW unit test](../crates/pinewasm_compiler/tests/requested_float_comparison_policy.rs) keeps the factor 100; KCW uses ratio units instead. |
| `ta.kcw(source, length, mult, useTrueRange = true)` | float | Keltner Channels width as a ratio: `2·mult·r / basis`, with `basis = ema(source, length)` and `r = ema(span, length)`, where `span` is the true range (the `handle_na = false` form — `na` on bar 0) or `high − low` when `useTrueRange` is `false`. A zero basis is `na`; the result is not multiplied by 100. Existing smoothing and warm-up policies are unchanged. |
| `ta.pivothigh(source = high, leftbars, rightbars)` / `ta.pivotlow(source = low, leftbars, rightbars)` | float | Use the newest `leftbars + rightbars + 1` present observations from this call, with the same warm-up and tie rule as the extrema above. Report the winning source value only if it came from exactly `rightbars` chart bars ago. For example, on every bar `ta.pivothigh(x, 3, 2)` gives `ta.highestbars(x, 6) == -2 ? x[2] : na`. A skipped call adds no observation and still reports `W0004` in a series-controlled `if`. `leftbars` and `rightbars` are `series int`: a width that is not fixed for the run is worked out on every execution, and one that changes from bar to bar decides that bar with its own widths (see [Pivot widths](#pivot-widths)). A float width drops its fraction, so 2.7 is 2. A width outside 0 to 100,000 where the call runs stops the run (`InvalidTaLength`) on that bar, and a width that is `na` [counts as 0](#a-pivot-width-that-is-missing-on-a-bar). A constant outside that range is refused (`E0219`). |

#### Calculated fixed arguments

The numeric parameters of the engine functions and pivot widths accept, besides
a literal or a direct input, an expression whose value is fixed at compile time.
A flag takes a constant bool.
A call [reads every other `simple` value when it runs](#parameters-read-on-each-call).
A pivot has [its own rules](#pivot-widths). The `num` of a
`max_bars_back(var, num)` call accepts the same expressions, so
`max_bars_back(close, 1201 / 2)` requests 600 bars; it must still be
`const`, so a value calculated from an input variable is `E0206` there. It is
built only from:

- number literals;
- variables initialized with such an expression, including an explicitly
  `simple` number. For example, `simple float k = 0.85` can supply the ALMA
  offset directly or as `k / 2`. The variable keeps its `simple` qualifier.
  A reassignment invalidates the known value and a persistent read cannot
  rely on the initializer if another execution can have changed it.
- function parameters bound to such values. An int bound to a `float`
  parameter is converted to float first, as at run time;
- variables that hold an `input.int`, `input.float` or `input.price` value;
- `+ - * / %` and unary `-`;
- the built-ins `int`, `float`, `math.floor`, `math.ceil`, `math.round`
  (one argument), `math.min`, `math.max`, `math.abs` and `math.sqrt`, called
  without argument names;
- in an int length, `nz` together with `+ - * %`, signs, `math.min` and
  `math.max` only, also without argument names.

The compiler computes the value as the program would at run time and uses
the result as if it were written as a literal: `int / int` keeps its
fraction unless the division is exact, int arithmetic is checked, and
rounding is half away from zero. A value the program would compute as `na`
(division by zero, an int overflow, a rounded value outside the int range)
is `E0219`, and so is a length that is not an int expression
(`ta.wma(src, n * 0.5)`), except for a pivot width. If only the inputs' defaults
give `na` (`20 / n` with a default of 0), the call reads the length when it runs.
A length reads the whole part of a kept fraction.
The usual range checks apply to the result.

Calls to user, library or method functions are never folded, even when
they return a constant, because they can have side effects. The call reads their
result when it runs. Neither are
`input.*` calls written inside the expression, ternaries, `series` values,
tuple elements, and variables reassigned with `:=` or a compound operator,
in any branch or loop. When a `var` can change after the call, a function
that supports a run-time length reads the current length on each execution,
even through a `series int` parameter. For example, if a helper calls
`ta.wma(close, n)` before `n` changes from 3 to 6 on bar 9, it uses 6 on
bar 10. Pivot widths follow the same rule. A fixed argument, such as the
length of `ta.ema`, `ta.rsi` or `ta.stdev`, can instead produce `E0252`.
An int length calculated from input variables with only
`+`, `-`, `*`, `%`, signs, `math.max`, `math.min` and `nz` follows the
selected inputs (see the `ta.*` length rules in
[The `ta` namespace](#the-ta-namespace--stateful-built-in-functions)). The call
reads any other length calculated from an input variable, such as `n / 2` or a
rounded length, when it runs.

`ta.wma`, `ta.mom` and `ta.roc` also take an `int` length outside the fold that
changes between bars. They read each `int` length with no compile-time value (a call, an `input.*` call
written inside the expression, a ternary, a `series` or reassigned value, a tuple
element) on each execution, in their run-time form. A calculation of inputs that
the program cannot carry, such as `n / 2`, takes that form too. A calculation of
constants never does, and one that folds to `na` or out of range is `E0219`. A length
that uses `nz` can take the run-time form as well, by the `ta.*` length rules.

##### Pivot widths

`ta.pivothigh` and `ta.pivotlow` take widths that change between bars too. A call keeps the fixed form, which every engine runs, when both widths
are fixed for the run. Otherwise both widths are read on each execution and
decided by the rule of the fixed form.

Reading the widths on each execution has a price:

- Only the interpreter does it. Native and linked chart modules refuse such a pivot
  in the chart's own code, and `compileProgramToWasm` returns a module that calls
  the interpreter instead. They accept one in a requested expression, because their
  host [runs that expression](runtime.md#requested-expressions-that-run-as-programs).
  Standalone modules refuse both, unless their signal slice removes the pivot or
  the request because no signal depends on it. The slice of a strategy also keeps
  what its plots read, so a plotted pivot refuses the module. An indicator-type
  module has no signal slice (see [`aot.md`](aot.md)).
- Each call stores values and their bar indices in a ring sized for the run,
  up to 262,144 entries. With the live rollback copy, a full ring costs
  8 MiB on a 64-bit host and 6 MiB in Wasm. The fixed form reserves one
  value and one index per entry in its declared window.

A width is fixed for the run when it has a compile-time value and no `:=` can
change a variable that it comes from, directly or through other names and
function parameters:

- a `:=` above the call always can, even if it never runs;
- a `:=` of a `var` or `varip` variable below the call can, because the variable
  keeps its value for the next bar;
- a `:=` of any other variable below the call cannot, because the variable is
  declared again first. A call written in the condition of a `while` is different,
  because every check reads the variable again;
- a `:=` below the call that never runs cannot. The compiler sees that where a
  condition around it is a constant that keeps it from running: a literal, a
  variable or parameter to which every assignment that can run gives the same
  literal, or a comparison, `not`, `and`, `or` or `?:` of those. So a helper
  `f(bool go)` that changes the variable after the call, under `if go`, keeps the
  fixed form where it is called as `f(false)`.

Behind any other condition, the `:=` counts even if it never runs, and the width
is read on each execution. The compiler does not follow the order of the
statements for this, so that is also so when a guard is set and reset, or when a
`once` block, the initializer of a `var` or a loop sets it. Other examples are a
guard that takes arithmetic, a function, an input, the field of an object, an
element of a collection, a chart value such as `timeframe.isseconds` or an
earlier bar. A `:=` that gives the variable the value it already has counts too.

A pivot whose widths are read on each execution is `E0222` in the end of a `for`, also in
a function there
([`a_pivot_that_reads_its_widths_is_refused_in_the_end_of_a_for`](../crates/pinewasm_compiler/tests/pivot_widths.rs)),
and so is one with [a float as a width](#statements-and-scoping).
A fixed pivot can run once before the loop. If the loop can change its
source or widths, the call in the end is refused
([`a_pivot_width_or_source_changed_by_the_loop_is_refused`](../crates/pinewasm_compiler/tests/pivot_widths.rs)).
In a `while` condition, and in a function that it calls, a pivot follows [the rules of the
other `ta.*` calls](#statements-and-scoping).

A fixed width that is calculated from an input follows the selected input if the
program can carry the calculation (`+`, `-`, `*`, `%`, signs, `math.max`,
`math.min`, and `nz` of an input). Any other one, such as `n / 2` or
`nz(n + 1)`, keeps the value the input defaults give (`W0010`), or is `E0219`
where that value is illegal. A constant outside 0 to 100,000, `nz(-1)` included,
is `E0219`.
An input width beside a width read on each execution is read the same way, so a
selected value out of range stops the run on the first bar the call runs.

A float width drops its fraction, like `int(...)` of it, whether it is a
literal, a name, an input or worked out on each execution. A name that holds an
`input.float` keeps the whole part of its default (`W0010`), as `int(...)` of it
does. A width that is neither an int nor a float is `E0219`, and so is a
calculation of numbers that has no value, such as `1 / 0`.

The literal `na` as the argument is `E0220`, because it has no type there. A
variable, a parameter or a cast that gives `na` is read where the call runs, so a
width can be optional: with
`f(int len = na) => na(len) ? ta.pivothigh(close, 5, 5) : ta.pivothigh(close, len, len)`,
the call `f()` finds the pivots of 5 bars on each side. In a call that runs with
`na`, the width [counts as 0](#a-pivot-width-that-is-missing-on-a-bar).

Tests: [`ta_calculated_fixed_arguments.rs`](../crates/pinewasm_compiler/tests/ta_calculated_fixed_arguments.rs),
[`calculated_fixed_arguments`](../crates/pinewasm_semantics/src/tests.rs),
[`calculated_fixed_ta_arguments_run_natively`](../crates/pinewasm_aot/tests/differential.rs),
[`a_pivot_width_follows_a_change_behind_every_guard`](../crates/pinewasm_compiler/tests/pivot_widths.rs),
[`a_later_write_of_a_variable_without_var_does_not_reach_the_width`](../crates/pinewasm_compiler/tests/pivot_widths.rs),
[`a_pivot_width_whose_variable_no_write_changes_keeps_the_pivot_state`](../crates/pinewasm_semantics/src/tests.rs),
[`a_float_pivot_width_drops_its_fraction`](../crates/pinewasm_semantics/src/tests.rs),
[`a_width_that_the_caller_leaves_out_is_not_read`](../crates/pinewasm_compiler/tests/pivot_widths.rs).

#### Parameters read on each call

The numbers and flags of these functions take every value up to this
qualifier. It is the one that the [Pine reference](https://www.tradingview.com/pine-script-reference/v6/) gives them, except that
the reference also lets some of the lengths change between bars:

| Parameter | Qualifier | Values a call accepts | `na` |
|---|---|---|---|
| `length` of `ta.rma`, `ta.rsi`, `ta.atr`, `ta.kc` and `ta.kcw`, `atrPeriod` of `ta.supertrend`, both lengths of `ta.tsi` and `ta.dmi`, and the three of `ta.macd` | `simple int` | 1 to 100,000 | stops the run |
| `length` of `ta.hma` | `simple int` | 2 to 100,000 | stops the run |
| `length` of `math.sum`, `ta.alma`, `ta.bb`, `ta.bbw`, `ta.cci`, `ta.cmo`, `ta.cog`, `ta.correlation`, `ta.dev`, `ta.falling`, `ta.highestbars`, `ta.linreg`, `ta.lowestbars`, `ta.mfi`, `ta.percentile_linear_interpolation`, `ta.percentile_nearest_rank`, `ta.percentrank`, `ta.rci`, `ta.rising`, `ta.stdev`, `ta.stoch`, `ta.variance` and `ta.wpr` | `simple int` here | 1 to 100,000 | stops the run |
| `length` of `ta.mom` and `ta.roc` | `series int` | 1 to 100,000 | stops the run |
| `occurrence` of `ta.valuewhen` | `simple int` | 0 to 100,000 | stops the run |
| `mult` of `ta.bb`, `ta.bbw`, `ta.kc` and `ta.kcw` | `simple` | any number | the bands or the width are `na`; the middle line is not affected |
| `factor` of `ta.supertrend` | `series` | any number | both results are `na` on that bar |
| `offset` of `ta.alma` | `simple` | any number | the result is `na` |
| `sigma` of `ta.alma` | `simple` | above 0 | stops the run |
| `start`, `inc` and `max` of `ta.sar` | `simple` | above 0 (*assumed*) | stops the run |
| `percentage` of `ta.percentile_linear_interpolation` and `ta.percentile_nearest_rank` | `simple` | 0 to 100 | stops the run |
| `offset` of `ta.linreg` | `simple int` | -100,000 to 100,000 (the limits are *assumed*) | stops the run |
| `biased` of `ta.stdev` and `ta.variance` | `series bool` | any bool | a bool is never `na` |
| `useTrueRange` of `ta.kc` and `ta.kcw`, `floor` of `ta.alma` and `handle_na` of `ta.tr` | `simple bool` | any bool | a bool is never `na` |

A literal, a value that the compiler can calculate from constants and an
unchanged numeric input keep the fixed form of the call. The call reads any
other value, and a flag from an input, each time it runs. An int that is calculated from inputs with `+`, `-`, `*`,
`%`, signs, `math.max`, `math.min` and `nz` keeps the fixed form too, if the
program can carry the calculation. So `ta.rsi(close, input.int(14) / 2)` and
`ta.bb(close, 20, input.float(2.0) * 1.5)` follow the
selected input, `ta.bb(close, 20, float(timeframe.multiplier) / 30.0)` uses the
chart of the run, and `ta.supertrend(close > open ? 2 : 3, 10)` uses the factor
of the bar. `ta.variance(close, 5, close > open)` divides by 5 on a bar that
rises and by 4 on any other bar. The window is the same for both. A `series` value for a `simple` parameter is `E0219`, and so is a
value that the compiler can calculate from constants, such as `-0.5 * 2`, if it
is out of range. The compiler does not calculate every constant. A call such as
`math.log(0.0)`, a ternary, a function result or an `int` variable that holds
`na` is read when the `ta` call runs, so the rules below apply to it. A `simple` parameter whose variable can change between bars
is `E0219` or `E0252`.

A value that is out of range where the call runs stops the run on that bar
(`InvalidTaLength`), as a run-time length does. A call that does not run reads
nothing. A direct input that is out of range still rejects the run before its
first bar, except for the offset of a `ta.linreg` call that the run can skip.

The reference does not say what a missing value does. These points are
*assumed*: a missing multiplier, factor or `ta.alma` offset makes the results
that are calculated from it `na`, and a missing value of any other parameter
stops the run. On a bar without a factor, `ta.supertrend` keeps its bands for
the next bar, as on a bar without prices, and its average true range takes the
bar in.

An int parameter uses the whole part of an int that keeps a fraction. A float,
such as `n * 0.5`, is `E0219` for it.

A length or an `occurrence` that sizes the values that a call keeps is read when
the call first runs. The call then allocates a window of that size, so memory and
instructions follow the real length. The functions in the first row of the table
keep no window.

`ta.wma`, `ta.mom` and `ta.roc` do not use such a window. They read every length
that the program cannot carry in their
[run-time window](#the-ta-namespace--stateful-built-in-functions), which also
takes a length that changes between bars. It is reserved before the first bar
and is as long as the run, up to 100,000 bars. All compiled modules run it.

One limit is left. A request for
another symbol, and some requests in loops, keep the length that the inputs'
defaults give, with `W0010` (see
[The `ta` namespace](#the-ta-namespace--stateful-built-in-functions)).

Native, linked chart and standalone modules read these parameters in their own
code, except a length or an `occurrence` that sizes a window. For a call with
one of those, `compileProgramToWasm` returns a module that runs the script in the
interpreter, and a standalone module is refused. A native module hands the run to the interpreter where a value is out of range,
and also where the `ta.supertrend` factor is `na`. A standalone module has no
interpreter, so it fails that evaluation. Programs that read a length or an
`occurrence` this way need runtime ABI 9, and those that read only other
parameters need 8. The run-time windows need neither
(see [`ir.md`](ir.md)).

Tests: [`runtime_ta_lengths.rs`](../crates/pinewasm_compiler/tests/runtime_ta_lengths.rs),
[`runtime_ta_parameters.rs`](../crates/pinewasm_compiler/tests/runtime_ta_parameters.rs),
[`runtime_ta_lengths_match_the_interpreter`](../crates/pinewasm_aot/tests/chart_wasm.rs),
[`a_window_sized_on_call_uses_hosted_wasm`](../crates/pinewasm_aot/tests/differential.rs),
[`a_calculated_length_uses_the_native_run_time_window`](../crates/pinewasm_aot/tests/differential.rs),
[`calculated_window_lengths_match_the_interpreter`](../crates/pinewasm_aot/tests/chart_wasm.rs),
[`run_time_windows_follow_each_evaluation`](../crates/pinewasm_aot/tests/standalone_wasm.rs),
[`runtime_ta_parameters_match_the_interpreter`](../crates/pinewasm_aot/tests/chart_wasm.rs),
[`runtime_ta_parameters_follow_each_evaluation`](../crates/pinewasm_aot/tests/standalone_wasm.rs).

#### Variable-style stateful built-ins — `ta.obv`, `ta.vwap`, and friends

Nine `ta.*` built-in **variables** are implemented as engine
functions with **empty signatures**: they read market data directly, like
`ta.atr`, and pop no operands, except `ta.vwap`, which pops its source and its
daily start. They are referenced as **bare names**
— `plot(ta.obv)`, no parentheses. Passing arguments is `E0204`.

A variable has one value on every bar, wherever the script reads it. The manual
says that variables which [store data from calculations that update from bar to
bar](https://www.tradingview.com/pine-script-docs/language/type-system/#series),
such as `ta.vwap` and `ta.pvi`, always hold `series` values. So
`close > open and close > ta.vwap` compares with the average over every bar, not
only over the bars on which `close > open`. The same holds in an `if` or `switch`
branch, an arm of `?:`, a `once` block, a loop, and a function that is not called on
every bar (*assumed*, because the manual does not speak of local blocks).
`ta.obv[1]` is the value one bar ago there too. None of these places gives `W0004`,
`W0008` or `E0222` for a variable. A `var` takes the value of the bar on which it is
initialized. In a requested expression, the value is that of the requested bars.

A mention that runs on every bar, or that only an input or a chart property turns
off, calculates the variable where it stands. All other mentions, including those in a
loop or a `once` block, share one calculation per bar, ahead of the script's own code.
A call with parentheses, such as `ta.tr(false)` or `ta.ema(close, 9)`, keeps its own state, which advances only when
the call runs. A program that was compiled before this rule keeps one state for each
mention until the script is compiled again.

Pinned by
[`a_variable_has_its_value_in_code_that_skips_bars`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`a_lazy_condition_reads_the_value_of_the_bar`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`history_goes_back_by_bars_in_code_that_skips_bars`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`history_in_a_var_initializer_counts_back_from_its_bar`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`a_flag_that_turns_on_later_does_not_start_the_count`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`a_requested_expression_reads_the_value_of_the_requested_bar`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`a_library_reads_the_value_of_the_bar`](../crates/pinewasm_compiler/tests/bar_variables.rs),
[`ta_variables_in_skipped_code_follow_every_live_tick`](../crates/pinewasm_vm/src/tests.rs)
and
[`ta_variables_in_skipped_code_keep_their_values_in_vm_and_wasm`](../crates/pinewasm_aot/tests/differential.rs).

Formulas:

| Name | Semantics |
|---|---|
| `ta.obv` | `cum(sign(change(close)) · volume)`. The bar-0 change is `na`, so bar 0 is `na` (the `ta.cum` rule: `na` terms skip the total). |
| `ta.accdist` | `cum(clv · volume)` with `clv = (2·close − low − high)/(high − low)`; a flat bar (`high == low`) contributes 0 (*assumed*). Starts at the first bar's term, so bar 0 is a value, not `na`. |
| `ta.nvi` / `ta.pvi` | Negative/positive volume index. Starts at 1.0; on a volume **decrease** (nvi) / **increase** (pvi) the value applies the close's rate of change (`value += (close − close[1])/close[1] · value`); zero or `na` closes carry the value unchanged, and an `na` previous volume compares as 0. Never `na`. |
| `ta.pvt` | `cum(change(close)/close[1] · volume)`; the bar-0 term is `na` (skipped). |
| `ta.wad` | Williams accumulation/distribution: `cum(gain)` with `gain = close − min(low, close[1])` on up bars, `close − max(high, close[1])` on down bars, else 0 — and 0 when the change is `na`, so bar 0 is 0.0, not `na`. |
| `ta.wvad` | `(close − open)/(high − low) · volume`, **per bar** (not cumulative); a flat bar is `na`. |
| `ta.iii` | `(2·close − high − low)/((high − low) · volume)`, per bar; a flat bar or zero volume is `na`. |
| `ta.vwap` | Volume-weighted average price of `hlc3` since the start of the day. It starts again on the first bar of each day (*assumed*, from the daily anchor of the function), and on a chart of a day or longer it is `hlc3`. It has a value from the first bar on, also when the data starts in the middle of a day (*assumed*). A bar with a missing price or volume is `na` and leaves the sums untouched (*assumed*). While the day has no volume the result is `na`. See [the VWAP variable](#the-vwap-variable) for the days and for the function `ta.vwap(source[, anchor[, stdev_mult]])`. |

The `ta.tr` **variable** form (equivalent to `ta.tr(false)`) is supported: a
bare `ta.tr` reference desugars to a `ta.tr(false)` call (the `handle_na =
false` argument is synthesized), so it has the formula of the explicit function
form. It follows the rules for variables above.

#### Tuple-returning `ta.*` functions

Six engine-backed call forms return a **tuple** of `series float` values for a
destructuring declaration (`[a, b, ...] = f(...)`; see [Tuples](#tuples) for the
other places such a call may stand). `ta.macd`/`ta.bb`/`ta.kc`/`ta.dmi` and the three-argument
`ta.vwap(source, anchor, stdev_mult)` overload are 3-tuples;
`ta.supertrend` is a 2-tuple.
Each is a normal engine call site (one `CALL_TA`, one `ta_states` entry, its
own per-call-site state); the only difference is that its `CALL_TA` pushes
`engine_result_arity()` values instead of one (see [`ir.md`](ir.md)). The
const arguments follow the same `1..=100000` window-length rule as every other
engine function. They are fixed or
[read when the call runs](#parameters-read-on-each-call). Nuances not pinned by tests are marked *assumed*; each is verified by an identity
or a hand-computed trace against an already-tested primitive.

| Function | Returns | Semantics |
|---|---|---|
| `ta.macd(source, fast_length, slow_length, signal_length)` | `[macdLine, signalLine, histLine]` | `macdLine = ema(source, fast) − ema(source, slow)`; `signalLine = ema(macdLine, signal)`; `histLine = macdLine − signalLine`. Each line is `na` until its constituent emas warm up (the signal is warmer than the macd line, and the histogram warmer still). Verified: `macdLine == ta.ema(fast) − ta.ema(slow)` and `histLine == macdLine − signalLine` elementwise. |
| `ta.bb(source, length, mult)` | `[middle, upper, lower]` | Bollinger Bands: `dev = mult · stdev(source, length)` (population — the `ta.stdev` default); `upper = middle + dev`, `lower = middle − dev`. The bands use the last `length` non-`na` sources, with `na` until that many exist. A missing source keeps a complete window intact. `middle == ta.sma` and `upper == middle + mult·ta.stdev` hold with and without gaps in the source. |
| `ta.kc(source, length, mult, useTrueRange = true)` | `[middle, upper, lower]` | Keltner Channels: `middle = ema(source, length)`; `range = ema(span, length)` where `span` is the true range (the `handle_na = false` form — `na` on bar 0) or `high − low` when `useTrueRange` is `false`; `upper = middle + range·mult`, `lower = middle − range·mult`. Verified: `middle == ta.ema` and the bands are symmetric about the middle. |
| `ta.dmi(di_length, adx_smoothing)` | `[+DI, −DI, ADX]` | Wilder's directional movement index (reads high/low/close; no source operand). `+DM`/`−DM` and the true range are `rma`-smoothed over `di_length`; `+DI = 100·rma(+DM)/rma(TR)`, `−DI` mirrored; `DX = 100·|+DI − −DI|/(+DI + −DI)`; `ADX = rma(DX, adx_smoothing)`. All three are in `[0, 100]`; `na` during warm-up (*assumed* seeding, shared with `ta.rma`/`ta.atr`). |
| `ta.supertrend(factor, atr_period)` | `[supertrend, direction]` | SuperTrend trailing stop (reads high/low/close; no source operand). `atr = ta.atr(atr_period)`, `src = hl2`; `upperBasic = src + factor·atr`, `lowerBasic = src − factor·atr`; the final bands lock to the prior band unless the basic pierces it or `close[1]` crosses it (prev bands seeded to the current basic on the first valid bar). `direction` is **−1 in an uptrend, +1 in a downtrend** (`+1` on the first valid bar — *assumed*); `supertrend = direction == −1 ? lowerBand : upperBand`. `na` until the ATR seeds. Verified by a hand-computed rally-then-crash trace pinning both directions and both reversals. |

The [VWAP function](https://www.tradingview.com/pine-script-reference/v6/#fun_ta.vwap)
takes a numeric source. With no anchor, `ta.vwap(source)` uses the same daily
reset as `ta.vwap(source, timeframe.change("1D"))`. With an explicit
`series bool` anchor, each true pulse starts a new segment including that bar.
Both forms produce `na` until the first pulse. PineWASM's `timeframe.change`
is false on its first execution, so the default skips the initial day
(*assumed* for that day). The
daily buckets follow the chart or requested context and inherit the
[session and timeframe constraints](runtime.md#exchange-time-zones-and-sessions).
Hosts without timestamps get synthetic daily bars.

Supplying `stdev_mult` selects a three-result tuple, including when the anchor
is skipped by name. For example, `[v, u, l] = ta.vwap(close, stdev_mult=2)`
uses the daily reset. The upper and lower bands are `v ± stdev_mult * dev`,
where `dev` is the volume-weighted population standard deviation since the
latest reset.

#### The VWAP variable

The variable `ta.vwap` starts again on the bars where `timeframe.change("1D")`
is true, and also on the first bar of the data. So it has values on the
first day, where `ta.vwap(hlc3)` is still `na`. From the second day on
the two are equal.

It needs the exchange's days, as the function does without an anchor. Where
PineWASM cannot tell the day of an intraday bar, such as in a session that opens
the evening before and has no `tradingDay` lane, the run stops. The message
begins with `time("1D")`, which the daily start reads, and says that PineWASM
"does not group these bars into 1D buckets". A `tradingDay` lane settles the day.
A [standalone module](browser.md) has no such lane, so it cannot run the variable
on that feed. A chart module asks the interpreter host for the day, as it does for
`timeframe.change`. On a chart whose timeframe the host leaves out, and on a tick chart,
each bar counts as a day.

The average needs the day of every bar, also where the script reads it only on
some bars. So on a feed whose day is not settled, a script stops even if the branch
that reads `ta.vwap` never runs. An input that is off prevents this only where it
alone decides, as in `show and close > ta.vwap`. In
`show and close > open and close > ta.vwap` the average is calculated whatever `show`
is. The same holds in a loop or a `once` block that `show` controls, and in the
conditions of `while` and `once` and the end of a `for`. Supply a `tradingDay` lane,
or take the variable out of the script
([`ta_vwap_in_skipped_code_needs_a_settled_day`](../crates/pinewasm_compiler/tests/bar_variables.rs)).

A program compiled before the variable had a daily start keeps its sum over all
bars, and one compiled before `ta.vwap(source)` had a daily anchor does too.
Compile the script again to get the daily form.

Pinned by
[`ta_vwap_variable_restarts_each_day_and_starts_on_the_first_bar`](../crates/pinewasm_vm/src/tests.rs),
[`ta_vwap_variable_follows_the_trading_day_of_the_session`](../crates/pinewasm_vm/src/tests.rs),
[`a_while_condition_counts_each_bar_of_ta_vwap_once`](../crates/pinewasm_compiler/tests/while_condition.rs),
[`a_saved_program_keeps_its_form_of_the_ta_vwap_variable`](../crates/pinewasm_compiler/tests/prepared_program.rs)
and
[`the_ta_vwap_variable_stops_where_the_day_is_not_settled`](../crates/pinewasm_aot/tests/standalone_wasm_chart_time.rs).

### Pure built-in functions — `na`, `nz`, and the `math.*` namespace

Pure builtins are stateless: same arguments in, same value out, no hidden
slots, no bar-to-bar memory (so they never warn `W0004`). Each one is a
data-driven registry entry plus a single VM dispatch arm behind the one
`CALL_PURE` opcode (see [`ir.md`](ir.md)). Shared rules:

- **Numeric parameters accept `int` or `float`.** Float-only functions
  coerce int arguments with an explicit `IntToFloat`; the int-preserving
  functions are called out below. Non-numeric arguments are `E0205`.
- **na propagation.** Most functions yield `na` when any argument is
  `na`. `na()` and `nz()` inspect or replace it, `bool()` gives `false`, and
  [`runtime.md`](runtime.md#pure-builtins-and-na) lists the other exceptions.
- **Domain edges are `na`, not errors.** `math.sqrt(-1)`, `math.log(0)`,
  `math.asin(2)`, float overflow, and int-range overflow
  (`math.abs` of the most negative int, `math.floor` of a huge float)
  all produce `na` via the usual non-finite → `na` normalization.
- **Arity.** Wrong argument counts are `E0204`; `math.min`/`math.max`/
  `math.avg` are variadic and accept 2 to 10 arguments.
- **Result qualifier** is the join of the argument qualifiers
  (`math.random` is always `series`: it differs per execution).

Signatures (nuances not pinned by tests are marked *assumed*):

| Function | Result | Notes |
|---|---|---|
| `na(value)` | `bool` | Returns true for unavailable values and empty strings. `bool`, `plot` and `hline` operands are rejected (`E0205`). |
| `nz(source)` | source's type | `na` replaced by the default of the type: `0`, `0.0`, or fully transparent black for a color. `source` must be int, float, or color (`E0205`). |
| `nz(source, replacement)` | source's type | `na` replaced by `replacement`, which must match the source's type — mixed int/float widens both to float; any other mix is `E0221`. |
| `math.abs(x)` | int → int, float → float | Checked: `math.abs` of the most negative int is `na`. |
| `math.sign(x)` | int or float → float | −1.0, 0.0 or 1.0. Use `int(math.sign(x))` for an integer result. Previously compiled calls keep their original type. |
| `math.sqrt(x)` | float | `x < 0` → `na`. |
| `math.pow(base, exponent)` | float | Overflow → `na`. |
| `math.exp(x)` | float | |
| `math.log(x)` | float | **Natural** (base-e) logarithm; `x ≤ 0` → `na`. |
| `math.log10(x)` | float | `x ≤ 0` → `na`. Correctly rounded. |
| `math.sin(x)` / `math.cos(x)` / `math.tan(x)` | float | Radians. |
| `math.asin(x)` / `math.acos(x)` | float | Outside [−1, 1] → `na`. |
| `math.atan(x)` | float | |
| `math.floor(x)` / `math.ceil(x)` | int | Identity on int input; a float outside the i64 range → `na`. |
| `math.round(x)` | int | Rounds **half away from zero**; identity on int input; outside the i64 range → `na`. |
| `math.round(x, precision)` | float | Rounded to `precision` decimal digits (half away from zero). `precision` is an int (`E0205` if float). A statically known value outside `[0, 100]` is `E0248`; a runtime-computed value is clamped into that range, so a negative runtime value rounds to 0 digits. |
| `math.min(v0, v1, ...)` / `math.max(v0, v1, ...)` | int when **all** args are int, else float | 2–10 arguments; any `na` argument → `na`. |
| `math.avg(v0, v1, ...)` | float | 2–10 arguments. |
| `math.todegrees(x)` / `math.toradians(x)` | float | |
| `math.random(min = 0, max = 1, seed?)` | float | Uniform in `[min, max)` (*assumed*: the bound's openness is not pinned by tests), drawn from the VM's deterministic per-run PRNG. `seed` must be an int. A call without it uses the app's `randomSeed` run option, or a fixed built-in seed — see [`runtime.md`](runtime.md#mathrandom-determinism) for the determinism contract. |
| `math.round_to_mintick(x)` | float | Rounds to the nearest multiple of the market data's `mintick` (default 0.01; see [`runtime.md`](runtime.md) and [`browser.md`](browser.md)). |

`math.sum(source, length)` is **windowed state**, not a pure function; it
is implemented by the ta engine (see
[the engine-backed builtins](#engine-backed-stateful-built-ins--fixnan-mathsum-and-the-ta-batch)),
as is the stateful `fixnan`.

#### Type-cast functions

The scalar type casts are pure builtins over the one `CALL_PURE` opcode
(the keyword casts `int`/`float`/`bool`/`string` parse as call expressions
when immediately followed by `(`; `color` is an ordinary identifier). Verified
by tests:

| Cast | Result | Notes |
|---|---|---|
| `int(x)` | int | Truncates a float **toward zero** (`int(3.7)==3`, `int(-3.7)==-3`); an int passes through; `na → na`. |
| `float(x)` | float | Widens an int (`float(5)==5.0`); `na → na`. |
| `bool(x)` | bool | `false` when `x` is `na`, `false`, or a numeric `0`; `true` otherwise. **Not** na-propagating (a bare `na` operand adopts `bool`). |
| `string(x)` | string | Preserves a string's value and qualifier, including an unavailable string. Literal `string(na)` yields `""`. Numeric and Boolean arguments use `str.tostring` formatting. |
| `color(x)` | color | Identity on a color; `na → na`; a non-color is `E0205`. |

The **drawing casts** `line(x)`/`label(x)`/`box(x)`/`table(x)`/`linefill(x)`
cast `na` or a matching drawing object to that object type. They are
compile-time-checked identities (the object is a heap reference already tagged
with its type, so the cast returns `x` unchanged and emits no runtime op); a
wrong operand type is `E0205`. `polyline`/`chart.point` have no cast
function.

#### `weekofyear`

`weekofyear` exists in both forms. The **variable** is the ISO 8601 week-of-year
(1..=53) of the bar's open time in the exchange timezone — a `BuiltinSeries`
like `month`/`dayofweek`. The **function** `weekofyear(time, timezone?)`
decomposes an arbitrary UNIX-ms `time` (default timezone `syminfo.timezone`) to
its ISO week via a `CALL_PURE`. The ISO week is computed by pure integer date
math (the week belongs to the year containing its Thursday). Both forms yield
`na` for the few dates at the start of the i64 millisecond range (on or before
-292275055-05-16) whose ISO Thursday has no i64 epoch-ms representation.

### Namespaced constants

The `math.*` constants resolve like builtin series but produce compile-time
`const float` values (using one where a series is required works
anywhere a float constant would; `math.pi[1]` is `E0209` — constants
have no history):

| Name | Value |
|---|---|
| `math.pi` | π (the exact IEEE-754 double, 3.141592653589793) |
| `math.e` | e (2.718281828459045) |
| `math.phi` | the golden ratio (1 + √5)/2 (≈ 1.618033988749895) |
| `math.rphi` | the golden-ratio conjugate (√5 − 1)/2 (≈ 0.618033988749895) |

The three `text.format_*` constants have the `const text_format` type,
not `string`. Addition unions the bold and italic flags; `format_none` is the
identity, and union is commutative and idempotent. Label, box, and table-cell
constructors/setters consume these values. Ordinary strings, `na`,
string conversions, and history are rejected for this domain. A choice of a
format needs every branch: an `if` without `else` and a `switch` without a
default arm are `E0220`, as the
[migration guide](https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/)
says of unique types. Inside a tuple a missing branch is still accepted and
gives `na`, which a host receives as `null`. `text_format` is
not an explicit type-annotation keyword. See the [focused contract tests](../crates/pinewasm_compiler/tests/v6_text_format_contracts.rs)
and local regression tests.

#### Constants with their own types

The `plot.style_*` constants have the `const plot_style` type and the
`hline.style_*` constants the `const hline_style` type. As the Pine manual says of
[unique types](https://www.tradingview.com/pine-script-docs/language/type-system/#types),
only the parameter they are made for takes them: `style` of `plot()` and
`linestyle` of `hline()`. There, a string (`style = "plot.style_line"`), a number
or a constant of another family is `E0205`. A script can keep a style in an
untyped variable or parameter, choose one with `?:`, `if` or `switch`, and compare two
of one family with `==` and `!=`. A style is not a string:
`string s = plot.style_line` is `E0226`, and string functions, inputs, arrays,
fields and `request.*` symbols refuse it. The names `plot_style` and
`hline_style` cannot be written as a type. A host still receives the names of
the constants.

`na` cannot stand for a style or a display set, and a choice of one needs every branch
([migration guide](https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/)):
`style = na`, an `na` branch, an `if` without `else` and a `switch` without a default
arm are `E0220`. The last statement of a function is its value, also where a script calls
the function as a statement and does not use it. So a function that ends in an `if`
without `else` around a style is refused, although the same `if` at the top level of the
script is accepted. See the
[focused tests](../crates/pinewasm_compiler/tests/v6_output_style_types.rs).

Four points are assumptions, because the manual does not settle them:

- `hline.style_*` follows what the manual says about `plot.style_*`. It does not
  name the type.
- History on a style (`s[1]`) is `E0209`, because the bars before the first one would
  have to give `na`, and `na(s)` is `E0205`. Both stay available on a display set.
- `plot.linestyle_*` constants stay strings. They are `E0205` as an `hline`
  style, and `hline.style_*` is `E0205` as `linestyle` of `plot()`.
- `str.length()` still takes a style, for older scripts that measure the member
  names.

There are seven `display.*` constants. A display value is a set of
destinations: the pane, the price scale, the status line, the Data Window and
the screener. `display.all` holds all five destinations, and
`display.none` holds none. `display.all` and `display.none` have the
`const plot_simple_display` type. The other five constants have the
`const plot_display` type. Neither type is `string`. A `plot_simple_display`
value is accepted wherever a `plot_display` value is. `+` is set union and `-`
is set difference, so `display.all - display.status_line` is the pane, the
price scale, the Data Window and the screener. The result of `+` or `-` is
always a `plot_display` value. Display arithmetic on constants is folded at compile time. An
operand known only at run time, such as `X` in `X = sel ? display.pane :
display.none` then `X + display.price_scale` or `display.all - X`, is combined
per run with the same union and difference. For the plot-family `display`
arguments (`plot`, `plotshape`, `plotchar`, `plotarrow`, `plotbar`,
`plotcandle`), a variable, ternary, `switch` or reassignment that holds the
result carries one display value. A plot-family `display` argument accepts
every destination, including `display.pine_screener`.

An `input.*` `display` argument is a constant. A display constant held in a
variable is accepted wherever the same expression written inline is, so `K =
display.all - display.status_line` then `input.int(1, display = K)` shows the
input in the Data Window only. Input destinations are the Data Window and the
status line. `display.pane`, `display.price_scale` and `display.pine_screener`
on an input are `E0230`, inline or held. A held alias keeps how it was written,
so `K = display.pane + display.price_scale + display.pine_screener` is `E0230`.
`na` is not a display value (`E0220`); `display.none`
hides an output. The plot-family `display` argument is `input plot_display`, so
a display set that changes per bar, such as `close > open ? display.pane :
display.none`, is `E0206` there, with or without arithmetic. Strings are not
display values: a string literal, an `input.string` or a string variable
passed as a plot-family `display` is `E0205`, a string or string variable
passed as an `input.*` `display` is `E0230`, display values cannot be passed to
string functions or combined with strings, and they cannot be array elements
(`E0234`).

The `display` parameter of `hline`, `bgcolor`, `barcolor` and `fill` has the
`plot_simple_display` type. The compiler enforces
it. These four calls accept only `display.all`, `display.none`, or a value that
keeps the `plot_simple_display` type. A variable, a ternary, a `switch` or a
reassignment keeps that type when every value it can hold is `display.all` or
`display.none`. For example, `D = enabled ? display.all : display.none` then
`hline(70, display = D)` compiles. Any other display value is `E0205` on these
four calls. This includes a single destination such as `display.pane`, any
`+` or `-` result such as `display.all - display.none`, and an alias of such a
value. A `display.pine_screener` value is `E0205` on them too, also when a
ternary or input choice can select it. A reassignment changes the type only for
the reads after it, and the four calls above check the type at the point of
use. See the [two-state display
tests](../crates/pinewasm_compiler/tests/v6_display_destinations.rs).

The VM also guards these four outputs. A program compiled before this check
can still give `hline`, `bgcolor`, `barcolor` or `fill` a display set that the
engine resolves after the run. When that set includes the screener but is
not `display.all`, the VM hides the output: it sets the display to
`display.none` and adds an entry for `display` to `DisplayStyle.unsupported`. The [runtime safeguard
test](../crates/pinewasm_compiler/tests/v6_display_arithmetic_variables.rs)
covers this case.

Display values travel on the string lane as canonical tokens: a `display.*` name for
the seven named sets, and otherwise the member names joined with `+` in the
order pane, price scale, status line, Data Window, screener (for example
`display.pane+display.price_scale`). Hosts never see these joined tokens. A
display binding (`DisplayStyle.bound_scalars`, field `display`) names a set as
one `display.*` name or as a `+` union of member names, including when the engine
resolves a reassigned variable after a run. A set chosen by inputs binds as
ternaries over input values whose choices are such names or unions; display
arithmetic on it is applied under each choice, so a host never evaluates a
set difference or a joined token. When those choices would make a binding
larger than the protocol accepts (more than 64 sets, or more than 256 nodes,
for example `X0 + X1 - X2` with three four-way `switch` inputs), the display is
listed in `runtime_scalars` instead and the engine binds the one set it drew
after the run. See the [focused contract
tests](../crates/pinewasm_compiler/tests/v6_display_arithmetic_variables.rs).

For `plot()` and `hline()`, use a constant `linewidth` of at least 1.
A smaller constant is refused with `E0219`.
The host uses the `linewidth` entry in `boundScalars` when present and
`lineWidth` otherwise. Literal widths through 4,294,967,295 fit in
`lineWidth`. Larger literals use the same exact integer binding as a named
constant. In JavaScript its value is a `bigint`. See the
[rendering tests](../crates/pinewasm_compiler/tests/frozen_render_contract.rs).
#### Merge settings of requests

`barmerge.gaps_on` and `barmerge.gaps_off` have the `const barmerge_gaps` type,
and `barmerge.lookahead_on` and `barmerge.lookahead_off` the `const
barmerge_lookahead` type. As the Pine manual says of
[unique types](https://www.tradingview.com/pine-script-docs/language/type-system/#types),
only the parameter that they are made for takes them: `gaps` or `lookahead` of a
`request.*()` function. There, a string (`gaps = "barmerge.gaps_on"`), a bool, a
number or the other setting is `E0205`, and a value that changes from bar to bar
is `E0206`. Which constant choices `request.security()` takes, and that the
requests of host data only check the setting, is in
[runtime.md](runtime.md#requestsecurity-and-secondary-contexts).

A script can keep a setting in an untyped variable or parameter and choose one
with `?:`, `if` or `switch`. A setting is not a string. `string s =
barmerge.gaps_on` is `E0226`, and string functions, inputs, arrays, fields and
the symbols, names and currencies of requests refuse it. So
`request.dividends("NASDAQ:AAPL", barmerge.gaps_on)`, which leaves out the
field, is an error and does not ask for data of that name. The two type names
cannot be written in a script.

`na` cannot stand for a setting, and a choice of one needs every branch
([migration
guide](https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/)):
`gaps = na`, an `na` branch, an `if` without `else` and a `switch` without a
default arm are `E0220`. The last statement of a function is its value, so a
function that ends in an `if` without `else` around a setting is refused too.
See the
[focused tests](../crates/pinewasm_compiler/tests/request_merge_modes.rs).

Three points are *assumed*, because the manual does not settle them:

- History on a setting (`g[1]`) is `E0209`, because the bars before the first
  one would have to give `na`, and `na(g)` is `E0205`.
- Two values of one setting compare with `==` and `!=`, also as the labels of a
  `switch`. A comparison with a string or with the other setting is `E0207`, and
  one with `na` is `E0220`.
- `str.length()` still takes a setting, for older scripts that measure the
  member names.

### The `input.*` interface — host overrides and controls

Scripts declare their tunable parameters with `input.*` calls.
Each declaration is an **overridable default**: the value comes from the host
at run time, falling back to the compile-time default. An embedding host may
render controls for numeric, bool, string/options, color, enum, time/price, and
builtin-source inputs from the compiled manifest. Changing one updates
`RunOptions.inputs` and permits a rerun without recompiling. A host may also
supply its own cross-script source lanes; the compiler does not discover or
render those lanes.

Supported core forms are below (arguments must be **compile-time constants**;
a violation is `E0230`). Except where noted, every namespaced form also
accepts the optional `tooltip`, `inline`, `group`, `confirm`, `display`, and
`active` metadata tail. `input.text_area` omits `inline`; `input.source`
places `confirm` after `active`; generic `input()` omits `confirm`:

| Call | Result type / qualifier | Parameters |
|---|---|---|
| `input.int(defval, title?, minval?, maxval?, step?)` or `input.int(defval, title?, options=[...])` | `input int` | numeric const args; `defval` must lie within `minval`/`maxval` and be one of `options` |
| `input.float(defval, title?, minval?, maxval?, step?)` / `... options=[...]` | `input float` | as `input.int`; an int-form `defval` coerces |
| `input.bool(defval, title?)` | `input bool` | — |
| `input.string(defval, title?)` | `input string` | — |
| `input.color(defval, title?)` | `input color` | `defval` is a constant color, such as a `#RRGGBB` or `#RRGGBBAA` literal, a `color.*` constant, a `color.new` or `color.rgb` call with constant arguments, or a variable that holds one of these |
| `input.source(defval, title?)` | **`series float`** | `defval` is one of the eight price series `open`/`high`/`low`/`close`/`hl2`/`hlc3`/`ohlc4`/`hlcc4`, or `volume`; derived sources retain their exact OHLC formulas |
| `input.timeframe`/`input.session`/`input.symbol`/`input.text_area(defval, title?)` | `input string` | string const default (format validation is a documented gap) |
| `input.price(defval, title?)` / `input.time(defval, title?)` | `input float` / `input int` (epoch ms) | the `defval` or a host override (chart click-to-place is a host concern) |
| `input.enum(defval, title?)` | **`input <Enum>`** | `defval` is a member of a declared enum (`MyEnum.first`); the read types as the declaring enum, and its runtime value is the member's variant index (a host override selects another member) |
| `input(defval, title?)` (generic) | dispatched | dispatches on the compile-time `defval` type to the matching namespaced kind (int→`input.int`, float→`input.float`, bool→`input.bool`, string→`input.string`, color→`input.color`, a series that `input.source` accepts→`input.source`, which is *assumed* for `volume`); an unclassifiable `defval` is `E0230` |

Every declaration records an entry in the program's `inputs` metadata table
(id, kind, title, default, constraints, and supported presentation fields such
as tooltip/inline/group/confirm/display), serialized for hosts. At run time the
host may override any input by **id** through `RunOptions.inputs`; the VM reads
the override-or-default value (see docs/browser.md for the override API).

`input.source` is special: its value is a **series sample**, so it is
`series float`, not `input`-qualified. Builtin selections preserve their exact
`BuiltinSeries` identity and derived-price formula. A host may alternatively
supply a validated cross-script source identity and matching per-bar lane;
missing or malformed external lanes fall back to the declared builtin source.
Every other kind yields an `input`-qualified value.

A scalar `defval` cannot depend on a user-defined function or method, including
an imported one (`E0230`). The check follows the result through a `const` or
ordinary variable, even if the function returns a literal.
For example, given `twice(x) => x * 2`, `const int n = twice(3)` is valid,
but `input.int(n)` and `input.int(twice(3))` both fail. The restriction applies
to the default of `input()` as well. An `active` expression can still use the
function result.

Every scalar input kind (`input.int/float/bool/string/color/time/price/enum`)
is a lattice producer of the `input` qualifier (only `input.source`, being a
series read, is not). Because `input` is *weaker than* `const`, an input value is
rejected wherever a compile-time constant is required — e.g. a `plot`/
`indicator` title (`E0206`). TA integer parameters additionally accept
`input.int` declarations: a host override determines the window for the next
run. The same compiled program can therefore evaluate a parameter sweep.

The generic `input(defval, ...)` overload is a **semantics-level desugar**: it
dispatches on the compile-time `defval` type to the matching namespaced input and
then reuses the same machinery (so overrides and constraints behave identically).
`input.enum(...)` binds an enum member as the default (see
[Enums](#enums-user-defined)) — the read types as the declaring enum and its
runtime value is the member's variant index. `input.enum`'s `input`-qualified
value participates in the lattice like every other scalar input.

### Collections (arrays)

The `array<T>` collection core is supported via the **namespace call
form** — `array.push(id, value)`. Method syntax (`id.push(value)`) and
`<type>` generics (`array.new<float>()`) are also available as front-end
sugar: method syntax desugars to the namespace form, and a generic with a
scalar element type is rewritten to the typed constructor (one that names
an object type stays on the generic form); see the
"Collection method-call syntax" and "`for … in`" grammar notes above.

**Reference semantics.** An array value is a *handle*, not the
elements. This has three observable consequences:

- **Aliasing.** `b = a` copies the handle, so `a` and `b` refer to the same
  array; a mutation through one is visible through the other
  (`array.push(b, 1.0)` then `array.size(a)` is `1`).
- **Persistence.** A `var` array persists across bars — the handle carries
  forward and the underlying array lives the whole run, so pushing one element
  per bar grows it to the bar count.
- **`na` receiver.** An unassigned collection variable is `na`; calling a
  method on it (`array.size(na_array)`) is a structured runtime error, not a
  panic. `na(arr)` correctly reports whether a handle is `na`.

**Typed constructors:** `array.new_float(size = 0,
initial = na)` and its `array.new_int`/`new_bool`/`new_string`/`new_color`
siblings (`initial` is `false` for `array.new_bool`), plus
`array.from(v0, v1, …)` with 1 to 255 arguments (`E0204`
outside that range). An `na` size gives an empty array, also when it is a bare
`na` (assumed). The arguments determine the element type even when every
runtime value is missing. A bare `na` needs a sibling that supplies a type
and cannot stand for a boolean. Mixing integers and floats widens to float.
Unrelated types and direct nesting of collections give `E0234`. An object
stored in the array can contain a collection field.
See the [boundary tests](../crates/pinewasm_compiler/tests/for_bounds.rs).

**Operations** (receiver-first): `push`, `pop`, `get`, `set`, `size`, `clear`,
`shift`, `unshift`, `insert`, `remove`, `includes`, `indexof`, `lastindexof`,
`reverse`, `first`, `last`, `concat`, `slice`, `copy`, `fill`, `join`.
`slice` creates a live window over the nonempty range `[from, to)`. Edits
through either handle are visible through the other. Resizing the window
moves the parent's suffix and changes the window's upper bound. Nested
windows retain their own coordinates in the backing array. A shorter
parent clips the visible window until the parent grows again. Inserting
past the end of a shortened parent raises a bounds error. Use `copy` for
an independent shallow copy. A window that moves along a growing array, as in
`w := w.slice(1, w.size())` with a push per bar, keeps the whole array alive:
assign `w.slice(1, w.size()).copy()`, or use `push` and `shift`.
Previously compiled slice instructions retain
their original copy behavior.
`concat` mutates and returns its receiver. Out-of-bounds
`get`/`set`/`insert`/`remove`/`slice`/`fill` and `pop`/`shift`/`first`/`last`
on an empty array are structured runtime errors. `get`, `set`, `insert` and
`remove` count [negative indices](https://www.tradingview.com/pine-script-docs/migration-guides/to-pine-version-6/#negative-indices-in-arrays)
from the end. On a nonempty array, `insert(-1, value)` inserts before the
last element and `insert(-a.size(), value)` prepends to `a`. An index equal
to the size appends, including at zero on an empty array. The endpoints of
`slice` and `fill` must be nonnegative. With an `na` index, `get` returns `na`
and `set` changes nothing. `insert`, `remove`, `slice`, `percentrank` and the
start index of `fill` stop the run. An `na` end index of `fill` fills to the end.
Element typing is strict: `array<int>` is not `array<float>`, and the only
implicit element coercion is int → float widening (`E0234` otherwise). A
non-array receiver is `E0235`.

**Historical IDs.** For arrays, maps, and matrices, the compiler rejects a
write through a [previous-bar collection ID](https://www.tradingview.com/pine-script-docs/language/variable-declarations/)
when it can establish that access path (`E0235`). This includes a direct
`a[1]`, a known alias, and a [slice](https://www.tradingview.com/pine-script-reference/v6/#fun_array.slice)
of a historical array. Reading `(a[1]).get(0)`, updating a current ID such
as `a[0]`, and updating a copy made with `array.copy(a[1])` remain valid.
History holds IDs. The same object may also have a writable current alias.
When an offset or a choice of references depends on the running script,
the VM checks the selected reference before writing. An attempted write
through a previous bar's ID stops execution with `Unsupported`. A dynamic
offset of zero still reads the current value, including any restriction
already carried by that value.

Native slots retain only the handle. If a historical reference could
reach a write, the native compiler declines the program so the host can
use the interpreter. The compiler follows such a reference through branches
and variables, so code that only reads or copies it is still compiled alongside
independent writes.

**Aggregates, transforms, and ordering:** the numeric
aggregates `sum`, `avg`, `min`, `max`, `median`, `range`, `mode`, `variance`,
`stdev` reduce a numeric (`int`/`float`) array to one value, skipping `na`
elements; all of them give `na` for an empty (or all-`na`) array. On an
`array<int>`, `sum`, `min`, `max`, `range` and `mode` return an exact `int`,
which is `na` if it does not fit in 64 bits. `avg`, `median`, `variance` and
`stdev` can have a fraction, so they always return `float`, as does every
aggregate of an `array<float>`. `variance`/`stdev` use
the population form (denominator `n`); `mode` breaks ties toward the smallest
equally-frequent value (assumed). The transforms `abs` and `standardize` build a
new array: `abs` keeps the element type, and `standardize` always gives
`array<float>`. For `standardize`, an empty or all-`na` input yields
an empty array. Otherwise `na` elements keep their position and numeric
elements use `(x - mean) / stdev`. `sort(id, order = order.ascending)` sorts in place (void)
and `sort_indices(id, order)` returns a new `array<int>` sorting permutation;
`order.ascending` (0) / `order.descending` (1) pick the direction. `na`
elements come last in ascending order and first in descending order.
A non-numeric receiver for any of these is
`E0235`, except that the two sorts also take a string array and an array of a
user-defined type (below).

A variable takes its type from the first value, so one that starts from an
integer result rejects a `float` later (`E0218`). Declare it `float` to
allow both:

```pine
float width = array.from(1, 4).range()
width := 0.5
```

The same applies to the integer results of `array.percentile_nearest_rank` and
of `matrix.min`, `max`, `mode` and `trace` below. The `array<int>` that
`array.abs` returns for an `array<int>` accepts only `int` elements and cannot
be assigned to an `array<float>` variable.

Later calls also see an `int`. Half of an odd integer result is still a
fraction, but an integer array stores the whole part of it, so
`array.from(array.from(1, 4).range() / 2)` holds `1`. `ta.median` of an integer
result is an `int`, and a method with an `int` and a `float` overload uses the
`int` one. Convert the result with `float(...)` first to keep the fraction.

**Statistics, percentiles, and binary search.** These receiver-first operations
complete the numeric `array.*` surface:

| Function | Result | Notes |
|---|---|---|
| `array.covariance(id1, id2, biased = true)` | `float` | Covariance of two equal-length numeric arrays, pairing elements by index (a pair with an `na` on either side is skipped). `biased = true` divides by `n` (population); `false` by `n − 1` (sample). `cov(x, x)` equals `array.variance(x)`. Both arrays must be numeric. |
| `array.percentrank(id, index)` | `float` | Percentile rank of the element at `index`: `100 ·` (fraction of the *other* non-`na` elements that are `≤` it). Out-of-range `index` is a structured error; a lone non-`na` element → `na`. (Denominator assumed.) |
| `array.percentile_nearest_rank(id, percentage)` | `int` for `array<int>`, otherwise `float` | The value at the given `percentage` (0–100) using the nearest-rank method: sort ascending, take ordinal rank `ceil(percentage/100 · n)`. `0` → min, `100` → max. |
| `array.percentile_linear_interpolation(id, percentage)` | `float` | The value at `percentage` (0–100), linearly interpolating between the two nearest ranks at position `percentage/100 · (n − 1)`. (Position assumed.) |
| `array.binary_search(id, val[, sort_field])` | `int` | Index of `val` in the **ascending-sorted** receiver, or `-1` if absent (never a negative index — the not-found convention). |
| `array.binary_search_leftmost(id, val[, sort_field])` | `int` | Leftmost matching index, or (if absent) the index just left of the insertion point, clamped to `0` (see the array search tests). Always valid for a non-empty array. |
| `array.binary_search_rightmost(id, val[, sort_field])` | `int` | Rightmost matching index, or (if absent) the index just right of the insertion point, clamped to `size − 1`. Always valid for a non-empty array. |

The percentile/percentrank family requires a numeric receiver (`E0235`), and so do
the binary-search variants unless the array is of a user-defined type (below);
the `percentage` argument coerces int → float. The
binary-search functions assume the receiver is already sorted ascending (a
precondition the caller must satisfy). `array.every(id)` and `array.some(id)`
take no callback: they reduce a bool or numeric array to `bool`. For numeric
arrays, zero and `na` are false and every other value is true; on an empty
array, `every` is true and `some` is false. String/color/object arrays are
rejected with `E0235`. The contract is pinned by
[`array_every_and_some_over_bool_arrays`](../crates/pinewasm_vm/src/tests.rs),
[`array_every_and_some_over_numeric_arrays_treat_zero_and_na_as_false`](../crates/pinewasm_vm/src/tests.rs),
and
[`array_every_takes_no_callback_argument`](../crates/pinewasm_semantics/src/tests.rs).

**Arrays of user-defined types.** `array.sort`, `array.sort_indices` and the
`array.binary_search` functions also take an array of objects of a type that the
script or a library declares. They compare one int, float or string field of each
object ([sorting](https://www.tradingview.com/pine-script-docs/language/arrays/#sorting-arrays-of-user-defined-types),
[searching](https://www.tradingview.com/pine-script-docs/release-notes/)). `sort_field` names the field: a
const int is its index, with 0 for the first declared field and as the default, and
a const string is its name. An unknown field, a field of another type and an
argument that is not const are `E0234`, with the rules of `matrix.sort`. A
`sort_field` for any other array is `E0235`. An enum field cannot be compared, and
arrays of drawings, `chart.point` and other built-in objects cannot be sorted.

- A sort moves the references in the array. The objects do not change.
- A missing field value or an empty string counts as the greatest value: last in
  ascending order and first in descending order.
- `val` of a search has the type of the field, and an int is accepted for a float
  field. The array must be in ascending order of the same field.
- An `na` object is a `NaFieldAccess` runtime error for all five functions.
- Each call costs the number of elements, as for the other arrays.

The manual does not settle these points, and PineWASM assumes them. Objects with
equal values keep their order, in both directions. A search for `na` or for an empty
string matches nothing and returns `-1`. A search reports an `na` object wherever it
is in the array
([`sorts_by_int_float_and_string_fields_in_both_orders`](../crates/pinewasm_compiler/tests/sort_fields.rs),
[`searches_an_array_that_is_sorted_by_the_field`](../crates/pinewasm_compiler/tests/sort_fields.rs),
[`a_missing_object_or_array_is_an_error`](../crates/pinewasm_compiler/tests/sort_fields.rs)).

Reference-typed constructors are implemented for
`array.new_line`/`new_label`/`new_box`/`new_table`/`new_linefill` (and through
the generic `array.new<T>()` form). They produce ordinary typed arrays of
drawing handles; see
[`array_new_line_is_an_array_of_line`](../crates/pinewasm_semantics/src/tests.rs)
and
[`array_new_label_holds_a_retrievable_label`](../crates/pinewasm_vm/src/tests.rs).

An array holds at most 100 000 elements. Growing it past that, or all
collections and objects of the run past `RunOptions.max_collection_elements`
(default 4 000 000), is a structured `CollectionLimitExceeded` error. The runtime detail
(heap, limits, error kinds, realtime rollback) is in
[`runtime.md`](runtime.md#collections-the-reference-value-heap); the
`CALL_COLLECTION` opcode and its metering in [`ir.md`](ir.md).

### Collections (maps)

Maps are **insertion-ordered key→value dictionaries** with reference
semantics — the same handle-copy aliasing, `var`-persistence, and `na`-receiver
runtime error as arrays, backed by the same per-run heap and `CALL_COLLECTION`
opcode. They are used via the **namespace call form**: `map.put(id, key, value)`
(or the equivalent method syntax `id.put(key, value)`).

**Typed constructors.** `map.new<K, V>()` is the preferred form;
`map.new_<key>_<val>()` aliases remain available for scalar pairings, e.g.
`map.new_string_float()` and `map.new_int_int()`. Keys must be scalar value
types (`float`/`int`/`bool`/`string`/`color`) or an enum
(`map.new<MyEnum, V>()`,
[`map_new_accepts_enum_key_type`](../crates/pinewasm_semantics/src/tests.rs)).
Values may be scalar, an enum (`map.new<K, MyEnum>()`,
[`map_new_accepts_enum_value_type`](../crates/pinewasm_semantics/src/tests.rs)),
a user-defined type (`map.new<string, Point>()`), or `chart.point`
(`map.new<string, chart.point>()`). Nested collection values are outside the
current map subset, and the other drawing-object value types have no map test,
so no claim is made for them.
A constructor takes no runtime arguments (`E0204`
otherwise). The resulting type is `map<K, V>` (e.g. `map<string, float>`), and
different key/value types remain distinct. UDT values are pinned by
[`map_string_to_udt_constructs`](../crates/pinewasm_semantics/src/tests.rs),
and `chart.point` values by
[`dotted_map_and_matrix_point_reads_select_point_overloads`](../crates/pinewasm_compiler/tests/v6_chart_point_coordinates.rs).

**Operations** (receiver-first):

| Function | Result | Notes |
|---|---|---|
| `map.put(id, key, value)` | `V` | Insert or overwrite; returns the **previous** value for `key`, or `na` if new (`false` in a map with bool values). An overwrite keeps the key's insertion position. int→float value/key widening only (`E0234` otherwise). Value-producing, so a bare `map.put(...)` statement warns `W0002`. |
| `map.get(id, key)` | `V` | The value for `key`, or `na` if absent (`false` in a map with bool values). `key` may be `na` (see below). |
| `map.contains(id, key)` | `bool` | Membership test. |
| `map.remove(id, key)` | `V` | Remove `key`; returns the removed value, or `na` if absent (`false` in a map with bool values). |
| `map.size(id)` | `int` | Entry count. |
| `map.clear(id)` | void | Remove all entries. |
| `map.keys(id)` | `array<K>` | The keys, **in insertion order**. |
| `map.values(id)` | `array<V>` | The values, **in insertion order**. |
| `map.copy(id)` | `map<K, V>` | A shallow copy; mutating it leaves the source untouched. |
| `map.put_all(dest, src)` | void | Copy every entry of `src` into `dest`, overwriting on key collision. Both maps must share key/value types (`E0234`). |

**`na` keys.** `na` is one key of its own. `put`, `get`, `contains`, `remove`
and `put_all` find it like any other key, and `keys` and a `for...in` loop
return it in its place. The Pine manual allows
[`na` as a key of a map with enum keys](https://www.tradingview.com/pine-script-docs/language/enums/#collecting-enum-members).
PineWASM uses the same rule for `int`, `float`, `string` and `color` keys; that
part is **assumed**. An empty string and an `na` string are the same key, because
the Pine reference describes an `na` string as
[the same as `""`](https://www.tradingview.com/pine-script-reference/v6/#type_string).
`keys` and a loop return whichever of the two was stored first. The `==` operator and `array.indexof` still do
not match `na` with `na`. A string variable that is declared with `na` holds an
empty string, so `==` does match there. A Pine `bool` has no `na`: a literal `na` for a `bool`
key is `E0220`, and a `bool` key without data, for example from `map.get` with an
absent key, is the key `false`
([`an_na_enum_key_counts_as_a_pair_of_its_own`](../crates/pinewasm_vm/src/tests/map_na_keys.rs),
[`an_na_key_is_found_replaced_and_removed_like_any_key`](../crates/pinewasm_vm/src/tests/map_na_keys.rs),
[`an_empty_string_and_na_are_the_same_key`](../crates/pinewasm_vm/src/tests/map_na_keys.rs),
[`a_bool_key_without_data_is_the_key_false`](../crates/pinewasm_vm/src/tests/map_na_keys.rs),
[`a_map_finds_its_na_key_natively`](../crates/pinewasm_aot/tests/differential.rs)).

The reference says `na` for a missing key in general. `false` for a bool value is
**assumed**: it follows from the rule that [a bool is never `na`](https://www.tradingview.com/pine-script-docs/language/type-system/#bool).

A key or value argument whose type does not match the map's key/value type is
`E0234`; a non-map receiver is `E0235`. A map holds at most 50 000 pairs; growing
it past that, or past the run's element budget, is the same structured
`CollectionLimitExceeded` error as for arrays. See [`ir.md`](ir.md) for the constructor's `ConstInt` type-tag
lowering and per-function metering, and
[`runtime.md`](runtime.md#collections-the-reference-value-heap) for the heap.

### Collections (matrices)

Matrices are **`rows × columns`, row-major** collections with the same
reference semantics as arrays and maps (handle-copy aliasing, `var`-persistence,
`na`-receiver runtime error), backed by the same per-run heap and
`CALL_COLLECTION` opcode. They are used via the **namespace call form**:
`matrix.get(id, row, column)` (or the equivalent method syntax
`id.get(row, column)`).

**Typed constructors.** `matrix.new<T>([rows[, columns[, initial_value]]])`
supports scalar element types (`float`/`int`/`bool`/`string`/`color`),
user-defined types, and `chart.point` (construction with an initial value and a
`get` read are pinned by
[`dotted_map_and_matrix_point_reads_select_point_overloads`](../crates/pinewasm_compiler/tests/v6_chart_point_coordinates.rs)).
An enum element type is accepted
([`matrix_new_accepts_enum_element_type`](../crates/pinewasm_semantics/src/tests.rs)),
and the other drawing-object element types have no matrix test, so no claim is
made for them. Both dimensions default to zero; `initial_value` defaults
to `na`, or to `false` for `bool`.
For UDT cells an omitted `initial_value` leaves `na` objects
([`matrix_sort_udt_na_field_and_missing_object_errors`](../crates/pinewasm_vm/src/tests.rs)),
so pass a UDT value to start with objects, for example
`matrix.new<Item>(2, 1, Item.new(...))`. Dimensions are ints and the initial
value must match `T` (int→float widening allowed). Arguments bind by position,
then by the names `rows`, `columns`, and `initial_value`. Unknown or
duplicate names are `E0228`; a non-int dimension is `E0234`. For UDT cells, the
value tests that run from source cover construction, `get`/`set`,
`rows`/`columns`, and `matrix.sort(sort_field=...)`; other matrix operations
over UDT cells are not implied by that support.

**Operations** (receiver-first). Bounds violations (cell coordinates, row/column
indices) are the structured `CollectionIndexOutOfBounds` runtime error; shape
disagreements are `MatrixDimensionMismatch`; a singular `matrix.inv` is
`MatrixSingular` — never a panic.

| Function | Result | Notes |
|---|---|---|
| `matrix.new_<T>([rows[, columns[, initial_value]]])` | `matrix<T>` | Fresh matrix; dimensions default to zero and cells default to `na`, or to `false` for `bool`. A supplied `initial_value` must be compatible with `T`. |
| `matrix.get(id, row, column)` | `T` | Cell accessor (bounds-checked). |
| `matrix.set(id, row, column, value)` | void | Overwrite a cell (bounds-checked). |
| `matrix.rows(id)` / `matrix.columns(id)` / `matrix.elements_count(id)` | `int` | Shape queries (`elements_count = rows * columns`). |
| `matrix.fill(id, value[, from_row[, to_row[, from_column[, to_column]]]])` | void | Fill the whole matrix when bounds are omitted, or the half-open rectangular subrange `[from_row, to_row) × [from_column, to_column)` selected by the supplied prefix of bounds; pinned by [`matrix_fill_honors_its_row_and_column_bounds`](../crates/pinewasm_vm/src/tests.rs). |
| `matrix.copy(id)` | `matrix<T>` | New, independently mutable matrix with shallow-copied cells. The VM copies a reference-valued cell as its handle. User-defined cells are constructible from source (`matrix.new<MyType>()`), but no test runs `matrix.copy` over reference-valued cells. |
| `matrix.add_row(id, [row], [array_id])` / `matrix.add_col(id, [column], [array_id])` | void | Insert a line from an array (length must match the opposite dimension). An omitted or `na` index appends, and an omitted or `na` array inserts a line of `na`, or of `false` in a bool matrix (**assumed**, from the rule that [a bool is never `na`](https://www.tradingview.com/pine-script-docs/language/type-system/#bool)). |
| `matrix.remove_row(id, [row])` / `matrix.remove_col(id, [column])` | `array<T>` | Mutate `id` and return the removed line. Omitting the index removes the last row or column. An empty axis has no valid index. Discarding the returned array is allowed without `W0002`. |
| `matrix.swap_rows(id, a, b)` / `matrix.swap_columns(id, a, b)` | void | Swap two lines. |
| `matrix.reverse(id)` | void | Reverse the element order across both axes. |
| `matrix.transpose(id)` | `matrix<T>` | New transposed matrix. |
| `matrix.reshape(id, rows, columns)` | void | In-place reshape (same element count). |
| `matrix.submatrix(id, [from_row], [to_row], [from_column], [to_column])` | `matrix<T>` | Copy a rectangular region. Omitted starts default to zero and exclusive ends to the current dimensions after evaluating explicit arguments. Each start must be strictly less than its end, so an empty matrix has no submatrix, even with every bound omitted. |
| `matrix.concat(id1, id2)` | `matrix<T>` | Append `id2`'s rows to `id1` (same column count); returns `id1`. |
| `matrix.sum(id, matrix\|scalar)` / `matrix.diff(id, matrix\|scalar)` | `matrix<float>` | Elementwise (shape-checked) or scalar-broadcast add/subtract. |
| `matrix.mult(id, matrix\|scalar)` | `matrix<float>` | Matrix product (inner-dimension check) or scalar scaling. |
| `matrix.mult(id1, id2)` with a numeric matrix and vector | `array<int>` or `array<float>` | A fresh array of row dot products. The vector length must match the column count. Two integer inputs preserve integer precision. Either floating-point operand selects a floating-point result. |
| `matrix.det(id)` | `float` | Determinant (LU, partial pivoting). |
| `matrix.trace(id)` | `int` for `matrix<int>`, otherwise `float` | Diagonal sum. An integer sum that does not fit in 64 bits is `na`. |
| `matrix.rank(id)` | `int` | Numerical rank via Gaussian elimination with partial pivoting. A pivot smaller than `1e-12` in magnitude counts as zero. From that limit up, a matrix with the same value in every cell has rank 1, and a zero matrix has rank 0. The [Pine manual](https://www.tradingview.com/pine-script-docs/language/matrices/) gives 0 for both; PineWASM returns the mathematical rank. |
| `matrix.row(id, row)` / `matrix.col(id, column)` | `array<T>` | Extract a row / column as a fresh shallow array; supported scalar cells keep their exact representation. Reference cells keep the same handle. User-defined cells are constructible from source (`matrix.new<MyType>()`), but handle identity through this call is tested only at VM level. Out-of-range index → error. |
| `matrix.inv(id)` | `matrix<float>` | Inverse (Gauss-Jordan, partial pivoting); `inv(A)·A ≈ I` within `1e-3`; singular → error. |
| `matrix.pow(id, power)` | `matrix<float>` | Integer matrix power (square only). |
| `matrix.kron(id1, id2)` | `matrix<float>` | Kronecker product. |
| `matrix.min/max/mode(id)` | `int` for `matrix<int>`, otherwise `float` | Aggregate over the non-`na` cells (skip-`na`; `mode` tie-break = smallest, assumed). |
| `matrix.avg/median(id)` | `float` | Aggregate over the non-`na` cells (skip-`na`). |
| `matrix.is_square/is_identity/is_diagonal/is_antidiagonal/is_symmetric/is_antisymmetric/is_triangular/is_stochastic/is_binary/is_zero(id)` | `bool` | Shape/structure predicates (`1e-9` tolerance). |
| `matrix.eigenvalues(id)` | `array<float>` | Real eigenvalues of a finite square matrix in descending order. |
| `matrix.eigenvectors(id)` | `matrix<float>` | Real right eigenvectors as unit columns, matched to the eigenvalue order; `A·v ≈ λ·v`. |
| `matrix.pinv(id)` | `matrix<float>` | Moore-Penrose pseudoinverse of a numeric matrix, including rank-deficient and rectangular matrices. The result has the transposed shape. |
| `matrix.sort(id, column = 0, order = order.ascending[, sort_field])` | `void` | Reorders rows in place by a primitive int/float/string column or by a UDT int/float/string field selected by const index/name. Missing primitive keys sort last ascending and first descending; UDT `na` objects produce a field-access runtime error. |

The **linear-algebra, aggregate, and numeric predicate** operations require an
`int` or `float` matrix (`E0234` on a string/bool/color matrix). The
second operand of `sum`/`diff`/`mult` can be a same-element-type matrix or a
compatible scalar. Only `mult` also accepts a numeric vector. Incompatible
operands produce `E0234` and a non-matrix receiver produces `E0235`.
`matrix.eigenvalues` and `matrix.eigenvectors` use cyclic Jacobi for
symmetric matrices and bounded shifted QR otherwise. A matrix counts as
symmetric when each pair of mirrored cells differs by at most `1e-9` times the
largest cell, or by at most `1e-9` itself while that is no more than a
thousandth of the largest cell. This covers the rounding of a typical
`matrix.inv` or `matrix.mult` result. The calculation then uses the mean of
each pair. Complex
spectra and unresolved real roots raise a runtime error. There is one
exception: a matrix for which `matrix.is_symmetric` returns true uses cyclic
Jacobi instead of raising that error. A repeated eigenvalue of a nonsymmetric matrix may have too few
independent eigenvectors. Rounding can then make its roots look complex, and
the vectors can fail even when the eigenvalues are available. Detection of that case is numerical: when rounding separates the
repeated values far enough, the returned columns can be nearly parallel. Eigenvector signs and bases within
repeated eigenspaces are implementation choices. For a nonsingular
square matrix, `matrix.pinv` returns the result of `matrix.inv`. When rounding
leaves no correct digit in that inverse, the matrix counts as singular.
All other matrices use a one-sided Jacobi singular value decomposition.
Singular values at or below
`max(rows, columns) × f64::EPSILON × largest singular value` count as zero.
The columns (the rows of a wide matrix) are first scaled to unit length. If
the scaled matrix has full rank and `matrix.rank` agrees, the result comes from
the scaled matrix. The units of a column then do not matter, so a regression on
`time` in milliseconds keeps its slope. Otherwise the result comes from the
matrix as given.
The VM reports an error for non-finite input or output or failed convergence. See [`ir.md`](ir.md) for the constructor's `ConstInt`
element-type-tag lowering and per-function metering.

### Qualifiers

Every expression carries a qualifier: `const < input < simple < series`. The
compiler produces `const` (literals and `color.*`/`math.*` constants), `input`
(the `input.*` interface above), `simple` (chart-context values such as
`syminfo.ticker`), and `series` (OHLCV, `ta.*`, user-defined-type field reads,
and anything derived from them). Combining values takes the join — the
weakest guarantee wins. Parameters declare a maximum accepted qualifier;
passing a value above that maximum is `E0206`. For example, the `title` and
`message` of `alertcondition()` must be `const`, so they cannot hold a price or
an input. The `freq` of `alert()` must be `input` or weaker, and so must
`ignore_invalid_symbol` in every `request.*()` function that has it except
`request.security_lower_tf()`, where it may be `series`. The `message` of
`alert()` may be `series`. For these arguments, a variable that a later
statement of the same loop assigns counts as `series` too, because the next
pass reads the new value. The UDT producer is pinned by
[`udt_field_reads_are_series_qualified`](../crates/pinewasm_semantics/src/tests.rs);
the field-history rule by
[`field_history_is_rejected_only_when_written_on_the_field`](../crates/pinewasm_semantics/src/tests.rs).

## Worked example

```pine
//@version=6
indicator("Example")
x = close - close[1]
plot(x)
```

Run against market data with `close = [10, 12, 11]` (all five OHLCV arrays
must have equal length), the script executes once per bar:

| bar | `close` | `close[1]` | `x`  | plotted |
|----:|--------:|-----------:|-----:|--------:|
| 0   | 10      | `na`       | `na` | `na`    |
| 1   | 12      | 10         | 2    | 2.0     |
| 2   | 11      | 12         | −1   | −1.0    |

The single plot series is `[na, 2.0, -1.0]`. On bar 0 the history read
`close[1]` falls before the first bar, so it yields `na`, and `na`
propagates through the subtraction. Across the Wasm/JSON boundary `na`
serializes as `null`, so a JavaScript host receives:

```json
{
  "plots": [
    { "slot": 0, "title": null, "values": [null, 2.0, -1.0] }
  ],
  "barsExecuted": 3,
  "runtimeErrors": [],
  "diagnostics": []
}
```

## Diagnostic codes

Diagnostics are structured objects, never bare strings:
`{ severity, code, message, labels, notes }`, where each label is
`{ span, message }` and spans are UTF-8 byte offsets. Severity is `error`
or `warning`. `code` is absent only for internal errors that predate a code
assignment.

| Code  | Severity | Meaning |
|-------|----------|---------|
| E0001 | error | Source exceeds an input guard: more than 1 MiB of UTF-8, or more than 1,048,576 tokens once lexed (one per byte of the largest source; block structure adds `Newline`/`Indent`/`Dedent` tokens that no byte spells). In a multi-source compile, also a limit on the library table (see [`libraries.md`](libraries.md)) |
| E0002 | error | More errors than a compile reports. The first 1,000 are listed and this one, after them, says that the rest were left out. It has no label. The limits are described after this table |
| E0100 | error | Inconsistent indentation: dedent does not match any enclosing block |
| E0101 | error | Unexpected character (e.g. `!` without `=`, non-ASCII symbol). A lone `:` is a real token (the ternary branch separator); strays are parse errors (`E0110`), not lexer errors |
| E0102 | error | Unterminated string literal (including a `"""`/`'''` multiline string without its closing delimiter) |
| E0110 | error | Parse error: unexpected token, malformed version directive, trailing tokens after a statement, expression or declared type nested too deeply, integer literal out of range, assignment to a namespaced name or to `na`, a dot not followed by an identifier, a ternary `?` without its `:` or a stray `:` outside a ternary, a type-annotated declaration using `:=` instead of `=`, a `var`/`varip` declaration using `:=` instead of `=`, etc. |
| E0201 | error | Unknown identifier (with "did you mean" suggestion when close to a built-in) |
| E0202 | error | Unknown function |
| E0203 | error | Called a name that is a value, not a function |
| E0204 | error | An explicit `indicator()` timeframe conflicts with drawing operations and `alert()` calls, even when the default is empty. Wrong argument count, including a missing required script-declaration title or too many positional arguments; also an `indicator()` `timeframe_gaps` argument without a `timeframe` argument |
| E0205 | error | Argument type mismatch, including a script or output title that is not a string, a script or `plot` title without a value known at compile time, a value that is needed at compile time and depends on constant strings that are joined or made to more than 65,536 bytes, or made to more than 40,960 characters, or that take more than 16,777,216 bytes in the whole script, a copy of a string that the program needs after those bytes (a literal of a function that is called again, the default of a field, an option, the condition of an input, the title of an enum member, the symbol of a request), and a user-function parameter default that does not have the parameter's declared type |
| E0206 | error | Argument qualifier too strong for the parameter (e.g. series value where const required) |
| E0207 | error | Operand type mismatch for a unary or binary operator; also mismatched `if`/`switch`-expression branch types, or a `switch` case label not comparable to the subject |
| E0208 | error | `if` or `while` condition is not `bool`; also a subjectless `switch` case condition that is not `bool` |
| E0209 | error | History is written directly on a literal, a built-in value without direct-history capability, enum member, object field (`obj.field[1]`), or a built-in `text_format`, `barmerge_gaps`, `barmerge_lookahead`, `plot_style` or `hline_style` value, or one of these, other than a number, is the `var` of `max_bars_back`;  computed weak-qualifier values can materialize history |
| E0210 | error | History offset is not numeric (`int` or `float`); fractional offsets round down |
| E0211 | error | Duplicate declaration in the same scope, shadowing a built-in variable the script also uses, a user function with the name of a built-in function or a cast, or using a built-in member such as `ta.sma` through a UDT variable with the name of its namespace |
| E0212 | error | Void misuse: assigning a void value, or using an effect call inside an expression |
| E0213 | error | Duplicate declaration of the same script kind (`indicator`, `strategy`, or `library`) |
| E0214 | error | An `indicator(...)` declaration appears in local scope |
| E0215 | error | **Reserved** — history on compound expressions is now supported via implicit slot materialization (see [History references](#history-references)); the code number stays reserved and is never emitted |
| E0216 | error | Function name used as a value without calling it |
| E0217 | error | `:=` target is not assignable: undeclared variable (declare it first with `=`), built-in series, function name, the counter of an enclosing `for` loop ("cannot reassign the loop counter"), or, inside a function, a global or caller variable or one of the function's own parameters |
| E0218 | error | `:=` type mismatch: the value's type does not equal the variable's type (and is not the permitted int → float widening) |
| E0219 | error | Invalid argument to a parameter of a stateful builtin that does not change during the run, or a `calc_bars_count` of a request that is `series`, negative or `na`. A length accepts every in-range `simple int`: an int literal or a propagated compile-time-known int binding (including an `input.int` default and a forwarded simple-int function argument); [calculated fixed](#calculated-fixed-arguments) expressions built from them with `+ - * / %` and `int`, `float`, `math.floor`, `math.ceil`, `math.round` (one argument), `math.min`, `math.max`, `math.abs` and `math.sqrt`; and every other one, which [the call reads when it runs](#parameters-read-on-each-call). A `series` value where the length cannot change between bars, a float-typed length other than a pivot width, and a calculation of constants that the compiler can work out and that is `na` or out of range (`1 / 0`, `nz(-1)`) are rejected. Another constant form, such as a ternary, a function result or an `int` variable that holds `na`, is checked when the call runs (`InvalidTaLength`). The `num` of `max_bars_back` and a call inside a request for another symbol accept only the fixed forms. An int parameter of a chart call whose out-of-range value comes from input defaults is checked when the call runs instead: see "Lengths checked when the call runs" in [The `ta` namespace](#the-ta-namespace--stateful-built-in-functions). Documented runtime-length forms such as `ta.sma`, `ta.wma`, `ta.change` and the widths of `ta.pivothigh` and `ta.pivotlow` instead validate the current integer length at runtime. Pivot widths written as constants keep their own range rules. The [numbers and flags that are not lengths](#parameters-read-on-each-call), such as multipliers, percentages, SAR settings, the ALMA offset and sigma, and `biased`, are read on each call. They give this error for a constant out of range and for a value whose qualifier is too strong. Also a constant `currency` of `request.dividends`, `request.earnings` or `request.financial` that is neither a code of `currency.*` nor [three capital letters](runtime.md#currency-of-dividends-earnings-and-financials). |
| E0220 | error | A `plot` or `hline` ID as the value of `?:`, `if`, `switch` or a loop, or `na` in place of one other than in `p := na`; the `na` literal in a boolean context (booleans cannot be missing), or in a position whose expected type cannot be inferred (*unannotated* declarations, unannotated `var` initializers, unary `-`, `if` conditions); also an `if`/`switch` expression whose value is used and whose every branch is `na` with no outer expected type; also `na`, or a missing branch, where a [merge setting](#merge-settings-of-requests) is needed; carries a note pointing to type annotations (`float x = na`). See [the na literal](#lexical-structure) |
| E0221 | error | Invalid argument to a pure builtin where E0205/E0219 do not fit: a relational violation such as an `nz` replacement whose type does not match the source's, or a void argument to the any-typed `na(x)` parameter |
| E0222 | error | `for` loop bound/step error, or a stateful construct inside a loop body: a non-numeric `start`/`end`/`step` bound, or a stateful call other than [those that keep one value per bar](#stateful-calls-in-a-loop-body) inside a `for`/`while` body, or a stateful call among the statements that a `while` condition must run for every check, or a `ta.*` call that [cannot stand in the end of a `for`](#statements-and-scoping), such as an EMA whose source changes in the loop or a pivot with a width that is a float or is read on each execution (per-call-site state assumes once-per-bar execution — see [PineWASM-specific semantic rules](#pinewasm-specific-semantic-rules)). Numeric zero/negative steps compile and fail at runtime. |
| E0223 | error | `break` or `continue` outside of a loop (including inside an `if` that is not itself inside a loop); it is only valid inside a `for` or `while` body |
| E0224 | error | User-defined function error: a definition nested inside a block (definitions are top-level only), a duplicate parameter name, a second definition with the same name and signature, wrong argument count at a call site (or no overload taking the arguments), a call site that omits a parameter without a default (`f(a = 1.0, b)` called as `f(5.0)`), direct or mutual recursion, the per-program instantiation-size guard tripping (all calls and objects together expand to more than 1 048 576 nodes, or to a program that is too large to check, see [Instantiation-size guard](#functions-user-defined)), or the nesting guard tripping (expressions and blocks nest more than 200 units deep along one call path) |
| E0225 | error | `switch` structural/context error (more than one `default` arm, a labeled arm after the default, or a `switch` subject that produces no value); **or** a tuple/destructuring error: a destructuring pattern whose target count does not match the tuple arity (including a scalar RHS treated as a 1-tuple), a tuple `[...]` in an illegal position (see [Tuples](#tuples)), or a tuple-returning call (`ta.macd`/`ta.bb`/`ta.kc`/`ta.dmi`/`ta.supertrend`, three-argument `ta.vwap`, or a tuple-bodied user function, method or library function) used where a single value is needed |
| E0226 | error | Incompatible declaration type. A `varip` variable or its collection cannot store a drawing or table ID. An initializer may also conflict with its type annotation (`int n = 1.5`, `bool b = 1`, `string s = 3`). Only a `float` annotation may take an `int` initializer (coerced); a bare `na` adopts the annotation |
| E0227 | error | A value-producing `if`/`switch` branch is empty or lacks a value-producing tail, or the body of a [loop used as a value](#loop-values) does |
| E0228 | error | A call with a bound signature supplies the same parameter twice or uses an unknown parameter name. Drawing members such as `line.set_y1` report a parameter given twice as `E0238`. The compiler may suggest a similar name from the signature. A positional argument after a named one is a parse error. Positional-only interfaces have dedicated diagnostics. |
| E0229 | error | Color literal/value error. Currently emitted by the lexer for a malformed hex color literal — a `#` followed by anything other than exactly 6 (`#RRGGBB`) or 8 (`#RRGGBBAA`) hex digits. (Reserved for the remaining `color.*` function/value errors as they land.) |
| E0230 | error | `input.*` declaration error: a non-constant argument (`input.int(close)`), a wrong-typed default (`input.int("x")`), a numeric default outside its declared `minval`/`maxval` or absent from its `options` list, `minval`/`maxval`/`step` combined with `options`, a malformed `options` list, a missing `defval`, too many arguments, an `input.source` default other than the eight price series and `volume`, or an `active` condition with more than 256 parts or 64 nested levels once the variables it reads are replaced by their values. One with more than 64 parts is refused as well after such values have 1,048,576 parts together in one script. (Named-argument binding errors for `input.*` are `E0228`, shared with every other call.) |
| E0231 | error | Reserved for deferred time-argument errors; never emitted |
| E0232 | error | Reserved for deferred `request.*` argument errors; never emitted |
| E0233 | error | A literal history offset exceeds the most history its series keeps: 10,000 bars for `open`, `high`, `low`, `close` and `time`, and 5000 for everything else. A literal offset within that limit needs no declaration: it makes the history buffer (500 bars, or the declaration's `max_bars_back=N`; the largest `max_bars_back(var, N)` call raises it too) as deep as itself, at most 5000. An invalid `max_bars_back` argument itself is `E0219`; any other offset past the limit, also a constant name, is the structured runtime error `HistoryBufferLimitExceeded`. A constant name in a requested expression can have no limit. See [`runtime.md`](runtime.md). |
| E0234 | error | Collection type-argument / element-type error. This covers malformed/unknown generic types, an element/key/value that does not match its array/map/matrix type, incompatible collection operands, invalid dimensions/index argument types, and unsupported nested shapes. The only implicit element coercion is int → float widening. |
| E0235 | error | Collection operation/receiver error. The receiver is not the required array/map/matrix type, an operation is unavailable for that element type (for example, `array.every` on strings), or a collection call uses a disallowed argument form or attempts to write through a known historical ID. |
| E0236 | error | User-defined type declaration error, including a field default that is a function call or other expression rather than a literal, a built-in variable or constant, or an enum member |
| E0237 | error | User-defined type field or method resolution error |
| E0238 | error | Drawing-API error. A call to an unknown drawing member (`line.foo`), a getter/setter naming an unknown field, a wrong-arity or wrong-receiver-type drawing call, or an unknown, repeated, or missing `table.cell` parameter. Constructors, `copy`, and some setters report a wrong argument count as `E0204` or `E0237` (see **Drawing objects**). (A getter or a copy of an `na` drawing object returns `na`, and a setter or a delete on one is a no-op. A table-cell function on an `na` table is a structured **runtime** error, `NaFieldAccess`, not this compile code.) |
| E0239 | error | Enum error. A duplicate enum name, a name or title shared by two members, an enum with the name of a built-in type or namespace (`enum ta`), or a reference to a member that the enum does not declare (`Signal.typo`). (`E0236`/`E0237` are the type-declaration and field/method-resolution errors, described in the [User-defined types](#user-defined-types) section.) |
| E0240 | error | Script-kind conflict: a script declares more than one of `indicator(...)`, `strategy(...)`, `library(...)` (they are mutually exclusive) |
| E0241 | error | Strategy primitive/getter used without a `strategy(...)` declaration (order primitives, getters, per-trade accessors, risk rules, conversions) — see the [broker-emulator contract](runtime.md#strategies-the-broker-emulator) |
| E0242 | error | A statement that is a `request.*` call and not the last one of its block (see unused requests in [statements](#statements-and-scoping)). A direct request in an export of a library with dynamic requests disabled. A request in local scope or under unresolved if/switch control, or a changing selector or identifier, when `indicator`, `strategy` or `library` sets `dynamic_requests=false`. Also `na` written as an identifier or as the currency of a scalar `request.*` call, and a [currency](runtime.md#currency-of-dividends-earnings-and-financials) of one that can change with `dynamic_requests=false`. For `request.security` this also covers unsupported or oversized [fixed selectors](runtime.md#symbols-and-timeframes-that-are-worked-out-in-the-run), including restrictions on loop writes and `for` bounds, a malformed or out-of-range constant timeframe, a [merge setting](#merge-settings-of-requests) that is not known when the script is compiled, or `gaps_on` or `lookahead_on` for a plain price of an external literal symbol or a [per-execution price](runtime.md#prices-selected-on-each-execution) whose symbol may be external. A `calc_bars_count` other than 0 is E0242 for another symbol, for one that the run works out, and for a changing selector: it [applies to the chart's own symbol](runtime.md#limiting-the-history-of-a-request). With `dynamic_requests=false`, a changing symbol of `request.security_lower_tf` is E0242 too. |
| E0243 | error | Library/import/export error: an unresolved `import` in the script or in a library (path absent from the provided source map), a duplicate `import` alias in either, in the editor tools the mark at the import of a library with an error, an `export` in a non-library script, a call to a private (non-exported) function through an alias, a library that exports nothing, an imported export that depends on a library-global object, or a library source that is oversized, fails to parse or declares a version below 6 |
| E0244 | error | A `request.security(...)` expression that cannot run on the requested bars. [`syminfo.cftc_code`](runtime.md#the-cftc-code-of-a-symbol) must be the whole expression and needs the chart's timeframe. A [changing selector](runtime.md#prices-selected-on-each-execution) accepts only one unmodified price source. With fixed selectors on the chart's own symbol the message names what it uses or changes: a change to a collection, an object or a drawing that the script holds outside of the request, a collection or an object that the call's own statement changes before the call, state that a `once` block or the initializer of a `var` around the call changes, or something that a loop around the call changes, a projected close, trading day or confirmation flag (`time_close(...)`, `time_tradingday`, `barstate.isconfirmed`, `barstate.islastconfirmedhistory`), a read of which bar of its session it is (`session.isfirstbar`, `session.islastbar` and their `_regular` forms), a `varip` variable, an object with a `varip` field, another request (except one of `syminfo.cftc_code`), a drawing, `log.*`, `alert`, `math.random`, `strategy.*`, a host value of the chart's bars alone, or a result other than float, int or bool. For another symbol the host evaluates the expression, which can hold constants, OHLCV/derived prices, fixed history reads, unary negation, arithmetic, and `ta.sma`, `ta.ema`, `ta.change`, `ta.rsi`, `ta.atr`, `ta.wma`, `ta.hma` and `ta.vwma` with constant lengths; `ta.macd` with constant lengths is rewritten into `ta.ema`. It cannot hold a bool, the fraction of an `int / int` or an int of which a part can reach 2^53, it cannot be over 200 levels deep or take over 65,536 steps once its variables are replaced by their values, nor take the expanded requests of the script together over 1,048,576 nodes or the work to expand them over 8,388,608 steps, and it cannot depend on what a loop around the call changes either. The same holds for a symbol that the run works out, such as `input.symbol("")`, because it can be another one. For every symbol, the end of a `for` holds only requests of a float or a bool that published versions accept there; any other is E0244, whatever it depends on, such as one with a `calc_bars_count`, or E0242 where its symbol or timeframe is the reason ([Requests in loops](runtime.md#requests-in-loops)). Once the compiler has analyzed over 262,144 expressions, those of functions once for each call, for requests that a loop then refused, each later request in a loop is E0244 without being checked. See the [`request.security` runtime contract](runtime.md#requested-expressions-that-run-as-programs). |
| E0245 | error | Order-flow footprint accessor error (`footprint.*` / `volume_row.*`): wrong arity, a receiver that is not the expected footprint/volume-row object, or named arguments after the leading string of PineWASM's own `request.footprint` form |
| E0246 | error | Restriction on a chart-feed-only `request.*` interface. `request.security_lower_tf` accepts its seven canonical positional/named parameters but requires [the chart's own symbol](runtime.md#the-symbol-of-a-lower-timeframe-request) and a fixed timeframe selector. Another symbol is E0246 when the compiler knows it, and stops the run when only the run knows it. A timeframe input uses its default host key. Its expression can be [a calculation](runtime.md#expressions-on-lower-timeframe-bars). The message names what one that cannot run uses or changes: the time of a lower-timeframe bar (`time`, `hour`, `session.*`, `time(...)`, `timeframe.change(...)`, confirmation flags), which the host does not supply, a result that is no float, int or bool, or anything that `E0244` names for a request that runs as a program. |
| E0247 | error | Reserved for `ta.pivot_point_levels` type errors; never emitted. A type that is not a string is `E0205`, and an unknown pivot system stops the run (`Unsupported`) |
| E0248 | error | Numeric builtin argument is statically outside its valid range, such as `math.round` precision outside `[0, 100]` or a `request.footprint` row size below 1. At run time a precision is clamped and a `request.footprint` argument is an error |
| E0249 | error | `//@version=` below 6, in the script in any accepted spelling or in a library that it imports in exactly that spelling. PineWASM implements version 6 semantics only, so the source must be migrated first; `pinewasm migrate` rewrites older source (see [migration.md](migration.md)). If a line such as `// @version = 2` is the release number of the script itself, add `//@version=6` on a line of its own |
| E0251 | error | A `strategy.risk.*` argument cannot be evaluated ahead of the script. Either it is too large: with the variables it reads replaced by the expressions that define them, it has more than 4096 expression nodes or 256 nested levels, or the risk arguments of the script have more than 262144 nodes together. Or it has no single value: it stands in a loop and reads a variable that the same loop changes |
| E0252 | error | The compiler cannot prove that a persistent value or request control is fixed before a metadata or other weak-qualified consumer. A possible later write can reach an earlier read across executions. This is a local compiler limitation, not a claim that the script is invalid; data and per-bar paint keep their runtime meaning. |
| E0253 | error | A script limit is exceeded: more than 64 plot counts (reported once, with the script's total), or more than 1,200 variables declared in one scope. |
| E0254 | error | Cannot use a plot-family call or `alertcondition()` in local scope |
| E0255 | error | An indicator has no output, or a strategy has neither an output nor an order placement command. |
| E9999 | error | Internal compiler error (a compiler bug, not an error in the script) |
| W0001 | warning | Script has no `indicator(...)`, `strategy(...)`, or `library(...)` declaration |
| W0002 | warning | Expression result is discarded. Side-effect-first drawing creation, `array.pop`/`array.shift`/`array.remove`, and `matrix.remove_row`/`matrix.remove_col` calls are exempt because their optional return values may be ignored. The result of a `request.*` call has `W0017`. A tuple `[a, b]` that [nothing reads](#tuples) warns also at the end of a block, but not as the last tuple of a function that is called as a statement |
| W0003 | warning | `//@version=` value above 6 (treated as 6), in the script or in a library it imports |
| W0004 | warning | A materialized history site, a stateful builtin call, or a function reading its parameter or local history can miss bars. A [variable such as `ta.obv`](#variable-style-stateful-built-ins--taobv-tavwap-and-friends) never does. Inside a **series-controlled** conditional branch (an `if`/`switch` **statement or expression** branch), a slot-based site stores nothing on bars where the branch does not execute: `[n]`, `ta.change`, `ta.mom` and `ta.roc` read the last value stored as of the requested bar (before the first one, `false` for Boolean results and `na` otherwise), and `ta.sma` gets no observation. An engine-backed site's state freezes on those bars (see [`runtime.md`](runtime.md)). Input/simple-controlled branches are run-stable and do not warn. Inside a `var` initializer the construct executes only once. Inside a [loop body](#stateful-calls-in-a-loop-body) it can execute several times on a bar, or not at all. Series-controlled ternary (`?:`) branches warn too, because only the selected arm runs (see [the ternary conditional operator](#the-ternary-conditional-operator)) |
| W0005 | warning | A repeated `//@version=` directive, which is ignored (the first one applies) |
| W0006 | warning | A variable shadows a built-in variable |
| W0007 | warning | More warnings than a compile reports. The first 1,000 are listed and this one, after them, says that the rest were left out. It has no label |
| W0008 | warning | A stateful builtin or a function reading its own history appears on the lazily evaluated right-hand side of `and` or `or`, so some bars can skip it and its history can drift. Evaluate the call once before the boolean expression and reference its result. |
| W0009 | warning | A stateful call appears in a ternary branch. Only the selected arm runs, so the call's history can advance unevenly; evaluate it before the conditional and select its saved result. |
| W0010 | warning | An int argument of a stateful call, such as a window length, is calculated from an input and keeps the value that the input defaults give, so a selected input value does not change it. Calculated lengths follow the selected inputs on the chart and in requests on the chart's own symbol, so this is reported only where that is not possible: inside a request for another symbol (`request.security("MARKET:ACME", "1D", ta.sma(close, n + 1))`) or for one that the run works out (there a length that the program can carry, such as `n + 1`, keeps the default only when it is another symbol than the chart's, and one such as `n / 2` always does), for a direct `ta.atr` input inside a request for another symbol, for a length such as `n / 2` or a negated `ta.atr` length (`ta.atr(-n)`) in a request that cannot run as a [program](runtime.md#requested-expressions-that-run-as-programs) because of the loop around it, and for a [pivot width](#pivot-widths) such as `n / 2`. Reported once for each argument and value, and for a request only when the script has no error. |
| W0011 | warning | The `active` condition of an input has no description for the host, so the input always stays enabled, also where the condition is false. Examples are a value taken from a destructured tuple, from a variable that an `if` changes, and from a built-in call that hosts do not evaluate (`math.round(x, 1)`) |
| W0012 | warning | An int that `request.security_lower_tf` returns can have a fraction, because an uneven `int / int` reaches it. Its int array keeps the whole part. Request `float(x)` to keep the fraction, or `int(x)` if you want the whole part |
| W0013 | warning | The script has no version line, and is treated as version 6. A script for an earlier version can give other results then. Add `//@version=6`, or state the earlier version and [migrate](migration.md) the script. Not reported for an imported library, nor when the script does not parse |
| W0014 | warning | `request.quandl` refers to a retired data feed. Evaluating the call stops the script unless `ignore_invalid_symbol` is true. |
| W0015 | warning | A constant title of an output other than `plot`, or the `shorttitle` of `indicator`, whose text the compiler does not know, such as `string(5)`, `"a" + na`, the result of an `if` or `switch`, or a variable that `:=` changes. The output has the name that it has without a title |
| W0016 | warning | A loop changes a variable that the fixed symbol or timeframe of a `request.security(...)` call in it comes from, after the request. Every pass requests the value from before the loop, so the new value is not requested. Copy the value to a variable before the loop to keep it, or write a request for each value (see [requests in loops](runtime.md#requests-in-loops)). Reported once for each request and variable |
| W0017 | warning | The result of a `request.*` call is not used where that is accepted, such as at the end of an `if` block. The call still runs. Use the result, remove the call, or assign it to `_` (see unused requests in [statements](#statements-and-scoping)). It takes the place of `W0002`, and is reported once for each statement |
| W0018 | warning | A constant bool setting of `indicator` or `library` whose value the compiler does not know: `overlay`, `dynamic_requests`, and for `indicator` also `explicit_plot_zorder` and `behind_chart`. Examples are the result of an `if` or `switch`, a variable that `:=` changes, and a name from a tuple. The setting keeps its default. Write `true` or `false` directly, or use a named constant, a comparison or a ternary |
| W0019 | warning | An argument of `indicator()` or `strategy()` does not apply as written. A `max_lines_count`, `max_labels_count` or `max_boxes_count` above 500, or a `max_polylines_count` above 100, is held at that limit. `linktoseries`, which the Pine reference does not list, has no effect |

Every code is defined once as a constant in `pinewasm_span::codes` (with its
canonical meaning as the doc comment); emission sites reference the constants,
never raw string literals, so this table and the compiler cannot silently
disagree on a code's identity.

A diagnostic for a name that is not known (an identifier, a function, a
method, a named argument, a type) may carry the note ``did you mean `X`?``,
where `X` is a known name within two edits of the one written, comparing the
first 32 characters of each. The nearest name is offered, and among equally
near names the first in name order, so a script always gets the same
suggestion. A compile stops searching for these notes once it has looked at
1,048,576 candidate names; the search under way when it gets there finishes.
That is about 1,400 distinct unknown identifiers or functions, each of which
is searched for once however often it is used. A script with more gets the
later diagnostics without the note, and is otherwise diagnosed the same.

A compile reports at most 1,000 errors and 1,000 warnings: the first of each,
in the order the compiler found them. A source can be wrong in far more places
than that (1 MiB holds half a million unknown names), and holding a diagnostic
for each costs memory in proportion. When there are more, the list
ends with `E0002` (errors were left out), `W0007` (warnings were left out), or
both, `E0002` first. Neither has a label, because it is about the list and
not about a place in the source.

- The two limits are separate. Warnings never take the place of an error, and
  a list that left an error out still holds errors, so what is left out never
  changes whether a compile succeeds or the program it produces.
- The limits cover the compile as a whole: the main source and every library
  together, and the lexer, the parser and the analyzer together. Each of
  those applies the same limits when it is called on its own.
- The limits are on how many diagnostics are reported. One diagnostic can
  still be long when its message quotes a long name from the source.
- Fix what is reported and compile again to see what remains.

## Current coverage boundaries

This language reference explains the implemented core and selected
interfaces; it is not an exhaustive support inventory. The generated
[`coverage matrix`](pine-v6-coverage.md) is authoritative for every
builtin, overload, and compatibility qualification. Its rows link to the tests
that gate each status. If this narrative and the matrix ever disagree, use the
matrix and its cited tests.

The current high-level boundaries are:

- **Language and types.** `var`/`varip`, explicit annotations (including
  drawing, UDT, and enum types), UDT construction/fields/methods, enums,
  counted and collection loops, `while`, `switch`, user functions, and
  library function import/export are implemented. `matrix<T>` and `map<K, V>`
  annotations are implemented (see
  [Type annotations](#type-annotations)). Remaining tracked subsets include
  input-of-UDT; per-field UDT history; and
  test coverage for `matrix<UDT>` operations beyond construction, `get`/`set`,
  `rows`/`columns`, and field sorting.
- **Collections and drawings.** Arrays (including `every`/`some` and drawing
  arrays), maps, and the documented matrix surface are implemented, as are
  `chart.point`, line, label, box, table, polyline, and linefill objects. The
  matrix records exact numeric-domain, rendering, object-cap, and garbage-
  collection qualifications rather than treating a namespace as all-or-none.
- **Outputs, strategy, and realtime.** Plot-family outputs, plot handles,
  fills/horizontal lines, color/display metadata, the broker-emulated strategy
  surface, realtime rollback, `varip`, `barstate.*`, and bounded history rings
  are implemented. Headless rendering metadata and overload differences
  remain per-row qualifications in the matrix and [`runtime.md`](runtime.md).
- **Requests and chart context.** With fixed selectors, `request.security` supports same-feed
  resampling and takes any expression for a float, an int or a bool on the chart's
  own symbol, but for the ones that `E0244` names. Its symbol and timeframe may be
  [worked out in the run](runtime.md#symbols-and-timeframes-that-are-worked-out-in-the-run)
  from inputs and the chart's properties. With dynamic requests enabled the
  interpreter also accepts [a changing symbol or timeframe](runtime.md#prices-selected-on-each-execution)
  for one unmodified OHLCV or derived price. `calc_bars_count`
  [limits the history](runtime.md#limiting-the-history-of-a-request) of a request for the
  chart's own symbol. The host can supply named bars
  and [rerun with any missing feeds](browser.md#supplying-feeds-on-demand).
  `request.financial` and the other scalar requests accept [changing
  identifiers](runtime.md#identifiers-read-on-each-execution) in the same way. Dividends,
  earnings and financials in [another
  currency](runtime.md#currency-of-dividends-earnings-and-financials) read a series of their
  own, which the host supplies.
  External requests, `request.security_lower_tf` and `request.seed` are host-data interfaces with
  explicit `na`/empty defaults. `ignore_invalid_symbol = false` does not stop a run
  whose data is missing. `request.security_lower_tf` reads only [the chart's own
  symbol](runtime.md#the-symbol-of-a-lower-timeframe-request), which an input or
  a changing string can name. Time/session functions, calendar values,
  `syminfo.*`, and `timeframe.*` are substantially implemented, with exact
  resampling, calendar, metadata-default, and no-intrabar-feed boundaries
  recorded in the matrix. Standalone WebAssembly serves same-symbol requests
  over fixed widths and over calendar weeks and months (`W`, `2W`, `M`, `3M`)
  on a fixed-offset exchange clock or an exchange time zone the module
  carries, and answers `timeframe.period ==` or `!=` a string known at build;
  [`aot.md`](aot.md) lists the cases it still refuses.
- **Builtins and overloads.** `math.*`, `str.*`, `color.*`, `input.*`, and the
  implemented `ta.*` catalog include many overloads beyond the examples in this
  file. Treat omission here as omission from the narrative, never proof that a
  symbol is unsupported.

## PineWASM-specific semantic rules

The numbered entries below are stable identifiers, so existing test references
keep their meaning. Each entry states a rule of PineWASM's own that needs
explicit mention. The
[coverage matrix](pine-v6-coverage.md) is authoritative for current
status.

1. **Plot-family calls are global-scope only.** Calls inside an
   `if`, loop, or user function are rejected with `E0254`.
   The diagnostic covers the complete call span and is pinned by
   [`plot_family_calls_in_local_scope_are_rejected_with_e0254_and_full_call_spans`](../crates/pinewasm_semantics/src/tests.rs).
2. **History offsets accept a literal or a numeric expression.** A
   non-negative integer literal takes the compile-time fast path (up to
   5000 bars back, or 10,000 on `open`, `high`, `low`, `close` and `time`,
   `E0233` beyond); an `int`- or `float`-typed
   expression (`close[n]`) is resolved at run time, rounding fractional
   offsets down, and has the same limits.
   A non-negative dynamic offset above them raises
   `HistoryBufferLimitExceeded`. On a live bar, a variable or a calculation also
   raises it past the history buffer that the historical bars settled. Unavailable history,
   including offsets before bar 0, yields `false` for Boolean results and `na`
   otherwise.
   A nonnumeric offset is `E0210`. Negative-offset and `na`-offset behavior
   remains **assumed**, with existing tests pinning the local behavior.
3. **`and`/`or` short-circuit, and [a bool is never `na`](https://www.tradingview.com/pine-script-docs/language/type-system/#bool).** The rhs is skipped exactly when the lhs alone decides
   (`false and …`, `true or …`), so a guarded rhs never runs — its runtime
   faults (an out-of-bounds `array.get` behind a size guard) never fire and
   its stateful `ta.*` calls do not execute on skipped bars (the behavior
   W0008 warns about). A bool result without data is `false`, so `not` of it is
   `true`. Examples are a missing key of a map with bool values, `ta.valuewhen`
   of a bool before its first occurrence, a string test on a missing string, and a
   requested bool on a bar without a value. See
   [`runtime.md`](runtime.md#bools-without-data) for all of them.
4. **A comparison with a missing value yields `false`**, for all six operators,
   also `!=` and also inside a requested expression. A declaration such as
   `string s = na` stores empty text instead, which equals `""`. A comparison with
   the literal `na` is `E0207`. Use `na(x)` to test for `na`.
5. **An `if` condition without data is false** (the branch is not taken), as
   every bool without data is.
6. **Division by zero, any non-finite float result, and any int overflow
   produce `na`** so NaN/±Inf and wrapped integers never enter the value
   domain and every "no meaningful value" state funnels through one
   representation. (Int overflow → `na` and the sign-of-dividend `%` rule
   are **assumed** behaviors, pinned by tests — see the operator rules
   above; `int / int` keeps its fraction.)
7. **Non-finite input data (NaN/±Inf in OHLCV arrays) reads as `na`** for
   the same reason: data holes should behave like missing data, not like
   propagating NaNs.
8. **`//@version=` values below 6 are rejected (`E0249`)** because PineWASM
   implements only version 6 semantics. `pinewasm migrate` rewrites older
   source. Values above 6 compile with a warning (`W0003`) and version-6
   semantics. So does a script without a version line (`W0013`), which Pine
   itself reads as version 1. Imported libraries follow the same rule for a
   line that starts with exactly `//@version=`.
9. **Current compatibility note — `varip`, realtime rollback,
   `barstate.*`, and bounded history storage are implemented.** An optional
   `RunOptions.realtime` segment replays ticks on the last bar(s) with PineWASM's
   rollback semantics: all non-`varip` state is restored to the bar's
   start before each tick, and only bar-close values commit. `varip`
   opts a slot out of that rollback so it persists across ticks; the seven
   `barstate.*` predicates expose the driver's bar/tick state as
   `series bool`. A literal offset past the buffer limit of its series is `E0233`,
   and a dynamic offset past it, or on a live bar past the history buffer, is
   `HistoryBufferLimitExceeded`. User-slot
   history is stored in a bounded ring sized from the compiled history depth,
   not one cell per slot per bar. (`var` and `:=` behave identically to before
   on historical bars.) See [`runtime.md`](runtime.md),
   [`slot_history_is_a_ring_not_one_cell_per_bar`](../crates/pinewasm_vm/src/tests.rs),
   and
   [`varip_counts_ticks_var_counts_bars`](../crates/pinewasm_vm/src/tests.rs).
10. **Strings support the `\n` `\t` `\"` `\'` `\\` escapes.** A backslash
    before any other character is dropped and the character stays.
11. **Tabs count as 4 columns** in indentation measurement — a fixed,
    documented rule; scripts
    that mix tabs and spaces get deterministic block structure.
12. **Logical negation requires a boolean operand.** For numeric `a` and
    `b`, write `not (a > b)`. The ungrouped form `not a > b` fails with `E0207`.
13. **Script-declaration and output titles are constant string expressions.**
    A literal, a name for one, a join, a choice with a constant condition and a
    text function on constants are accepted. A value of another type is `E0205`.
    An `input`, `simple` or `series` string is `E0206`. `str.tostring` and
    `str.format` give at least a `simple` string, even for constants. A
    script or `plot` title that the compiler does not know is `E0205`. Any
    other title without a known text, and such a `shorttitle` of `indicator`,
    is left out with warning `W0015`, and the output has its default name.
    Examples are the result of an `if` or `switch` block, a variable that `:=`
    changes, a `varip` variable, a part of a tuple, `string(5)` and `"a" + na`. A title that is itself `na` means no title in
    `plotshape`, `plotchar`, `plotarrow`, `plotcandle`, `plotbar`, `hline`,
    `bgcolor`, `barcolor` and `fill` (assumed). `plot(title=na)` is `E0205`.
    A name for `na` of `string s = na` holds an empty text.
14. **TA length rules depend on the builtin and execution route.**
    `input.int` declarations, aliases, and simple-int helper parameters retain
    their input dependency. Host overrides resize slot-based `ta.sma` /
    `ta.change` windows and engine-backed integer parameters, including
    `math.sum`, without recompiling. Most lengths take any `simple int` and
    reject one that changes between bars with `E0219`; documented dynamic
    forms such as `ta.sma` and `ta.wma` accept that too, with their stated
    native/hosted limits. Input-backed lengths inside `request.security` on the
    chart's own symbol work for every `ta.*` function; for another symbol they
    are `E0244` or keep the default (`W0010`). Literal and
    worked-out request symbols and timeframes, plus unchanged numeric source expressions,
    retain their provenance through nested helper parameters; persistent selector
    arguments are not frozen. Fixed history on unchanged numeric aliases and
    helper parameters applies to the reconstructed requested-context expression,
    including input-selected sources. Integer-input history offsets bind to each run's selection in direct reads and forwarded helper parameters; arithmetic and numeric casts over input offsets bind per run. An offset that varies with the bars, such as `close[bar_index % 3]`, runs as a [program](runtime.md#requested-expressions-that-run-as-programs) on the chart's own symbol and stays `E0244` for another one. See
    [`security_input_history_binds_selected_offset_in_direct_and_nested_helpers`](../crates/pinewasm_vm/src/tests.rs),
    [`input_history_round_trips_and_rejects_malformed_bindings`](../crates/pinewasm_csil/src/tests.rs),
    [`security_helper_history_uses_requested_price_and_sma_history`](../crates/pinewasm_vm/src/tests.rs),
    [`security_helper_history_preserves_input_source_overrides_and_constant_offsets`](../crates/pinewasm_vm/src/tests.rs),
    [`security_nested_helper_preserves_selectors_and_requested_source_context`](../crates/pinewasm_vm/src/tests.rs),
    [`security_nested_helper_does_not_freeze_persistent_or_chart_reactive_arguments`](../crates/pinewasm_vm/src/tests.rs),
    [`ta_input_lengths_compile_once_and_match_changed_defaults`](../crates/pinewasm_compiler/tests/inputs.rs),
    [`runtime_ta_input_lengths_match_recompiled_defaults_and_vm`](../crates/pinewasm_aot/tests/differential.rs),
    and [`ta_length_sweeps_reuse_one_standalone_wasm_instance_and_match_changed_defaults`](../crates/pinewasm_aot/tests/standalone_wasm.rs).
15. **`math.random` is deterministic per run** — the VM owns a fixed
    counter-based PRNG (splitmix64) keyed by the optional `seed` argument.
    A call without it uses the app's `randomSeed` run option, or a fixed
    built-in seed. The same program, data and options always reproduce the
    same draws, and an app gets others with a new `randomSeed`. See
    [`runtime.md`](runtime.md#mathrandom-determinism).
16. **Explicit type annotations provide an expected type for `na`.** Scalar/color, `array<T>`, drawing, UDT, and enum annotations are
    implemented, so declarations such as `float x = na`, `Point p = na`, and
    `Signal s = na` compile. An unannotated `x = na` still has no inferable
    type and is `E0220`, matching the need for an expected type. See
    [Lexical structure](#lexical-structure) and
    [`annotation_with_na_initializer_types_the_variable`](../crates/pinewasm_semantics/src/tests.rs).
17. **`?:` is lazy.** An out-of-bounds read or `ta.*` call in the unselected
    arm never runs. Ternaries with a non-literal arm lower to real branch
    blocks, so only the selected arm runs, as with `if`/`switch` expressions. Pinned by
    [`ternary_does_not_advance_unselected_ta_state`](../crates/pinewasm_vm/src/tests.rs),
    [`ternary_size_guard_skips_out_of_bounds_get`](../crates/pinewasm_vm/src/tests.rs),
    and [`series_ternary_branch_history_sites_warn_w0004`](../crates/pinewasm_semantics/src/tests.rs).
18. **A loop body can repeat only the stateful calls that keep one value per
    bar.** The [list](#stateful-calls-in-a-loop-body) has the history of an
    expression, `ta.sma`, `ta.wma`, `ta.change`, `ta.highest` and `ta.lowest`.
    Any other stateful call would advance several times per bar, so PineWASM
    rejects it (`E0222`). The same applies
    to a stateful call among the statements that a `while` condition must run
    for every check, and to a `ta.*` call in the end of a `for` that cannot be worked
    out again, such as an EMA whose source changes in the loop. The
    rule does not apply to the expression of a `request.security` call, which runs
    once for each requested bar ([Requests in loops](runtime.md#requests-in-loops)).
    Pinned by
    [`stateful_ta_in_a_loop_body_is_e0222`](../crates/pinewasm_semantics/src/tests.rs),
    [`state_with_one_value_per_bar_in_a_loop_body_is_w0004`](../crates/pinewasm_semantics/src/tests.rs),
    [`a_stateful_call_that_would_run_for_every_check_is_e0222`](../crates/pinewasm_compiler/tests/while_condition.rs)
    and
    [`an_invariant_call_runs_once_per_bar_in_the_end_of_a_for`](../crates/pinewasm_compiler/tests/pivot_widths.rs).

19. **Loop-local scoping mirrors branch scoping (assumed).** The counter is
    immutable inside the body (`E0217`), and the loop body is a nested scope
    like an `if` branch (declarations do not leak, `:=` joins `series`). The
    precise loop-local history semantics are **assumed**. The loop bound is
    re-evaluated on each iteration and is pinned by
    [`for_end_boundary_is_reevaluated_each_iteration`](../crates/pinewasm_vm/src/tests.rs);
    the local runtime reports a generic `UserError` for a nonpositive step.
20. **Function bodies and defaults resolve names at their definition.** Every
    call is inlined at its call site, but a body's free names, and an omitted
    parameter's default, resolve in the function's own scopes and then the
    globals. A caller's parameter or local cannot stand in for the global the
    definition names, pinned by
    [`a_body_reads_the_global_not_a_caller_parameter_of_the_same_name`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs)
    and
    [`a_default_reads_the_global_not_a_caller_parameter_of_the_same_name`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs).
    A body and its defaults also see only the globals declared above the
    definition: a global declared after the definition but before the call is
    `E0201` (or the built-in of that name; a call of the function is then
    `E0211` for shadowing and using it), pinned by
    [`a_global_declared_below_the_definition_is_unknown_in_the_body`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs),
    [`a_global_declared_below_the_definition_is_unknown_in_a_default`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs)
    and
    [`a_library_function_sees_only_the_library_globals_above_it`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs).
21. **Calls to user functions do not depend on definition order.** PineWASM collects
    every function and method definition before analyzing statements, so a
    call may name one defined below it, from the top level or from another
    body, pinned by
    [`calls_to_user_functions_do_not_depend_on_order`](../crates/pinewasm_compiler/tests/function_lexical_scope.rs).
    This accepts calls to functions defined below the call. A call can
    resolve differently only when a definition below it shares the called
    name: PineWASM chooses among every overload of the name, and a user method
    defined below a call takes precedence over a built-in method of the same
    name if it fits the arguments (`a.sum()` on an `array<float>`). If no user
    method fits, the call uses the built-in method. A plain user function
    cannot take a built-in function's name (`E0211`). Recursion is still
    `E0224`, and a body's globals still follow its own definition (entry 20).

### Numeric types and declarations

The int/float numeric tower covers these cases:
`bar_index` is typed `series int`, and `int` is a
real type — see
[`bar_index_is_int_and_supports_modulo`](../crates/pinewasm_vm/src/tests.rs)
and the [coverage matrix](pine-v6-coverage.md). Reassignment is provided by
the `var`/`:=` feature (see
[`var_counter_increments_across_bars`](../crates/pinewasm_vm/src/tests.rs)),
while same-scope `=` redeclaration remains `E0211`, matching the
declare-versus-reassign distinction. History on compound expressions is
supported through implicit slot materialization: `(a - b)[1]` compiles through
a hidden series slot (see [History references](#history-references) and
[`compound_history_is_na_on_bar_zero`](../crates/pinewasm_vm/src/tests.rs)),
and `E0215` is reserved.

### Integer `ta.median`

`ta.median` of an `int` source returns an `int` and truncates its result
toward zero, in two cases that the result alone cannot tell apart:

- an even window of whole ints, whose median is the midpoint of the two
  middle values (`ta.median` over 1 and 2 is 1, not 1.5);
- an `int` source that holds a fraction (`n / 2 + bar_index` with `n = 7`
  over three bars gives 4, where the same `float` source gives 4.5).

Keeping the fraction in the second case would also turn the first into 1.5.
The truncation is the implemented behaviour and is pinned by tests
(`crates/pinewasm_vm/src/tests/ta_int_forms.rs`); changing it is
a deliberate change of those pins. `ta.mode` and `ta.range` have no such
ambiguity (a mode is one of the window's values, a range a difference of
two) and keep the fraction of a fractional `int` source, as `ta.valuewhen`
and `fixnan` do. Where such a result is written to an integer-only place
(an `int` array, map, matrix or field) the whole part is stored. Cast the source with `float()` to get the float median.

## Fractional `int / int` results

Arithmetic on two `int` operands has a static `int` type, including `/`,
while an uneven quotient keeps its fractional runtime value. PineWASM keeps
the fraction in an `int / int` result. Version-specific behaviour, if ever
added, is a separate design question; the compiler accepts and executes
version 6 source.

| Expression | PineWASM result |
| --- | ---: |
| `int x = 5 / 2; plot(x)` | 2.5 |
| `int x = a; x /= 2; plot(f(5))` inside `f(int a)` | 2.5 |
| `array.get(array.from(10, 20, 30, 40), 5 / 2)` | 30 (index 2) |

Tests in this repository cover integer-division reassignment.

PineWASM gives `int / int` its static `int` type and emits `PineIntDiv`.
The VM stores a whole quotient as an exact `Int` and a fractional quotient as
a `Float`, then carries that fraction through subsequent statically-int
arithmetic and `IntToF64`. The `IntDiv` opcode still truncates, for serialized
programs that use it. Integer-only consumers read the whole part (next
section). The interpreter-hosted WebAssembly tier runs every program
containing `PineIntDiv`. Native typed `i64` lanes cannot represent a
fractional int cell, so the native tier accepts `PineIntDiv` only where the
quotient never has to live in one: a quotient that is widened at once, kept
in a slot that is only widened or plotted, compared directly against an
integer, or read at once by `int()`, `math.floor`, `math.ceil` or
`math.round`. Any other kept quotient is carried as float code, on the chart
tier and in the standalone compile alike; a script on the chart tier that hands such a
value to the interpreter host (text formatting, logging) stays hosted. See
`docs/aot.md`.

In the checked-in PineWASM test programs, the [current census](aot.md#8-native-coverage)
distinguishes native chart modules, host-assisted residuals, and standalone
indicator/strategy exports. Reproduce it with `cargo xtask aot-census`; both
census tests pin the supported fixture boundary.

The semantic and VM tests cover the initializer, reassignment,
chained arithmetic, explicit cast, and array index. The tests also validate
the generated interpreter-hosted WebAssembly module, but do not separately
execute its imported interpreter entry point for these cases. Native and standalone WebAssembly use the guarded float-carry lowering
described above for supported retained quotients. Unsupported consumers still
require a tagged fractional representation or an equivalent lowering with the same guarantees. The exact integer arithmetic
path must stay intact: converting every integer slot to `f64` would lose
precision above 2^53.

### Integer-only consumers

A fractional int that only integer-only operands read is given an explicit
`int(...)` when the program is lowered
(`crates/pinewasm_csil/src/fraction.rs`). `reads_whole_part` in that file is
the positive list of such operands: a collection index, size or count, an
element stored in or looked up in an `int` container, a run-time window or
EMA length, a `math.round` precision, a `math.random` seed, a `str.repeat`
count, a `str.substring` or `str.replace` position, a calendar or
`timestamp` argument, a table cell coordinate, a `ticker.linebreak` line
count, a `ticker.pointfigure` reversal, an `int` field or drawing
coordinate. An operand that is not on the list receives the value as it is:
int arithmetic, `?:`, `nz`, `math.abs`/`min`/`max`/`sign`, comparisons,
`float`, `int`/`math.floor`/`math.ceil`/`math.round`, `na`, `bool`, a
history offset, `str.tostring`, `str.format` and `log.*` use the fraction,
and a consumer nobody has classified is left to do what it did before. A
value that is also read as a number, or stored in a variable, keeps its
fraction there; the cast is placed on the reading that needs a whole number.
The cast is an ordinary charged instruction, and a whole part outside the
int range is `na`.

The `reads_whole_part` list is this compiler's own rule, pinned by the
[whole-part tests](../crates/pinewasm_vm/src/tests/fraction_whole_part.rs).
It describes what PineWASM does. With `n = 7` and `n / 2`:

| Consumer | Without the cast | With the cast |
| --- | --- | --- |
| `array.set`/`push`/`insert`/`unshift`/`fill`/`includes`/`indexof` on `array<int>`, `array.new_int` initial value, `matrix.set` and `matrix.new` initial value on `matrix<int>`, `map.put` int key or value, `matrix.new` dimension, `math.round` precision, `math.random` seed, `table.cell` column or row, `ta.ema` run-time length | runtime error | whole part (3) |
| `array.new_*` size, `timestamp` and calendar arguments | no error, wrong result (size 0, `na`) | whole part |
| `array.get` index, `array.slice` bounds, `str.repeat` count, `str.substring` position, `ta.sma` and `ta.highest` run-time length | whole part, truncated by the consumer | same value |
| an `int` field of a user-defined type (constructor or assignment), an `int` element built by `array.from`, a drawing coordinate (`label.new` x, `label.set_x`, `line.new` x2, `box.new` right) | the fraction was stored and read back (3.5) | whole part (3) |

Rows two and four change the value of a script that would otherwise run
without error: a size of 0 becomes 3, an `na` from `timestamp`, a calendar function
or `time(..., bars_back = n / 2)` becomes the value for the whole part, and
a stored 3.5 becomes 3. The last row is the group `Use::Stored` in
`classify`, switched by `STORED_READS_WHOLE`. A fraction that comes
back out of `ta.valuewhen`, `fixnan`, `ta.mode` or `ta.range` (the int forms
that return a source value) is followed: an integer-only operand reads the
whole part of such a result too. `ta.median` of an `int` source truncates
on its own (see "Integer `ta.median`").

### Parser and function regression checks

Line breaks inside parentheses or square brackets allow any indentation. The body of a block expression in a tuple or history offset still needs a new line and a block indent. [The square bracket test](../crates/pinewasm_compiler/tests/block_return_values.rs) exercises tuple declarations, return values and history offsets in and around functions. [`parentheses_wrap_at_any_indent_without_changing_block_scope`](../crates/pinewasm_compiler/tests/block_return_values.rs) checks calls, function parameters, local expressions, and following statements.

Functions called only for effects can end in loops or conditionals containing loops; [`statement_helpers_execute_trailing_loops_and_nested_effects`](../crates/pinewasm_compiler/tests/block_return_values.rs) asserts their state changes and preserves value-producing argument calls. A helper whose value is used returns the [value of its loop](#loop-values).
