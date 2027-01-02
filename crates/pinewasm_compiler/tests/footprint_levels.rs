use pinewasm_compiler::{
    compile_and_run, CompileOptions, HostFootprint, HostVolumeRow, MarketData, RunOptions,
};

fn data() -> MarketData {
    let rows = [10., 20., 5.]
        .into_iter()
        .enumerate()
        .map(|(i, total_volume)| {
            let down_price = 10.0 + i as f64;
            HostVolumeRow {
                buy_volume: total_volume,
                sell_volume: 0.0,
                total_volume,
                delta: total_volume,
                down_price,
                up_price: down_price + 1.0,
                has_buy_imbalance: false,
                has_sell_imbalance: false,
            }
        })
        .collect();
    let fp = HostFootprint {
        buy_volume: 35.0,
        sell_volume: 0.0,
        delta: 35.0,
        total_volume: 35.0,
        poc: 11.5,
        vah: 12.,
        val: 11.,
        rows,
    };
    MarketData {
        open: vec![10.; 3],
        high: vec![11.; 3],
        low: vec![9.; 3],
        close: vec![10.; 3],
        volume: vec![35.; 3],
        timeframe: "1D".into(),
        footprint_data: [(
            "footprint/XYZ".to_owned(),
            vec![Some(fp.clone()), None, Some(fp)],
        )]
        .into(),
        ..MarketData::default()
    }
}

#[test]
fn levels_are_rows_from_the_original_footprint() {
    let source = r#"//@version=6
indicator("Price levels")
fp = request.footprint("XYZ")
p = footprint.poc(fp)
h = footprint.vah(id = fp)
l = footprint.val(fp)
plot(na(p) ? na : volume_row.total_volume(p))
plot(na(h) ? na : volume_row.down_price(h))
plot(na(l) ? na : volume_row.up_price(l))
plot(na(p[1]) ? na : volume_row.total_volume(p[1]))
"#;
    let result = compile_and_run(
        source,
        &data(),
        CompileOptions::default(),
        &RunOptions::default(),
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
    for (i, expected) in [
        "[20.0,null,20.0]",
        "[11.0,null,11.0]",
        "[12.0,null,12.0]",
        "[null,20.0,null]",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            serde_json::to_string(&result.plots[i].values).unwrap(),
            expected
        );
    }
}

#[test]
fn shared_edges_missing_prices_and_unmapped_levels() {
    let mut market = data();
    let profiles = market.footprint_data.get_mut("footprint/XYZ").unwrap();
    let first = profiles[0].as_mut().unwrap();
    first.poc = 11.;
    first.rows.reverse();
    let last = profiles[2].as_mut().unwrap();
    last.poc = 11.;
    last.vah = f64::INFINITY;
    last.val = -100.;
    let source = r#"//@version=6
indicator("Edges")
fp = request.footprint("XYZ")
p = footprint.poc(fp)
h = footprint.vah(fp)
l = footprint.val(fp)
plot(na(p) ? na : volume_row.total_volume(p))
plot(na(h) ? na : volume_row.up_price(h))
plot(na(l) ? na : volume_row.down_price(l))
"#;
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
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
    for (plot, expected) in ["[20.0,null,20.0]", "[12.0,null,null]", "[11.0,null,null]"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            serde_json::to_string(&result.plots[plot].values).unwrap(),
            expected
        );
    }
}

#[test]
fn price_level_is_no_longer_an_implicit_number() {
    for level in ["poc", "vah", "val"] {
        let source = format!("//@version=6\nindicator('Numeric')\nfp=request.footprint(1)\nplot(footprint.{level}(fp) + 1.0)\n");
        let result = pinewasm_compiler::compile(&source, CompileOptions::default());
        assert!(!result.success, "{source}");
    }
}

#[test]
fn levels_keep_the_selected_row_when_the_array_is_cleared() {
    let source = r#"//@version=6
indicator("Row references")
fp = request.footprint("XYZ")
rows = footprint.rows(fp)
array.clear(rows)
p = footprint.poc(fp)
plot(na(p) ? na : volume_row.up_price(p))
plot(na(p[1]) ? na : volume_row.down_price(p[1]))
plot(array.size(rows))
"#;
    let result = compile_and_run(
        source,
        &data(),
        CompileOptions::default(),
        &RunOptions::default(),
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
    for (i, expected) in ["[12.0,null,12.0]", "[null,11.0,null]", "[0.0,0.0,0.0]"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            serde_json::to_string(&result.plots[i].values).unwrap(),
            expected
        );
    }
}

#[test]
fn unordered_or_nonfinite_row_bounds_do_not_match_a_level() {
    let mut market = data();
    let samples = market.footprint_data.get_mut("footprint/XYZ").unwrap();
    let row = &mut samples[0].as_mut().unwrap().rows[1];
    std::mem::swap(&mut row.up_price, &mut row.down_price);
    samples[2].as_mut().unwrap().rows[1].down_price = f64::NEG_INFINITY;
    let source = "//@version=6\nindicator('Bounds')\nfp=request.footprint('XYZ')\nplot(na(footprint.poc(fp)) ? 1 : 0)\n";
    let result = compile_and_run(
        source,
        &market,
        CompileOptions::default(),
        &RunOptions::default(),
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
    assert_eq!(
        serde_json::to_string(&result.plots[0].values).unwrap(),
        "[1.0,1.0,1.0]"
    );
}
