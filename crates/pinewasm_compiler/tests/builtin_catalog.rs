//! The builtin catalog reports each builtin table completely and in a stable
//! order.
use pinewasm_compiler::{
    builtin_catalog, compile, BuiltinSeries, CompileOptions, COMPILER_VERSION,
};
use pinewasm_hir::drawing::drawing_function_surface;
use pinewasm_semantics::BuiltinRegistry;
use serde_json::Value;

fn names(catalog: &Value, section: &str) -> Vec<String> {
    catalog[section]
        .as_array()
        .unwrap_or_else(|| panic!("`{section}` is an array"))
        .iter()
        .map(|entry| entry["name"].as_str().expect("named entry").to_string())
        .collect()
}

fn entry<'a>(catalog: &'a Value, section: &str, name: &str) -> &'a Value {
    catalog[section]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("`{name}` is in `{section}`"))
}

fn assert_sorted_and_unique(names: &[String], section: &str) {
    for pair in names.windows(2) {
        assert!(pair[0] < pair[1], "`{section}` out of order at {pair:?}");
    }
}

#[test]
fn header_identifies_the_layout_and_compiler() {
    let catalog = builtin_catalog();
    assert_eq!(catalog["format"], "pinewasm-builtin-catalog");
    assert_eq!(catalog["formatVersion"], 1);
    assert_eq!(catalog["compilerVersion"], COMPILER_VERSION);
}

#[test]
fn every_registry_table_entry_is_listed_once_in_name_order() {
    let catalog = builtin_catalog();
    let registry = BuiltinRegistry::standard_ref();

    let functions = names(&catalog, "functions");
    assert_sorted_and_unique(&functions, "functions");
    let mut expected: Vec<String> = registry.functions().map(|f| f.name.to_string()).collect();
    expected.sort();
    assert_eq!(functions, expected);

    let constants = names(&catalog, "constants");
    assert_sorted_and_unique(&constants, "constants");
    let mut expected: Vec<String> = registry.constants().map(|c| c.name.to_string()).collect();
    expected.sort();
    assert_eq!(constants, expected);

    let series = names(&catalog, "series");
    assert_sorted_and_unique(&series, "series");
    assert_eq!(series.len(), BuiltinSeries::ALL.len());

    let drawing = names(&catalog, "drawingFunctions");
    assert_sorted_and_unique(&drawing, "drawingFunctions");
    assert_eq!(drawing.len(), drawing_function_surface().len());
    for spec in drawing_function_surface() {
        let listed = entry(&catalog, "drawingFunctions", &spec.name);
        assert_eq!(
            listed["overloads"].as_array().unwrap().len(),
            spec.overloads.len(),
            "{}",
            spec.name
        );
    }
}

#[test]
fn the_catalog_is_deterministic() {
    assert_eq!(builtin_catalog().to_string(), builtin_catalog().to_string());
}

#[test]
fn each_builtin_series_has_exactly_one_value_type() {
    // `value_type` picks the first matching predicate, so the predicates must
    // be disjoint for every call site to type a builtin read the same way.
    for series in BuiltinSeries::ALL {
        let matches = [series.is_bool(), series.is_int(), series.is_string()]
            .iter()
            .filter(|flag| **flag)
            .count();
        assert!(matches <= 1, "{} has {matches} value types", series.name());
    }
}

#[test]
fn tables_are_reported_under_their_own_keys() {
    let catalog = builtin_catalog();

    // Registry rows keep their order, qualifier ceilings and requiredness.
    let plot = &entry(&catalog, "functions", "plot")["tables"]["registry"];
    assert_eq!(plot[0]["name"], "series");
    assert_eq!(plot[0]["maxQualifier"], "series");
    assert_eq!(plot[0]["required"], true);
    assert_eq!(plot[1]["name"], "title");
    assert_eq!(plot[1]["maxQualifier"], "const");
    assert_eq!(plot[1]["required"], false);
    assert!(plot[1]
        .as_object()
        .is_some_and(|row| row.contains_key("intLiteralRange") && row.contains_key("defaults")));

    // Collection calls publish both the registry rows and the call surface.
    let get = &entry(&catalog, "functions", "array.get")["tables"];
    assert_eq!(
        get["collectionSurface"]["parameters"],
        serde_json::json!(["id", "index"])
    );
    assert!(get["registry"].is_array());

    // The timestamp analyzer's overload tables travel with the registry row.
    let timestamp = &entry(&catalog, "functions", "timestamp")["tables"];
    assert_eq!(
        timestamp["timestampOverloads"]["dateString"][0],
        "dateString"
    );

    // Drawing calls live outside the registry and are listed separately.
    assert!(catalog["functions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|function| function["name"] != "line.new"));
    let line = entry(&catalog, "drawingFunctions", "line.new");
    assert_eq!(line["overloads"][0][0]["name"], "x1");
    assert_eq!(line["returnQualifier"], "series");
}

#[test]
fn casts_accessors_and_the_strategy_declaration_are_listed() {
    let catalog = builtin_catalog();

    let casts = names(&catalog, "casts");
    assert_sorted_and_unique(&casts, "casts");
    assert_eq!(casts.len(), 10);
    let float = entry(&catalog, "casts", "float");
    assert_eq!(float["parameters"], serde_json::json!(["x"]));
    assert_eq!(float["returns"], "float");
    assert_eq!(entry(&catalog, "casts", "line")["returns"], "line");

    let accessors = names(&catalog, "footprintAccessors");
    assert_sorted_and_unique(&accessors, "footprintAccessors");
    let delta = entry(&catalog, "footprintAccessors", "footprint.delta");
    assert_eq!(delta["parameters"], serde_json::json!(["id"]));
    assert_eq!(delta["returns"], "float");
    assert_eq!(
        entry(
            &catalog,
            "footprintAccessors",
            "volume_row.has_buy_imbalance"
        )["returns"],
        "bool"
    );

    // Declaration order is the positional order.
    let strategy = catalog["strategyDeclaration"].as_array().unwrap();
    assert_eq!(strategy[0], "title");
    assert_eq!(strategy[1], "shorttitle");
}

#[test]
fn series_and_constants_carry_their_types_and_qualifiers() {
    let catalog = builtin_catalog();
    let close = entry(&catalog, "series", "close");
    assert_eq!(close["type"], "float");
    assert_eq!(close["qualifier"], "series");
    assert_eq!(close["inputSource"], true);
    assert_eq!(entry(&catalog, "series", "volume")["inputSource"], true);
    assert_eq!(entry(&catalog, "series", "time")["inputSource"], false);
    let tickerid = entry(&catalog, "series", "syminfo.tickerid");
    assert_eq!(tickerid["type"], "string");
    assert_eq!(tickerid["qualifier"], "simple");

    let sunday = entry(&catalog, "constants", "dayofweek.sunday");
    assert_eq!(sunday["type"], "int");
    assert_eq!(sunday["qualifier"], "const");
    assert_eq!(sunday["value"], 1);
}

/// The qualifier levels a probe argument can have, weakest first, with a
/// script binding of that qualifier for each baked parameter type. The
/// `simple` bindings read the chart timeframe, so they have no value before
/// the first bar.
const QUALIFIER_LEVELS: [&str; 4] = ["const", "input", "simple", "series"];

const PROBE_BINDINGS: &str = "\
int_input = input.int(5)
int_simple = timeframe.multiplier + 4
int_series = bar_index % 5 + 1
float_input = input.float(1.5)
float_simple = timeframe.multiplier * 1.5
float_series = close * 0 + 1.5
percent_input = input.float(50)
percent_simple = timeframe.multiplier * 0 + 50
percent_series = close * 0 + 50
bool_input = input.bool(true)
bool_simple = timeframe.isdaily
bool_series = close > open
string_input = input.timeframe(\"D\")
string_simple = timeframe.period
string_series = close > open ? \"D\" : \"W\"
";

/// The probe argument of `kind` at `level`, or `None` for a runtime operand.
fn probe_argument(kind: &str, level: usize) -> Option<String> {
    let (binding, literal) = match kind {
        "int" | "const int" => ("int", "5"),
        "const float" => ("float", "1.5"),
        "const percent" => ("percent", "50"),
        "const bool" => ("bool", "true"),
        "const timeframe" => ("string", "\"D\""),
        _ => return None,
    };
    Some(if level == 0 {
        literal.to_string()
    } else {
        format!("{binding}_{}", QUALIFIER_LEVELS[level])
    })
}

/// A valid argument for a parameter that is not being probed.
fn filler_argument(kind: &str) -> String {
    match kind {
        "source" | "float" => "close".to_string(),
        "condition" => "close > open".to_string(),
        other => probe_argument(other, 0).unwrap_or_else(|| panic!("no filler for `{other}`")),
    }
}

/// Whether some use of `call` (plotted, plotted as a condition, or
/// destructured) compiles.
fn call_compiles(call: &str) -> bool {
    [
        format!("plot({call})"),
        format!("plot({call} ? 1 : 0)"),
        format!("[a, b] = {call}\nplot(a)"),
        format!("[a, b, c] = {call}\nplot(a)"),
    ]
    .iter()
    .any(|statement| {
        let source = format!("//@version=6\nindicator(\"t\")\n{PROBE_BINDINGS}{statement}\n");
        pinewasm_compiler::compile(&source, pinewasm_compiler::CompileOptions::default()).success
    })
}

#[test]
fn ta_parameter_qualifiers_are_the_ones_the_checker_accepts() {
    // Regression for issue #48: `ta.sma` listed its length as `const` while
    // the checker took a series length. Every baked parameter of every
    // stateful `ta.*` table must accept exactly the qualifiers up to its
    // declared `maxQualifier`.
    let catalog = builtin_catalog();
    let mut checked = 0;
    let mut mismatches = Vec::new();
    for function in catalog["functions"].as_array().unwrap() {
        let name = function["name"].as_str().unwrap();
        let tables = &function["tables"];
        // (parameter name, probe kind, declared qualifier) in position order.
        let params: Vec<(String, String, String)> =
            if let Some(engine) = tables["taEngine"].as_array() {
                engine
                    .iter()
                    .map(|param| {
                        (
                            param["name"].as_str().unwrap().to_string(),
                            param["rule"]["kind"].as_str().unwrap().to_string(),
                            param["maxQualifier"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect()
            } else if function["kind"] == "ta" {
                tables["registry"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|param| {
                        (
                            param["name"].as_str().unwrap().to_string(),
                            param["type"].as_str().unwrap().to_string(),
                            param["maxQualifier"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect()
            } else {
                continue;
            };
        let required = |index: usize| {
            tables["taEngine"]
                .as_array()
                .or_else(|| tables["registry"].as_array())
                .unwrap()[index]["required"]
                == true
        };
        let last_required = (0..params.len()).rev().find(|&index| required(index));
        for (index, (param, kind, declared)) in params.iter().enumerate() {
            if probe_argument(kind, 0).is_none() {
                continue;
            }
            let declared_level = QUALIFIER_LEVELS
                .iter()
                .position(|level| level == declared)
                .unwrap_or_else(|| panic!("`{name}` `{param}` declares `{declared}`"));
            let arity = last_required.map_or(index, |last| last.max(index)) + 1;
            for (level, level_name) in QUALIFIER_LEVELS.iter().enumerate() {
                let args: Vec<String> = params[..arity]
                    .iter()
                    .enumerate()
                    .map(|(position, (_, kind, _))| {
                        if position == index {
                            probe_argument(kind, level).unwrap()
                        } else {
                            filler_argument(kind)
                        }
                    })
                    .collect();
                let call = format!("{name}({})", args.join(", "));
                let accepted = call_compiles(&call);
                if accepted != (level <= declared_level) {
                    mismatches.push(format!(
                        "`{name}` `{param}` declares {declared}; {} argument {}: {call}",
                        level_name,
                        if accepted { "accepted" } else { "rejected" },
                    ));
                }
            }
            checked += 1;
        }
    }
    assert!(checked > 60, "only {checked} parameters were probed");
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// The symbol can change between bars, and the timeframe is fixed.
#[test]
fn lower_tf_rows_report_a_series_symbol() {
    let catalog = builtin_catalog();
    let rows = &entry(&catalog, "functions", "request.security_lower_tf")["tables"]["registry"];
    let qualifiers = [0, 1].map(|row| rows[row]["maxQualifier"].as_str());
    assert_eq!(qualifiers, [Some("series"), Some("const")]);
}

/// Both can change between bars, so a `series string` compiles for each.
#[test]
fn security_rows_report_a_series_symbol_and_timeframe() {
    let catalog = builtin_catalog();
    let rows = &entry(&catalog, "functions", "request.security")["tables"]["registry"];
    for (row, name, arguments) in [
        (0, "symbol", "text, \"1W\""),
        (1, "timeframe", "syminfo.tickerid, text"),
    ] {
        let source = format!(
            "//@version=6\nindicator(\"t\")\ntext = close > open ? \"1D\" : \"1W\"\nplot(request.security({arguments}, close))\n"
        );
        let result = compile(&source, CompileOptions::default());
        assert!(result.success, "{name}: {:?}", result.diagnostics);
        assert_eq!(rows[row]["name"], name);
        assert_eq!(rows[row]["maxQualifier"], "series", "{name}");
    }
}

#[test]
fn ta_length_rows_report_the_run_time_routes() {
    let catalog = builtin_catalog();
    let registry_length = |name: &str| {
        entry(&catalog, "functions", name)["tables"]["registry"][1]["maxQualifier"].clone()
    };
    let engine_length = |name: &str| {
        entry(&catalog, "functions", name)["tables"]["taEngine"]
            .as_array()
            .unwrap()
            .iter()
            .find(|param| param["name"] == "length")
            .unwrap()["maxQualifier"]
            .clone()
    };
    assert_eq!(registry_length("ta.sma"), "series");
    assert_eq!(registry_length("ta.change"), "series");
    assert_eq!(engine_length("ta.ema"), "simple");
    for name in [
        "ta.wma",
        "ta.vwma",
        "ta.highest",
        "ta.lowest",
        "ta.median",
        "ta.mode",
        "ta.range",
        "ta.mom",
        "ta.roc",
    ] {
        assert_eq!(engine_length(name), "series", "{name}");
    }
    for name in ["ta.rma", "ta.highestbars", "math.sum"] {
        assert_eq!(engine_length(name), "simple", "{name}");
    }
    let stdev = &entry(&catalog, "functions", "ta.stdev")["tables"]["taEngine"];
    assert_eq!(stdev[2]["name"], "biased");
    assert_eq!(stdev[2]["maxQualifier"], "series");
    let channel = &entry(&catalog, "functions", "ta.kc")["tables"]["taEngine"];
    assert_eq!(channel[3]["name"], "useTrueRange");
    assert_eq!(channel[3]["maxQualifier"], "simple");
    let change = &entry(&catalog, "functions", "timeframe.change")["tables"]["taEngine"];
    assert_eq!(change[0]["required"], false);
}

#[test]
fn merge_settings_are_listed_with_their_own_types() {
    let catalog = builtin_catalog();
    let settings = |function: &str| -> Vec<(String, String, String)> {
        let table = &entry(&catalog, "functions", function)["tables"]["registry"];
        let text = |row: &Value, key: &str| row[key].as_str().unwrap().to_owned();
        let rows = table.as_array().unwrap().iter();
        rows.map(|row| {
            (
                text(row, "name"),
                text(row, "type"),
                text(row, "maxQualifier"),
            )
        })
        .filter(|(name, ..)| name == "gaps" || name == "lookahead")
        .collect()
    };
    let expected = |qualifier: &str, count: usize| {
        let mut rows = vec![
            ("gaps".into(), "barmerge_gaps".into(), qualifier.into()),
            (
                "lookahead".into(),
                "barmerge_lookahead".into(),
                qualifier.into(),
            ),
        ];
        rows.truncate(count);
        rows
    };
    assert_eq!(settings("request.security"), expected("const", 2));
    for (function, count) in [
        ("dividends", 2),
        ("splits", 2),
        ("earnings", 2),
        ("financial", 1),
        ("economic", 1),
        ("quandl", 1),
        ("seed", 0),
        ("currency_rate", 0),
        ("security_lower_tf", 0),
    ] {
        let function = format!("request.{function}");
        assert_eq!(settings(&function), expected("simple", count), "{function}");
    }
    let gaps_on = entry(&catalog, "constants", "barmerge.gaps_on");
    assert_eq!(gaps_on["type"], "barmerge_gaps");
}
