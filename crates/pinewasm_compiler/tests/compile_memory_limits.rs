//! A few kilobytes of script do not make the compiler hold hundreds of
//! megabytes.
//!
//! The compiler expands a function at each of its calls, so whatever it keeps
//! for each variable, it keeps for each variable of each call. A long constant
//! string takes a few lines (`b = a + a` doubles it), and once every name for
//! it had a copy of its own: a script of 2 KB took over a gigabyte.
//!
//! The allocator of this test binary counts the bytes in use, so its cases
//! share one test and run one after another.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use pinewasm_compiler::{compile, CompileOptions, CompileResult};

/// Rust's default stack for a spawned thread, stated so that `RUST_MIN_STACK`
/// cannot hide a regression.
const STACK_BYTES: usize = 2 * 1024 * 1024;

/// More than any case needs, and less than what any of them needed before.
const MEMORY_LIMIT: usize = 150_000_000;

/// The same for code that calls expand to, up to the limit on that.
const EXPANDED_LIMIT: usize = 400_000_000;

static IN_USE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

impl CountingAllocator {
    fn grow(bytes: usize) {
        let in_use = IN_USE.fetch_add(bytes, Relaxed) + bytes;
        PEAK.fetch_max(in_use, Relaxed);
    }
}

// SAFETY: every call goes to the system allocator with the arguments it came
// with, and counting neither allocates nor touches the memory.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::grow(layout.size());
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        System.dealloc(memory, layout);
        IN_USE.fetch_sub(layout.size(), Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The result of compiling `body`, and the most memory it had in use.
fn compile_measured(body: &str) -> (CompileResult, usize) {
    let source = format!("//@version=6\nindicator(\"Memory\")\n{body}\n");
    let before = IN_USE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let result = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || compile(&source, CompileOptions::default()))
        .expect("spawn the compile thread")
        .join()
        .expect("the compile thread panicked");
    (result, PEAK.load(Relaxed) - before)
}

/// The codes of the errors, without repetitions.
fn errors(result: &CompileResult) -> Vec<&str> {
    let mut codes: Vec<&str> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.code.as_deref().unwrap_or_default())
        .collect();
    codes.dedup();
    codes
}

/// `<name>15`, a string of 65,536 bytes, the longest that the compiler joins.
fn long_string(name: &str, first: &str) -> String {
    let mut lines = format!("{name}0 = \"{first}\"\n");
    for link in 1..=15 {
        let previous = link - 1;
        writeln!(lines, "{name}{link} = {name}{previous} + {name}{previous}").unwrap();
    }
    lines
}

/// `d5`, a string of 51,200 bytes, whose description for the host is small enough to
/// be kept, and `s`, a comparison with it.
fn described_string() -> String {
    let doubled = repeat(5, |n| format!("d{} = d{n} + d{n}\n", n + 1));
    format!("d0 = \"{}\"\n{doubled}s = d5 == \"b\"\n", "x".repeat(1_600))
}

/// `line` for each number below `count`.
fn repeat(count: usize, line: impl Fn(usize) -> String) -> String {
    (0..count).map(line).collect()
}

/// `before`, then 100 calls of a function with 48 lines, each made by `line`.
fn called(before: &str, line: impl Fn(usize) -> String) -> String {
    called_times(100, before, line)
}

/// [`called`] with another number of `calls`.
fn called_times(calls: usize, before: &str, line: impl Fn(usize) -> String) -> String {
    let body = repeat(48, |n| format!("    {}\n", line(n)));
    let calls = "f()\n".repeat(calls);
    format!("{before}f() =>\n{body}    close\n{calls}plot(close)")
}

/// `calls` of a function that has `lines` times the text `line` in a block.
fn called_with(line: &str, lines: usize, calls: usize) -> String {
    let lines = line.repeat(lines);
    let calls = "f(close)\n".repeat(calls);
    format!("f(x) =>\n    y = x\n    if x > 1\n{lines}    y\n{calls}plot(close)")
}

fn assert_compiles_within(limit: usize, name: &str, body: &str, expected: &[&str]) {
    let (result, peak) = compile_measured(body);
    println!("{name}: {} bytes of script, {peak} of memory", body.len());
    assert!(peak < limit, "{name}: {peak} bytes");
    assert_eq!(errors(&result), expected, "{name}");
}

#[test]
fn a_short_script_does_not_take_hundreds_of_megabytes() {
    let long = long_string("v", "ab");
    // Build a valid minute interval in the same 65,536 bytes. Joining
    // 1 + 2 + ... + 32,768 spaces and "1" keeps the source small and
    // reaches the request text budget instead of the syntax diagnostic.
    let interval = format!(
        "{}tf = {}\"1\"\n",
        long_string("v", " "),
        repeat(16, |n| format!("v{n} + "))
    );
    let described = described_string();
    let literal = format!("v = \"{}\"\n", "x".repeat(60_000));
    let title = format!("enum E\n    a = \"{}\"\n    b\n", "x".repeat(60_000));
    let members = repeat(10, |n| format!("    m{n}\n"));
    let members = format!("enum E\n{members}e = close > open ? E.m0 : E.m1\n");
    let numbers = repeat(10, |n| format!("n{} = n{n} + n{n}\n", n + 1));
    let numbers = format!("n0 = input.int(1)\n{numbers}");
    let method = format!("{long}method m(string s) => s\n");
    let object = format!("type T\n    string s = \"{}\"\n", "x".repeat(60_000));
    let words = repeat(60, |n| {
        format!("\"{}\" + ", (n % 10).to_string().repeat(1_000))
    });
    let options = repeat(2_000, |_| "v15, ".to_owned());
    let chosen = format!(
        "s = input.string(\"D\")\ntf = s == \"{}\" ? \"D\" : \"W\"\n",
        "x".repeat(10_000)
    );
    let results = |n| repeat(15, |k| format!("x{n}_{k}, ")) + &format!("x{n}");
    let prices = "close, ".repeat(15) + "close";
    let request = "r := request.security(syminfo.tickerid, \"D\", str.length(v) + close)\n";
    let listed = repeat(50, |n| format!("o{n} = v14 + \"{n}\"\n"));
    let list = repeat(50, |n| format!("o{n}, "));
    let read = request.replace("(v)", "(s)").repeat(100);
    let cases: [(&str, String, &[&str]); 29] = [
        ("names", called(&long, |n| format!("x{n} = v15")), &[]),
        (
            "choices",
            called(&long, |n| format!("x{n} = true ? v15 : v0")),
            &[],
        ),
        (
            "kept variables",
            called(&long, |n| format!("var x{n} = v15")),
            &[],
        ),
        (
            "switch subjects",
            called(&long, |n| {
                format!("x{n} = switch v15\n        v0 => 1\n        => 2")
            }),
            &[],
        ),
        (
            "names in a block",
            called(&long, |n| {
                format!("if close > open\n        x{n} = v15\n        x{n}")
            }),
            &[],
        ),
        (
            "results of a method",
            called(&method, |n| format!("x{n} = v15.m()")),
            &[],
        ),
        (
            "names for a literal",
            called(&literal, |n| format!("x{n} = v")),
            &[],
        ),
        (
            "a literal joined to nothing",
            called(&literal, |n| format!("x{n} = v + \"\"")),
            &[],
        ),
        (
            "names for an enum member",
            called(&title, |n| format!("x{n} = E.a")),
            &[],
        ),
        (
            "numbers described for the host",
            called(&numbers, |n| format!("x{n} = n10 + 1")),
            &[],
        ),
        (
            "colors of an arrow",
            format!(
                "{}\nif close > open\n    x = v15\nplotarrow(close - open)",
                called(&long, |n| format!("x{n} = v15"))
            ),
            &[],
        ),
        // The run gives the values that the host has no copy for.
        (
            "styles that read a variable",
            format!(
                "{described}{}plot(close)",
                "hline(1, editable=s)\n".repeat(3_000)
            ),
            &[],
        ),
        (
            "styles of bars that read a variable",
            format!(
                "{described}{}",
                "plotbar(1, 1, 1, 1, format=d5)\n".repeat(2_000)
            ),
            &["E0253"],
        ),
        // The program needs a copy of the text for each of these, so there is a
        // limit for all of them together.
        (
            "a literal in a function",
            format!(
                "f() =>\n    x = \"{}\"\n    close\n{}plot(close)",
                "x".repeat(60_000),
                "f()\n".repeat(1_500)
            ),
            &["E0205"],
        ),
        (
            "many literals in a function",
            format!(
                "f() =>\n    x = {words}\"\"\n    close\n{}plot(close)",
                "f()\n".repeat(4_900)
            ),
            &["E0205"],
        ),
        (
            "a literal that requests use",
            format!("{literal}r = close\n{}plot(r)", request.repeat(1_200)),
            &["E0244"],
        ),
        (
            "an input that requests use",
            format!(
                "{long}{listed}s = input.string(o0, options=[{list}v15])\nr = close\n{read}plot(r)"
            ),
            &["E0244"],
        ),
        (
            "symbols of requests",
            called_times(2, &format!("{long}s = input.string(v15)\n"), |n| {
                format!("[{}] = request.security(s, \"D\", [{prices}])", results(n))
            }),
            &["E0205"],
        ),
        (
            "a symbol and a timeframe that the run works out",
            format!(
                "s0 = syminfo.type + \"{text}\"\nt0 = input.string(\"D\") + \"{text}\"\n{}[{}] = request.security(s6, t6, [{}close])\nplot(r0)",
                repeat(6, |n| format!("s{} = s{n} + s{n}\nt{} = t{n} + t{n}\n", n + 1, n + 1)),
                (0..800).map(|n| format!("r{n}")).collect::<Vec<_>>().join(", "),
                "close, ".repeat(799),
                text = "x".repeat(400)
            ),
            &["E0205"],
        ),
        (
            "chosen timeframes of requests",
            called(&chosen, |n| {
                format!("x{n} = request.security(syminfo.tickerid, tf, close)")
            }),
            &["E0205"],
        ),
        (
            "timeframes of requests for lower ones",
            called_times(25, &interval, |n| {
                format!("x{n} = request.security_lower_tf(syminfo.tickerid, tf, close)")
            }),
            &["E0205"],
        ),
        (
            "defaults of a field",
            called(&object, |n| format!("x{n} = T.new()")),
            &["E0205"],
        ),
        (
            "titles of an enum",
            called(&format!("{title}e = close > open ? E.a : E.b\n"), |n| {
                format!("x{n} = str.tostring(e)")
            }),
            &["E0205"],
        ),
        (
            "short titles of an enum",
            called(&members, |n| format!("x{n} = str.tostring(e)")),
            &["E0205"],
        ),
        (
            "titles of an enum after the limit",
            format!(
                "enum E\n{}e = close > open ? E.m0 : E.m1\nx = 0\n{}plot(x)",
                repeat(1_000, |n| format!("    m{n}\n")),
                "x += str.length(str.tostring(e))\n".repeat(250)
            ),
            &["E0205"],
        ),
        (
            "members of an enum as options",
            format!(
                "enum E\n{}{}plot(close)",
                repeat(1_000, |n| format!("    m{n}\n")),
                repeat(900, |n| format!("i{n} = input.enum(E.m0)\n"))
            ),
            &["E0205"],
        ),
        (
            "conditions of inputs that read a variable",
            called(&described, |n| format!("x{n} = input.int(1, active=s)")),
            &["E0205"],
        ),
        (
            "numbers as options",
            format!(
                "f() =>\n    n = input.int(1, options=[{}1])\n    close\n{}plot(close)",
                repeat(1_000, |n| format!("{n}, ")),
                "f()\n".repeat(1_500)
            ),
            &["E0205"],
        ),
        (
            "options of an input",
            format!("{long}s = input.string(v15, options=[{options}v15])\nplot(close)"),
            &["E0205"],
        ),
    ];
    for (name, body, expected) in cases {
        assert_compiles_within(MEMORY_LIMIT, name, &body, expected);
    }

    // Each stage of the compiler lets go of what the one before it made. This took 195 MB
    // when they did not. The checks of the optimization passes keep copies of their own.
    let checks_passes = std::env::var_os("PINEWASM_VALIDATE_PASSES").is_some_and(|on| on == "1");
    let limit = if checks_passes {
        230_000_000
    } else {
        MEMORY_LIMIT
    };
    let fitting = called_with("        y += 1\n", 300, 200);
    assert_compiles_within(limit, "calls that fit the limit", &fitting, &[]);

    // The calls of these expand to more code than all calls may. The compiler holds the
    // code up to the limit when it finds that out.
    let fields = repeat(100, |n| format!("    float a{n}\n"));
    let sum = |term: &str, terms: usize| vec![term; terms].join(" + ");
    let long_name = "n".repeat(45_000);
    let expanded = [
        (
            "lines in a block of a function",
            called_with("        y += 1\n", 1_000, 500),
        ),
        (
            "long expressions in a function",
            called_with(&format!("        y += {}\n", sum("x", 90)), 9, 1_500),
        ),
        (
            "long defaults of a parameter",
            format!("g(a, x = {}) => a\n", sum("close", 180))
                + &called_with("        y += g(x)\n", 100, 60),
        ),
        (
            "objects with many fields in a function",
            format!("type T\n{fields}") + &called_with("        T.new()\n", 100, 150),
        ),
        (
            "loops in a function",
            "a = array.from(1, 2)\n".to_owned()
                + &called_with("        for i in a\n            y += i\n", 300, 120),
        ),
        (
            "a long name in a function",
            called_with(&format!("        {long_name} = 1\n"), 1, 9_000),
        ),
    ];
    for (name, body) in expanded {
        assert_compiles_within(EXPANDED_LIMIT, name, &body, &["E0224"]);
    }
}
