//! A collection's access path determines whether it can be edited.
use super::{compile, data_from_close, floats, run, run_close};
use crate::{RunOptions, RuntimeErrorKind};
use pinewasm_hir::InputValue;

#[test]
fn input_selects_whether_the_receiver_is_writable() {
    let program = compile(
        r#"//@version=6
indicator("Current or historical")
var a = array.from(0)
shift = input.int(1)
if bar_index > 0
    b = a[shift]
    b.push(9)
plot(a.size())
"#,
    );
    let data = data_from_close(&[1.0; 4]);
    let out = run(&program, &data, &RunOptions::default());
    assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
    assert_eq!(out.errors[0].kind, RuntimeErrorKind::Unsupported);
    assert_eq!(out.errors[0].bar_index, Some(1));
    assert!(out.errors[0].message.contains("previous-bar ID"));

    let mut opts = RunOptions::default();
    opts.inputs.insert(0, InputValue::Int(0));
    let out = run(&program, &data, &opts);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(floats(&out.plots[0].values), [1., 2., 3., 4.].map(Some));
}

#[test]
fn mixed_origins_preserve_the_selected_reference() {
    for (decl, write) in [
        ("array.from(0)", "b.set(0, 7)"),
        ("array.from(0)", "b.slice(0, 1).set(0, 7)"),
        ("array.from(0)", "array.push(b[0], 2)"),
        ("map.new<int, int>()", "b.put(1, 4)"),
        ("matrix.new<int>(1, 1, 0)", "b.set(0, 0, 4)"),
    ] {
        let src = format!("//@version=6\nindicator(\"Mixed\")\nvar a = {decl}\nb = bar_index >= 2 ? a[1] : a\n{write}\nplot(close)\n");
        let result = run(
            &compile(&src),
            &data_from_close(&[1.; 5]),
            &RunOptions::default(),
        );
        assert_eq!(result.errors.len(), 1, "{src}: {:?}", result.errors);
        assert_eq!(
            result.errors[0].bar_index,
            Some(2),
            "{src}: {:?}",
            result.errors
        );
        assert!(
            result.errors[0].message.contains("previous-bar ID"),
            "{src}: {:?}",
            result.errors
        );
    }
}

#[test]
fn storing_a_selected_collection_in_a_field_retains_the_restriction() {
    let program = compile(
        r#"//@version=6
indicator("Field access")
type Holder
    array<int> items
var a = array.from(0)
shift = input.int(1)
h = Holder.new(bar_index > 0 ? a[shift] : a)
h.items.push(5)
plot(a.size())
"#,
    );
    let data = data_from_close(&[1.; 4]);
    let out = run(&program, &data, &RunOptions::default());
    assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
    assert_eq!(out.errors[0].bar_index, Some(1));
    assert!(out.errors[0].message.contains("previous-bar ID"));
    let mut opts = RunOptions::default();
    opts.inputs.insert(0, InputValue::Int(0));
    let out = run(&program, &data, &opts);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(floats(&out.plots[0].values), [2., 3., 4., 5.].map(Some));
}

#[test]
fn a_historical_read_does_not_freeze_a_current_alias_or_a_copy() {
    let plots = run_close(
        r#"//@version=6
indicator("A shared array")
var a = array.from(1)
shift = input.int(1)
b = bar_index > 0 ? a[shift] : a
a.set(0, bar_index)
c = b.copy()
c.set(0, 50)
plot(b.get(0))
plot(c.get(0))
plot(a.size())
"#,
        &[1.; 5],
    );
    assert_eq!(plots[0], [0., 1., 2., 3., 4.].map(Some));
    assert_eq!(plots[1], [Some(50.); 5]);
    assert_eq!(plots[2], [Some(1.); 5]);
}

#[test]
fn formatting_history_charges_the_same_work_and_bytes_as_the_current_array() {
    use pinewasm_csil::PureFunc;
    use pinewasm_mir::{ElemType, HeapObj, Value};
    let program = compile("indicator(\"Collection budgets\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let options = RunOptions::default();
    let format = |historical, formatted, mut budget| {
        let mut vm = crate::Vm::new(&program, &data, &options).unwrap();
        let id = vm
            .heap
            .alloc(HeapObj::Array {
                elem_ty: ElemType::Int,
                items: vec![Value::Int(12345); 32],
            })
            .unwrap();
        let receiver = vm.collection_history(Value::Ref(id), historical);
        vm.stack.push(receiver);
        if formatted {
            vm.stack.push(Value::String("#,###".into()));
        }
        let before = vm.string_bytes_allocated;
        let argc = if formatted { 2 } else { 1 };
        vm.exec_call_pure_op(PureFunc::StrTostring, argc, 0, &mut budget)
            .map_err(|e| e.kind)?;
        Ok::<_, RuntimeErrorKind>((
            vm.stack.pop().unwrap(),
            budget,
            vm.string_bytes_allocated - before,
        ))
    };
    for formatted in [false, true] {
        let current = format(false, formatted, 1000).unwrap();
        assert_eq!(format(true, formatted, 1000).unwrap(), current);
        let Value::String(text) = current.0 else {
            panic!("expected a formatted array");
        };
        assert_eq!(current.2, text.len());
        assert!(current.2 >= 32 * 5);
        for historical in [false, true] {
            assert_eq!(
                format(historical, formatted, 999 - current.1).unwrap_err(),
                RuntimeErrorKind::InstructionLimitExceeded
            );
        }
    }
}

#[test]
fn a_polyline_from_an_earlier_reference_owns_its_points() {
    let program = compile(
        r#"//@version=6
indicator("Polyline history", overlay = true)
var pts = array.new<chart.point>()
pts.push(chart.point.from_index(bar_index, close))
if bar_index == 2
    polyline.new(pts[1])
plot(close)
"#,
    );
    let data = data_from_close(&[1., 2., 3., 4., 5., 6.]);
    let out = run(&program, &data, &RunOptions::default());
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    let line = &out.drawings.polylines[0];
    assert_eq!(line.points.len(), 3);
}

/// A formatted message reads an array through a previous bar's reference as it
/// reads the current one, in `str.format` and in a formatted log.
#[test]
fn a_formatted_message_reads_an_array_from_an_earlier_bar() {
    let program = compile(
        r#"//@version=6
indicator("Formatted history")
var a = array.from(1, 2)
shift = input.int(1)
b = bar_index > 0 ? a[shift] : a
log.info(str.format("{0}", b))
log.info("{0,number,#.0}", b)
plot(str.length(str.format("{0}", a[1])))
"#,
    );
    let data = data_from_close(&[1.0; 3]);
    let messages = |shift| {
        let mut options = RunOptions::default();
        options.inputs.insert(0, InputValue::Int(shift));
        let out = run(&program, &data, &options);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(floats(&out.plots[0].values)[1..], [Some(6.0); 2]);
        out.logs
            .into_iter()
            .map(|log| log.message)
            .collect::<Vec<_>>()
    };
    let expected = ["[1, 2]", "[1.0, 2.0]"].repeat(3);
    assert_eq!(messages(0), expected);
    assert_eq!(messages(1), expected);
}

/// A bar retires the `varip` reference that no offset reads any more, also one
/// that came from an earlier bar. Otherwise the rollback finds a dead object.
#[test]
fn an_expired_varip_reference_from_an_earlier_bar_is_retired() {
    let program = compile(
        r#"//@version=6
indicator("Varip history")
a = array.new_int(2, bar_index)
varip c = array.new_int(2, 0)
if bar_index > 0 and barstate.isnew
    c := a[1]
int e = -1
if bar_index >= 2
    p = c[2]
    e := p.get(0)
plot(e)
plot(c.get(0))
"#,
    );
    let ticks = (6..8)
        .flat_map(|bar| (1..=4).map(move |update| super::tick(bar, f64::from(update), update == 4)))
        .collect();
    let out = run(
        &program,
        &data_from_close(&[1.0; 6]),
        &RunOptions {
            realtime: Some(crate::RealtimeSim { ticks }),
            max_collection_elements: 16,
            ..RunOptions::default()
        },
    );
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(
        floats(&out.plots[1].values),
        [0., 0., 1., 2., 3., 4., 5., 6.].map(Some)
    );
}

/// The rollback of an object's fields keeps an earlier bar's collection alive
/// and read-only.
#[test]
fn field_rollback_keeps_the_restriction_of_a_stored_reference() {
    for (write, stops) in [("h.items.size()", false), ("h.items.push(5)", true)] {
        let program = compile(&format!(
            r#"//@version=6
indicator("Field rollback")
type Holder
    array<int> items
    varip int ticks = 0
var a = array.from(3)
shift = input.int(1)
varip Holder h = na
if barstate.isnew and bar_index > 0
    h := Holder.new(a[shift])
if bar_index > 0
    h.ticks += 1
    if h.ticks == 1
        h.items := a[shift]
if barstate.isrealtime and h.ticks == 3
    {write}
plot(bar_index > 0 ? h.ticks : 0)
plot(bar_index > 0 ? h.items.get(0) : 0)
"#
        ));
        let ticks = vec![
            super::tick(2, 1.0, false),
            super::tick(2, 1.0, false),
            super::tick(2, 1.0, true),
        ];
        let out = run(
            &program,
            &data_from_close(&[1.0; 2]),
            &RunOptions {
                realtime: Some(crate::RealtimeSim { ticks }),
                ..RunOptions::default()
            },
        );
        if stops {
            assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
            assert!(out.errors[0].message.contains("previous-bar ID"));
        } else {
            assert!(out.errors.is_empty(), "{:?}", out.errors);
            assert_eq!(floats(&out.plots[0].values), [0., 1., 3.].map(Some));
            assert_eq!(floats(&out.plots[1].values), [0., 3., 3.].map(Some));
        }
    }
}
