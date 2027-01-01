# Pine Script® libraries

PineWASM has first-class support for Pine v6 libraries: a script may
`import Publisher/LibName/Version as alias` and call `alias.fn(...)`, and the
exported function is linked into the program and inlined per call site exactly
like a local function. The compiler resolves imports **against a caller-supplied
source map only, never the network** (`compile_with_libraries`); the host is
what gathers library source and threads it in.

Libraries are a *language* feature. Nothing in this repository downloads,
publishes, or brokers Pine source: a host hands the compiler a source map, and
the compiler links what it was given.

## Host integration

A host compiles a script and its libraries as one multi-source unit by passing
an array of `[importPath, source]` pairs to `compileWithLibraries` or
`compileAndRunWithLibraries`. Nothing is resolved beyond that explicit map.

The JavaScript exports validate and snapshot the supplied library map before
compilation. See the [JavaScript library contract](browser.md#libraries) for
the accepted data shape, string validation, size limits and host prerequisites.

Every library is parsed under its own `SourceId`. `SourceSpan.source` is `0`
for the main script and `i + 1` for `libraries[i]`, so a host can route each
diagnostic to the correct source buffer. An import with no matching map entry
fails with `E0243`.

The map must also hold every library that an imported library imports itself, even
if no called function uses it. A missing one is `E0243`, `unresolved import` with its
path, on the import in the library, with a second label on the script's import
that led there. A host can therefore collect libraries in rounds: compile, add
the paths that these errors name, and compile again until none is left.

The compiler checks each reachable declaration once, including libraries
imported through other libraries. An imported file must declare a library
and export at least one function, method, type or enum. Its title is a
constant identifier made of ASCII letters, digits or underscores and
must not start with a digit. The library's own constant aliases can set
the title, `overlay` and `dynamic_requests`. Importing it leaves the chart's
display settings alone. Unreachable entries in the source map and unrelated
demonstration statements do not participate in this check.

A library is always compiled as version 6. Each reachable library that
declares an older version is therefore rejected with `E0249`, which names
the library and points at its `//@version=` line. A second error, `E0243`,
marks the `import` statement. `pinewasm migrate` rewrites version 5 source
(see [migration](migration.md)). A version above 6 compiles with warning
`W0003`. A library without a version line counts as version 6, without the
warning that a script gets. Only a line that starts with exactly `//@version=`
counts here: `// @version = 2` is read as the release number of the library.
When a library is rejected, the version of the script itself is still
reported, so an old script with an old library shows both errors.

Library source may carry `// @function`, `// @param`, and
`// @returns` annotations above an `export`. An embedding application may use
those comments for documentation or editor assistance.

Caller-supplied library source is not part of PineWASM and is not covered by
PineWASM's license merely because the compiler can process it. A host or
distributor is responsible for confirming that it has the rights needed to use
or redistribute that source.

## Compiler linking

Linking adds **no new CSIL opcodes or runtime concepts** — PineWASM implements
it through per-call-site inlining (see [architecture](architecture.md) and
[intermediate representations](ir.md)).
Details of `export`/`import`/namespace isolation are in
[feature coverage](pine-v6-coverage.md) and [language support](language-support.md).

### Aliases with the name of a built-in namespace

An import alias can be `math`, `ta` or another built-in namespace. A function or
method that the library exports then takes the place of the built-in with the
same name, and every other name of the namespace stays the built-in. The
replacement is decided during analysis, so the compiled program is the same as
with any other alias. The one exception is `math`: under that alias, no `math.*`
call is calculated at compile time. The exact rules are in
[language support](language-support.md#grammar).

### Imported object types and enums

Exported types and enums are registered under the library's own identity and
exposed through its import alias. Constructors, typed arrays, and methods can
therefore refer to a library-defined object without losing its type during
linking. Private types remain usable inside the library but are not public
alias members. Two libraries declaring the same type name remain distinct.
The synthetic library tests cover object fields and methods, private names,
and enum/type identity across aliases in separate importers. Each source can
import a given publisher, library and version only once, even if it would
use a different alias the second time (`E0243`). Different versions can
coexist under distinct aliases. Source resolution still uses the
caller-provided map and makes no network request.

### Top-level statement pruning

When linking an import, `resolve_library` keeps globals that a library
function or method can read or assign, including dependencies of private
helpers. It drops unrelated globals and bare top-level expressions such
as plot calls.

An exported function or method cannot declare inputs, even in a parameter
default. The compiler reports `E0243` for a direct input call in every
export, including unused exports. The importing script can create an input
and pass its value as an argument.

When PineWASM expands an imported function or method, it also reports
`E0243` for a dependency on library inputs or library-global arrays, maps,
matrices, drawings and objects. This check follows private helper calls,
omitted defaults, aliases and conditions that decide whether a scalar
is assigned. It only checks indirect dependencies when expanding a call.

For example, a top-level
`a.push(1)` in a library does not run in the importer. An export that
returns `a.size()` would therefore see the wrong size. Pass the array as
a parameter or create it inside the function.

The names in every function and method of a linked library are checked,
exported or not, called or not. A reassigned parameter or global, a plot call,
an unknown name or recursion in an unused function therefore refuses the
importing script. The error carries the library's source id. See
[bodies that no call reaches](language-support.md#uncalled-functions).

## Request policy

A library that sets `dynamic_requests = false` cannot export a function
or method that calls `request.*` directly. The compiler checks the body
and default arguments of every export, including unused ones. It reports
`E0242` at the request in the library's own source. The flag belongs to
the declaring library, including when a script imports it indirectly.

A top-level request or a call in a private helper does not by itself
violate this export rule. When an export is called, the calling script's
request restrictions still apply to its expansion.

## Library-oriented syntax

Library linking exercises a wide slice of the language surface. The following
forms are accepted in library source and in scripts that import it:

| Feature | Notes |
|---|---|
| Single-quoted strings (`'x'`) | Interchangeable with `"x"`; the other quote is an ordinary character inside. |
| Trailing-dot floats (`8.`) | Equal to `8.0`; the dot stays separate before an identifier (`x.field`). |
| Exponent literals (`10e10`, `2.5e-3`) | Float-typed. |
| Line wrapping | A continuation line indented by a non-block amount joins the previous logical line. |
| Typed / qualified parameters | `f(series float src, simple int n, array<color> shades)` — the type and the qualifier are checked, and both take part in the choice of an overload. A parameter literally named after a qualifier still works. |
| `array<T>` of any element / `T[]` sugar | `array<color>`, `int[]`, `MyType[]`. |
| UDT / enum variable annotations | `Settings s = Settings.new(...)`, beyond the drawing types. |
| Compound assignment | `+= -= *= /= %=` desugar to `x := x op e`. |
| `input.*` UI metadata | `tooltip`, `inline`, `group`, `confirm`, and `options` (string, int, float, timeframe, session and enum inputs) — dialog-shaping only, no data-path effect. |
| Negative input defaults | `input.float(defval=-0.1)`, `input.int(-5)`. |
| Numeric `plotshape`/`plotchar` data | Accept `series int/float` as well as `series bool`; PineWASM plots a shape wherever the value is not `na` and not `0` (the `cond ? price : na` idiom). |

Two propagation rules let the compiler accept common length and parameter shapes:

- **Int lengths.** A length can be a literal, a const-valued variable, an
  `input.int(...)` or a calculation from these, such as `n / 2`. The value flows
  into the call through inlined parameters, so `lib.smooth(close, 14)` and
  `lib.smooth(close, input.int(14))` both link. When a host overrides the input,
  the next run uses the selected length without a new compilation. A request for
  another symbol, some requests in loops, and a pivot width calculated in a form
  such as `n / 2` keep the length that the input's default gives, and warn with
  `W0010`. Functions such as `ta.sma` and `ta.change` also accept a
  length that changes from bar to bar. See
  [language support](language-support.md) for the rules of each function.
- **History on a parameter.** A function parameter is a real per-bar slot, so
  `param[i]` indexes the values stored into it each bar — valid even when the
  argument is `simple`-qualified, and for a UDT field that holds a series
  (`kernels.rationalQuadratic(settings.source, …)` where the body does
  `_src[i]`). A literal such as `5[1]` and an enum member such as `E.a[1]` have
  no history and are `E0209`. A drawing list such as `line.all[1]` is accepted.

The linked tests in [`pine-v6-coverage.md`](pine-v6-coverage.md) exercise these
rules with tracked test fixtures and in-memory source maps.
