//! Numeric overloads are selected from the declared receiver and stay
//! distinct from old floating collection calls in persisted programs.
use super::{compile, data_from_close, floats, run, run_outcome};
use crate::{RunOptions, RuntimeErrorKind};
use pinewasm_csil::{validate, CollectionFunc as F, CsilInstr, CsilProgram};
use pinewasm_hir::IntAggregate as I;

fn first_bar(body: &str) -> Vec<Option<f64>> {
    let program = compile(&format!("//@version=6\nindicator(\"Typed\")\n{body}\n"));
    let bytes = serde_json::to_vec(&program).unwrap();
    let restored: CsilProgram = serde_json::from_slice(&bytes).unwrap();
    validate(&restored).expect("valid after serialization");
    let out = run(&restored, &data_from_close(&[1.0]), &RunOptions::default());
    assert!(out.errors.is_empty(), "{body}: {:?}", out.errors);
    out.plots.iter().map(|p| floats(&p.values)[0]).collect()
}

#[test]
fn integer_selections_keep_adjacent_values_above_float_precision() {
    // Differences are taken before plot widening. A conversion through
    // float would collapse b and b+1, including the two mode buckets.
    let body = r"
b = 9007199254740992
a = array.from(b+1, b, b+1, int(na), b+2)
int winner = a.mode()
int nearest = array.percentile_nearest_rank(a, 50)
m = matrix.new<int>(2, 3)
m.set(0, 0, b+1)
m.set(0, 1, b+3)
m.set(1, 0, b+1)
int small = matrix.min(m)
int large = m.max()
int common = m.mode()
plot(winner - b)
plot(nearest - b)
plot(small - b)
plot(large - b)
plot(common - b)
plot(a.get(0) - b)
plot(m.get(0, 1) - b)
";
    assert_eq!(
        first_bar(body),
        vec![
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(3.0),
            Some(1.0),
            Some(1.0),
            Some(3.0)
        ]
    );
}

#[test]
fn integer_mode_ties_and_nearest_rank_endpoints_skip_missing_elements() {
    let body = r"
a = array.from(4, -3, 4, int(na), -3)
m = matrix.new<int>(1, 2, 4)
m.set(0, 1, -3)
plot(array.mode(a))
plot(matrix.mode(m))
plot(a.percentile_nearest_rank(0))
plot(a.percentile_nearest_rank(100.0))
plot(a.percentile_nearest_rank(float(na)))
";
    assert_eq!(
        first_bar(body),
        vec![Some(-3.0), Some(-3.0), Some(-3.0), Some(4.0), None]
    );
}

#[test]
fn integer_selections_distinguish_empty_from_unassigned_receivers() {
    for n in [0, 3] {
        let body = format!("a = array.new<int>({n})\nm = matrix.new<int>(1, {n})\nplot(a.mode())\nplot(a.percentile_nearest_rank(50))\nplot(m.min())\nplot(m.max())\nplot(m.mode())");
        assert_eq!(first_bar(&body), vec![None; 5]);
    }
    for ty in ["array<int>", "matrix<int>"] {
        let out = run_outcome(
            &format!("indicator(\"T\")\n{ty} x = na\nplot(x.mode())\n"),
            &[1.0],
            &RunOptions::default(),
        );
        assert_eq!(out.errors[0].kind, RuntimeErrorKind::NaMethodReceiver);
    }
}

#[test]
fn typed_aggregate_charges_the_receiver_cost_before_reducing() {
    for body in [
        "a = array.new_int(500, 3)\nplot(a.mode())",
        "a = array.new_int(500, 3)\nplot(a.sum() / 500)",
        "a = matrix.new<int>(10, 50, 3)\nplot(a.min())",
    ] {
        let out = run_outcome(
            &format!("indicator(\"T\")\n{body}\n"),
            &[1.0],
            &RunOptions {
                max_instructions_per_bar: 750,
                ..RunOptions::default()
            },
        );
        assert_eq!(
            out.errors[0].kind,
            RuntimeErrorKind::InstructionLimitExceeded
        );
        assert_eq!(first_bar(body), vec![Some(3.0)]);
    }
}

#[test]
fn integer_overloads_reject_mismatched_heap_tags_and_wrong_arities() {
    for (init, replacement) in [
        ("array.new_float(2, 1.0)", I::ArrayMode),
        ("array.new_float(2, 1.0)", I::ArrayPercentileNearestRank),
        ("array.new_float(2, 1.0)", I::ArraySum),
        ("array.new_float(2, 1.0)", I::ArrayMin),
        ("array.new_float(2, 1.0)", I::ArrayRange),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixMax),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixTrace),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixMode),
        ("array.new_int(2, 1)", I::MatrixMin),
        ("matrix.new<int>(1, 2, 1)", I::ArrayMode),
    ] {
        // The call that is replaced already has the operands of its replacement.
        let call = match replacement {
            I::ArrayMin => "min()",
            I::ArrayPercentileNearestRank => "percentile_nearest_rank(50)",
            _ => "mode()",
        };
        let func = F::IntAggregate(replacement);
        let argc = func.argc_bounds().0;
        let mut program = compile(&format!(
            "indicator(\"T\")\na = {init}\nplot(int(a.{call}))\n"
        ));
        program.functions[0].budget_reference = None;
        let position = program.functions[0]
            .code
            .iter()
            .position(|instr| {
                matches!(
                    instr,
                    CsilInstr::CallCollection {
                        func: F::ArrayMode
                            | F::MatrixMode
                            | F::ArrayMin
                            | F::ArrayPercentileNearestRank
                            | F::IntAggregate(_),
                        ..
                    }
                )
            })
            .unwrap();
        program.functions[0].code[position] = CsilInstr::CallCollection { func, argc };
        validate(&program).expect("heap types are not part of CSIL references");
        let out = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
        assert_eq!(out.errors[0].kind, RuntimeErrorKind::TypeMismatch);
        program.functions[0].code[position] = CsilInstr::CallCollection { func, argc: 0 };
        assert!(validate(&program).is_err());
    }
}

#[test]
fn integer_reductions_return_missing_for_empty_and_all_missing_samples() {
    for n in [0, 3] {
        let body = format!("a = array.new<int>({n})\nm = matrix.new<int>(1,{n})\nplot(a.sum())\nplot(a.min())\nplot(a.max())\nplot(a.range())\nplot(m.trace())");
        assert_eq!(first_bar(&body), [None; 5]);
    }
}

#[test]
fn integer_range_and_trace_check_only_the_final_result() {
    let body = r"
b = 9007199254740992
a = array.from(b, int(na), b+1)
int span = a.range()
m = matrix.new<int>(3, 2, 17)
m.set(0, 0, b+1)
m.set(1, 1, -b)
int diagonal = matrix.trace(m)
plot(span)
plot(diagonal)
hi = 9223372036854775807
plot(array.range(array.from(-1, hi)))
m.set(0, 0, hi)
m.set(1, 1, 1)
plot(m.trace())
m.set(1, 1, int(na))
plot(m.trace() - hi)
wide = matrix.new<int>(3, 3, hi)
wide.set(2, 2, -hi)
plot(wide.trace() - hi)
";
    assert_eq!(
        first_bar(body),
        [Some(1.), Some(1.), None, None, Some(0.), Some(0.)]
    );
}

#[test]
fn full_width_array_aggregates_preserve_cancellation_and_order() {
    let body = r"
b=9007199254740992
hi=9223372036854775807
lo=-hi-1
a=array.from(b+3, b+1, int(na), b+2)
int lowest=a.min()
int highest=array.max(a)
plot(lowest-b)
plot(highest-b)
plot(a.min(1)-b)
plot(a.max(1)-b)
plot(a.get(0)-b)
plot(a.min(-1))
plot(a.max(3))
plot(a.sum()-3*b)
plot(array.sum(array.from(b,1,-b)))
plot(array.sum(array.from(hi,1)))
plot(array.sum(array.from(lo,-1)))
plot(array.sum(array.from(lo,-1,1))-lo)
plot(array.new_int(0).sum())
plot(a.min(int(na))-b)
plot(a.max(int(na))-b)
plot(a.min(9223372036854775807))
";
    assert_eq!(
        first_bar(body),
        [
            Some(1.),
            Some(3.),
            Some(2.),
            Some(2.),
            Some(3.),
            None,
            None,
            Some(6.),
            Some(1.),
            None,
            None,
            Some(0.),
            None,
            Some(1.),
            Some(3.),
            None
        ]
    );
}

#[test]
fn integer_abs_keeps_full_width_values_in_an_independent_bounded_array() {
    let body = r"
b = 9007199254740992
smallest = -9223372036854775807 - 1
a = array.from(55, -(b + 1), int(na), smallest, 3, -40)
array<int> z = a.slice(1,5).abs()
plot(z.get(0) - b)
plot(z.get(1))
plot(z.get(2))
z.set(0, 42)
plot(a.get(1) + b)
plot(z.get(0))
plot(z.size())
plot(array.abs(array.new_int()).size())
plot(array.new_int(3).abs().size())
plot(array.from(-9223372036854775807).abs().get(0) - 9223372036854775807)
";
    assert_eq!(
        first_bar(body),
        [
            Some(1.),
            None,
            None,
            Some(-1.),
            Some(42.),
            Some(4.),
            Some(0.),
            Some(3.),
            Some(0.)
        ]
    );
    let out = run_outcome(
        "indicator(\"T\")\na = array.new_int(4, -1)\nz = a.abs()\nplot(z.size())\n",
        &[1.0],
        &RunOptions {
            max_collection_elements: 7,
            ..RunOptions::default()
        },
    );
    assert_eq!(
        out.errors[0].kind,
        RuntimeErrorKind::CollectionLimitExceeded
    );
}

#[test]
fn integer_abs_rejects_float_inputs_and_preserves_legacy_float_operations() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(1), Int(-4)], 0)
        .unwrap();
    for (tag, expected) in [(F::ArrayAbs, Float(4.)), (F::ArrayAbsInt, Int(4))] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        let out = vm
            .call_collection(restored, std::slice::from_ref(&a), 0)
            .unwrap();
        assert_eq!(
            vm.call_collection(F::ArrayGet, &[out, Int(0)], 0).unwrap(),
            expected
        );
    }
    let floats = vm
        .call_collection(F::ArrayNewFloat, &[Int(1), Float(1.)], 0)
        .unwrap();
    assert_eq!(
        vm.call_collection(F::ArrayAbsInt, &[floats], 0)
            .unwrap_err()
            .kind,
        RuntimeErrorKind::TypeMismatch
    );
}

#[test]
fn integer_and_float_nearest_ranks_select_the_same_element() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let mut compared = 0;
    for n in (1..=40).chain([99, 100, 101, 250]) {
        let ints = vm
            .call_collection(F::ArrayNewInt, &[Int(n), Int(0)], 0)
            .unwrap();
        let floats = vm
            .call_collection(F::ArrayNewFloat, &[Int(n), Float(0.)], 0)
            .unwrap();
        // Store the values in descending order, so position and value differ.
        for i in 0..n {
            for (array, value) in [(&ints, Int(n - i)), (&floats, Float((n - i) as f64))] {
                vm.call_collection(F::ArraySet, &[array.clone(), Int(i), value], 0)
                    .unwrap();
            }
        }
        for step in -4..=404 {
            let percentage = Float(f64::from(step) / 4.);
            let exact = vm
                .call_collection(
                    F::IntAggregate(I::ArrayPercentileNearestRank),
                    &[ints.clone(), percentage.clone()],
                    0,
                )
                .unwrap();
            let float = vm
                .call_collection(
                    F::ArrayPercentileNearestRank,
                    &[floats.clone(), percentage],
                    0,
                )
                .unwrap();
            let Int(value) = exact else {
                panic!("{exact:?}");
            };
            assert_eq!(float, Float(value as f64), "{n} elements, step {step}");
            compared += 1;
        }
    }
    assert_eq!(compared, 44 * 409);
}

#[test]
fn integer_matrix_determinants_stay_float() {
    let body = r"
m = matrix.new<int>(4, 4, 0)
for i = 0 to 3
    m.set(i, i, 1000000)
plot(m.det())
s = matrix.new<int>(2, 2, 1)
s.set(0, 1, 2)
s.set(1, 0, 3)
plot(s.det())
s.set(0, 1, int(na))
plot(s.det())
";
    assert_eq!(first_bar(body), [Some(1e24), Some(1.0 - 6.0), None]);
}

#[test]
fn all_missing_integer_constructor_keeps_its_result_types() {
    let body = r"
a = array.from(int(na), int(na))
int low = a.min()
int common = a.mode()
int total = a.sum()
int span = a.range()
int nearest = a.percentile_nearest_rank(50)
array<int> b = a.abs()
plot(low)
plot(common)
plot(total)
plot(span)
plot(nearest)
plot(b.size())
plot(b.get(1))
";
    assert_eq!(
        first_bar(body),
        [None, None, None, None, None, Some(2.), None]
    );
}

#[test]
fn averages_and_other_fractional_statistics_of_integers_stay_float() {
    let body = r"
a = array.from(1, 2, int(na), 4, 8)
m = matrix.new<int>(2, 2, 1)
m.set(0, 1, 2)
plot(a.median())
plot(a.avg())
plot(array.from(1, 2).variance())
plot(array.from(1, 2).stdev())
plot(array.from(1, 2).variance(false))
plot(array.from(1, 5, 2, 3, 4, 7, 6).percentrank(5) / 100)
plot(array.from(1, 2, 3, 4).percentrank(1))
plot(a.percentile_linear_interpolation(50))
plot(array.standardize(array.from(1, 2, 6)).get(1))
plot(m.median())
plot(m.avg())
m.set(1, 1, 2)
plot(m.median())
";
    let z = -1.0 / (14.0_f64 / 3.0).sqrt();
    let expected = [
        3.0,
        3.75,
        0.25,
        0.5,
        0.5,
        1.0,
        100.0 / 3.0,
        3.0,
        z,
        1.0,
        1.25,
        1.5,
    ];
    let actual = first_bar(body);
    assert_eq!(actual.len(), expected.len());
    for (i, (got, want)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (got.unwrap() - want).abs() < 1e-12,
            "plot {i}: {got:?} is not {want}"
        );
    }
}

#[test]
fn stored_float_calls_and_integer_calls_have_distinct_results() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Int(-1)], 0)
        .unwrap();
    vm.call_collection(F::ArraySet, &[a.clone(), Int(0), Int(-4)], 0)
        .unwrap();
    for (tag, tail, expected) in [
        (F::ArrayMode, None, Float(-4.0)),
        (F::IntAggregate(I::ArrayMode), None, Int(-4)),
        (F::ArraySum, None, Float(-5.0)),
        (F::IntAggregate(I::ArraySum), None, Int(-5)),
        (F::ArrayRange, None, Float(3.0)),
        (F::IntAggregate(I::ArrayRange), None, Int(3)),
        (F::ArrayMax, Some(Int(0)), Float(-1.0)),
        (F::IntAggregate(I::ArrayMax), Some(Int(0)), Int(-1)),
    ] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        let args: Vec<_> = std::iter::once(a.clone()).chain(tail).collect();
        assert_eq!(vm.call_collection(restored, &args, 0).unwrap(), expected);
    }
}

#[test]
fn integer_results_pass_through_user_functions_and_requests() {
    let body = r"
span(array<int> xs) => xs.range()
corner(matrix<int> cells) =>
    int low = cells.min()
    low + cells.trace()
counts() =>
    xs = array.from(bar_index + 9007199254740993, bar_index + 9007199254740995)
    xs.min() - 9007199254740992 + xs.mode() - xs.max()
int near = span(array.from(9007199254740993, 9007199254740992))
int both = corner(matrix.new<int>(2, 2, 3))
int asked = request.security(syminfo.tickerid, timeframe.period, counts())
plot(near)
plot(both)
plot(asked)
";
    assert_eq!(first_bar(body), [1., 9., -1.].map(Some));
}

#[test]
fn dividing_an_integer_result_keeps_the_fraction() {
    let body = r"
a = array.from(1, 2, 4)
m = matrix.new<int>(2, 2, 3)
plot(a.range() / 2)
half = a.range()
half := half / 2
plot(half)
plot(m.trace() / 4)
plot(a.max() * 0.5 + 0.5)
plot(a.min(3 / 2))
plot(a.percentile_nearest_rank(67 / 2))
b = array.from(1, 2)
b.push(5 / 2)
plot(b.sum())
// An integer array stores the whole part, and `float` keeps the fraction.
plot(array.from(a.range() / 2).get(0))
plot(array.from(float(a.range()) / 2).get(0))
";
    assert_eq!(
        first_bar(body),
        [1.5, 1.5, 1.5, 2.5, 2.0, 2.0, 5.0, 1.0, 1.5].map(Some)
    );
}
