//! The inferred element type survives missing runtime arguments and CSIL round trips.
use super::{compile, data_from_close, floats, run, run_strategy};
use crate::{RunOptions, RuntimeErrorKind};
use pinewasm_csil::{validate, CollectionFunc as F, CsilInstr, CsilProgram};
use pinewasm_hir::ArrayFromType as A;

fn program(body: &str) -> CsilProgram {
    let program = compile(&format!("//@version=6\nindicator(\"Array\")\n{body}\n"));
    let bytes = serde_json::to_vec(&program).unwrap();
    let restored = serde_json::from_slice(&bytes).unwrap();
    validate(&restored).expect("valid after serialization");
    restored
}

fn assert_first_bar(body: &str, expected: &[Option<f64>]) {
    let result = run(
        &program(body),
        &data_from_close(&[1.0]),
        &RunOptions::default(),
    );
    assert!(result.errors.is_empty(), "{body}: {:?}", result.errors);
    assert_eq!(
        result
            .plots
            .iter()
            .map(|p| floats(&p.values)[0])
            .collect::<Vec<_>>(),
        expected,
        "{body}"
    );
}

#[test]
fn missing_values_keep_integer_storage_including_request_consumers() {
    assert_first_bar(
        "a = array.from(int(na))\na.set(0,9007199254740993)\nplot(a.get(0) - 9007199254740992)",
        &[Some(1.0)],
    );
    assert_first_bar("f() =>\n    v = array.from(int(na))\n    v.set(0,9007199254740993)\n    v.get(0)-9007199254740992\nplot(request.security(syminfo.tickerid,timeframe.period,f()))", &[Some(1.0)]);
}

#[test]
fn missing_scalars_and_object_references_accept_later_writes() {
    assert_first_bar(
        "string s = bar_index < 0 ? \"text\" : na\na = array.from(s)\na.set(0,\"abc\")\nplot(str.length(a.get(0)))\n\
           color c = na\nb = array.from(c)\nb.set(0,#120000)\nplot(color.r(b.get(0)))\n\
           x = array.from(na, 2, 3.25)\nplot(x.get(0))\nplot(x.get(2))",
        &[Some(3.0), Some(18.0), None, Some(3.25)],
    );
    assert_first_bar("type Sample\n    int price\nSample s = na\n\
            a = array.from(s)\na.set(0,Sample.new(7))\nplot(a.get(0).price)\n\
            b = array.from((na), Sample.new(9), na)\nplot(b.get(1).price)\nplot(na(b.get(2)) ? 1 : 0)",
            &[Some(7.0),Some(9.0),Some(1.0)]);
}

#[test]
fn typed_calls_keep_all_255_operand_slots_and_literal_programs_keep_the_old_operation() {
    let p = program(&format!(
        "int x = na\na = array.from({})\nplot(a.size())",
        vec!["x"; 255].join(",")
    ));
    assert!(p.main().code.iter().any(|i| matches!(
        i,
        CsilInstr::CallCollection {
            func: F::ArrayFromTyped(A::Int),
            argc: 255
        }
    )));
    let out = run(&p, &data_from_close(&[1.0]), &RunOptions::default());
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(floats(&out.plots[0].values), vec![Some(255.0)]);
    let p = program("a = array.from(1, 2)\nplot(a.size())");
    assert!(p.main().code.iter().any(|i| matches!(
        i,
        CsilInstr::CallCollection {
            func: F::ArrayFrom,
            argc: 2
        }
    )));
}

#[test]
fn a_forged_object_type_is_checked_before_storage() {
    let p =
        program("type Sample\n    float price\na = array.from(Sample.new(close))\nplot(a.size())");
    for type_id in [u32::MAX, 0] {
        let mut edited = p.clone();
        let f = &mut edited.functions[0];
        f.budget_reference = None;
        for instr in &mut f.code {
            if let CsilInstr::CallCollection {
                func: F::ArrayFromTyped(A::Object(id)),
                ..
            } = instr
            {
                assert_ne!(*id, type_id);
                *id = type_id;
            }
        }
        if type_id == u32::MAX {
            assert!(validate(&edited).is_err());
        } else {
            validate(&edited).expect("in-range id");
            let result = run(&edited, &data_from_close(&[1.0]), &RunOptions::default());
            assert_eq!(result.errors[0].kind, RuntimeErrorKind::TypeMismatch);
        }
    }
}

#[test]
fn a_displaced_table_is_stored_like_a_missing_reference() {
    assert_first_bar(
        "var a = table.new(position.top_right, 1, 1)\nvar b = table.new(position.top_right, 1, 1)\nrefs = array.from(a, b)\nplot(refs.size())\nplot(na(refs.get(0)) ? 1 : 0)\nplot(na(refs.get(1)) ? 1 : 0)",
        &[Some(2.0), Some(1.0), Some(0.0)],
    );
}

#[test]
fn order_directions_keep_string_storage() {
    let strategy = run_strategy(
        "//@version=6\nstrategy(\"S\", default_qty_value=1)\n\
         d = bar_index == 0 ? strategy.long : strategy.short\n\
         directions = array.from(d, na)\n\
         directions.set(1, directions.get(0))\n\
         if bar_index < 2\n    strategy.entry(\"D\", directions.get(1))\n\
         plot(strategy.position_size)\n",
        &[
            (10.0, 11.5, 9.5, 11.0),
            // The long order from bar 0 fills here.
            (12.0, 12.5, 10.5, 11.0),
            // The short order from bar 1 reverses the position here.
            (10.0, 10.5, 9.5, 10.0),
        ],
    );
    assert_eq!(strategy.position.size, -1.0);
    assert_eq!(strategy.trades.len(), 1);
    assert_eq!(strategy.trades[0].sign, 1.0);
}

#[test]
fn user_enums_keep_integer_storage() {
    for name in ["Side", "strategy_direction"] {
        assert_first_bar(
            &format!(
                "enum {name}\n    a\n    b\n\
                 x = close > 0 ? {name}.b : {name}.a\n\
                 v = array.from(na, x)\n\
                 plot(v.get(1) == {name}.b ? 1 : 0)"
            ),
            &[Some(1.0)],
        );
    }
}
