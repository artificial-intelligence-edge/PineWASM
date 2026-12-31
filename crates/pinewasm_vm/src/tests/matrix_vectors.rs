//! A column vector produces a fresh array with one dot product per row.
use super::{compile, data_from_close, floats, run, run_outcome};
use crate::{RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_csil::{validate, CollectionFunc as F, CsilInstr};

fn outcome(body: &str, options: &RunOptions) -> RunOutcome {
    run_outcome(
        &format!("//@version=6\nindicator(\"Matrix\")\n{body}\n"),
        &[1.0],
        options,
    )
}

fn first_bar(body: &str) -> Vec<Option<f64>> {
    let result = outcome(body, &RunOptions::default());
    assert!(result.errors.is_empty(), "{body}: {:?}", result.errors);
    result.plots.iter().map(|p| floats(&p.values)[0]).collect()
}

fn refusal(body: &str, options: &RunOptions, kind: RuntimeErrorKind) {
    let result = outcome(body, options);
    let [err] = result.errors.as_slice() else {
        panic!("{body}: {:?}", result.errors)
    };
    assert_eq!(err.kind, kind, "{body}: {}", err.message);
    assert_eq!(err.bar_index, Some(0));
}

#[test]
fn rectangular_integer_product_is_fresh_and_preserves_both_inputs() {
    let body = "m = matrix.new<int>(2,3,1)\n\
                m.set(0,1,2)\nm.set(0,2,3)\nm.set(1,0,4)\nm.set(1,1,5)\nm.set(1,2,6)\n\
                v = array.from(7,-8,9)\n\
                array<int> a = matrix.mult(id2=v, id1=m)\n\
                array<int> b = m.mult(v)\n\
                a.set(0,999)\n\
                plot(b.size())\nplot(b.get(0))\nplot(a.get(1))\nplot(v.get(0))\nplot(m.get(0,0))";
    assert_eq!(
        first_bar(body),
        vec![Some(2.0), Some(18.0), Some(42.0), Some(7.0), Some(1.0)]
    );
}

#[test]
fn floating_point_product_preserves_fractions_and_missing_rows() {
    let body = "m = matrix.new<float>(3,2,na)\n\
                m.set(0,0,1.5)\nm.set(0,1,2.0)\nm.set(1,0,-1.0)\nm.set(1,1,0.5)\n\
                array<float> y = matrix.mult(m, array.from(2.0,-0.5))\n\
                plot(y.get(0))\nplot(y.get(1))\nplot(y.get(2))";
    assert_eq!(first_bar(body), vec![Some(2.0), Some(-2.25), None]);
}

#[test]
fn a_float_matrix_or_vector_promotes_the_product_without_changing_inputs() {
    let body = "a = matrix.new<int>(2, 2, 3)\nb = matrix.new<float>(1, 2, 0.5)\n\
                ints = array.from(2, 5)\nfs = array.from(2.5, -3.0)\n\
                array<float> x = matrix.mult(a, fs)\narray<float> y = b.mult(ints)\n\
                plot(x.get(1))\nplot(y.get(0))\nplot(ints.get(1))\nplot(a.get(0, 0))";
    assert_eq!(
        first_bar(body),
        vec![Some(-1.5), Some(3.5), Some(5.0), Some(3.0)]
    );
}

#[test]
fn integer_products_keep_unit_precision_and_propagate_na_and_overflow() {
    let body = "m = matrix.new<int>(3,2,9007199254740993)\n\
                m.set(0,1,9007199254740992)\nm.set(1,1,na)\n\
                m.set(2,0,6000000000000000000)\nm.set(2,1,-6000000000000000000)\n\
                y = m.mult(array.from(1,-1))\n\
                plot(y.get(0))\nplot(y.get(1))\nplot(y.get(2))\n\
                z = m.mult(array.from(5000000000,0))\nplot(z.get(0))\n\
                w = m.mult(array.from(int(na),int(na)))\nplot(w.get(0))";
    assert_eq!(first_bar(body), vec![Some(1.0), None, None, None, None]);
}

#[test]
fn dimensions_include_empty_vectors_and_empty_products() {
    let body = "a = matrix.new<int>(2,0,2)\nb = matrix.new<int>(0,3,3)\n\
                y = a.mult(array.new<int>(0))\nz = b.mult(array.from(1,2,3))\n\
                plot(y.size())\nplot(y.get(1))\nplot(z.size())";
    assert_eq!(first_bar(body), vec![Some(2.0), Some(0.0), Some(0.0)]);
    for n in [1, 3] {
        let body = format!(
            "m = matrix.new<int>(3,2,1)\ny = m.mult(array.new<int>({n},1))\nplot(y.size())"
        );
        refusal(
            &body,
            &RunOptions::default(),
            RuntimeErrorKind::MatrixDimensionMismatch,
        );
    }
    refusal(
        "m = matrix.new<int>(1,1,1)\narray<int> v = na\ny = m.mult(v)\nplot(y.size())",
        &RunOptions::default(),
        RuntimeErrorKind::NaMethodReceiver,
    );
}

#[test]
fn output_size_and_dot_products_obey_collection_and_work_limits() {
    let body = "m = matrix.new<int>(2,3,2)\ny = m.mult(array.from(1,2,3))\nplot(y.size())";
    // Six cells plus three inputs plus two outputs.
    let mut options = RunOptions {
        max_collection_elements: 10,
        ..RunOptions::default()
    };
    refusal(body, &options, RuntimeErrorKind::CollectionLimitExceeded);
    options.max_collection_elements = 11;
    assert!(outcome(body, &options).errors.is_empty());
    let options = RunOptions {
        max_instructions_per_bar: 600,
        ..RunOptions::default()
    };
    for (rows, cols) in [(20, 20), (1000, 0)] {
        let body = format!("m = matrix.new<int>({rows},{cols},2)\ny = m.mult(array.new<int>({cols},1))\nplot(y.size())");
        refusal(&body, &options, RuntimeErrorKind::InstructionLimitExceeded);
        assert_eq!(first_bar(&body), vec![Some(f64::from(rows))]);
    }
    // A zero-width matrix can have more rows than one array can hold.
    refusal(
        "m = matrix.new<int>(100001,0,1)\ny = m.mult(array.new<int>(0))\nplot(y.size())",
        &RunOptions {
            max_instructions_per_bar: 500_000,
            ..RunOptions::default()
        },
        RuntimeErrorKind::CollectionLimitExceeded,
    );
}

#[test]
fn forged_vector_calls_require_references_and_a_real_array() {
    for operand in ["2", "m"] {
        let mut program = compile(&format!("indicator(\"M\")\nm = matrix.new<int>(1,1,1)\ny = m.mult({operand})\nplot(y.get(0,0))\n"));
        // Change the raw program without retaining a stale optimization witness.
        program.functions[0].budget_reference = None;
        let call = program.functions[0]
            .code
            .iter_mut()
            .find(|i| {
                matches!(
                    i,
                    CsilInstr::CallCollection {
                        func: F::MatrixMult,
                        ..
                    }
                )
            })
            .unwrap();
        *call = CsilInstr::CallCollection {
            func: F::MatrixMultVectorInt,
            argc: 2,
        };
        if operand == "2" {
            assert!(validate(&program).is_err());
        } else {
            validate(&program).expect("both inputs are references");
            let out = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
            assert_eq!(out.errors[0].kind, RuntimeErrorKind::InvalidProgram);
        }
    }
}

#[test]
fn forged_vector_with_a_wrong_heap_element_type_is_rejected() {
    // A whole number in float storage is what a late write to an all-missing
    // untyped `ArrayFrom` leaves behind. A fraction can only come from a
    // forged call.
    let mut program = compile(
        "indicator(\"M\")\nm = matrix.new<int>(1,1,1)\nv = array.new<float>(1,3.5)\ny = m.mult(v)\nplot(y.get(0))\n",
    );
    program.functions[0].budget_reference = None;
    for instr in &mut program.functions[0].code {
        // Hand the product the float vector instead of the integer one.
        if let CsilInstr::CallCollection { func, .. } = instr {
            if *func == F::MatrixMultVectorFloat {
                *func = F::MatrixMultVectorInt;
            }
        }
    }
    validate(&program).expect("CSIL tracks references without exact heap element types");
    let out = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
    assert_eq!(out.errors[0].kind, RuntimeErrorKind::TypeMismatch);
    assert!(out.errors[0].message.contains("matrix.mult"));
}

#[test]
fn an_integer_written_after_an_all_missing_constructor_still_multiplies() {
    let body = "int x = na\nv = array.from(x, x)\nv.set(0, 3)\nm = matrix.new<int>(2, 2, 2)\n\
                a = m.mult(v)\nv.set(1, -4)\nb = m.mult(v)\nplot(a.get(0))\nplot(b.get(1))";
    assert_eq!(first_bar(body), vec![None, Some(-2.0)]);
    // An earlier program has the untyped constructor, which stores floats
    // when every value is missing.
    let mut program = compile(&format!("//@version=6\nindicator(\"Matrix\")\n{body}\n"));
    program.functions[0].budget_reference = None;
    let mut untyped = 0;
    for instr in &mut program.functions[0].code {
        if let CsilInstr::CallCollection { func, .. } = instr {
            if matches!(func, F::ArrayFromTyped(_)) {
                *func = F::ArrayFrom;
                untyped += 1;
            }
        }
    }
    assert_eq!(untyped, 1);
    validate(&program).expect("the untyped constructor stays valid");
    let out = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    let first: Vec<_> = out.plots.iter().map(|p| floats(&p.values)[0]).collect();
    assert_eq!(first, vec![None, Some(-2.0)]);
}

#[test]
fn an_all_missing_vector_keeps_large_integers_exact() {
    let body = "int x = na\nv = array.from(x, x)\nv.set(0, 9007199254740993)\nv.set(1, -9007199254740992)\n\
                m = matrix.new<int>(1, 2, 1)\nplot(m.mult(v).get(0))";
    assert_eq!(first_bar(body), vec![Some(1.0)]);
}
