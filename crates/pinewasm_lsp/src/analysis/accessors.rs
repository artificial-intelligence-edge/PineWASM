//! Metadata for builtins handled by special analyzers outside `BuiltinRegistry`.
use super::{callable, LanguageItem, LanguageItemKind, ParameterInfo};
use pinewasm_hir::drawing::{
    drawing_function_surface, drawing_series_surface, DrawingReturnQualifier,
};
use pinewasm_hir::footprint::{
    ACCESSOR_PARAMS, FOOTPRINT_FIELDS, FOOTPRINT_TYPE, ROW_BY_PRICE_PARAMS, VOLUME_ROW_FIELDS,
    VOLUME_ROW_TYPE,
};
use pinewasm_hir::{Qualifier, Type};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Default)]
struct Surface {
    primary: Vec<LanguageItem>,
    overloads: HashMap<String, Vec<LanguageItem>>,
    methods: HashMap<String, Vec<LanguageItem>>,
    object_returns: HashMap<String, String>,
}

fn surface() -> &'static Surface {
    static SURFACE: OnceLock<Surface> = OnceLock::new();
    SURFACE.get_or_init(build)
}

pub(super) fn extend(items: &mut Vec<LanguageItem>) {
    items.extend_from_slice(&surface().primary);
}

pub(super) fn object_return(name: &str) -> Option<&'static str> {
    surface().object_returns.get(name).map(String::as_str)
}

pub(super) fn methods(receiver: &str) -> &'static [LanguageItem] {
    surface().methods.get(receiver).map_or(&[], Vec::as_slice)
}

pub(crate) fn overloads(item: &LanguageItem) -> &[LanguageItem] {
    surface()
        .overloads
        .get(&item.name)
        .map_or_else(|| std::slice::from_ref(item), Vec::as_slice)
}

fn build() -> Surface {
    let mut surface = Surface::default();
    for spec in drawing_function_surface() {
        let result = match spec.return_qualifier {
            Some(DrawingReturnQualifier::Fixed(q)) => {
                format!("{} {}", q.describe(), spec.ret.describe())
            }
            Some(DrawingReturnQualifier::JoinArgumentsAtLeastSimple) | None => spec.ret.describe(),
        };
        if let Type::Object(name) = &spec.ret {
            surface
                .object_returns
                .insert(spec.name.clone(), name.clone());
        }
        let mut forms = vec![];
        for overload in &spec.overloads {
            let parameters: Vec<_> = overload
                .iter()
                .map(|p| ParameterInfo {
                    label: p.name.clone(),
                    detail: format!(
                        "{} {}",
                        p.required_qualifier.unwrap_or(Qualifier::Series).describe(),
                        p.ty.describe()
                    ),
                    required: p.required,
                })
                .collect();
            // The analyzer binds a method only if its first argument
            // is an object of the namespace's type. The receiver is implicit.
            if let (Some((namespace, member)), Some(first)) =
                (spec.name.rsplit_once('.'), overload.first())
            {
                if matches!(&first.ty, Type::Object(ty) if ty == namespace) {
                    surface
                        .methods
                        .entry(namespace.to_owned())
                        .or_default()
                        .push(callable(member, parameters[1..].to_vec(), &result));
                }
            }
            forms.push(callable(&spec.name, parameters, &result));
        }
        if let Some(primary) = forms.first() {
            surface.primary.push(primary.clone());
        }
        if forms.len() > 1 {
            surface.overloads.insert(spec.name.clone(), forms);
        }
    }
    for series in drawing_series_surface() {
        let detail = format!("{} {}", series.qualifier.describe(), series.ty.describe());
        surface.primary.push(LanguageItem {
            name: series.name.clone(),
            kind: LanguageItemKind::Series,
            signature: Some(format!("{}: {detail}", series.name)),
            detail,
            parameters: vec![],
            insert_text: series.name.clone(),
        });
    }
    let parameter = |label: &str, ty: &str| ParameterInfo {
        label: label.to_owned(),
        detail: format!("series {ty}"),
        required: true,
    };
    for (ns, fields) in [
        (FOOTPRINT_TYPE, FOOTPRINT_FIELDS),
        (VOLUME_ROW_TYPE, VOLUME_ROW_FIELDS),
    ] {
        for field in fields {
            surface.primary.push(callable(
                &format!("{ns}.{}", field.name),
                vec![parameter(ACCESSOR_PARAMS[0], ns)],
                &format!("series {}", field.ty.to_type().describe()),
            ));
        }
    }
    surface.primary.push(callable(
        "footprint.get_row_by_price",
        vec![
            parameter(ROW_BY_PRICE_PARAMS[0], FOOTPRINT_TYPE),
            parameter(ROW_BY_PRICE_PARAMS[1], "float"),
        ],
        &format!("series {VOLUME_ROW_TYPE}"),
    ));
    surface
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{language_function, language_item};

    #[test]
    fn editor_parameters_match_every_drawing_overload_and_series() {
        for spec in drawing_function_surface() {
            let forms = overloads(language_function(&spec.name).unwrap());
            assert_eq!(forms.len(), spec.overloads.len(), "{}", spec.name);
            for (item, params) in forms.iter().zip(&spec.overloads) {
                assert_eq!(item.parameters.len(), params.len(), "{}", spec.name);
                for (actual, param) in item.parameters.iter().zip(params) {
                    assert_eq!(actual.label, param.name);
                    assert_eq!(actual.required, param.required);
                    assert!(actual.detail.ends_with(&param.ty.describe()));
                }
            }
        }
        for series in drawing_series_surface() {
            let item = language_item(&series.name).unwrap();
            assert_eq!(item.kind, LanguageItemKind::Series);
            assert!(item.detail.ends_with(&series.ty.describe()));
        }
        for name in [
            "line.get_force_overlay",
            "label.set_force_overlay",
            "footprint.unknown",
            "volume_row.unknown",
        ] {
            assert_eq!(language_function(name), None, "{name}");
        }
    }

    #[test]
    fn footprint_and_row_accessors_follow_their_distinct_field_tables() {
        for (ns, fields) in [
            (FOOTPRINT_TYPE, FOOTPRINT_FIELDS),
            (VOLUME_ROW_TYPE, VOLUME_ROW_FIELDS),
        ] {
            for field in fields {
                let item = language_function(&format!("{ns}.{}", field.name)).unwrap();
                assert_eq!(item.parameters.len(), 1);
                assert_eq!(item.parameters[0].label, ACCESSOR_PARAMS[0]);
                assert_eq!(item.parameters[0].detail, format!("series {ns}"));
                assert!(item
                    .detail
                    .ends_with(&format!("series {}", field.ty.to_type().describe())));
            }
        }
    }
}
