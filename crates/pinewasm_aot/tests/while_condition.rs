//! The statements a `while` condition needs, such as the body of a user
//! function it calls, run before every iteration. The analyzer puts them in
//! the loop before lowering, so these scripts check that the Native
//! WebAssembly route runs the same loops as the Bytecode Interpreter. The
//! expected values are written out per case; `while_condition.rs` in
//! `pinewasm_compiler` covers the interpreter, libraries and diagnostics.
use pinewasm_aot::{
    compile_program, compile_standalone_wasm_program, ExecutionMode, StandaloneWasmModuleType,
    StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};

#[allow(dead_code)]
mod support;
use support::{standalone_wasm_wire, synthetic_data, StandaloneWasmHost};

const BARS: usize = 5;

const BELOW: &str = "below(x, n) =>\n    d = n - x\n    d > 0\n";

/// `expected[i]` is plot `i`'s value on every bar.
fn assert_standalone(case: &str, body: &str, expected: &[f64]) {
    let source = format!("//@version=6\nindicator(\"While condition\")\n{BELOW}{body}\n");
    let compiled = compile(&source, CompileOptions::default());
    assert!(compiled.success, "{case}: {:?}", compiled.diagnostics);
    let program = compiled.program.unwrap();
    assert_eq!(
        compile_program(&program).unwrap().layout.execution_mode,
        ExecutionMode::Native,
        "{case}"
    );
    let wasm = compile_standalone_wasm_program(
        &program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Indicator,
        },
    )
    .unwrap_or_else(|refusal| panic!("{case}: {refusal:?}"));
    wasmparser::validate(&wasm).expect("valid emitted WebAssembly");
    let mut host = StandaloneWasmHost::new(&wasm);
    host.evaluate(&standalone_wasm_wire(&synthetic_data(BARS), None))
        .unwrap_or_else(|error| panic!("{case}: {error}"));
    for (plot, value) in expected.iter().enumerate() {
        assert_eq!(
            host.plot_lane(plot),
            vec![*value; BARS],
            "{case}: plot {plot}"
        );
    }
}

#[test]
fn standalone_loops_test_a_function_before_every_iteration() {
    for (case, body, expected) in [
        (
            "function with a local",
            "int i = 0\nwhile below(i, 4)\n    i += 1\nplot(i)",
            &[4.0][..],
        ),
        (
            "one-line function",
            "lt(x) => x < 4\nint i = 0\nwhile lt(i)\n    i += 1\nplot(i)",
            &[4.0],
        ),
        (
            "and, or, not",
            "int i = 0\nwhile i < 50 and (i < 2 or not below(4, i + 1))\n    i += 1\nplot(i)",
            &[4.0],
        ),
        (
            "a break that must not be reached",
            "int i = 0\nwhile below(i, 4)\n    i += 1\n    if i > 10\n        break\nplot(i)",
            &[4.0],
        ),
        (
            "continue",
            "int i = 0\nint odd = 0\nwhile below(i, 6)\n    i += 1\n    if i % 2 == 0\n        continue\n    odd += 1\nplot(i)\nplot(odd)",
            &[6.0, 3.0],
        ),
        (
            "nested loops",
            "int i = 0\nint inner = 0\nwhile below(i, 3)\n    int j = 0\n    while below(j, 5)\n        j += 1\n        if j > i\n            break\n        inner += 1\n    i += 1\nplot(i)\nplot(inner)",
            &[3.0, 3.0],
        ),
        (
            "effects in source order",
            "a = array.from(1.0, 2.0, 3.0)\npush() =>\n    array.push(a, 100.0)\n    0.0\nint i = 0\nwhile array.pop(a) + push() > 0 and i < 2\n    i += 1\nplot(i)\nplot(array.size(a))\nplot(array.get(a, 1))\nplot(array.last(a))",
            &[2.0, 3.0, 2.0, 100.0],
        ),
        (
            // `ta.cum(1)` counts the bars, so it must advance once per bar
            // however often the condition is tested.
            "a stateful call beside an argument that changes",
            "bars(x) =>\n    n = ta.cum(1)\n    left = n - x\n    left > 0\nint i = 0\nwhile bars(i)\n    i += 1\nplot(i - bar_index)",
            &[1.0],
        ),
        (
            // Every check stores the same count, and the array is new on
            // each bar, so its size is the number of checks.
            "a stateful call inside a call that stores it",
            "seen = array.new_float()\nbars(x) =>\n    array.push(seen, ta.cum(1))\n    array.last(seen) > x\nint i = 0\nwhile bars(i)\n    i += 1\nplot(i - bar_index)\nplot(array.size(seen) - i)",
            &[1.0, 1.0],
        ),
        (
            // Each bar counts up to the sum of the counts before it, starting
            // from 1, so the count doubles.
            "a stateful call over an earlier bar of an argument that changes",
            "more(x) =>\n    total = ta.cum(nz(x[1], 1))\n    x < total\nint i = 0\nwhile more(i)\n    i += 1\nplot(i / math.pow(2, bar_index))",
            &[1.0],
        ),
        (
            "false at once",
            "int i = 9\nint runs = 0\nwhile below(i, 4)\n    runs += 1\n    i += 1\nplot(i)\nplot(runs)",
            &[9.0, 0.0],
        ),
    ] {
        assert_standalone(case, body, expected);
    }
}

#[test]
fn standalone_rechecks_a_counted_loops_end_after_continue() {
    assert_standalone(
        "counted loop",
        "int n = 0\nfor i = 0 to (below(n, 2) ? 5 : 0)\n    n += 1\n    continue\nplot(n)",
        &[2.0],
    );
    assert_standalone(
        "descending counted loop",
        "limit(x) => x + 0.5\nint n = 0\nfloat total = 0\nfor i = 5 to limit(n) by 2\n    n += 1\n    total += i\nplot(total)",
        &[8.0],
    );
}
