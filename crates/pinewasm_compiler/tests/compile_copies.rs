//! What a script inlines is not copied once more for each expression around it.
//!
//! In a script of 1.5 KB, in which 20 helpers call each other, the compiler copied
//! the value of the first one 20 times over and held a gigabyte of copies. Others are
//! gone soon, so the peak alone does not tell. The allocator of this test binary adds
//! up every allocation, which gives the same number on a busy machine as on an idle
//! one. Its cases share one test and run one after another.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use pinewasm_compiler::{compile, CompileOptions, CompileResult};

/// Rust's default stack for a spawned thread, stated so that `RUST_MIN_STACK`
/// cannot hide a regression.
const STACK_BYTES: usize = 2 * 1024 * 1024;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

// SAFETY: every call goes to the system allocator with the arguments it came
// with, and counting neither allocates nor touches the memory.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.fetch_add(layout.size(), Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        System.dealloc(memory, layout);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The result of compiling `body`, and all the megabytes that it allocated.
fn compile_measured(body: &str) -> (CompileResult, usize) {
    let source = format!("//@version=6\nindicator(\"Copies\")\n{body}\n");
    let before = ALLOCATED.load(Relaxed);
    let result = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || compile(&source, CompileOptions::default()))
        .expect("spawn the compile thread")
        .join()
        .expect("the compile thread panicked");
    (result, (ALLOCATED.load(Relaxed) - before) / 1_000_000)
}

/// The codes of the errors, without repetitions.
fn errors(result: &CompileResult) -> Vec<&str> {
    let errors = result.diagnostics.iter().filter(|found| found.is_error());
    let mut codes: Vec<&str> = errors
        .map(|error| error.code.as_deref().unwrap_or_default())
        .collect();
    codes.dedup();
    codes
}

/// `term + term + ...`
fn sum(term: &str, terms: usize) -> String {
    vec![term; terms].join(" + ")
}

/// `<name>0 = <first>`, then `links` variables that each add up two of the one before.
fn doubled(name: &str, first: &str, links: usize) -> String {
    let link = |k: usize| {
        let previous = k - 1;
        format!("{name}{k} = {name}{previous} + {name}{previous}\n")
    };
    format!("{name}0 = {first}\n") + &(1..=links).map(link).collect::<String>()
}

/// `helpers` around one that adds up 30 requests, whose trees have `2^links` leaves.
fn nested_requests(links: usize, helpers: usize) -> String {
    let request = "request.security(\"\", \"D\", m)".replace('m', &format!("m{links}"));
    let helper = |k: usize| format!("f{k}(x) => close > 1 ? f{}(x) : 1\n", k - 1);
    format!(
        "{}f0(x) => {}\n{}plot(f{helpers}(1))",
        doubled("m", "close", links),
        sum(&request, 30),
        (1..=helpers).map(helper).collect::<String>()
    )
}

#[test]
fn inlined_code_is_not_copied_for_each_expression_around_it() {
    // The colors of a candle are worked out from the values of the calls in them.
    // Only a script with such a plot has a use for copies.
    let candle =
        "\nplotcandle(open, high, low, close, color = close > open ? color.red : color.blue)";
    let sums = format!(
        "p(x) => {}\nq(x) => {}\nplot({})",
        sum("x", 40),
        sum("p(x)", 35),
        sum("q(close)", 35)
    );
    // Consume each result so the loop-dependent expression, rather than
    // a bare request statement, exercises the expansion limit.
    let looped = format!(
        "p(x) => x\nq(x) => {}\nu(x) => {}\nfor i = 0 to 1\n{}plot(close)",
        sum("p(x)", 30),
        sum("q(x)", 30),
        "    _ = request.security(\"\", \"D\", u(i))\n".repeat(200)
    );
    let text = "x".repeat(780);
    let elements: Vec<String> = (0..800).map(|n| format!("a{n}")).collect();
    let worked_out = format!(
        "{}{}[{}] = request.security(s6, t6, [{}])\nplot(a0)",
        doubled("s", &format!("syminfo.type + \"{text}\""), 6),
        doubled("t", &format!("input.string(\"D\") + \"{text}\""), 6),
        elements.join(","),
        ["close"; 800].join(",")
    );
    let options: Vec<String> = (0..199).map(|n| format!("v7 + \"{n}\"")).collect();
    let programs = format!(
        "{}s = input.string(v7, options = [v7, {}])\nr = close\n{}plot(r)",
        doubled("v", &format!("\"{}\"", "ab".repeat(128)), 7),
        options.join(", "),
        "r := request.security(\"\", \"D\", s == \"a\" ? ta.cum(close) : close)\n".repeat(100)
    );
    let nested = |depth: usize| {
        let line = format!(
            "    y += {}x{}\n",
            "math.max(x, ".repeat(depth),
            ")".repeat(depth)
        );
        format!(
            "f(x) =>\n    y = x\n{}    y\nplot(f(close))",
            line.repeat(100)
        )
    };
    let lines = "        y += x + 1 + 2 + 3 + 4\n".repeat(500);
    let refused = format!(
        "f(x) =>\n    y = x\n    if x > 1\n{lines}    y\n{}plot(close)",
        "f(1)\n".repeat(800)
    );
    // The most megabytes each may allocate: at least twice what it does, also when each
    // optimization pass is checked (`PINEWASM_VALIDATE_PASSES`), which copies programs.
    // Before, the first took 700, the next four 1,800 to 16,000, and the last two 190 and 7,000.
    let cases: [(&str, String, usize, &[&str]); 9] = [
        ("requests in helpers", nested_requests(11, 40), 550, &[]),
        (
            "requests in helpers, with a candle",
            nested_requests(12, 20) + candle,
            1_200,
            &[],
        ),
        ("sums in helpers", sums.clone(), 900, &[]),
        ("sums in helpers, with a candle", sums + candle, 1_100, &[]),
        ("requests that a loop refuses", looped, 2_500, &["E0244"]),
        (
            "a symbol and a timeframe worked out in the run",
            worked_out,
            100,
            &["E0205"],
        ),
        ("options of an input in programs", programs, 100, &["E0244"]),
        ("calls in the arguments of calls", nested(90), 130, &[]),
        (
            "calls after the limit on expanded code",
            refused,
            500,
            &["E0224"],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, body, limit, expected) in cases {
        let (result, allocated) = compile_measured(&body);
        let bytes = body.len();
        println!("{name}: {bytes} bytes of script, {allocated} MB allocated");
        if allocated > limit {
            wrong.push(format!(
                "{name}: {allocated} MB allocated, more than {limit}"
            ));
        }
        let found = errors(&result);
        if found != expected {
            wrong.push(format!("{name}: {found:?} instead of {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
