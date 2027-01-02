//! The `footprint.*` and `volume_row.*` accessors called as methods of their
//! object: `fp.poc().up_price()` is `volume_row.up_price(footprint.poc(fp))`.
//! Expected values are calculated by hand from the host rows below.

use pinewasm_compiler::{
    compile, compile_and_run_with_libraries, CompileOptions, HostFootprint, HostVolumeRow,
    MarketData, RealtimeSim, RunOptions, RunResult, Tick,
};

const HEADER: &str = "//@version=6\nindicator(\"Methods\")\nfp = request.footprint(\"XYZ\")\n";

fn row(bar: usize, down_price: f64, buy: f64, sell: f64) -> HostVolumeRow {
    let buy_volume = buy + bar as f64;
    HostVolumeRow {
        buy_volume,
        sell_volume: sell,
        total_volume: buy_volume + sell,
        delta: buy_volume - sell,
        down_price,
        up_price: down_price + 1.0,
        has_buy_imbalance: buy > sell,
        has_sell_imbalance: buy < sell,
    }
}

/// Three bars. On bar `b` the rows hold buy volumes `1+b`, `10+b`, `4+b` and
/// sell volumes 2, 3, 5 at the prices 10 to 13. The point of control is the
/// middle row, and the close is in the row `b`, counted from the lowest.
fn data() -> MarketData {
    let samples = (0..3)
        .map(|bar| {
            let buy_volume = 15.0 + 3.0 * bar as f64;
            Some(HostFootprint {
                buy_volume,
                sell_volume: 10.0,
                total_volume: buy_volume + 10.0,
                delta: buy_volume - 10.0,
                poc: 11.5,
                vah: 13.0,
                val: 10.0,
                rows: vec![
                    row(bar, 10.0, 1.0, 2.0),
                    row(bar, 11.0, 10.0, 3.0),
                    row(bar, 12.0, 4.0, 5.0),
                ],
            })
        })
        .collect();
    MarketData {
        open: vec![10.0; 3],
        high: vec![13.0; 3],
        low: vec![9.0; 3],
        close: vec![10.5, 11.5, 12.5],
        volume: vec![1.0; 3],
        time: vec![0, 86_400_000, 172_800_000],
        timeframe: "1D".into(),
        footprint_data: [("footprint/XYZ".to_owned(), samples)].into(),
        ..MarketData::default()
    }
}

fn run_with(body: &str, libraries: &[(String, String)], options: &RunOptions) -> RunResult {
    let result = compile_and_run_with_libraries(
        &format!("{HEADER}{body}"),
        libraries,
        &data(),
        CompileOptions::default(),
        options,
    );
    let mut diagnostics = result.diagnostics.iter();
    assert!(
        !diagnostics.any(pinewasm_compiler::Diagnostic::is_error),
        "{body}: {:?}",
        result.diagnostics
    );
    result
}

/// Run `body` and compare each plot with its hand-calculated values.
fn assert_plots(body: &str, libraries: &[(String, String)], expected: &[&str]) {
    let result = run_with(body, libraries, &RunOptions::default());
    assert!(
        result.runtime_errors.is_empty(),
        "{body}: {:?}",
        result.runtime_errors
    );
    let plots: Vec<String> = result
        .plots
        .iter()
        .map(|plot| serde_json::to_string(&plot.values).unwrap())
        .collect();
    assert_eq!(plots, expected, "{body}");
}

fn csil(body: &str) -> String {
    let result = compile(&format!("{HEADER}{body}"), CompileOptions::all());
    assert!(result.success, "{body}: {:?}", result.diagnostics);
    // Source positions differ between the two forms.
    let text = result.csil_text.unwrap();
    text.lines()
        .map(|line| line.split(" ; ").next().unwrap().trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_rejected(body: &str, code: &str) -> String {
    let result = compile(&format!("{HEADER}{body}"), CompileOptions::default());
    assert!(!result.success, "{body}");
    let mut errors = result.diagnostics.iter().filter(|d| d.is_error());
    let error = errors
        .find(|d| serde_json::to_value(d).unwrap()["code"] == code)
        .unwrap_or_else(|| panic!("{body}: no {code} in {:?}", result.diagnostics));
    serde_json::to_string(error).unwrap()
}

#[test]
fn every_accessor_is_a_method_of_its_object() {
    assert_plots(
        "r = fp.get_row_by_price(close)\n\
         plot(fp.buy_volume())\n\
         plot(fp.sell_volume())\n\
         plot(fp.total_volume())\n\
         plot(fp.delta())\n\
         plot(fp.poc().down_price())\n\
         plot(fp.vah().up_price())\n\
         plot(fp.val().down_price())\n\
         plot(fp.rows().size())\n\
         plot(r.buy_volume())\n\
         plot(r.sell_volume())\n\
         plot(r.total_volume())\n\
         plot(r.delta())\n\
         plot(r.up_price())\n\
         plot(r.down_price())\n\
         plot(r.has_buy_imbalance() ? 1 : 0)\n\
         plot(r.has_sell_imbalance() ? 1 : 0)\n",
        &[],
        &[
            "[15.0,18.0,21.0]",
            "[10.0,10.0,10.0]",
            "[25.0,28.0,31.0]",
            "[5.0,8.0,11.0]",
            "[11.0,11.0,11.0]",
            "[13.0,13.0,13.0]",
            "[10.0,10.0,10.0]",
            "[3.0,3.0,3.0]",
            "[1.0,11.0,6.0]",
            "[2.0,3.0,5.0]",
            "[3.0,14.0,11.0]",
            "[-1.0,8.0,1.0]",
            "[11.0,12.0,13.0]",
            "[10.0,11.0,12.0]",
            "[0.0,1.0,0.0]",
            "[1.0,0.0,1.0]",
        ],
    );
}

#[test]
fn a_method_on_a_variable_compiles_to_the_same_program_as_the_function() {
    for (namespace, member) in [
        ("footprint", "buy_volume"),
        ("footprint", "sell_volume"),
        ("footprint", "total_volume"),
        ("footprint", "delta"),
        ("footprint", "poc"),
        ("footprint", "vah"),
        ("footprint", "val"),
        ("footprint", "rows"),
        ("volume_row", "buy_volume"),
        ("volume_row", "sell_volume"),
        ("volume_row", "total_volume"),
        ("volume_row", "delta"),
        ("volume_row", "up_price"),
        ("volume_row", "down_price"),
        ("volume_row", "has_buy_imbalance"),
        ("volume_row", "has_sell_imbalance"),
    ] {
        let body = |call: &str| format!("x = footprint.poc(fp)\ny = {call}\nplot(close)\n");
        let receiver = if namespace == "footprint" { "fp" } else { "x" };
        assert_eq!(
            csil(&body(&format!("{receiver}.{member}()"))),
            csil(&body(&format!("{namespace}.{member}({receiver})"))),
            "{namespace}.{member}"
        );
    }
    for arguments in ["close", "price = close"] {
        let method = format!("y = fp.get_row_by_price({arguments})\nplot(na(y) ? 1 : 0)\n");
        let function = "y = footprint.get_row_by_price(fp, close)\nplot(na(y) ? 1 : 0)\n";
        assert_eq!(csil(&method), csil(function), "{arguments}");
    }
}

#[test]
fn the_receiver_can_be_any_expression() {
    // Calls, history, an object field, collections and a conditional value.
    assert_plots(
        "type Holder\n\
         \x20   footprint profile\n\
         \x20   volume_row level\n\
         holder = Holder.new(fp, fp.poc())\n\
         kept = array.from(fp)\n\
         levels = map.new<string, volume_row>()\n\
         levels.put(\"poc\", fp.poc())\n\
         highest() => fp.vah()\n\
         delta_of(footprint profile) => profile.delta()\n\
         plot(request.footprint(\"XYZ\").rows().last().buy_volume())\n\
         plot(na(fp[1]) ? na : (fp[1]).poc().buy_volume())\n\
         plot(fp.buy_volume()[1])\n\
         plot(holder.profile.buy_volume() + holder.level.sell_volume())\n\
         plot(kept.get(0).get_row_by_price(12.5).total_volume())\n\
         plot(levels.get(\"poc\").delta())\n\
         plot(highest().delta() + delta_of(fp))\n\
         plot((close > 11 ? fp.poc() : fp.val()).buy_volume())\n",
        &[],
        &[
            "[4.0,5.0,6.0]",
            "[null,10.0,11.0]",
            "[null,15.0,18.0]",
            "[18.0,21.0,24.0]",
            "[9.0,10.0,11.0]",
            "[7.0,8.0,9.0]",
            "[4.0,8.0,12.0]",
            "[1.0,11.0,12.0]",
        ],
    );
}

#[test]
fn rows_are_read_in_loops() {
    // Buy volume, the row number times the delta, and the first row from the
    // bottom whose upper price is over the close.
    assert_plots(
        "bought = 0.0\n\
         for r in fp.rows()\n\
         \x20   bought += r.buy_volume()\n\
         weighted = 0.0\n\
         for [i, r] in fp.rows()\n\
         \x20   weighted += i * r.delta()\n\
         n = 0\n\
         while n < fp.rows().size() and fp.rows().get(n).up_price() < close\n\
         \x20   n += 1\n\
         plot(bought)\n\
         plot(weighted)\n\
         plot(n)\n",
        &[],
        &["[15.0,18.0,21.0]", "[5.0,8.0,11.0]", "[0.0,1.0,2.0]"],
    );
}

#[test]
fn a_user_method_wins_over_the_accessor() {
    let library = "//@version=6\nlibrary(\"L\")\n\
                   export method delta(footprint x) => -7.0\n\
                   export method span(footprint x) => x.vah().up_price() - x.val().down_price()\n";
    let libraries = [("U/L/1".to_owned(), library.to_owned())];
    assert_plots(
        "import U/L/1 as l\n\
         method buy_volume(footprint x) => 99.0\n\
         method height(volume_row x) => x.up_price() - x.down_price()\n\
         plot(fp.buy_volume())\n\
         plot(footprint.buy_volume(fp))\n\
         plot(fp.poc().buy_volume())\n\
         plot(fp.poc().height())\n\
         plot(fp.delta())\n\
         plot(fp.span())\n",
        &libraries,
        &[
            "[99.0,99.0,99.0]",
            "[15.0,18.0,21.0]",
            "[10.0,11.0,12.0]",
            "[1.0,1.0,1.0]",
            "[-7.0,-7.0,-7.0]",
            "[3.0,3.0,3.0]",
        ],
    );
}

#[test]
fn a_user_method_with_other_parameters_leaves_the_accessor() {
    let library = "//@version=6\nlibrary(\"L\")\n\
                   export method poc(footprint x, float add) => x.poc().up_price() + add\n";
    let libraries = [("U/L/1".to_owned(), library.to_owned())];
    assert_plots(
        "import U/L/1 as l\n\
         method delta(footprint x, float scale) => x.delta() * scale\n\
         method delta(volume_row x, string unit) => 99.0\n\
         method get_row_by_price(footprint x, string at) => x.poc()\n\
         same(float x) => x\n\
         plot(fp.delta())\n\
         plot(fp.delta(2))\n\
         plot(fp.poc().delta())\n\
         plot(fp.poc(0.5))\n\
         plot(fp.get_row_by_price(close).delta())\n\
         plot(fp.get_row_by_price(price = same(close)).delta())\n\
         plot(fp.get_row_by_price(\"poc\").delta())\n",
        &libraries,
        &[
            "[5.0,8.0,11.0]",
            "[10.0,16.0,22.0]",
            "[7.0,8.0,9.0]",
            "[12.5,12.5,12.5]",
            "[-1.0,8.0,1.0]",
            "[-1.0,8.0,1.0]",
            "[7.0,8.0,9.0]",
        ],
    );
}

#[test]
fn a_guard_keeps_a_chain_from_reading_a_missing_object() {
    assert_plots(
        "footprint missing = na\n\
         outside = fp.get_row_by_price(500)\n\
         plot(na(missing) ? -1 : missing.poc().up_price())\n\
         plot(not na(missing) and missing.rows().get(0).delta() > 0 ? 1 : 0)\n\
         plot(na(outside) ? -1 : outside.delta())\n",
        &[],
        &["[-1.0,-1.0,-1.0]", "[0.0,0.0,0.0]", "[-1.0,-1.0,-1.0]"],
    );
    for body in [
        "footprint missing = na\nplot(missing.buy_volume())\n",
        "plot(fp.get_row_by_price(500).delta())\n",
    ] {
        let result = run_with(body, &[], &RunOptions::default());
        let errors = format!("{:?}", result.runtime_errors);
        assert!(errors.contains("NaFieldAccess"), "{body}: {errors}");
    }
}

#[test]
fn live_ticks_read_the_methods_like_the_functions() {
    let tick = |close: f64, is_bar_close: bool| Tick {
        bar_index: 2,
        open: 10.0,
        high: 13.0,
        low: 9.0,
        close,
        volume: 1.0,
        time: 172_800_000,
        trading_day: None,
        is_bar_close,
        time_now: None,
        standard_ohlc: None,
    };
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![tick(10.5, false), tick(12.5, false), tick(11.5, true)],
        }),
        realtime_trace: true,
        ..RunOptions::default()
    };
    let result = run_with("plot(fp.get_row_by_price(close).delta())\n", &[], &options);
    assert!(
        result.runtime_errors.is_empty(),
        "{:?}",
        result.runtime_errors
    );
    // The rows of bar 2 have the deltas 1, 9 and 1.
    assert_eq!(
        serde_json::to_string(&result.plots[0].values).unwrap(),
        "[-1.0,8.0,9.0]"
    );
}

#[test]
fn wrong_calls_name_the_accessor() {
    for (body, code, text) in [
        ("plot(fp.buy_volume(1))", "E0245", "footprint.buy_volume"),
        (
            "plot(fp.poc(id = fp).delta())",
            "E0228",
            "bound more than once",
        ),
        (
            "plot(fp.get_row_by_price().delta())",
            "E0245",
            "footprint.get_row_by_price",
        ),
        (
            "plot(fp.get_row_by_price(level = 1).delta())",
            "E0228",
            "no parameter named `level`",
        ),
        // Each object has only its own accessors.
        ("plot(fp.up_price())", "E0237", "type `footprint`"),
        ("plot(fp.poc().poc().delta())", "E0237", "type `volume_row`"),
        (
            "plot(fp.buy_volum())",
            "E0237",
            "did you mean `buy_volume`?",
        ),
        (
            "plot(fp.get_row_by_pric(1).delta())",
            "E0237",
            "did you mean `get_row_by_price`?",
        ),
        (
            "plot(fp.poc().up_prise())",
            "E0237",
            "did you mean `up_price`?",
        ),
        // The results are `series` values, as for the functions.
        ("simple float d = fp.delta()\nplot(d)", "E0226", "series"),
        ("plot(fp.poc() + 1.0)", "E0207", "volume_row"),
    ] {
        let error = assert_rejected(&format!("{body}\n"), code);
        assert!(error.contains(text), "{body}: {error}");
    }
    // A type of the script is not a footprint because of its method's name.
    assert_rejected(
        "type request\n    float a = 1\nx = request.new()\nplot(x.footprint(\"XYZ\").delta())\n",
        "E0237",
    );
}
