//! Decode `held_text_inputs` through the actual generated package.
//!
//! The option is a JavaScript `Map<number, string>`, like `RunOptions.inputs`.
//! Native tests decode JSON, so they cannot see how a `Map`, a plain object or
//! a non-integer key arrives from JavaScript. The module digests the package
//! reports are compared with the native compiler's for the same options.
//!
//! Build the package with `cargo xtask wasm`, then run:
//! `cargo test --locked -p pinewasm_bindings --test standalone_wasm_package -- --ignored`

use pinewasm_aot::{
    compile_standalone_wasm_program_with_config, heap_defaults, StandaloneWasmBuildConfig,
    StandaloneWasmModuleType, StandaloneWasmOptions, StandaloneWasmSignalSemantics,
};
use pinewasm_compiler::{compile, CompileOptions};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const HELD: &str = "//@version=6\nindicator(\"HELD\")\nmode = input.string(\"D\", \"Mode\")\nplot(mode == \"D\" and close > open ? 1 : -1, \"Signal\")\n";
const PLAIN: &str = "//@version=6\nindicator(\"PLAIN\")\nplot(close > open ? 1 : -1, \"Signal\")\n";

/// The native module digest for `source` with the options the binding
/// derives from `{ module_type: 'indicator', held_text_inputs }`.
fn native_digest(source: &str, held: &[(u32, &str)]) -> String {
    let program = compile(source, CompileOptions::default())
        .program
        .expect("program");
    let config = StandaloneWasmBuildConfig {
        signal_semantics: StandaloneWasmSignalSemantics::PositionEvents,
        max_collection_elements: heap_defaults::MAX_ELEMENTS,
        signal_slice: true,
        held_text_inputs: held
            .iter()
            .map(|(id, value)| (*id, (*value).to_string()))
            .collect::<BTreeMap<_, _>>(),
    };
    let wasm = compile_standalone_wasm_program_with_config(
        &program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Indicator,
        },
        &config,
    )
    .expect("native compile");
    Sha256::digest(&wasm)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
#[ignore = "requires cargo xtask wasm output and a Node.js runtime"]
fn generated_package_decodes_held_text_inputs() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wasm-pkg")
        .canonicalize()
        .expect("generate target/wasm-pkg with cargo xtask wasm before this test");
    let output = Command::new("node")
        .args(["--input-type=module", "--eval", SCRIPT])
        .arg(native_digest(PLAIN, &[]))
        .arg(native_digest(HELD, &[(0, "D")]))
        .arg(package)
        .env("HELD_SOURCE", HELD)
        .env("PLAIN_SOURCE", PLAIN)
        .output()
        .expect("Node.js is required for the generated package regression");
    assert!(
        output.status.success(),
        "held text input package regression failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

const SCRIPT: &str = r"
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
const [plainDigest, heldDigest, pkgArg] = process.argv.slice(-3);
const pkg = resolve(pkgArg);
const api = await import(pathToFileURL(`${pkg}/pinewasm.js`).href);
await api.default({ module_or_path: readFileSync(`${pkg}/pinewasm_bg.wasm`) });
const program = source => {
  const compiled = api.compile(source);
  assert.equal(compiled.success, true);
  return compiled.program;
};
const held = program(process.env.HELD_SOURCE);
const plain = program(process.env.PLAIN_SOURCE);
const build = (prog, extra) =>
  api.compileStandaloneWasmProgram(prog, { module_type: 'indicator', ...extra });

// Control: with nothing held, the package and the native compiler agree.
assert.equal(build(plain, {}).moduleSha256, plainDigest, 'unheld control');
// Omitting the option and passing null are the same build.
assert.equal(build(plain, { held_text_inputs: null }).moduleSha256, plainDigest);

const ok = build(held, { held_text_inputs: new Map([[0, 'D']]) });
assert.equal(ok.moduleSha256, heldDigest, 'held D');
assert.notEqual(build(held, { held_text_inputs: new Map([[0, 'X']]) }).moduleSha256, heldDigest);
// Unheld, the free-text read is refused.
assert.equal(build(held, {}).refused?.kind, 'StandaloneWasmNotStandalone');
// An id the program does not declare is a structured refusal at that input.
const unknown = build(held, { held_text_inputs: new Map([[7, 'D']]) }).refused;
assert.equal(unknown?.kind, 'StandaloneWasmInvalidOptions');
assert.deepEqual({ ...unknown.site }, { input: 7 });

const refused = /invalid standalone WebAssembly options/;
for (const [what, value] of [
  ['a plain object', { 0: 'D' }],
  ['an empty plain object', {}],
  ['an object with only inherited keys', Object.create({ 0: 'D' })],
  ['a fractional key', new Map([[1.5, 'D']])],
  ['a negative key', new Map([[-1, 'D']])],
  ['a non-string value', new Map([[0, 5]])],
  ['a string', 'D'],
  ['a number', 5],
]) {
  assert.throws(() => build(held, { held_text_inputs: value }), refused, what);
}
// The decoder reads an array of [id, text] pairs as entries, as it does for
// RunOptions.inputs; it is the same build as the Map.
assert.equal(build(held, { held_text_inputs: [[0, 'D']] }).moduleSha256, heldDigest);

// A lone surrogate cannot be UTF-8; it is held as U+FFFD, so it selects a
// script's U+FFFD literal.
const replacement = program(
  '//@version=6\nindicator(\'FFFD\')\nmode = input.string(\'D\', \'Mode\')\n' +
    'plot(mode == \'�\' and close > open ? 1 : -1, \'Signal\')\n',
);
const replacementDigest = build(replacement, { held_text_inputs: new Map([[0, '�']]) }).moduleSha256;
assert.notEqual(build(replacement, { held_text_inputs: new Map([[0, 'X']]) }).moduleSha256, replacementDigest);
for (const lone of ['\uD800', '\uDC00']) {
  assert.equal(
    build(replacement, { held_text_inputs: new Map([[0, lone]]) }).moduleSha256,
    replacementDigest,
    'a lone surrogate is held as U+FFFD',
  );
}

// Decoding stops at a limit and refuses as the compiler does for the whole
// map: an endless iterator returns, and an oversized string is refused by
// its JavaScript length.
function* endless() {
  for (let id = 0; ; id += 1) yield [id, ''];
}
const tooMany = build(held, { held_text_inputs: endless() }).refused;
assert.equal(tooMany?.kind, 'StandaloneWasmInvalidOptions');
assert.deepEqual({ ...tooMany.site }, { input: 500 });
assert.match(tooMany.message, /more than 500 entries/);
const huge = build(held, { held_text_inputs: new Map([[0, 'a'.repeat(50 * 1024 * 1024)]]) }).refused;
assert.equal(huge?.kind, 'StandaloneWasmInvalidOptions');
assert.deepEqual({ ...huge.site }, { input: 0 });
assert.match(huge.message, /over the 65536-byte limit/);
const total = new Map(Array.from({ length: 20 }, (_, id) => [id, 'a'.repeat(65536)]));
const overTotal = build(held, { held_text_inputs: total }).refused;
assert.equal(overTotal?.kind, 'StandaloneWasmInvalidOptions');
assert.deepEqual({ ...overTotal.site }, { input: 16 });
console.log('Held text input package regression passed.');
";
