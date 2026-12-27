//! Decoder checks of the emitted `prepare` function, and the diagnostics of
//! the layout-footprint errors.
//!
//! The one step of the `emit_prepare` chain not extracted to Lean is the
//! splice of [`PrepareConsts`] and [`lane_offset`] results into
//! `emit_prepare`'s instruction template. These tests emit real modules
//! through the production entry points, decode the exported `prepare` body
//! with `wasmparser` (not with the encoder that wrote it), locate every
//! template site by its surrounding instruction pattern, and require each
//! `i32.const` operand to equal the value the layout gives it: the
//! [`prepare_consts`] field of the program's footprint, its bar cap, its slot
//! offsets, or the lane offset `lane * width`. No hook in `emit.rs` records
//! anything; the expected values are recomputed from the program's plan.

use super::*;
use crate::layout_footprint::{footprint_of_counts, FootprintCounts};
use crate::{
    compile_program_to_wasm, compile_standalone_wasm_program, ExecutionMode,
    StandaloneWasmModuleType, StandaloneWasmOptions,
};
use pinewasm_compiler::{compile, CompileOptions};
use std::path::{Path, PathBuf};
use wasmparser::{Operator, Parser, Payload};

/// Operator patterns, with `K` standing for the `i32.const` under test.
#[derive(Clone, Copy)]
enum P {
    K,
    Const(i32),
    Get(u32),
    Set(u32),
    GlobalSet,
    Mul,
    Add,
    And,
    GtU,
    Fill,
}

/// How one decoded operator relates to one pattern element.
enum Hit {
    Miss,
    Match,
    /// The `K` operand, with its value.
    Operand(i32),
}

fn matches(op: &Operator<'_>, p: P) -> Hit {
    let hit = match (op, p) {
        (Operator::I32Const { value }, P::K) => return Hit::Operand(*value),
        (Operator::I32Const { value }, P::Const(c)) => *value == c,
        (Operator::LocalGet { local_index }, P::Get(i)) => *local_index == i,
        (Operator::LocalSet { local_index }, P::Set(i)) => *local_index == i,
        (Operator::GlobalSet { .. }, P::GlobalSet) => true,
        (Operator::I32Mul, P::Mul) => true,
        (Operator::I32Add, P::Add) => true,
        (Operator::I32And, P::And) => true,
        (Operator::I32GtU, P::GtU) => true,
        (Operator::MemoryFill { mem: 0 }, P::Fill) => true,
        _ => false,
    };
    if hit {
        Hit::Match
    } else {
        Hit::Miss
    }
}

/// The `K` operand of every occurrence of `pattern`, in order.
fn find(ops: &[Operator<'_>], pattern: &[P]) -> Vec<i32> {
    let mut found = Vec::new();
    for window in ops.windows(pattern.len()) {
        let mut k = None;
        let mut ok = true;
        for (op, p) in window.iter().zip(pattern) {
            match matches(op, *p) {
                Hit::Operand(value) => k = Some(value),
                Hit::Match => {}
                Hit::Miss => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            found.push(k.expect("every pattern has one K"));
        }
    }
    found
}

/// The single `K` operand of `pattern`; panics unless it occurs exactly once.
fn once(ops: &[Operator<'_>], name: &str, pattern: &[P]) -> i32 {
    let found = find(ops, pattern);
    assert_eq!(found.len(), 1, "{name}: decoded {found:?}");
    found[0]
}

/// The immediates decoded from one emitted `prepare`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decoded {
    consts: PrepareConsts,
    max_bars: u32,
    builtin_lanes: Vec<i32>,
    slot_offsets: Vec<i32>,
    plot_lanes: Vec<i32>,
    color_lanes: Vec<i32>,
}

/// The operators of one function body.
fn operators<'a>(body: &wasmparser::FunctionBody<'a>) -> Vec<Operator<'a>> {
    let mut reader = body.get_operators_reader().expect("operators");
    let mut ops = Vec::new();
    while !reader.eof() {
        ops.push(reader.read().expect("operator"));
    }
    ops
}

/// Whether `ops` opens with `prepare`'s bar guard and bar-count store:
/// `if bars >u K { return TOO_MANY_BARS }; global.set bars`.
fn opens_with_the_bar_guard(ops: &[Operator<'_>]) -> bool {
    matches!(
        ops,
        [
            Operator::LocalGet { local_index: 0 },
            Operator::I32Const { .. },
            Operator::I32GtU,
            Operator::If { .. },
            Operator::I32Const { value },
            Operator::Return,
            Operator::End,
            Operator::LocalGet { local_index: 0 },
            Operator::GlobalSet { .. },
            ..
        ] if *value == status::TOO_MANY_BARS
    )
}

/// The operators of `wasm`'s `prepare`. A chart module exports it; a
/// standalone WebAssembly module keeps it internal, so there it is the one
/// function body that opens with the bar guard. In a chart module the
/// exported function must be that same body.
fn prepare_operators(wasm: &[u8]) -> Vec<Operator<'_>> {
    let mut imported_functions = 0u32;
    let mut exported = None;
    let mut bodies = Vec::new();
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.expect("an emitted module parses") {
            Payload::ImportSection(imports) => {
                for import in imports.into_imports() {
                    if matches!(
                        import.expect("import").ty,
                        wasmparser::TypeRef::Func(_) | wasmparser::TypeRef::FuncExact(_)
                    ) {
                        imported_functions += 1;
                    }
                }
            }
            Payload::ExportSection(exports) => {
                for export in exports {
                    let export = export.expect("export");
                    if export.name == "prepare" {
                        assert_eq!(export.kind, wasmparser::ExternalKind::Func);
                        exported = Some(export.index - imported_functions);
                    }
                }
            }
            Payload::CodeSectionEntry(body) => bodies.push(body),
            _ => {}
        }
    }
    let guarded: Vec<usize> = bodies
        .iter()
        .enumerate()
        .filter(|(_, body)| opens_with_the_bar_guard(&operators(body)))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        guarded.len(),
        1,
        "bodies opening with the bar guard: {guarded:?}"
    );
    if let Some(index) = exported {
        assert_eq!(index as usize, guarded[0], "the exported `prepare`");
    }
    operators(&bodies[guarded[0]])
}

/// Decode every template immediate of `wasm`'s `prepare`.
fn decode(wasm: &[u8]) -> Decoded {
    use P::*;
    let ops = prepare_operators(wasm);
    // Locals: 0 = bars, 1 builtin, 2 slots, 3 written, 4 plots, 5 colors,
    // 6 scratch, 7 alerts, 8 ta, 9 heap_end (see `emit_prepare`).
    let consts = PrepareConsts {
        builtin_base: once(&ops, "builtin_base", &[K, Set(1)]),
        builtin_stride: once(
            &ops,
            "builtin_stride",
            &[Get(1), Get(0), K, Mul, Add, Set(2)],
        ),
        slot_bytes: once(&ops, "slot_bytes", &[Get(2), K, Add, Set(3)]),
        written_align_addend: once(
            &ops,
            "written_align_addend",
            &[Get(3), K, Add, Const(!7), And, Set(4)],
        ),
        plot_stride: once(&ops, "plot_stride", &[Get(4), Get(0), K, Mul, Add, Set(5)]),
        color_stride: once(
            &ops,
            "color_stride",
            &[
                Get(5),
                Get(0),
                K,
                Mul,
                Add,
                Const(7),
                Add,
                Const(!7),
                And,
                Set(6),
            ],
        ),
        scratch_bytes: once(&ops, "scratch_bytes", &[Get(6), K, Add, Set(7)]),
        alert_stride: once(&ops, "alert_stride", &[Get(7), Get(0), K, Mul, Add, Set(8)]),
        ta_bytes: once(&ops, "ta_bytes", &[Get(8), K, Add, Set(9)]),
        written_len: once(&ops, "written_len", &[Get(3), Const(0), K, Fill]),
    };
    let max_bars = once(&ops, "max_bars guard", &[Get(0), K, GtU]) as u32;
    let lanes = |base| find(&ops, &[Get(base), Get(0), K, Mul, Add, GlobalSet]);
    Decoded {
        consts,
        max_bars,
        builtin_lanes: lanes(1),
        slot_offsets: find(&ops, &[Get(2), K, Add, GlobalSet]),
        plot_lanes: lanes(4),
        color_lanes: lanes(5),
    }
}

/// `0, width, 2 * width, ...`: `count` lane offsets.
fn lane_offsets(count: u64, width: i32) -> Vec<i32> {
    (0..count)
        .map(|lane| i32::try_from(lane).expect("small lane") * width)
        .collect()
}

/// The lane floor `emit_module` lays out: zero without a linked runtime;
/// with one, the runtime's reserved block and then, each aligned to eight
/// bytes, the standalone key table (`keytab_len`, for a standalone
/// WebAssembly module), the ta declaration table, the broker configuration
/// and the zone table (`zones_len`, for a module that groups bars). It is
/// computed from the layout, never read back from the decoded module.
fn expected_lane_floor(
    program: &CsilProgram,
    layout: &Layout,
    keytab_len: Option<usize>,
    zones_len: usize,
) -> u32 {
    let Some(rt) = linked_runtime(layout, keytab_len.is_some()) else {
        return 0;
    };
    let align8 = |n: usize| u32::try_from((n + 7) & !7).expect("small table");
    let ta_decls: usize = layout
        .ta_decls
        .iter()
        .map(|decl| decl.to_le_bytes().len())
        .sum();
    let broker = if layout.links_broker {
        broker_config_bytes(program).len()
    } else {
        0
    };
    rt.reserved_hi()
        + align8(keytab_len.unwrap_or(0))
        + align8(ta_decls)
        + align8(broker)
        + align8(zones_len)
}

/// Whether `bars` bars fit the declared memory: the exact layout's heap end
/// and, for a standalone module, the relocation target
/// `fixed + per_bar * bars`.
fn admits(
    footprint: LayoutFootprint,
    relocation: Option<StandaloneRelocationBound>,
    bars: u64,
) -> bool {
    let limit = (MEMORY_MAX_PAGES * 65_536).min((1u64 << 32) - 65_536);
    footprint.heap_end(bars).is_some_and(|end| end <= limit)
        && relocation
            .is_none_or(|bound| u64::from(bound.fixed) + u64::from(bound.per_bar) * bars <= limit)
}

/// What `emit_prepare` should splice for a module of `program` with
/// `layout`, recomputed from the plan through the footprint and
/// [`prepare_consts`]. `projection` is the standalone projection of a
/// standalone WebAssembly module, whose bar cap also bounds the relocation
/// target. Returns the footprint and the relocation bound with it, and
/// checks that the bar cap is the largest count [`admits`] accepts.
fn expected_decoded(
    program: &CsilProgram,
    layout: &Layout,
    slots: &SlotLayout,
    lane_floor: u32,
    projection: Option<&crate::projection::StandaloneWasmProjection>,
) -> (Decoded, LayoutFootprint, Option<StandaloneRelocationBound>) {
    let counts = FootprintCounts {
        inputs: program.inputs.len() as u64,
        lane_floor,
        source_inputs: layout.source_inputs.len() as u64
            + u64::from(layout.security_lanes)
            + u64::from(slots.observation_lanes),
        color_lanes: total_color_lanes(layout),
        plot_count: layout.plot_count,
        alert_sites: layout.alert_sites,
        slot_bytes: slots.bytes,
        slot_count: layout.slot_count,
        scratch_cells: layout.scratch_cells,
        ta_bytes: ta_region_bytes(layout),
    };
    let footprint = footprint_of_counts(counts).expect("an emitted layout has a footprint");
    let consts = prepare_consts(footprint).expect("an emitted layout has immediates");
    let relocation = projection.map(|_| {
        footprint
            .standalone_relocation()
            .expect("an emitted standalone layout has a relocation bound")
    });
    let max_bars = footprint
        .max_bars(relocation)
        .expect("an emitted layout admits bars");
    assert!(
        admits(footprint, relocation, u64::from(max_bars))
            && (max_bars == u32::MAX || !admits(footprint, relocation, u64::from(max_bars) + 1)),
        "{max_bars} is not the largest admitted bar count"
    );

    // Builtin lanes: one per builtin series the program reads, in lane
    // order, then the source, security and run-sized observation lanes.
    // The emitter's own plan assigns their address globals.
    let globals = Globals::plan(program, layout, slots, 0, false, projection);
    let tail = counts.source_inputs;
    let builtin_lanes = (0..u64::from(BUILTIN_LANE_COUNT))
        .filter(|&lane| globals.builtin[lane as usize].is_some())
        .chain((0..tail).map(|j| u64::from(BUILTIN_LANE_COUNT) + j))
        .map(|lane| i32::try_from(lane * 8).expect("small lane"))
        .collect();
    let slot_offsets = (0..globals.slot.len())
        .map(|slot| i32::try_from(slots.offsets[slot]).expect("small offset"))
        .collect();
    let expected = Decoded {
        consts,
        max_bars,
        builtin_lanes,
        slot_offsets,
        plot_lanes: lane_offsets(u64::from(layout.plot_count), 8),
        color_lanes: lane_offsets(total_color_lanes(layout).expect("color lanes"), 4),
    };
    (expected, footprint, relocation)
}

/// What `emit_prepare` should splice for `program`'s native chart module,
/// and the module the production path emits for it. `None` when native
/// planning refuses the program; a planned program that then fails to emit
/// panics, so a splice that breaks emission cannot drop a program from the
/// check unnoticed.
fn expected_and_emitted(program: &CsilProgram) -> Option<(Decoded, Vec<u8>, Layout)> {
    let plan = crate::plan_native(program).ok()?;
    let compiled = plan
        .carried
        .as_ref()
        .map_or(program, |carried| &carried.program);
    let wasm = emit(
        compiled,
        &plan.layout,
        &plan.analysis,
        plan.carried.as_ref(),
    )
    .unwrap_or_else(|error| panic!("a native plan emits: {error}"));
    let layout = &plan.layout;
    let slots = SlotLayout::plan(compiled, layout, SlotLanes::All).expect("slot plan");
    let lane_floor = expected_lane_floor(compiled, layout, None, 0);
    let (expected, _, _) = expected_decoded(compiled, layout, &slots, lane_floor, None);
    Some((expected, wasm, plan.layout))
}

/// What `emit_prepare` should splice for `program`'s standalone WebAssembly
/// module, the module emitted from the same preflight, and whether the
/// relocation target lowers the bar cap below the exact layout's. The
/// attempts and the preflight are the production ones, so the program
/// (sliced, carried or whole) and its layout are the ones the compile
/// emits. `None` when every attempt is refused.
fn standalone_expected_and_emitted(
    program: &CsilProgram,
    opts: &StandaloneWasmOptions,
) -> Option<(Decoded, Vec<u8>, bool)> {
    let config = crate::StandaloneWasmBuildConfig::default();
    crate::standalone_wasm_attempts(program, opts, &config, |candidate| {
        let mut preflight = crate::standalone_wasm_preflight(&candidate, opts, &config)?;
        // As the emission does: a standalone module always links the
        // runtime.
        preflight.layout.links_runtime = true;
        let compiled = &preflight.program;
        let layout = &preflight.layout;
        let keytab = crate::schema::standalone_wasm_key_table(compiled, &preflight.projection)?;
        let slots = SlotLayout::plan(compiled, layout, SlotLanes::Standalone)?;
        let zones_len = if preflight.projection.groups_bars() {
            crate::zones::zone_table().len()
        } else {
            0
        };
        let lane_floor = expected_lane_floor(compiled, layout, Some(keytab.len()), zones_len);
        let (expected, footprint, relocation) = expected_decoded(
            compiled,
            layout,
            &slots,
            lane_floor,
            Some(&preflight.projection),
        );
        let exact_cap = footprint
            .max_bars(None)
            .expect("the exact layout admits bars");
        let relocation_binds = expected.max_bars < exact_cap;
        assert!(relocation.is_some() && expected.max_bars <= exact_cap);
        let (wasm, _) = crate::emit_standalone_wasm_preflighted(preflight, &config)?;
        Ok((expected, wasm, relocation_binds))
    })
    .ok()
}

fn collect_pine_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("readable fixture directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            collect_pine_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "pine") {
            out.push(path);
        }
    }
}

/// Programs that natively compile with a dynamic plot color and with every
/// builtin series lane, so every run has color lanes and each builtin lane
/// to check. The corpus alone does not guarantee them: its programs with
/// dynamic colors can fall back to the VM tier, and none reads `time`.
const LANE_SOURCES: &[&str] = &[
    "//@version=6\nindicator(\"lanes\")\nplot(close, color = close > open ? color.green : color.red)\n",
    "//@version=6\nindicator(\"series\")\nplot(open + high + low + close + volume + time % 1000)\n",
];

/// Every repository program, then [`LANE_SOURCES`], compiled.
fn corpus_programs() -> Vec<(String, CsilProgram)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in [
        "tests/compile-pass",
        "tests/regression",
        "benchmarks/workloads",
    ] {
        collect_pine_files(&root.join(dir), &mut files);
    }
    files.sort();
    files
        .iter()
        .map(|path| {
            let source = std::fs::read_to_string(path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            (path.display().to_string(), source)
        })
        .chain(
            LANE_SOURCES
                .iter()
                .map(|source| ("lanes".to_string(), (*source).to_string())),
        )
        .filter_map(|(name, source)| {
            compile(&source, CompileOptions::default())
                .program
                .map(|program| (name, program))
        })
        .collect()
}

/// Every natively emitted chart `prepare` and every standalone WebAssembly
/// `prepare` carries exactly its `PrepareConsts`, bar cap, slot offsets and
/// lane offsets, decoded from the module the public entry
/// (`compile_program_to_wasm`, `compile_standalone_wasm_program`) returns.
/// The standalone bar cap also bounds the relocation target, and above a
/// linked runtime the lane floor is the one the layout gives.
#[test]
fn decoded_prepare_immediates_are_the_prepare_consts() {
    let mut native = 0usize;
    let mut lanes_seen = [0usize; 3];
    let mut standalone = 0usize;
    let mut relocation_bound = 0usize;
    let mut linked_native = 0usize;
    let mut builtin_seen = std::collections::BTreeSet::new();
    for (name, program) in corpus_programs() {
        let emitted = expected_and_emitted(&program);
        assert!(
            emitted.is_some() || name != "lanes",
            "a lane source emits natively"
        );
        if let Some((expected, wasm, layout)) = emitted {
            let public = compile_program_to_wasm(&program).expect("native lowering succeeded");
            assert_eq!(
                public.layout.execution_mode,
                ExecutionMode::Native,
                "{name}"
            );
            assert_eq!(
                public.wasm, wasm,
                "{name}: the public entry emits the same module"
            );
            assert_eq!(public.layout.plot_count, layout.plot_count, "{name}");
            let decoded = decode(&wasm);
            assert_eq!(decoded, expected, "{name}");
            native += 1;
            linked_native += usize::from(linked_runtime(&layout, false).is_some());
            builtin_seen.extend(decoded.builtin_lanes.iter().copied());
            for (seen, lanes) in lanes_seen.iter_mut().zip([
                &decoded.builtin_lanes,
                &decoded.plot_lanes,
                &decoded.color_lanes,
            ]) {
                *seen += usize::from(!lanes.is_empty());
            }
        }
        for module_type in [
            StandaloneWasmModuleType::Strategy,
            StandaloneWasmModuleType::Indicator,
        ] {
            let opts = StandaloneWasmOptions {
                signal_plot: None,
                module_type,
            };
            let Ok(wasm) = compile_standalone_wasm_program(&program, &opts) else {
                continue;
            };
            let (expected, emitted, relocation_binds) =
                standalone_expected_and_emitted(&program, &opts)
                    .unwrap_or_else(|| panic!("{name}: a compiled module has a preflight"));
            assert_eq!(
                emitted, wasm,
                "{name}: the public entry emits the same module"
            );
            let decoded = decode(&wasm);
            assert_eq!(decoded, expected, "{name}");
            let c = decoded.consts;
            assert_eq!(c.written_align_addend, c.written_len + 7, "{name}");
            standalone += 1;
            relocation_bound += usize::from(relocation_binds);
        }
    }
    assert!(
        native >= 40,
        "only {native} native prepare functions checked"
    );
    assert!(
        standalone >= 40,
        "only {standalone} standalone prepare functions checked"
    );
    // The lane floor above a linked runtime, and the relocation-aware bar
    // cap, must each be checked on some module.
    assert!(
        linked_native > 0 && relocation_bound > 0,
        "native modules with a linked runtime {linked_native}, \
         standalone caps set by the relocation {relocation_bound}"
    );
    assert!(
        (0..BUILTIN_LANE_COUNT as i32).all(|lane| builtin_seen.contains(&(lane * 8))),
        "native modules read builtin lanes {builtin_seen:?}"
    );
    assert!(
        lanes_seen.iter().all(|&n| n > 0),
        "corpus lacks builtin, plot or color lanes: {lanes_seen:?}"
    );
    eprintln!(
        "[prepare-splice] native={native} (linked runtime {linked_native}) \
         standalone={standalone} (relocation-capped {relocation_bound}) \
         with builtin/plot/color lanes={lanes_seen:?}"
    );
}

/// The corpus has few color lanes; a program with styled plots and a styled
/// fill (three color families) splices several color-lane offsets, each
/// `lane * 4`, under a color stride of four bytes per lane.
#[test]
fn color_lane_offsets_are_spliced() {
    let source = "//@version=6\nindicator(\"COLORS\")\n\
        top = plot(high, \"Top\", color = close > open ? color.green : color.red)\n\
        bot = plot(low, \"Bot\", color = close > open ? color.blue : color.orange)\n\
        fill(top, bot, color = close > open ? color.new(color.green, 60) : color.new(color.red, 60))\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("fixture compiles");
    let (expected, wasm, _) = expected_and_emitted(&program).expect("fixture emits natively");
    let decoded = decode(&wasm);
    assert_eq!(decoded, expected);
    assert_eq!(decoded.color_lanes, [0, 4, 8]);
    assert_eq!(decoded.consts.color_stride, 12);
    assert_eq!(decoded.plot_lanes, [0, 8]);
    assert_eq!(decoded.consts.plot_stride, 16);
    assert_eq!(compile_program_to_wasm(&program).expect("emits").wasm, wasm);
}

/// The diagnostic of every [`FootprintError`] `footprint_of_counts` reports
/// for a layout too large for wasm32, through the compiler's mapping.
#[test]
fn footprint_errors_map_to_their_diagnostics() {
    let fits = FootprintCounts {
        inputs: 0,
        lane_floor: 0,
        source_inputs: 0,
        color_lanes: Some(0),
        plot_count: 0,
        alert_sites: 0,
        slot_bytes: 0,
        slot_count: 0,
        scratch_cells: 0,
        ta_bytes: 0,
    };
    assert!(footprint_of_counts(fits).is_ok());
    let cases: [(FootprintCounts, &str); 9] = [
        (
            FootprintCounts {
                inputs: u64::MAX,
                ..fits
            },
            "input-table layout overflows",
        ),
        (
            FootprintCounts {
                inputs: u64::MAX / 8,
                ..fits
            },
            "input-table layout overflows",
        ),
        (
            FootprintCounts {
                source_inputs: u64::MAX,
                ..fits
            },
            "builtin-lane count overflows",
        ),
        (
            FootprintCounts {
                color_lanes: None,
                ..fits
            },
            "color-lane count overflows",
        ),
        (
            FootprintCounts {
                source_inputs: u64::MAX / 8,
                ..fits
            },
            "builtin-lane stride overflows",
        ),
        (
            FootprintCounts {
                color_lanes: Some(u64::MAX),
                ..fits
            },
            "color-lane stride overflows",
        ),
        (
            FootprintCounts {
                source_inputs: 1 << 28,
                ..fits
            },
            "the builtin-lane per-bar layout coefficient exceeds wasm32 signed immediate range",
        ),
        (
            FootprintCounts {
                plot_count: 1 << 28,
                ..fits
            },
            "the plot-lane per-bar layout coefficient exceeds wasm32 signed immediate range",
        ),
        (
            FootprintCounts {
                color_lanes: Some(1 << 29),
                ..fits
            },
            "the color-lane per-bar layout coefficient exceeds wasm32 signed immediate range",
        ),
    ];
    for (counts, message) in cases {
        let error = footprint_of_counts(counts).expect_err(message);
        assert_eq!(
            footprint_error(error),
            AotError::UnsupportedOpcode(message.to_string())
        );
    }
    let alert = footprint_of_counts(FootprintCounts {
        alert_sites: 1 << 28,
        ..fits
    })
    .expect_err("alert stride");
    assert_eq!(
        footprint_error(alert),
        AotError::UnsupportedOpcode(
            "the alert-lane per-bar layout coefficient exceeds wasm32 signed immediate range"
                .to_string()
        )
    );
    // The overflow variants `u32` counts cannot reach keep their messages.
    for (error, message) in [
        (
            FootprintError::PlotStrideOverflow,
            "plot-lane stride overflows",
        ),
        (
            FootprintError::AlertStrideOverflow,
            "alert-lane stride overflows",
        ),
        (
            FootprintError::ScratchSizeOverflow,
            "scratch-region size overflows",
        ),
    ] {
        assert_eq!(
            footprint_error(error),
            AotError::UnsupportedOpcode(message.to_string())
        );
    }
}

/// A standalone relocation bound exists only while its per-bar and fixed
/// sums fit `u32`: four strides that each fit an `i32` immediate can still
/// sum past `u32::MAX`, and then `emit_module` refuses the standalone layout.
#[test]
fn standalone_relocation_needs_u32_sums() {
    let stride = 0x7FFF_FFF8;
    let footprint = LayoutFootprint {
        base: 0x60,
        builtin_bytes_per_bar: 48,
        plot_bytes_per_bar: 16,
        color_bytes_per_bar: 8,
        alert_bytes_per_bar: 8,
        slot_bytes: 32,
        slot_count: 2,
        scratch_bytes: 32,
        ta_bytes: 0,
    };
    let bound = footprint.standalone_relocation().expect("small layout");
    assert_eq!(bound.per_bar, 48 + 16 + 8 + 8);
    assert_eq!(
        bound.fixed,
        0x60 + 32 + 2 + 32 + 16 + STANDALONE_WASM_ARENA_PAD
    );
    let wide = LayoutFootprint {
        builtin_bytes_per_bar: stride,
        plot_bytes_per_bar: stride,
        color_bytes_per_bar: stride,
        alert_bytes_per_bar: stride,
        ..footprint
    };
    assert!(footprint_of_counts(FootprintCounts {
        inputs: 0,
        lane_floor: 0,
        source_inputs: stride / 8 - u64::from(BUILTIN_LANE_COUNT),
        color_lanes: Some(stride / 4),
        plot_count: (stride / 8) as u32,
        alert_sites: (stride / 8) as u32,
        slot_bytes: 0,
        slot_count: 0,
        scratch_cells: 0,
        ta_bytes: 0,
    })
    .is_ok_and(|fp| fp.builtin_bytes_per_bar == stride && fp.alert_bytes_per_bar == stride));
    assert!(wide.standalone_relocation().is_none());
    let fixed_too_large = LayoutFootprint {
        base: u64::from(u32::MAX),
        ..footprint
    };
    assert!(fixed_too_large.standalone_relocation().is_none());
}

/// A standalone WebAssembly module of a program with an `input.source`
/// input and a `request.security` call gives each its own builtin lane after
/// the six builtin series lanes: the source lane first, then the request
/// lane, filling the builtin stride. Of the six, only `high` (lane 1) is read.
#[test]
fn source_and_security_lanes_follow_the_builtin_lanes() {
    let source = "//@version=6\nindicator(\"TAIL\")\n\
        src = input.source(close, \"Source\")\n\
        hourly = request.security(syminfo.tickerid, \"60\", close)\n\
        plot(src + hourly - high)\n";
    let program = compile(source, CompileOptions::default())
        .program
        .expect("fixture compiles");
    let wasm = compile_standalone_wasm_program(
        &program,
        &StandaloneWasmOptions {
            signal_plot: None,
            module_type: StandaloneWasmModuleType::Indicator,
        },
    )
    .expect("fixture emits as a standalone WebAssembly module");
    let decoded = decode(&wasm);
    assert_eq!(decoded.builtin_lanes, [8, 48, 56]);
    assert_eq!(decoded.consts.builtin_stride, 64);
}

/// Observation lanes must follow the source and request lanes without
/// changing either address. Check the encoded layout on both sides of the
/// transition, including the standalone input relocation bound.
#[test]
fn run_sized_observation_lanes_follow_the_source_and_request_lanes() {
    let options = StandaloneWasmOptions {
        signal_plot: None,
        module_type: StandaloneWasmModuleType::Indicator,
    };
    for (sites, extra) in [(249, 0), (250, 250)] {
        let mut source = String::from(
            "//@version=6\nindicator('Lanes')\nsrc = input.source(close, 'Source')\n\
             hourly = request.security(syminfo.tickerid, '60', close)\n\
             n = bar_index % 5 + 1\nfloat total = hourly - high\n",
        );
        for i in 0..sites {
            source.push_str(&format!("total += ta.sma(src + {i}, n)\n"));
        }
        source.push_str("plot(total)\n");
        let program = compile(&source, CompileOptions::default())
            .program
            .expect("fixture compiles");
        let (expected, wasm, _) =
            standalone_expected_and_emitted(&program, &options).expect("fixture emits");
        let decoded = decode(&wasm);
        assert_eq!(decoded, expected);
        assert_eq!(&decoded.builtin_lanes[..3], &[8, 48, 56]);
        assert_eq!(decoded.consts.builtin_stride, 64 + 8 * extra);
        if extra != 0 {
            assert!(decoded.max_bars < pinewasm_csil::MAX_WINDOW_LENGTH.next_power_of_two());
            assert_eq!(decoded.builtin_lanes[3], 64);
            assert_eq!(decoded.builtin_lanes.last(), Some(&(56 + 8 * extra)));
        }
    }
}

/// Chart modules keep their circular windows even when a standalone
/// module would switch to one cell per bar.
#[test]
fn chart_observations_stay_fixed_across_the_standalone_threshold() {
    for sites in [249, 250] {
        let mut source = String::from(
            "//@version=6\nindicator('Chart')\nn = bar_index % 5 + 1\nfloat total = 0.0\n",
        );
        for i in 0..sites {
            source.push_str(&format!("total += ta.sma(close + {i}, n)\n"));
        }
        source.push_str("plot(total)\n");
        let program = compile(&source, CompileOptions::default())
            .program
            .expect("fixture compiles");
        let (expected, wasm, layout) =
            expected_and_emitted(&program).expect("fixture emits a native chart module");
        let decoded = decode(&wasm);
        assert_eq!(decoded, expected);
        assert_eq!(decoded.consts.builtin_stride, 48);
        let styles = style_slot_ids(&program);
        for lanes in [SlotLanes::All, SlotLanes::Linked { styles: &styles }] {
            let slots = SlotLayout::plan(&program, &layout, lanes).expect("chart slot plan");
            assert_eq!(slots.observation_lanes, 0);
            assert_eq!(slots.sma.iter().flatten().count(), sites);
            assert!(slots.sma.iter().flatten().all(|state| state.lane.is_none()));
        }
    }
}
