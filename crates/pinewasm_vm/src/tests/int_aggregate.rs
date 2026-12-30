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
        "a = array.new_int(500, 3)\nplot(a.median())",
        "a = matrix.new<int>(10, 50, 3)\nplot(a.median())",
        "a = matrix.new<int>(10, 50, 3)\nplot(a.avg())",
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
        ("array.new_float(2, 1.0)", I::ArrayMedian),
        ("array.new_float(2, 1.0)", I::ArraySum),
        ("array.new_float(2, 1.0)", I::ArrayAvg),
        ("array.new_float(2, 1.0)", I::ArrayRange),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixMedian),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixAvg),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixTrace),
        ("matrix.new<float>(1, 2, 1.0)", I::MatrixMode),
        ("array.new_int(2, 1)", I::MatrixMin),
        ("matrix.new<int>(1, 2, 1)", I::ArrayMode),
    ] {
        let mut program = compile(&format!(
            "indicator(\"T\")\na = {init}\nplot(int(a.mode()))\n"
        ));
        program.functions[0].budget_reference = None;
        let position = program.functions[0]
            .code
            .iter()
            .position(|instr| {
                matches!(
                    instr,
                    CsilInstr::CallCollection {
                        func: F::ArrayMode | F::MatrixMode | F::IntAggregate(_),
                        ..
                    }
                )
            })
            .unwrap();
        let func = F::IntAggregate(replacement);
        program.functions[0].code[position] = CsilInstr::CallCollection { func, argc: 1 };
        validate(&program).expect("heap types are not part of CSIL references");
        let out = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
        assert_eq!(out.errors[0].kind, RuntimeErrorKind::TypeMismatch);
        program.functions[0].code[position] = CsilInstr::CallCollection { func, argc: 0 };
        assert!(validate(&program).is_err());
    }
}

#[test]
fn legacy_float_calls_and_typed_calls_coexist_on_the_same_integer_heap() {
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.0]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let value = crate::Value::Int(7);
    let a = vm
        .call_collection(F::ArrayNewInt, &[crate::Value::Int(2), value.clone()], 0)
        .unwrap();
    for (tag, expected) in [
        (F::ArrayMode, crate::Value::Float(7.0)),
        (F::IntAggregate(I::ArrayMode), value),
    ] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        let result = vm
            .call_collection(restored, std::slice::from_ref(&a), 0)
            .unwrap();
        assert_eq!(result, expected);
    }
}

#[test]
fn integer_medians_skip_holes_preserve_order_and_average_in_full_width() {
    let body = r"
hi = 9223372036854775807
lo = -hi - 1
a = array.from(hi, int(na), hi-1)
int upper = array.median(a)
plot(upper - hi)
plot(a.get(0) - hi)
a.push(hi-2)
plot(a.median() - hi)
plot(array.median(array.from(lo, lo+1)) - lo)
plot(array.median(array.from(lo, hi)))
plot(array.median(array.from(-4, -1)))
plot(array.median(array.from(hi, lo, 1, 10, 5, int(na), 4)))
m = matrix.new<int>(2, 3)
m.set(0, 0, lo+1)
m.set(1, 1, lo)
int middle = matrix.median(m)
int average = m.avg()
plot(middle - lo)
plot(average - lo)
plot(m.get(1, 1) - lo)
m.fill(hi)
plot(m.median() - hi)
plot(matrix.avg(m) - hi)
";
    assert_eq!(
        first_bar(body),
        [-1., 0., -1., 1., 0., -2., 4., 1., 1., 0., 0., 0.].map(Some)
    );
}

#[test]
fn integer_reductions_return_missing_for_empty_and_all_missing_samples() {
    for n in [0, 3] {
        let body=format!("a = array.new<int>({n})\nm = matrix.new<int>(1,{n})\nplot(a.median())\nplot(a.range())\nplot(m.median())\nplot(m.avg())\nplot(m.trace())");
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
fn persisted_float_median_and_new_integer_median_have_distinct_results() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Int(-1)], 0)
        .unwrap();
    vm.call_collection(F::ArraySet, &[a.clone(), Int(0), Int(-4)], 0)
        .unwrap();
    for (tag, expected) in [
        (F::ArrayMedian, Float(-2.5)),
        (F::ArrayAvg, Float(-2.5)),
        (F::IntAggregate(I::ArrayAvg), Int(-2)),
        (F::ArraySum, Float(-5.0)),
        (F::IntAggregate(I::ArraySum), Int(-5)),
        (F::IntAggregate(I::ArrayMedian), Int(-2)),
    ] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        assert_eq!(
            vm.call_collection(restored, std::slice::from_ref(&a), 0)
                .unwrap(),
            expected
        );
    }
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
int average=array.avg(a)
plot(lowest-b)
plot(highest-b)
plot(average-b)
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
plot(array.avg(array.from(-1,-4)))
plot(array.avg(array.from(lo,lo))-lo)
plot(array.from(lo, hi).avg())
plot(array.new_int(0).sum())
plot(array.new_int(2).avg())
";
    assert_eq!(
        first_bar(body),
        [
            Some(1.),
            Some(3.),
            Some(2.),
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
            Some(-2.),
            Some(0.),
            Some(0.),
            None,
            None
        ]
    );
}

#[test]
fn integer_variance_uses_the_exact_mean_and_selected_divisor() {
    let body = r"
b = 9223372036854775807
a = array.from(b, int(na), b - 1, b - 4)
int pop = a.variance()
int sample = array.variance(a, false)
int sd = a.stdev(biased = false)
plot(pop)
plot(sample)
plot(a.stdev())
plot(sd)
c = array.from(-4, -2, -1)
plot(c.variance(false))
plot(c.variance(true))
d = array.from(0, 1)
plot(d.variance())
plot(d.variance(false))
";
    // [0, -1, -4] has population variance 26/9 and sample variance 13/3.
    // [-4, -2, -1] has sample variance 7/3, population variance 14/9.
    assert_eq!(first_bar(body), [2., 4., 1., 2., 2., 1., 0., 0.].map(Some));
}

#[test]
fn integer_spread_checks_the_final_result_after_the_square_root() {
    use crate::Value::{Bool, Float, Int, Na};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Na], 0)
        .unwrap();
    for (x, y, biased, variance, stdev) in [
        (Na, Na, true, Na, Na),
        (Int(5), Na, false, Na, Na),
        (Int(5), Na, true, Int(0), Int(0)),
        (Int(-4), Int(-1), false, Int(4), Int(2)),
        (Int(i64::MIN), Int(i64::MAX), true, Na, Int(i64::MAX)),
        (Int(i64::MIN), Int(i64::MAX), false, Na, Na),
        (Int(i64::MIN), Int(i64::MIN + 2), true, Int(1), Int(1)),
    ] {
        vm.call_collection(F::ArraySet, &[a.clone(), Int(0), x], 0)
            .unwrap();
        vm.call_collection(F::ArraySet, &[a.clone(), Int(1), y], 0)
            .unwrap();
        for (kind, expected) in [(I::ArrayVariance, variance), (I::ArrayStdev, stdev)] {
            let tag = F::IntAggregate(kind);
            let actual = vm
                .call_collection(tag, &[a.clone(), Bool(biased)], 0)
                .unwrap();
            assert_eq!(actual, expected);
        }
    }
    // Older programs still widen both of the last pair to the same float.
    for tag in [F::ArrayVariance, F::ArrayStdev] {
        assert_eq!(
            vm.call_collection(tag, &[a.clone(), Bool(true)], 0)
                .unwrap(),
            Float(0.)
        );
    }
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
fn integer_percentrank_compares_full_width_peers_without_rounding() {
    let body = r"
b = 9007199254740992
a = array.from(0, b+1, b, int(na), b, b+2, b+3)
s = a.slice(1, 6)
int rank = s.percentrank(0)
plot(rank)
plot(array.percentrank(s, 1))
plot(s.percentrank(2))
plot(array.percentrank(s, 4))
plot(array.from(4, 1, 2, 3).percentrank(2))
plot(array.from(1).percentrank(0))
plot(array.new_int(0).percentrank(0))
plot(array.from(-9223372036854775807 - 1, -9223372036854775807).percentrank(0))
";
    assert_eq!(
        first_bar(body),
        [
            Some(66.),
            Some(33.),
            None,
            Some(100.),
            Some(33.),
            None,
            None,
            Some(0.)
        ]
    );
    let out = run_outcome(
        "indicator(\"T\")\na = array.from(1, 2)\nplot(a.percentrank(2))\n",
        &[1.0],
        &RunOptions::default(),
    );
    assert_eq!(
        out.errors[0].kind,
        RuntimeErrorKind::CollectionIndexOutOfBounds
    );
}

#[test]
fn integer_percentrank_and_stored_float_calls_have_distinct_types() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Int(8)], 0)
        .unwrap();
    let tagged = F::IntAggregate(I::ArrayPercentRank);
    for (tag, expected) in [(F::ArrayPercentRank, Float(100.)), (tagged, Int(100))] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        assert_eq!(
            vm.call_collection(restored, &[a.clone(), Int(0)], 0)
                .unwrap(),
            expected
        );
    }
    let floats = vm
        .call_collection(F::ArrayNewFloat, &[Int(2), Float(1.)], 0)
        .unwrap();
    assert_eq!(
        vm.call_collection(tagged, &[floats, Int(0)], 0)
            .unwrap_err()
            .kind,
        RuntimeErrorKind::TypeMismatch
    );
}

#[test]
fn integer_interpolation_keeps_exact_ranks_and_truncates_only_once() {
    let body = r"
b = 9007199254740992
a = array.from(-1, b+3, int(na), b+1, 5)
s = a.slice(1, 4)
int middle = s.percentile_linear_interpolation(50)
plot(middle - b)
plot(array.percentile_linear_interpolation(s, 0) - b)
plot(s.percentile_linear_interpolation(100.) - b)
plot(s.percentile_linear_interpolation(25.) - b)
plot(s.get(0) - b)
plot(s.percentile_linear_interpolation(float(na)))
plot(array.new_int().percentile_linear_interpolation(50))
plot(array.new_int(3).percentile_linear_interpolation(75))
plot(array.from(-4, -1).percentile_linear_interpolation(50))
plot(array.from(-4, 7).percentile_linear_interpolation(12.5))
plot(array.from(-9223372036854775807 - 1, 9223372036854775807).percentile_linear_interpolation(50))
plot(array.from(9223372036854775807).percentile_linear_interpolation(72) - 9223372036854775807)
";
    assert_eq!(
        first_bar(body),
        [
            Some(2.),
            Some(1.),
            Some(3.),
            Some(1.),
            Some(3.),
            None,
            None,
            None,
            Some(-2.),
            Some(-2.),
            Some(0.),
            Some(0.)
        ]
    );
    let mut ascending: Vec<_> = (0..=100).collect();
    assert_eq!(
        crate::int_aggregate::interpolate(&mut ascending, 58.),
        Some(58)
    );
    assert_eq!(
        crate::int_aggregate::interpolate(&mut [-2, 1], f64::from_bits(1)),
        Some(-1)
    );
    assert_eq!(
        crate::int_aggregate::interpolate(&mut [-2, 1], f64::INFINITY),
        None
    );
}

#[test]
fn integer_interpolation_preserves_legacy_float_results() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Int(2)], 0)
        .unwrap();
    vm.call_collection(F::ArraySet, &[a.clone(), Int(1), Int(3)], 0)
        .unwrap();
    let tagged = F::IntAggregate(I::ArrayPercentileLinearInterpolation);
    for (tag, expected) in [
        (F::ArrayPercentileLinearInterpolation, Float(2.5)),
        (tagged, Int(2)),
    ] {
        let wire = serde_json::to_vec(&tag).unwrap();
        let restored = serde_json::from_slice(&wire).unwrap();
        assert_eq!(
            vm.call_collection(restored, &[a.clone(), Float(50.)], 0)
                .unwrap(),
            expected
        );
    }
    let floats = vm
        .call_collection(F::ArrayNewFloat, &[Int(2), Float(1.)], 0)
        .unwrap();
    assert_eq!(
        vm.call_collection(tagged, &[floats, Float(50.)], 0)
            .unwrap_err()
            .kind,
        RuntimeErrorKind::TypeMismatch
    );
}

#[test]
fn integer_standardize_preserves_holes_and_exact_scores() {
    let body = r"
b = 9007199254740992
a = array.from(-1, b+1, int(na), b, 5)
array<int> z = a.slice(1,4).standardize()
plot(z.get(0))
plot(z.get(1))
plot(z.get(2))
z.set(0, 9)
plot(a.get(1) - b)
c = array.standardize(array.from(2, 4, 6))
plot(c.get(0))
plot(c.get(1))
plot(c.get(2))
d = array.from(-9223372036854775807 - 1, 9223372036854775807).standardize()
plot(d.get(0))
plot(d.get(1))
plot(array.new_int().standardize().size())
plot(array.new_int(3).standardize().size())
plot(array.new_int(3, 1).standardize().get(0))
xs = array.new_int(101, 1)
xs.set(0, 9223372036854775807)
plot(xs.standardize().get(0))
";
    assert_eq!(
        first_bar(body),
        [
            Some(1.),
            None,
            Some(-1.),
            Some(1.),
            Some(-1.),
            Some(0.),
            Some(1.),
            Some(-1.),
            Some(1.),
            Some(0.),
            Some(0.),
            None,
            Some(10.)
        ]
    );
    let out = run_outcome(
        "indicator(\"T\")\na = array.new_int(4, -1)\nz = a.standardize()\nplot(z.size())\n",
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
fn integer_standardize_and_legacy_float_scores_remain_distinct() {
    use crate::Value::{Float, Int};
    let p = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.]);
    let mut vm = crate::Vm::new(&p, &data, &RunOptions::default()).unwrap();
    let a = vm
        .call_collection(F::ArrayNewInt, &[Int(2), Int(1)], 0)
        .unwrap();
    vm.call_collection(F::ArraySet, &[a.clone(), Int(1), Int(3)], 0)
        .unwrap();
    for (tag, expected) in [
        (F::ArrayStandardize, Float(-1.)),
        (F::ArrayStandardizeInt, Int(-1)),
    ] {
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
        vm.call_collection(F::ArrayStandardizeInt, &[floats], 0)
            .unwrap_err()
            .kind,
        RuntimeErrorKind::TypeMismatch
    );
}

#[test]
fn integer_nearest_rank_keeps_integral_percentile_boundaries() {
    // 28 / 100 * 25 rounds just above 7 in f64 and ceil would select 8.
    let body = r"
a = array.new_int()
for i = 1 to 25
    a.push(i)
int rank = a.percentile_nearest_rank(28)
plot(rank)
plot(array.percentile_nearest_rank(a, 56.))
plot(a.percentile_nearest_rank(28.1))
plot(a.percentile_nearest_rank(27.9))
";
    assert_eq!(first_bar(body), [Some(7.), Some(14.), Some(8.), Some(7.)]);
}

#[test]
fn integer_determinants_keep_small_differences_between_large_products() {
    let body = r"
b = 9007199254740992
m = matrix.new<int>(2, 2, b)
m.set(0, 0, b + 1)
m.set(1, 1, b - 1)
int d = matrix.det(m)
plot(d)
m.set(0, 0, 0)
m.set(1, 0, 1)
m.set(0, 1, 3)
plot(m.det())
m.set(1, 0, 0)
plot(m.det())
m.set(0, 1, na)
plot(m.det())
p = matrix.new<int>(3, 3, 0)
p.set(0, 1, 2)
p.set(1, 2, -3)
p.set(2, 0, 5)
plot(p.det())
plot(matrix.new<int>(1,1,b+1).det() - b)
plot(matrix.new<int>(0,0).det())
m.set(0,0,b)
m.set(0,1,1)
plot(m.det())
";
    assert_eq!(
        first_bar(body),
        [
            Some(-1.),
            Some(-3.),
            Some(0.),
            None,
            Some(-30.),
            Some(1.),
            Some(1.),
            None
        ]
    );
    let out = run_outcome(
        "indicator(\"D\")\na=matrix.new<int>(1,2,3)\nplot(a.det())\n",
        &[1.],
        &RunOptions::default(),
    );
    assert_eq!(out.errors.len(), 1);
    assert_eq!(
        out.errors[0].kind,
        RuntimeErrorKind::MatrixDimensionMismatch
    );
    let out = run_outcome(
        "indicator(\"D\")\na=matrix.new<int>(20,20,1)\nplot(a.det())\n",
        &[1.],
        &RunOptions {
            max_instructions_per_bar: 1000,
            ..RunOptions::default()
        },
    );
    assert_eq!(
        out.errors[0].kind,
        RuntimeErrorKind::InstructionLimitExceeded
    );
}

#[test]
fn all_missing_integer_constructor_keeps_its_result_types() {
    let body = r"
a = array.from(int(na), int(na))
int n = a.min()
int m = a.mode()
array<int> b = a.abs()
array<int> c = a.standardize()
plot(n)
plot(m)
plot(b.size())
plot(b.get(1))
plot(c.size())
";
    assert_eq!(first_bar(body), [None, None, Some(2.), None, Some(0.)]);
}
