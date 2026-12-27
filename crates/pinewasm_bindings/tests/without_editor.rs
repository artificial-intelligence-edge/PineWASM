//! Exercise the editor-free package through its public JavaScript exports.
use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "requires cargo xtask wasm --no-editor output and Node.js"]
fn generated_package_compiles_without_editor_exports() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/wasm-pkg");
    let output = Command::new("node")
        .current_dir(package)
        .args(["--input-type=module", "--eval", CHECK_EXPORTS])
        .output()
        .expect("build the editor-free package and install Node.js");
    assert!(
        output.status.success(),
        "editor-free package regression failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

const CHECK_EXPORTS: &str = r#"
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import init, * as api from './pinewasm.js';
await init({ module_or_path: readFileSync('pinewasm_bg.wasm') });
assert.equal(JSON.parse(readFileSync('package.json', 'utf8')).private, true);
const declarations = readFileSync('pinewasm.d.ts', 'utf8');
for (const name of ['outline', 'symbols', 'searchFiles', 'languageCapabilities', 'languageQuery']) {
  assert.equal(name in api, false, name);
  assert.equal(declarations.includes('function ' + name + '('), false, name);
}
for (const name of ['compile', 'compileWithLibraries', 'compileChartWasmProgram',
                    'compileStandaloneWasmProgram', 'compileAndRun']) {
  assert.equal(typeof api[name], 'function', name);
}
const source = '//@version=6\nindicator("test")\nplot(close)\n';
assert.equal(api.compile(source).success, true);
assert.equal(api.compileWithLibraries(source, []).success, true);
assert.equal(api.compile(source + 'plot(missing)\n').success, false);
"#;
