//! Unit tests for request-based input validation, renderer error/panic
//! handling, and binary64 color-transparency bounds.
use super::*;

fn program() -> CsilProgram {
    let parsed = pinewasm_parse::parse(
        "//@version=6\nindicator(\"sink\")\na = input.bool(true, \"a\")\nb = input.int(3, \"b\")\nplot(close)",
    );
    assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
    let analyzed = pinewasm_semantics::analyze(&parsed.program);
    assert!(!pinewasm_span::has_errors(&analyzed.diagnostics));
    crate::lower_mir(&pinewasm_mir::lower(&analyzed.hir)).expect("lowers")
}

fn prefix() -> Vec<ValidationError> {
    vec![ValidationError::Input {
        index: 91,
        message: "prior χ\0diagnostic".to_string(),
    }]
}

#[test]
fn genuine_default_iteration_does_not_render_valid_inputs() {
    struct PanicRenderer;
    impl input_requests::Renderer for PanicRenderer {
        fn render(&self, _: usize, _: input_requests::Request<'_>) -> String {
            panic!("valid program must not render");
        }
    }
    let p = program();
    let mut errors = prefix();
    validate_inputs_with_renderer(&p, &mut errors, &PanicRenderer);
    assert_eq!(errors, prefix());
}

#[test]
fn renderer_panic_retains_prior_immediate_append_and_stops_iteration() {
    use std::cell::Cell;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    struct SecondPanic(Cell<usize>);
    impl input_requests::Renderer for SecondPanic {
        fn render(&self, index: usize, request: input_requests::Request<'_>) -> String {
            let count = self.0.get();
            self.0.set(count + 1);
            assert_eq!(count, 0, "second render panics before its append");
            input_requests::Renderer::render(&input_requests::ProductionRenderer, index, request)
        }
    }
    let mut p = program();
    p.inputs[0].id = 99;
    p.inputs[0].kind = InputKind::Int;
    let mut errors = prefix();
    let renderer = SecondPanic(Cell::new(0));
    assert!(catch_unwind(AssertUnwindSafe(|| {
        validate_inputs_with_renderer(&p, &mut errors, &renderer);
    }))
    .is_err());
    assert_eq!(renderer.0.get(), 2);
    assert_eq!(
        errors,
        vec![
            prefix().remove(0),
            ValidationError::Input {
                index: 0,
                message: "id 99 does not match its index 0".to_string(),
            }
        ]
    );
}

#[test]
fn fractional_and_nonfinite_transparency_matches_expected_values() {
    let cases = [
        (0x8000_0000_0000_0001, false), // negative subnormal
        ((-1.0_f64).to_bits(), false),
        (0x8000_0000_0000_0000, true), // negative zero
        (0, true),
        (1, true), // positive subnormal
        (0.5_f64.to_bits(), true),
        (99.5_f64.to_bits(), true),
        (100.0_f64.to_bits(), true),
        (100.0_f64.to_bits() + 1, false), // first value above the boundary
        (100.5_f64.to_bits(), false),
        (f64::INFINITY.to_bits(), false),
        (f64::NEG_INFINITY.to_bits(), false),
        (0x7ff8_0000_0000_0001, false), // quiet NaN payload
        (0xfff0_0000_0000_0001, false), // negative signalling NaN payload
    ];
    let mut p = program();
    p.inputs[1].kind = InputKind::Color;
    for (bits, valid) in cases {
        let alpha = f64::from_bits(bits);
        let value = InputValue::Color {
            r: 1,
            g: 19,
            b: 241,
            t: alpha,
        };
        p.inputs[1].defval = value.clone();
        let mut declaration_errors = prefix();
        validate_inputs(&p, &mut declaration_errors);
        assert_eq!(declaration_errors.len(), if valid { 1 } else { 2 });

        let expression = InputActiveExpr::Value { value };
        let mut nodes = 0;
        let mut dependencies = vec![77];
        let mut errors = prefix();
        validate_active_expression_with_errors(
            &expression,
            1,
            1,
            &mut nodes,
            &mut dependencies,
            &mut errors,
        );
        assert_eq!(nodes, 1);
        assert_eq!(dependencies, [77]);
        assert_eq!(errors.len(), if valid { 1 } else { 2 });
        if !valid {
            assert_eq!(
                errors[1],
                ValidationError::Input {
                    index: 1,
                    message: format!(
                        "active expression color transparency {alpha} out of range (0..=100)"
                    ),
                }
            );
        }
    }
}
