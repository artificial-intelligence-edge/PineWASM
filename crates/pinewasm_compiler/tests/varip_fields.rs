//! v6 field-level persistence is independent of a UDT reference's declaration.
use pinewasm_compiler::{
    compile, run_program, CompileOptions, MarketData, RealtimeSim, RunOptions, Tick, Value,
};
use pinewasm_csil::{validate, CsilProgram, VARIP_FIELDS_ABI_VERSION};

fn source(body: &str) -> String {
    format!("//@version=6\nindicator(\"Counter\")\n{body}\n")
}

fn program(body: &str) -> CsilProgram {
    let out = compile(&source(body), CompileOptions::default());
    assert!(out.success, "{body}: {:?}", out.diagnostics);
    out.program.unwrap()
}

// One historical execution, then the indicated live ticks. Use whole numbers
// so plots with either float or integer representation compare directly.
fn trace(body: &str, updates: &[(usize, bool)]) -> Vec<Vec<f64>> {
    trace_program(&program(body), updates)
}

fn trace_program(p: &CsilProgram, updates: &[(usize, bool)]) -> Vec<Vec<f64>> {
    let market = MarketData {
        open: vec![1.0],
        high: vec![1.0],
        low: vec![1.0],
        close: vec![1.0],
        volume: vec![1.0],
        time: vec![1000],
        ..MarketData::default()
    };
    let ticks = updates
        .iter()
        .map(|&(bar_index, is_bar_close)| Tick {
            bar_index,
            open: 1.0,
            high: 1.0,
            low: 1.0,
            close: 1.0,
            volume: 1.0,
            time: 1000 + i64::try_from(bar_index).unwrap() * 60_000,
            standard_ohlc: None,
            trading_day: None,
            time_now: None,
            is_bar_close,
        })
        .collect();
    let result = run_program(
        p,
        &market,
        &RunOptions {
            realtime: Some(RealtimeSim { ticks }),
            realtime_trace: true,
            ..RunOptions::default()
        },
    );
    assert!(
        !result
            .diagnostics
            .iter()
            .any(pinewasm_compiler::Diagnostic::is_error),
        "{:?}",
        result.diagnostics
    );
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    result
        .realtime_trace
        .unwrap()
        .iter()
        .map(|tick| {
            tick.values
                .iter()
                .map(|v| match v {
                    Value::Int(n) => *n as f64,
                    Value::Float(n) => *n,
                    other => panic!("expected a numeric plot, got {other:?}"),
                })
                .collect()
        })
        .collect()
}

const THREE: &[(usize, bool)] = &[(1, false), (1, false), (1, true)];

#[test]
fn field_annotation_alone_preserves_the_counter() {
    let body = "type Data
    varip int n = 0
var d = Data.new()
d.n+=1
plot(d.n)";
    assert_eq!(trace(body, THREE), [[2.0], [3.0], [4.0]]);
}

#[test]
fn bars_and_ticks_roll_back_independently_through_aliases_and_reruns() {
    for mode in ["var", "varip"] {
        let body = format!(
            "type Counter
    int bars = 0
    varip int ticks = 0
{mode} c = Counter.new()
alias = c
alias.bars += 1
c.ticks += 1
plot(c.bars)
plot(alias.ticks)"
        );
        assert_eq!(
            trace(&body, &[(1, false), (1, true), (1, true), (2, true)]),
            [[2.0, 2.0], [2.0, 3.0], [2.0, 4.0], [3.0, 5.0]]
        );
    }
}

#[test]
fn varip_ordinary_udt_fields_roll_back_but_built_in_objects_persist() {
    let body = "type Counter
    int bars = 0
varip c = Counter.new()
varip chart.point pt = chart.point.now(0)
c.bars += 1
pt.price += 1
plot(c.bars)
plot(pt.price)";
    assert_eq!(trace(body, THREE), [[2.0, 2.0], [2.0, 3.0], [2.0, 4.0]]);
    assert_eq!(
        trace(body, &[(0, false), (0, true)]),
        [[1.0, 2.0], [1.0, 3.0]]
    );
}

#[test]
fn legacy_references_preserve_their_original_transitive_semantics() {
    let body = "type Counter
    int n = 0
varip c = Counter.new()
c.n += 1
plot(c.n)";
    let mut p = program(body);
    assert_eq!(p.header.runtime_abi_version, VARIP_FIELDS_ABI_VERSION);
    assert_eq!(trace_program(&p, THREE), [[2.], [2.], [2.]]);
    assert!(p.series_slots.iter().any(|slot| slot.user_objects));
    p.header.runtime_abi_version = pinewasm_csil::RUNTIME_ABI_VERSION;
    assert!(validate(&p).is_err(), "a marked slot needs the later ABI");
    for slot in &mut p.series_slots {
        slot.user_objects = false;
    }
    let wire = serde_json::to_string(&p).unwrap();
    assert!(!wire.contains("varip_fields") && !wire.contains("user_objects"));
    let legacy = serde_json::from_str(&wire).unwrap();
    validate(&legacy).unwrap();
    assert_eq!(trace_program(&legacy, THREE), [[2.], [3.], [4.]]);
}

#[test]
fn rolled_back_references_do_not_preserve_unrelated_collection_mutations() {
    let body = "type Pair
    array<int> plain
    varip array<int> keeps
varip p = Pair.new(array.new_int(), array.new_int())
p.plain.push(1)
p.keeps.push(2)
plot(p.plain.size())
plot(p.keeps.size())";
    assert_eq!(trace(body, THREE), [[2.0, 2.0], [2.0, 3.0], [2.0, 4.0]]);
    let shared = body.replace(
        "varip p = Pair.new(array.new_int(), array.new_int())",
        "var a = array.new_int()\nvar p = Pair.new(a, a)",
    );
    assert_eq!(trace(&shared, THREE), [[4.0, 4.0], [6.0, 6.0], [8.0, 8.0]]);
}

#[test]
fn nested_udts_and_post_snapshot_allocations_keep_only_marked_fields() {
    let body = "type Counter
    int bars = 3
    varip int ticks = 5
type Outer
    Counter inner
var shared = array.from(Outer.new(Counter.new()))
wrapper = shared.get(0)
counter = wrapper.inner
counter.bars += 1
counter.ticks += 1
plot(counter.bars)
plot(counter.ticks)";
    assert_eq!(trace(body, THREE), [[5.0, 7.0], [5.0, 8.0], [5.0, 9.0]]);
    let body = "type Counter
    int bars = 0
    varip int ticks = 0
varip counter = Counter.new()
padding = array.new_int(2)
if barstate.isrealtime and barstate.isnew
    counter := Counter.new(30, 50)
counter.bars += 1
counter.bars += 1
counter.ticks += 1
plot(counter.bars)
plot(counter.ticks)";
    assert_eq!(
        trace(body, THREE),
        [[32.0, 51.0], [32.0, 52.0], [32.0, 53.0]]
    );
}

#[test]
fn drawing_id_restrictions_apply_to_fields_including_recursive_collections() {
    for field in [
        "varip label ref",
        "varip array<line> refs",
        "varip array<Node> links\n    box b",
    ] {
        let out = compile(
            &source(&format!("type Node\n    {field}\nplot(close)")),
            CompileOptions::default(),
        );
        assert!(!out.success && out.program.is_none(), "{field}");
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0226") && d.message.contains("varip")),
            "{field}: {:?}",
            out.diagnostics
        );
    }
    program("type Node\n    varip array<Node> links\n    varip chart.point p\n    varip int n\nplot(close)");
}

#[test]
fn persistence_masks_are_checked_and_old_wire_shapes_stay_unchanged() {
    let body = "type Counter\n    int bars = 0\n    varip int ticks = 0\nvar c = Counter.new()\nplot(c.ticks)";
    let p = program(body);
    assert_eq!(p.header.runtime_abi_version, VARIP_FIELDS_ABI_VERSION);
    let user = p
        .object_types
        .iter()
        .position(|ty| ty.name == "Counter")
        .unwrap();
    assert_eq!(p.object_types[user].varip_fields, [false, true]);
    let wire = serde_json::to_vec(&p).unwrap();
    let decoded: CsilProgram = serde_json::from_slice(&wire).unwrap();
    validate(&decoded).unwrap();
    assert_eq!(decoded.object_types, p.object_types);
    for bad in [
        vec![],
        vec![true],
        vec![false, false],
        vec![true, true, true],
    ] {
        let mut forged = p.clone();
        forged.object_types[user].varip_fields = bad;
        assert!(pinewasm_csil::validate_varip_fields(&forged).is_err());
        assert!(validate(&forged).is_err());
    }
    for abi in 0..VARIP_FIELDS_ABI_VERSION {
        let mut forged = p.clone();
        forged.header.runtime_abi_version = abi;
        assert!(pinewasm_csil::validate_varip_fields(&forged).is_err());
        let errors = validate(&forged).unwrap_err();
        // Some later ABIs require a TA or request feature and already
        // reject this program in an earlier stage.
        if abi == pinewasm_csil::RUNTIME_ABI_VERSION {
            assert!(
                errors
                    .iter()
                    .any(|e| e.to_string().contains("varip fields")),
                "{abi}: {errors:?}"
            );
        }
    }
    let mut forged = p.clone();
    forged.object_types[user].name = "chart.point".into();
    assert!(validate(&forged).is_err());
    let mut ordinary = program(&body.replace("varip ", ""));
    assert!(ordinary.header.runtime_abi_version < VARIP_FIELDS_ABI_VERSION);
    assert!(!serde_json::to_string(&ordinary)
        .unwrap()
        .contains("varip_fields"));
    ordinary.header.runtime_abi_version = VARIP_FIELDS_ABI_VERSION;
    assert!(validate(&ordinary).is_err());
}

#[test]
fn cyclic_reference_graphs_are_visited_once() {
    let body = "type Node
    varip Node next
    int bars = 0
    varip int ticks = 0
var n = Node.new()
n.next := n
n.next.bars += 1
n.next.ticks += 1
plot(n.bars)
plot(n.ticks)";
    assert_eq!(trace(body, THREE), [[2.0, 2.0], [2.0, 3.0], [2.0, 4.0]]);
}

#[test]
fn masks_survive_libraries_and_compose_with_ta_and_request_bindings() {
    let library = "//@version=6\nlibrary(\"L\")\nexport type Counter\n    varip int ticks = 0";
    let body = "import me/L/1 as lib
var c = lib.Counter.new()
c.ticks += 1
n = input.int(3, minval=1)
t = input.string(\"z\")
plot(c.ticks)
plot(ta.sma(close, n))
plot(request.security(\"X:Y\", t == \"a\" ? na : \"1D\", close[1]))";
    let out = pinewasm_compiler::compile_with_libraries(
        &source(body),
        &[("me/L/1".into(), library.into())],
        CompileOptions::default(),
    );
    assert!(out.success, "{:?}", out.diagnostics);
    let p = out.program.unwrap();
    assert!(p.object_types.iter().any(|ty| ty.varip_fields == [true]));
    assert_eq!(p.header.runtime_abi_version, VARIP_FIELDS_ABI_VERSION);
    validate(&p).unwrap();
}

#[test]
fn dynamic_requests_and_field_masks_require_both_capabilities() {
    let p = program("type Count\n    varip int ticks = 0\nvar c = Count.new()\nc.ticks += 1\nplot(c.ticks)\nplot(request.security(syminfo.tickerid, bar_index == 0 ? '1D' : '1W', close))");
    assert_eq!(p.header.runtime_abi_version, VARIP_FIELDS_ABI_VERSION);
    assert!(p
        .functions
        .iter()
        .flat_map(|f| &f.code)
        .any(|i| matches!(i, pinewasm_csil::CsilInstr::ReadDynamicSecurity { .. })));
    validate(&p).unwrap();
    let mut older = p;
    older.header.runtime_abi_version = pinewasm_csil::DYNAMIC_SECURITY_ABI_VERSION;
    assert!(validate(&older).is_err());
}

#[test]
fn an_object_made_on_the_open_bar_returns_to_its_construction_values() {
    let body = "type Level
    float price
    float seen
    varip float touched
varip Level last = na
if barstate.isrealtime and barstate.isnew
    last := Level.new(close, 0)
    last.seen := 1
    last.touched := 1
plot(na(last) ? -1 : last.price)
plot(na(last) ? -1 : last.seen)
plot(na(last) ? -1 : last.touched)";
    assert_eq!(
        trace(body, THREE),
        [[1.0, 1.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.0, 1.0]]
    );
    // What the fields hold when the bar closes is where the next bar starts.
    let later = body
        .replace("barstate.isnew", "bar_index == 1 and barstate.isnew")
        .replace("plot(na(last) ? -1 : last.price)", "if barstate.isconfirmed and not na(last)\n    last.seen += 5\nplot(na(last) ? -1 : last.price)");
    assert_eq!(
        trace(
            &later,
            &[(1, false), (1, true), (2, false), (2, false), (2, true)]
        ),
        [
            [1.0, 1.0, 1.0],
            [1.0, 5.0, 1.0],
            [1.0, 5.0, 1.0],
            [1.0, 5.0, 1.0],
            [1.0, 10.0, 1.0]
        ]
    );
}

#[test]
fn only_a_slot_that_can_hold_a_user_object_needs_the_field_rollback() {
    let types = "type P\n    float x\ntype Q\n    array<P> ps\nenum E\n    a\n";
    for (held, needed) in [
        ("varip int n = 0", false),
        ("varip string s = \"\"", false),
        ("varip E e = E.a", false),
        ("varip a = array.new_int(1)", false),
        ("varip m = map.new<string, float>()", false),
        ("varip chart.point at = na", false),
        ("varip points = array.new<chart.point>()", false),
        ("var P p = P.new(1)\nvarip int n = 0", false),
        ("varip float x = P.new(1).x", false),
        ("varip P p = na", true),
        ("varip Q q = na", true),
        ("varip ps = array.new<P>()", true),
        ("varip ps = matrix.new<P>()", true),
        ("varip ps = map.new<int, Q>()", true),
        (
            "f() =>\n    varip P p = na\n    p := P.new(1)\n    p.x\nplot(f())",
            true,
        ),
    ] {
        let p = program(&format!("{types}{held}\nplot(P.new(close).x)"));
        assert_eq!(
            p.header.runtime_abi_version == VARIP_FIELDS_ABI_VERSION,
            needed,
            "{held}"
        );
        assert_eq!(
            p.series_slots
                .iter()
                .filter(|slot| slot.user_objects)
                .count(),
            usize::from(needed),
            "{held}"
        );
        assert_eq!(
            serde_json::to_string(&p).unwrap().contains("user_objects"),
            needed,
            "{held}"
        );
        validate(&p).unwrap();
        // Neither ABI fits the other kind of program.
        let mut forged = p.clone();
        forged.header.runtime_abi_version = if needed { 0 } else { VARIP_FIELDS_ABI_VERSION };
        assert!(validate(&forged).is_err(), "{held}");
        // A mark on a slot that is not `varip` is refused at each ABI.
        for abi in 0..=VARIP_FIELDS_ABI_VERSION {
            let mut forged = p.clone();
            forged.series_slots[0].varip = false;
            forged.series_slots[0].user_objects = true;
            forged.header.runtime_abi_version = abi;
            assert!(validate(&forged).is_err(), "{held}");
        }
    }
    // A mark needs a user-defined type to hold.
    let mut forged = program("varip int n = 0\nplot(n)");
    let held = forged
        .series_slots
        .iter()
        .position(|slot| slot.varip)
        .unwrap();
    forged.series_slots[held].user_objects = true;
    forged.header.runtime_abi_version = VARIP_FIELDS_ABI_VERSION;
    assert!(validate(&forged).is_err());
}

/// A script can need the field rollback and another versioned feature. Its
/// number is the higher one, and both features work.
#[test]
fn field_rollback_works_beside_a_ta_parameter_read_on_the_call() {
    for (call, runtime) in [
        ("ta.sma(close, 2)", false),
        // The multiplier and the length are read when the call runs.
        ("array.from(ta.bbw(close, 2, 1 + n * 0.5)).size()", true),
        ("ta.stdev(close, 1 + n / 2)", true),
    ] {
        let p = program(&format!(
            "type Counter
    int bars = 0
    varip int ticks = 0
n = input.int(2)
varip c = Counter.new()
c.bars += 1
c.ticks += 1
plot(c.bars)
plot(c.ticks)
plot(nz({call}) * 0)"
        ));
        assert_eq!(
            p.ta_states.iter().any(|decl| decl.runtime_params != 0),
            runtime,
            "{call}"
        );
        assert_eq!(p.header.runtime_abi_version, VARIP_FIELDS_ABI_VERSION);
        validate(&p).unwrap();
        assert_eq!(
            trace_program(&p, THREE),
            [[2.0, 2.0, 0.0], [2.0, 3.0, 0.0], [2.0, 4.0, 0.0]],
            "{call}"
        );
        // The number of the other feature alone does not allow the fields.
        for abi in [
            pinewasm_csil::TA_RUNTIME_PARAMETER_ABI_VERSION,
            pinewasm_csil::TA_RUNTIME_LENGTH_ABI_VERSION,
        ] {
            let mut forged = p.clone();
            forged.header.runtime_abi_version = abi;
            assert!(validate(&forged).is_err(), "{call} at {abi}");
        }
    }
}
