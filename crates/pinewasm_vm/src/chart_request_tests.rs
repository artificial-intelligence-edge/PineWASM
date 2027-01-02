use super::{chart_request_json, MarketData, RunOptions, StandardOhlc, Tick};
use serde_json::{json, Value};

fn feed() -> MarketData {
    MarketData {
        open: vec![1.0],
        high: vec![1.0],
        low: vec![1.0],
        close: vec![1.0],
        volume: vec![1.0],
        ..MarketData::default()
    }
}

#[test]
fn chart_primary_samples_round_trip_non_finite_values_and_signed_zero() {
    let samples = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0, 0.0, 1.25];
    let data = MarketData {
        open: samples.clone(),
        high: samples.clone(),
        low: samples.clone(),
        close: samples.clone(),
        volume: samples.clone(),
        ..MarketData::default()
    };
    let request: Value =
        serde_json::from_str(&chart_request_json(&data, &RunOptions::default(), 6)).unwrap();
    let decoded: MarketData = serde_json::from_value(request["data"].clone()).unwrap();
    decoded.validate().unwrap();
    for lane in [
        decoded.open,
        decoded.high,
        decoded.low,
        decoded.close,
        decoded.volume,
    ] {
        for (actual, expected) in lane.into_iter().zip(&samples) {
            if expected.is_nan() {
                assert!(actual.is_nan());
            } else {
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
        }
    }
}

#[test]
fn chart_primary_samples_reject_other_tokens_and_missing_lanes() {
    let data = serde_json::to_value(feed()).unwrap();
    for name in ["open", "high", "low", "close", "volume"] {
        for invalid in [
            json!("NaN"),
            json!("inf"),
            json!("1"),
            json!(true),
            json!({}),
            json!([]),
        ] {
            let mut changed = data.clone();
            changed[name][0] = invalid;
            assert!(
                serde_json::from_value::<MarketData>(changed).is_err(),
                "{name}"
            );
        }
        let mut missing = data.clone();
        missing.as_object_mut().unwrap().remove(name);
        assert!(
            serde_json::from_value::<MarketData>(missing).is_err(),
            "{name}"
        );
    }
}

#[test]
fn chart_primary_samples_do_not_relax_auxiliary_lane_decoding() {
    for invalid in [Value::Null, json!("Infinity"), json!("-Infinity")] {
        let mut data = serde_json::to_value(feed()).unwrap();
        data["bid"] = json!([invalid]);
        assert!(serde_json::from_value::<MarketData>(data).is_err());
    }
}

#[test]
fn random_seed_round_trips_in_the_chart_request() {
    let sent = |options: &RunOptions| -> Value {
        let request: Value =
            serde_json::from_str(&chart_request_json(&feed(), options, 1)).unwrap();
        request["runOptions"].clone()
    };
    // Without a seed the options have the JSON form they always had.
    let default = RunOptions::default();
    let mut options = sent(&default);
    assert!(options.get("randomSeed").is_none(), "{options}");
    let read = |options: &Value| serde_json::from_value::<RunOptions>(options.clone());
    assert_eq!(read(&options).unwrap(), default);
    options["randomSeed"] = Value::Null;
    assert_eq!(read(&options).unwrap(), default);

    for seed in [i64::MIN, -1, 0, 9_007_199_254_740_993, i64::MAX] {
        let chosen = RunOptions {
            random_seed: Some(seed),
            ..RunOptions::default()
        };
        let options = sent(&chosen);
        assert_eq!(options["randomSeed"], json!(seed));
        assert_eq!(read(&options).unwrap(), chosen);
    }
    for invalid in [
        json!(1.5),
        json!(9_223_372_036_854_775_808_u64),
        json!("7"),
        json!(true),
        json!([7]),
        json!({}),
    ] {
        options["randomSeed"] = invalid.clone();
        assert!(read(&options).is_err(), "{invalid}");
    }
}

#[test]
fn time_now_round_trips_in_json() {
    let sent = |options: &RunOptions| -> Value {
        let request: Value =
            serde_json::from_str(&chart_request_json(&feed(), options, 1)).unwrap();
        request["runOptions"].clone()
    };
    let read_options = |options: &Value| serde_json::from_value::<RunOptions>(options.clone());
    let read_tick = |tick: &Value| serde_json::from_value::<Tick>(tick.clone());
    // A tick as an app stored it before ticks could carry a clock.
    let stored = json!({
        "barIndex": 1, "open": 1.0, "high": 1.0, "low": 1.0, "close": 1.0, "volume": 1.0,
        "time": 1_577_923_200_000_i64, "tradingDay": null, "isBarClose": false,
    });
    let default = RunOptions::default();
    let mut options = sent(&default);
    let mut tick = stored.clone();
    let plain = read_tick(&stored).unwrap();
    assert_eq!(plain.time_now, None);
    // Without a clock both keep the JSON form they always had.
    assert!(options.get("timeNow").is_none(), "{options}");
    assert_eq!(serde_json::to_value(&plain).unwrap(), stored);
    options["timeNow"] = Value::Null;
    tick["timeNow"] = Value::Null;
    assert_eq!(read_options(&options).unwrap(), default);
    assert_eq!(read_tick(&tick).unwrap(), plain);

    for clock in [i64::MIN, -1, 0, 9_007_199_254_740_993, i64::MAX] {
        let time_now = Some(clock);
        let chosen = RunOptions {
            time_now,
            ..RunOptions::default()
        };
        let options = sent(&chosen);
        assert_eq!(options["timeNow"], json!(clock));
        assert_eq!(read_options(&options).unwrap(), chosen);
        let clocked = Tick {
            time_now,
            ..plain.clone()
        };
        let tick = serde_json::to_value(&clocked).unwrap();
        assert_eq!(tick["timeNow"], json!(clock));
        assert_eq!(read_tick(&tick).unwrap(), clocked);
    }
    for invalid in [
        json!(1.5),
        json!(9_223_372_036_854_775_808_u64),
        json!("7"),
        json!(true),
        json!([7]),
        json!({}),
    ] {
        options["timeNow"] = invalid.clone();
        tick["timeNow"] = invalid.clone();
        assert!(read_options(&options).is_err(), "{invalid}");
        assert!(read_tick(&tick).is_err(), "{invalid}");
    }
}

#[test]
fn chart_standard_prices_keep_missing_and_infinite_values() {
    let lane = |sample: f64| vec![1.5, sample];
    let mut data = MarketData {
        open: vec![1.0, 1.0],
        high: vec![1.0, 1.0],
        low: vec![1.0, 1.0],
        close: vec![1.0, f64::NAN],
        volume: vec![1.0, 1.0],
        standard_ohlc: Some(StandardOhlc {
            open: lane(f64::NAN),
            high: lane(f64::NAN),
            low: lane(-0.0),
            close: lane(2.25),
        }),
        ..MarketData::default()
    };
    let round_trip = |data: &MarketData| -> MarketData {
        let request: Value =
            serde_json::from_str(&chart_request_json(data, &RunOptions::default(), 2)).unwrap();
        serde_json::from_value(request["data"].clone()).unwrap()
    };
    let decoded = round_trip(&data);
    decoded.validate().unwrap();
    let actual = decoded.standard_ohlc.unwrap();
    assert!(actual.open[1].is_nan() && actual.high[1].is_nan());
    assert_eq!(actual.low[1].to_bits(), (-0.0_f64).to_bits());
    assert_eq!(actual.close, [1.5, 2.25]);

    // An infinite price must not become a missing one: the interpreter
    // refuses it, so the linked module has to refuse it too.
    for sample in [f64::INFINITY, f64::NEG_INFINITY] {
        data.standard_ohlc.as_mut().unwrap().high[1] = sample;
        let decoded = round_trip(&data);
        assert_eq!(decoded.standard_ohlc.as_ref().unwrap().high[1], sample);
        assert!(decoded.validate().is_err());
    }
}
