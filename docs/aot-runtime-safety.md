# AOT runtime memory-safety validation

The linked AOT runtime is intentionally excluded from the root Cargo workspace:
it is a `no_std` `wasm32-unknown-unknown` module whose checked-in binaries are
spliced into emitted artifacts. That target boundary determines which tools can
make an honest claim about its safety.

This document separates three complementary checks:

1. a syntax-tree inventory makes every explicit unsafe block, unsafe function,
   unsafe implementation, unsafe symbol/linkage attribute, mutable static, and
   foreign block reviewable;
2. Miri interprets the pure Rust numeric, technical-analysis, and broker code
   that the VM and linked runtime share verbatim, plus the native standalone WebAssembly harness;
   and
3. AddressSanitizer instruments native builds of that shared code plus a native
   harness around the standalone WebAssembly scanner, serializer state machine, and allocation/range
   arithmetic. The harness calls the production functions; it does not copy
   their algorithms into test-only code.

The inventory scans ordinary Rust modules under `runtime/src`. It rejects
`include!` and `#[path]` source redirection, including conditional attributes
and macro transcribers, rather than silently omitting an external source file.
A function-like macro name supplied by a metavariable is also rejected when
it could name `include!`; use a literal, reviewable macro name in this runtime.
Imports of `include!` (including aliases) and opaque macro-generated imports
are rejected for the same reason; keep runtime imports explicit and reviewable.
Raw identifier spellings retain the same source-inclusion and linkage-attribute
checks, including conditional attributes and macro transcribers.
Macro qualifier checks distinguish fragment kinds that can supply a bare
`unsafe` token from expression and visibility fragments; unknown shapes remain
conservative review sites. This is source-level inspection, not macro expansion.

The dedicated toolchain is pinned in
[`runtime-safety-toolchain.toml`](../.github/runtime-safety-toolchain.toml).
The entry points resolve that toolchain's exact Cargo binary and discard
inherited compiler flags and Miri sysroot/source overrides before applying the
reviewed Miri or sanitizer flags. In particular, an inherited
`CARGO_ENCODED_RUSTFLAGS` cannot silently replace AddressSanitizer
instrumentation. The native sanitizer lane also replaces any Cargo target
runner with the fixed `/usr/bin/env` identity runner, so a configured wrapper
cannot skip the test executables while returning success.
These commands are the local and CI entry points:

```console
cargo xtask aot-unsafe-inventory
cargo xtask runtime-safety-miri
cargo xtask runtime-safety-asan
```

Local Miri and sanitizer runs require `rustup` plus the channel and components
declared in the dedicated toolchain file; install that dated nightly with its
`miri` and `rust-src` components first. The hosted workflow performs this
installation explicitly on a clean runner.

The Miri lane uses `x86_64-unknown-linux-gnu` on every host and serializes its
tests. It runs the pinned numeric test suite, the complete shared TA contract
suite, and the broker's no-default-feature unit suite—the feature topology
used by the linked runtime—with Tree Borrows and symbolic alignment checks
under strict provenance. Because Miri cannot execute `libm`'s
target-specific inline assembly, these runs explicitly select that pinned
crate's `force-soft-floats` feature; normal native and Wasm release builds do
not enable it. Miri therefore covers the pure-Rust fallback rather than the
architecture-specific assembly path. It also exercises the standalone WebAssembly scanner,
serializer, checked arithmetic, and reusable raw-pointer primitives against
native allocations. This is deliberately bounded rather than interpreting the
full workspace. The setup follows the [Miri project's documented `cargo miri`
workflow](https://github.com/rust-lang/miri#using-miri).

The sanitizer lane uses the nightly compiler's AddressSanitizer with an
instrumented standard library on its supported Linux or macOS host target. It
runs the shared TA suite, the broker suite without its host-only default
feature, and the excluded runtime's single-threaded native standalone WebAssembly harness. The
flags follow the [Rust Unstable Book sanitizer
documentation](https://doc.rust-lang.org/beta/unstable-book/compiler-flags/sanitizer.html).

## What the lanes do not cover

Miri does not execute `wasm32-unknown-unknown`, and Rust's native sanitizers do
not instrument instructions inside a WebAssembly binary interpreted by Wasmi.
Consequently, neither lane is evidence that the following target-specific
operations ran under Miri or AddressSanitizer:

- integer linear-memory addresses cast to raw pointers;
- `memory.size`, `memory.grow`, or Wasm trap behavior;
- the broker build's arena-backed global allocator;
- the TA and broker singleton `static mut` contexts under the Wasm calling
  convention; or
- raw lane/header/config reads in the checked-in runtime blobs.

Those paths remain covered by target-real Wasmi suites: `runtime_standalone_wasm_json`,
`runtime_ta`, `standalone_wasm`, `standalone_wasm_strategy`, and the AOT differential tests. They exercise
invalid host ranges, malformed declaration/config tables, allocation overflow,
failed-allocation atomicity, serializer failures, resident-instance resets,
and the actual checked-in binaries. Wasm bounds checks trap an out-of-memory
load or store; the native standalone WebAssembly harness intentionally refuses to emulate that
address space because a surrogate allocator would not validate the production
pointer provenance.

ThreadSanitizer is not used. The runtime contract is synchronous,
single-threaded, and callback-free, so a native multithreaded wrapper would test
a different program rather than the singleton-state contract. MemorySanitizer
is also outside this bounded lane; it requires complete instrumentation of all
code and dependencies. These omissions are limitations, not passing results.

## Safety-contract map

| Runtime area | Local contract | Executable evidence |
|---|---|---|
| `lib.rs` broker allocator | standalone WebAssembly initializes and relocates the arena before broker allocation; returned addresses satisfy `Layout`; failed growth traps; deallocation only rewinds the top allocation. | Target-real `standalone_wasm_strategy` resident-instance and broker-allocation tests. The native sanitizer build excludes the broker feature because installing its Wasm-address allocator on a native process would be invalid. |
| `standalone_wasm.rs` singleton and arena | Calls are synchronous and non-reentrant; no state-derived reference crosses another state access or allocation; checked alignment/end arithmetic commits the bump pointer only after successful growth. The `security_ta` engine states are borrowed once per `request.security` fill and re-initialized by it. | Native ASan allocation/range tests plus target-real allocator overflow, invalid rewind, range, reset, and repeated-evaluation tests. |
| `standalone_wasm.rs` `request.security` engine | `standalone_wasm_fill_security_lanes` and `standalone_wasm_fill_calendar_buckets` take `standalone_wasm_fill_lanes`'s request and key table, range-validated by `request_text` and `key_table` before either slice is built. The calendar fill writes a calendar lane's buckets, one `i64` a bar, into that lane's output cells and marks its status cell; the resampler reads them only for a lane so marked, and reads each bar's bucket before it stores that bar's value. Request lane indices come only from `security_lane_plan` and `lane_in`, which return the consecutive, pairwise-disjoint ranges {out}, ta, history and engine, refusing a `u32` wrap and any index outside its range. The engine cell slice is built only when `engine_cells` returns a length (never for zero engine lanes), from the start of the engine range, `engine_lanes * fill <= engine_lanes * capacity` cells long, non-null and 8-byte aligned, and `Layout::plan`'s cells are checked against that length before `Engine::init`. During the bucket loop `load_f64`/`store_f64` touch only the input lanes and this request's output, ta and history lanes, so the slice is not aliased. Disjointness from other requests' lanes is an emitter invariant (`lane += spec.lanes()`, with `lanes()` = 1 + ta + history + engine), and `lane_addr` stays inside the builtin region bounded by the emitter's footprint proof. | Exhaustive native Miri/ASan `security_lanes` partition, containment and overflow tests; native Miri/ASan tests of `bind_security_engine`, the engine footprint at every legal length, `BucketLanes` and header decoding; the emitter's lane-reservation and payload-header test; target-real equivalence, boundary-length, multi-request, malformed-header and resident-prefix tests in `standalone_wasm`. |
| `standalone_wasm.rs` scanner and serializer | Host slices are range-validated before construction; number bytes are ASCII by tokenizer construction; output capacity is established before raw copy; serializer state and raw copy/read/write primitives are target-independent. | Native Miri/ASan raw-pointer, scanner-prefix/byte corpus, serializer transitions/failures, and cursor-atomicity test; target-real scanner differential and printer/OUT tests; target-real `standalone_wasm_chart_time` request-contract, binary and resident-packet tests of the timeframe fill. |
| `calendar.rs` timeframe and calendar arithmetic | Scalar integer arithmetic on its arguments and a borrowed request slice, with no memory access of its own; an intermediate that can leave `i64` is checked. Its two unsafe attributes export `standalone_wasm_calendar` and `standalone_wasm_timestamp` under fixed names. | Target-real `standalone_wasm_chart_time` differential against the interpreter over every calendar part and `timestamp` form at each supported timezone form, fields that carry or leave `i64`, every timeframe form, bar times across the time lane's exact range (±2^53 ms), literal times at the `i64` limits, and `na` times. |
| `period.rs` period handle fill | The request and the emitter's match table are range-validated before either slice is constructed and stay live for the synchronous call; the table is parsed with checked slice reads only, and the one scratch-cell store goes through `store_i64` into the cell the emitter reserved after the timeframe's four. One unsafe attribute exports `standalone_wasm_fill_period` under a fixed name. | Native unit tests of the byte-for-byte match, a malformed table and the trim; target-real `standalone_wasm_timeframe_period` differential against the interpreter over JSON, binary and resident requests, every chart spelling form, and the input changing between evaluations of one instance. |
| `security_clock.rs` bucket arithmetic | Scalar integer arithmetic on its arguments, with no memory access and no unsafe code: every step saturates or divides by a positive constant. | Target-real `standalone_wasm_calendar_security` differential against the interpreter over every week count from 1 to 10 and month count from 1 to 13 on daily bars from 1960 to 2100, at fixed offsets either side of UTC, and target-real `standalone_wasm_security_clock` fixed-width tests. |
| `ta.rs` raw regions | Initialization validates region sizes and writes declarations/states before publishing the context; advance reconstructs slices only from that context and writes two reserved extras cells. | Miri/ASan shared `pinewasm_ta` contract plus target-real `runtime_ta` initialization, corrupt-table, reset, and engine differential tests. |
| `broker.rs` context and reads | Initialization validates the config range before constructing a slice; compiler-authored string handles and CSAW header/lane addresses remain live for the synchronous call; no context borrow crosses allocation. | Miri/ASan shared `pinewasm_broker` suite plus target-real `standalone_wasm_strategy` and broker differential tests. |

Every unsafe expression remains subject to the runtime crate's
`undocumented_unsafe_blocks = "deny"` and `unsafe_op_in_unsafe_fn = "deny"`
gates. The table below is generated from parsed Rust syntax trees, including
the token trees that Rust macros otherwise leave opaque, not from a
hand-maintained count. Any source edit that adds, removes, or moves an unsafe
site makes `cargo xtask check` fail until a reviewer runs
`cargo xtask aot-unsafe-inventory --write` and examines the inventory diff.

## Generated unsafe-site inventory

<!-- BEGIN GENERATED UNSAFE INVENTORY -->
| Location | Construct | Source |
|---|---|---|
| [`crates/pinewasm_aot/runtime/src/broker.rs:252:8`](../crates/pinewasm_aot/runtime/src/broker.rs#L252) | mutable static | `static mut CTX: Ctx = Ctx {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:272:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L272) | unsafe function | `unsafe fn ctx() -> &'static mut Ctx {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:275:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L275) | unsafe block | `unsafe { &mut *ptr::addr_of_mut!(CTX) }` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:289:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L289) | unsafe block | `unsafe { ptr::read_unaligned(addr as *const i64) }` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:295:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L295) | unsafe block | `unsafe { ptr::read_unaligned(addr as *const u8) }` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:391:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L391) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:406:17`](../crates/pinewasm_aot/runtime/src/broker.rs#L406) | unsafe block | `let bytes = unsafe { core::slice::from_raw_parts(start as *const u8, len as usize) };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:437:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L437) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:441:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L441) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:461:39`](../crates/pinewasm_aot/runtime/src/broker.rs#L461) | unsafe block | `standalone_wasm::arena_rewind(unsafe { standalone_wasm::arena_init() });` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:475:27`](../crates/pinewasm_aot/runtime/src/broker.rs#L475) | unsafe block | `let symbol_currency = unsafe { standalone_wasm::state() }.symbol_currency;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:515:37`](../crates/pinewasm_aot/runtime/src/broker.rs#L515) | unsafe block | `let (pointvalue, mincontract) = unsafe {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:575:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L575) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:579:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L579) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:613:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L613) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:617:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L617) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:641:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L641) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:647:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L647) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:670:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L670) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:685:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L685) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:712:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L712) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:734:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L734) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:748:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L748) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:761:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L761) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:772:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L772) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:784:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L784) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:789:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L789) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:799:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L799) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:803:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L803) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:811:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L811) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:816:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L816) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:825:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L825) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:841:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L841) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:882:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L882) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:890:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L890) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:898:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L898) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:906:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L906) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:915:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L915) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:921:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L921) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:929:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L929) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:935:25`](../crates/pinewasm_aot/runtime/src/broker.rs#L935) | unsafe block | `let Some(broker) = (unsafe { ctx() }).broker.as_mut() else {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:948:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L948) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:952:23`](../crates/pinewasm_aot/runtime/src/broker.rs#L952) | unsafe block | `let Some(snap) = (unsafe { ctx() })` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:992:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L992) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:996:23`](../crates/pinewasm_aot/runtime/src/broker.rs#L996) | unsafe block | `let Some(snap) = (unsafe { ctx() })` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1030:6`](../crates/pinewasm_aot/runtime/src/broker.rs#L1030) | unsafe block | `(unsafe { ctx() })` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1038:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L1038) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1064:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L1064) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1090:1`](../crates/pinewasm_aot/runtime/src/broker.rs#L1090) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1096:8`](../crates/pinewasm_aot/runtime/src/broker.rs#L1096) | unsafe block | `if unsafe { standalone_wasm::state() }.objective_results {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1100:8`](../crates/pinewasm_aot/runtime/src/broker.rs#L1100) | unsafe block | `if unsafe { standalone_wasm::state() }.trade_results {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1106:16`](../crates/pinewasm_aot/runtime/src/broker.rs#L1106) | unsafe block | `let full = unsafe { standalone_wasm::state() }.include_results;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1112:12`](../crates/pinewasm_aot/runtime/src/broker.rs#L1112) | unsafe block | `\|\| unsafe { ctx() }` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1121:9`](../crates/pinewasm_aot/runtime/src/broker.rs#L1121) | unsafe block | `unsafe { ctx() }.broker.take()` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1134:14`](../crates/pinewasm_aot/runtime/src/broker.rs#L1134) | unsafe block | `let st = unsafe { standalone_wasm::arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1138:18`](../crates/pinewasm_aot/runtime/src/broker.rs#L1138) | unsafe block | `let binary = unsafe { standalone_wasm::state() }.binary_results;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1148:22`](../crates/pinewasm_aot/runtime/src/broker.rs#L1148) | unsafe block | `let st = unsafe { standalone_wasm::state() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1158:18`](../crates/pinewasm_aot/runtime/src/broker.rs#L1158) | unsafe block | `let result = unsafe { ctx() }` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1167:18`](../crates/pinewasm_aot/runtime/src/broker.rs#L1167) | unsafe block | `let start = (unsafe { standalone_wasm::arena_init() }.arena_ptr + 7) & !7;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1203:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L1203) | unsafe block | `unsafe { standalone_wasm::state() }.arena_ptr = out.pos;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1220:18`](../crates/pinewasm_aot/runtime/src/broker.rs#L1220) | unsafe block | `let start = (unsafe { standalone_wasm::arena_init() }.arena_ptr + 7) & !7;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1233:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L1233) | unsafe block | `unsafe { standalone_wasm::state() }.arena_ptr = out.pos;` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1271:41`](../crates/pinewasm_aot/runtime/src/broker.rs#L1271) | unsafe block | `let (currency_text, currency_len) = unsafe {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1277:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L1277) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1422:13`](../crates/pinewasm_aot/runtime/src/broker.rs#L1422) | unsafe block | `let c = unsafe { ctx() };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1465:8`](../crates/pinewasm_aot/runtime/src/broker.rs#L1465) | unsafe block | `if unsafe { standalone_wasm::state() }.include_results {` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1589:5`](../crates/pinewasm_aot/runtime/src/broker.rs#L1589) | unsafe block | `unsafe { ptr::write_unaligned((out.start + 16) as *mut u32, metadata_len) };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1619:21`](../crates/pinewasm_aot/runtime/src/broker.rs#L1619) | unsafe block | `let bytes = unsafe { core::slice::from_raw_parts(offset as *const u8, lane_bytes) };` |
| [`crates/pinewasm_aot/runtime/src/broker.rs:1627:9`](../crates/pinewasm_aot/runtime/src/broker.rs#L1627) | unsafe block | `unsafe { core::slice::from_raw_parts(result.equity.as_ptr().cast::<u8>(), lane_bytes) };` |
| [`crates/pinewasm_aot/runtime/src/calendar.rs:193:1`](../crates/pinewasm_aot/runtime/src/calendar.rs#L193) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/calendar.rs:305:1`](../crates/pinewasm_aot/runtime/src/calendar.rs#L305) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:120:8`](../crates/pinewasm_aot/runtime/src/chart.rs#L120) | mutable static | `static mut STATE: Option<State> = None;` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:121:8`](../crates/pinewasm_aot/runtime/src/chart.rs#L121) | mutable static | `static mut REPLY: Vec<u8> = Vec::new();` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:123:8`](../crates/pinewasm_aot/runtime/src/chart.rs#L123) | mutable static | `static mut INIT_ERROR: Option<String> = None;` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:130:5`](../crates/pinewasm_aot/runtime/src/chart.rs#L130) | unsafe block | `unsafe { (*core::ptr::addr_of_mut!(STATE)).as_mut() }` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:143:5`](../crates/pinewasm_aot/runtime/src/chart.rs#L143) | extern block | `extern "C" {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:161:9`](../crates/pinewasm_aot/runtime/src/chart.rs#L161) | unsafe block | `unsafe { floor().write(WORD) }` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:166:12`](../crates/pinewasm_aot/runtime/src/chart.rs#L166) | unsafe block | `if unsafe { floor().read() } != WORD {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:201:8`](../crates/pinewasm_aot/runtime/src/chart.rs#L201) | unsafe block | `Ok(unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) })` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:209:5`](../crates/pinewasm_aot/runtime/src/chart.rs#L209) | unsafe block | `unsafe { core::ptr::read_unaligned(offset as *const u32) }` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:246:5`](../crates/pinewasm_aot/runtime/src/chart.rs#L246) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:268:8`](../crates/pinewasm_aot/runtime/src/chart.rs#L268) | mutable static | `static mut SLAB: Slab = Slab {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:278:23`](../crates/pinewasm_aot/runtime/src/chart.rs#L278) | unsafe block | `Ok(layout) => unsafe { std::alloc::alloc(layout) as u32 },` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:287:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L287) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:302:16`](../crates/pinewasm_aot/runtime/src/chart.rs#L302) | unsafe block | `let slab = unsafe { &mut *core::ptr::addr_of_mut!(SLAB) };` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:390:13`](../crates/pinewasm_aot/runtime/src/chart.rs#L390) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:411:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L411) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:430:9`](../crates/pinewasm_aot/runtime/src/chart.rs#L430) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:441:13`](../crates/pinewasm_aot/runtime/src/chart.rs#L441) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:448:13`](../crates/pinewasm_aot/runtime/src/chart.rs#L448) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:462:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L462) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:484:5`](../crates/pinewasm_aot/runtime/src/chart.rs#L484) | unsafe block | `unsafe { core::slice::from_raw_parts_mut(state.scratch as *mut i64, state.scratch_cells) }` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:489:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L489) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:503:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L503) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:519:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L519) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:529:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L529) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:546:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L546) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:555:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L555) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:582:20`](../crates/pinewasm_aot/runtime/src/chart.rs#L582) | unsafe block | `let cell = unsafe {` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:651:9`](../crates/pinewasm_aot/runtime/src/chart.rs#L651) | unsafe block | `unsafe { core::slice::from_raw_parts(at as *const i32, visible) }` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:729:1`](../crates/pinewasm_aot/runtime/src/chart.rs#L729) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/chart.rs:742:28`](../crates/pinewasm_aot/runtime/src/chart.rs#L742) | unsafe block | `return encode(&unsafe { (*core::ptr::addr_of!(INIT_ERROR)).as_deref() });` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:103:5`](../crates/pinewasm_aot/runtime/src/lib.rs#L103) | unsafe impl | `unsafe impl GlobalAlloc for ArenaBump {` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:105:9`](../crates/pinewasm_aot/runtime/src/lib.rs#L105) | unsafe method | `unsafe fn alloc(&self, layout: Layout) -> *mut u8 {` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:110:9`](../crates/pinewasm_aot/runtime/src/lib.rs#L110) | unsafe method | `unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:121:9`](../crates/pinewasm_aot/runtime/src/lib.rs#L121) | unsafe method | `unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:128:17`](../crates/pinewasm_aot/runtime/src/lib.rs#L128) | unsafe block | `unsafe { self.alloc(Layout::from_size_align_unchecked(new_size, layout.align())) };` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:131:13`](../crates/pinewasm_aot/runtime/src/lib.rs#L131) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:164:12`](../crates/pinewasm_aot/runtime/src/lib.rs#L164) | opaque attribute in macro | `$(#[$m])*` |
| [`crates/pinewasm_aot/runtime/src/lib.rs:165:11`](../crates/pinewasm_aot/runtime/src/lib.rs#L165) | unsafe attribute in macro | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/period.rs:39:1`](../crates/pinewasm_aot/runtime/src/period.rs#L39) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/period.rs:40:5`](../crates/pinewasm_aot/runtime/src/period.rs#L40) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_fill_period(` |
| [`crates/pinewasm_aot/runtime/src/period.rs:55:16`](../crates/pinewasm_aot/runtime/src/period.rs#L55) | unsafe block | `let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };` |
| [`crates/pinewasm_aot/runtime/src/period.rs:57:17`](../crates/pinewasm_aot/runtime/src/period.rs#L57) | unsafe block | `let table = unsafe { core::slice::from_raw_parts(table_ptr, table_len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:138:8`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L138) | mutable static | `static mut STATE: State = State {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:181:12`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L181) | unsafe function | `pub(crate) unsafe fn state() -> &'static mut State {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:184:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L184) | unsafe block | `unsafe { &mut *ptr::addr_of_mut!(STATE) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:188:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L188) | extern block | `extern "C" {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:219:12`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L219) | unsafe function | `pub(crate) unsafe fn arena_init() -> &'static mut State {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:222:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L222) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:289:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L289) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:329:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L329) | unsafe function | `unsafe fn read_unaligned<T: Copy>(source: *const u8) -> T {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:333:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L333) | unsafe block | `unsafe { ptr::read_unaligned(source.cast::<T>()) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:342:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L342) | unsafe function | `unsafe fn write_unaligned<T: Copy>(destination: *mut u8, value: T) {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:345:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L345) | unsafe block | `unsafe { ptr::write_unaligned(destination.cast::<T>(), value) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:354:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L354) | unsafe function | `unsafe fn copy_bytes(source: *const u8, destination: *mut u8, len: usize) {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:357:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L357) | unsafe block | `unsafe { ptr::copy_nonoverlapping(source, destination, len) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:365:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L365) | unsafe function | `unsafe fn move_bytes(source: *const u8, destination: *mut u8, len: usize) {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:368:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L368) | unsafe block | `unsafe { ptr::copy(source, destination, len) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:375:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L375) | unsafe block | `unsafe { read_unaligned(addr as *const u8) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:382:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L382) | unsafe block | `unsafe { read_unaligned(addr as *const u8) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:389:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L389) | unsafe block | `unsafe { read_unaligned(addr as *const u8) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:396:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L396) | unsafe block | `unsafe { write_unaligned(addr as *mut u8, v) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:402:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L402) | unsafe block | `unsafe { write_unaligned(addr as *mut u8, v) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:408:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L408) | unsafe block | `unsafe { write_unaligned(addr as *mut u8, v) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:414:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L414) | unsafe block | `unsafe { copy_bytes(cell.as_ptr(), addr as *mut u8, cell.len()) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:424:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L424) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:428:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L428) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:525:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L525) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:569:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L569) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:596:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L596) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:622:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L622) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:629:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L629) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:633:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L633) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:650:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L650) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:654:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L654) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:663:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L663) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:667:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L667) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:681:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L681) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:686:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L686) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:712:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L712) | unsafe block | `unsafe { move_bytes(st.arena_lo as *const u8, target as *mut u8, live as usize) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:723:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L723) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:770:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L770) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:980:20`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L980) | unsafe block | `let text = unsafe { core::str::from_utf8_unchecked(bytes) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1077:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1077) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1078:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1078) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_scan(ptr_: *const u8, len: usize) -> i64 {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1082:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1082) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1098:16`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1098) | unsafe block | `let text = unsafe { core::slice::from_raw_parts(ptr_, len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1188:22`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1188) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1438:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1438) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1439:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1439) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_fill_lanes(` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1454:16`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1454) | unsafe block | `let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1457:15`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1457) | unsafe block | `let tab = unsafe { core::slice::from_raw_parts(keytab_ptr, keytab_len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1467:26`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1467) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1489:26`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1489) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1516:18`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1516) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1576:30`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1576) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1609:38`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1609) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1640:30`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1640) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1668:18`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1668) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1744:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1744) | unsafe function | `unsafe fn request_text<'a>(json_ptr: *const u8, json_len: usize) -> Option<&'a [u8]> {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1751:16`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1751) | unsafe block | `let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1764:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1764) | unsafe function | `unsafe fn key_table<'a>(keytab_ptr: *const u8, keytab_len: usize) -> Option<&'a [u8]> {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1771:10`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1771) | unsafe block | `Some(unsafe { core::slice::from_raw_parts(keytab_ptr, keytab_len) })` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1787:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1787) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1788:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1788) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_fill_security_lanes(` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1796:18`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1796) | unsafe block | `let tables = unsafe {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1872:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1872) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1873:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1873) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_fill_calendar_buckets(` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1881:18`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1881) | unsafe block | `let tables = unsafe {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1986:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1986) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1987:5`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1987) | unsafe function | `pub unsafe extern "C" fn standalone_wasm_fill_timeframe(` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:1999:16`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L1999) | unsafe block | `let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3085:13`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3085) | unsafe block | `unsafe { core::slice::from_raw_parts_mut(base as *mut f64, len as usize) }` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3093:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3093) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3461:9`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3461) | unsafe block | `unsafe { copy_bytes(bytes.as_ptr(), self.pos as *mut u8, bytes.len()) };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3523:1`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3523) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3531:14`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3531) | unsafe block | `let st = unsafe { arena_init() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3541:22`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3541) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3728:18`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3728) | unsafe block | `let st = unsafe { state() };` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3955:9`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3955) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/standalone_wasm.rs:3965:9`](../crates/pinewasm_aot/runtime/src/standalone_wasm.rs#L3965) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:83:8`](../crates/pinewasm_aot/runtime/src/ta.rs#L83) | mutable static | `static mut CTX: Ctx = EMPTY;` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:107:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L107) | unsafe block | `unsafe { core::ptr::read_unaligned(offset as *const f64) }` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:156:1`](../crates/pinewasm_aot/runtime/src/ta.rs#L156) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:157:5`](../crates/pinewasm_aot/runtime/src/ta.rs#L157) | unsafe function | `pub unsafe extern "C" fn pinewasm_rt_ta_init(` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:172:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L172) | unsafe block | `unsafe { CTX = EMPTY };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:184:21`](../crates/pinewasm_aot/runtime/src/ta.rs#L184) | unsafe block | `let bytes = unsafe { slice::from_raw_parts(src, Decl::SIZE) };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:190:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L190) | unsafe block | `unsafe { core::ptr::write(decls_ptr.add(i as usize), decl) };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:195:17`](../crates/pinewasm_aot/runtime/src/ta.rs#L195) | unsafe block | `let decls = unsafe { slice::from_raw_parts(decls_ptr as *const Decl, count as usize) };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:206:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L206) | unsafe block | `unsafe { core::ptr::write(states_ptr.add(i as usize), State::Invalid) };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:213:5`](../crates/pinewasm_aot/runtime/src/ta.rs#L213) | unsafe block | `unsafe {` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:229:15`](../crates/pinewasm_aot/runtime/src/ta.rs#L229) | unsafe block | `let ctx = unsafe { CTX };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:231:5`](../crates/pinewasm_aot/runtime/src/ta.rs#L231) | unsafe block | `unsafe { engine(&ctx) }.reset();` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:240:1`](../crates/pinewasm_aot/runtime/src/ta.rs#L240) | unsafe function | `unsafe fn engine(ctx: &Ctx) -> Engine<'static> {` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:244:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L244) | unsafe block | `unsafe { slice::from_raw_parts(ctx.decls as *const Decl, ctx.count as usize) },` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:246:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L246) | unsafe block | `unsafe { slice::from_raw_parts_mut(ctx.states as *mut State, ctx.count as usize) },` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:249:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L249) | unsafe block | `unsafe { slice::from_raw_parts_mut(ctx.cells as *mut f64, ctx.cell_len as usize) },` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:251:9`](../crates/pinewasm_aot/runtime/src/ta.rs#L251) | unsafe block | `unsafe { slice::from_raw_parts_mut(ctx.scratch as *mut f64, ctx.scratch_len as usize) },` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:268:1`](../crates/pinewasm_aot/runtime/src/ta.rs#L268) | unsafe attribute | `#[no_mangle]` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:269:5`](../crates/pinewasm_aot/runtime/src/ta.rs#L269) | unsafe function | `pub unsafe extern "C" fn pinewasm_rt_ta_advance(` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:278:15`](../crates/pinewasm_aot/runtime/src/ta.rs#L278) | unsafe block | `let ctx = unsafe { CTX };` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:291:21`](../crates/pinewasm_aot/runtime/src/ta.rs#L291) | unsafe block | `let Some(out) = unsafe { engine(&ctx) }.advance(state, [a, b, c], &lanes, bar) else {` |
| [`crates/pinewasm_aot/runtime/src/ta.rs:299:5`](../crates/pinewasm_aot/runtime/src/ta.rs#L299) | unsafe block | `unsafe {` |
<!-- END GENERATED UNSAFE INVENTORY -->
