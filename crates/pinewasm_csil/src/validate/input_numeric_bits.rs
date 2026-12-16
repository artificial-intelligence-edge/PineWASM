//! Production numeric input classification with an explicit binary64 payload.
use pinewasm_hir::InputValue;

/// Keep the cast and classification of the numeric value; consumers decode before comparing.
/// A bit payload is not a numeric ordering key (notably for signed zero).
pub(super) fn numeric_input_value_bits(value: &InputValue) -> Option<u64> {
    match value {
        InputValue::Int(value) => Some((*value as f64).to_bits()),
        InputValue::Float(value) if value.is_finite() => Some(value.to_bits()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn values() -> Vec<InputValue> {
        let mut values = [
            i64::MIN,
            i64::MAX,
            -9_007_199_254_740_993,
            -9_007_199_254_740_992,
            -1,
            0,
            1,
            9_007_199_254_740_991,
            9_007_199_254_740_992,
            9_007_199_254_740_993,
        ]
        .into_iter()
        .map(InputValue::Int)
        .collect::<Vec<_>>();
        values.extend(
            [
                0,
                0x8000_0000_0000_0000,
                1,
                0x8000_0000_0000_0001,
                0x0010_0000_0000_0000,
                0x8010_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0xbff0_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0xffef_ffff_ffff_ffff,
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                0x7ff8_0000_0000_0001,
                0xfff8_0000_0000_0001,
                0x7ff0_0000_0000_0001,
                0xfff0_0000_0000_0001,
            ]
            .into_iter()
            .map(|bits| InputValue::Float(f64::from_bits(bits))),
        );
        values.extend([
            InputValue::Bool(false),
            InputValue::Bool(true),
            InputValue::String(String::new()),
            InputValue::String("χ".into()),
            InputValue::Color {
                r: 1,
                g: 2,
                b: 3,
                t: 100.0,
            },
            InputValue::Color {
                r: 255,
                g: 0,
                b: 7,
                t: 101.0,
            },
            InputValue::Source(pinewasm_hir::BuiltinSeries::Close),
            InputValue::ExternalSource(pinewasm_hir::ExternalSourceRef {
                script_id: "source χ".into(),
                plot_slot: 9,
                plot_label: "label".into(),
            }),
            InputValue::Enum {
                name: "E".into(),
                index: 1,
                member: "first".into(),
                title: None,
            },
            InputValue::Enum {
                name: "E".into(),
                index: 1,
                member: "alias".into(),
                title: Some("χ".into()),
            },
            InputValue::Enum {
                name: "Other".into(),
                index: 2,
                member: "other".into(),
                title: None,
            },
        ]);
        values
    }

    #[test]
    fn classification_matches_raw_bit_reference() {
        for value in values() {
            assert_eq!(
                numeric_input_value_bits(&value),
                numeric_input_value(&value).map(f64::to_bits),
                "{value:?}"
            );
        }
        assert_eq!(
            numeric_input_value_bits(&InputValue::Float(-0.0)),
            Some(1 << 63)
        );
        assert_eq!(
            numeric_input_value_bits(&InputValue::Int(9_007_199_254_740_992)),
            numeric_input_value_bits(&InputValue::Int(9_007_199_254_740_993))
        );
    }

    #[test]
    fn domain_matrix_preserves_signed_zero_rounding_and_none() {
        assert!(input_values_share_domain_value(
            &InputValue::Float(0.0),
            &InputValue::Float(-0.0),
            InputKind::Float
        ));
        assert!(input_values_share_domain_value(
            &InputValue::Bool(true),
            &InputValue::String("x".into()),
            InputKind::Float
        ));
        assert!(!input_values_share_domain_value(
            &InputValue::Int(0),
            &InputValue::Bool(false),
            InputKind::Float
        ));
    }

    fn program() -> CsilProgram {
        let parsed = pinewasm_parse::parse("//@version=6\nindicator(\"input bits χ\")\na = input.float(1.0)\nb = input.int(2)\nplot(a + b)");
        assert!(!pinewasm_span::has_errors(&parsed.diagnostics));
        let analyzed = pinewasm_semantics::analyze(&parsed.program);
        assert!(!pinewasm_span::has_errors(&analyzed.diagnostics));
        crate::lower_mir(&pinewasm_mir::lower(&analyzed.hir)).expect("lowers")
    }

    #[test]
    fn original_messages_order_and_complete_metadata_are_retained() {
        let mut program = program();
        let input = &mut program.inputs[0];
        input.id = 3;
        input.title = Some("title χ".into());
        input.tooltip = Some("tooltip".into());
        input.inline = Some("inline".into());
        input.group = Some("group".into());
        input.confirm = true;
        input.defval = InputValue::Float(-1.0);
        input.constraints.min = Some(InputValue::Float(1.0));
        input.constraints.max = Some(InputValue::Float(-2.0));
        input.constraints.step = Some(InputValue::Float(f64::INFINITY));
        input.constraints.options = vec![InputValue::Float(3.0)];
        input.active.dependencies = vec![1, 0, 0];
        input.active.direct = Some(pinewasm_hir::InputActiveDirect {
            input: 9,
            inverted: true,
        });
        input.active.expression = Some(InputActiveExpr::Input { input: 1 });
        let mut errors = Vec::new();
        validate_input_declaration(&program, 0, &mut errors);
        let messages: Vec<_> = errors
            .iter()
            .filter_map(|error| match error {
                ValidationError::Input { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .collect();
        let expected_prefix = [
            "id 3 does not match its index 0",
            "step float must be finite",
            "numeric bounds/step and options are mutually exclusive",
            "defval is below minval",
            "defval is above maxval",
            "options do not contain the declared default",
        ];
        assert_eq!(&messages[..expected_prefix.len()], expected_prefix);
    }
}
