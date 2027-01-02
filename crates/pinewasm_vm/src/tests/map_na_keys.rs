//! `na` is one key of a map, for every key type except `bool`. The Pine manual
//! allows it for enum keys: a map with a five-member enum key holds up to six
//! pairs. Expected values are worked out by hand.
use super::{compile, data_from_close, floats, tick, RealtimeSim};
use crate::{run, RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_csil::CsilInstr;

/// Each key type, with one key that is not `na`.
const KEYS: [(&str, &str); 5] = [
    ("Signal", "Signal.b"),
    ("int", "0"),
    ("float", "0.0"),
    ("string", "\"x\""),
    ("color", "color.red"),
];

fn outcome(body: &str, bars: usize, options: &RunOptions) -> RunOutcome {
    let source =
        format!("//@version=6\nindicator(\"M\")\nenum Signal\n    a\n    b\n    c\n{body}");
    run(
        &compile(&source),
        &data_from_close(&vec![1.0; bars]),
        options,
    )
}

/// Every plot of `body`, one row of bars each.
fn plots(body: &str, bars: usize) -> Vec<Vec<Option<f64>>> {
    let outcome = outcome(body, bars, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
    let plots = outcome.plots.iter();
    plots.map(|plot| floats(&plot.values)).collect()
}

/// The first bar of each plot of `body` as whole numbers; `na` is -1.
fn first(body: &str) -> Vec<i64> {
    let rows = plots(body, 1);
    let bars = rows.iter().map(|row| row[0].map_or(-1, |x| x as i64));
    bars.collect()
}

#[test]
fn an_na_enum_key_counts_as_a_pair_of_its_own() {
    // The key is `na` on bar 3 only, so the map holds one pair and then two.
    // Bars 0, 1, 2, 4 and 5 count under `Signal.a`: 5. Bar 3 counts under `na`.
    let body = "var m = map.new<Signal, int>()\n\
                Signal s = bar_index == 3 ? na : Signal.a\n\
                m.put(s, nz(m.get(s)) + 1)\n\
                plot(m.size())\n\
                plot(m.get(Signal.a))\n\
                plot(m.get(na))\n";
    let rows = plots(body, 6);
    assert_eq!(rows[0], [1.0, 1.0, 1.0, 2.0, 2.0, 2.0].map(Some));
    assert_eq!(rows[1], [1.0, 2.0, 3.0, 3.0, 4.0, 5.0].map(Some));
    assert_eq!(rows[2], [None, None, None, Some(1.0), Some(1.0), Some(1.0)]);
}

#[test]
fn an_na_key_is_found_replaced_and_removed_like_any_key() {
    for (ty, other) in KEYS {
        let body = format!(
            "m = map.new<{ty}, int>()\n\
             {ty} k = na\n\
             plot(m.contains(k) ? 1 : 0)\n\
             plot(m.get(k))\n\
             plot(m.remove(k))\n\
             plot(m.put(k, 3))\n\
             plot(m.put({other}, 4))\n\
             plot(m.put(key = k, value = 7))\n\
             plot(map.size(m))\n\
             plot(map.get(m, k))\n\
             plot(map.contains(m, na) ? 1 : 0)\n\
             plot(m.get({other}))\n\
             plot(map.remove(m, k))\n\
             plot(m.contains(k) ? 1 : 0)\n\
             plot(m.size())\n\
             plot(k == k ? 1 : 0)\n"
        );
        // Absent first (0, na, na). `put` returns na, na and then the replaced
        // 3. The map holds two pairs, `na` holding 7 and the other key 4. After
        // `remove` returns 7, `na` is gone and one pair is left. The script's
        // own `==` still never finds `na` equal to `na`. A string that is
        // declared with `na` holds an empty string, which equals itself.
        let equals_itself = i64::from(ty == "string");
        assert_eq!(
            first(&body),
            [0, -1, -1, -1, -1, 3, 2, 7, 1, 4, 7, 0, 1, equals_itself],
            "{ty}"
        );
    }
}

#[test]
fn an_na_key_keeps_its_place_in_keys_loops_copies_and_merges() {
    for (ty, other) in KEYS {
        let body = format!(
            "m = map.new<{ty}, int>()\n\
             m.put({other}, 4)\n\
             m.put(na, 3)\n\
             c = m.copy()\n\
             m.put(na, 7)\n\
             plot(na(m.keys().get(0)) ? 1 : 0)\n\
             plot(na(m.keys().get(1)) ? 1 : 0)\n\
             plot(m.values().get(1))\n\
             plot(c.get(na))\n\
             int seen = 0\n\
             for [k, v] in m\n    \
                 seen := seen * 100 + (na(k) ? 10 : 0) + v\n\
             plot(seen)\n\
             int live = 0\n\
             for k in m.keys()\n    \
                 live := live * 100 + m.get(k)\n\
             plot(live)\n\
             d = map.new<{ty}, int>()\n\
             d.put(na, 1)\n\
             d.put_all(m)\n\
             d.put_all(m)\n\
             plot(d.size())\n\
             plot(d.get(na))\n\
             plot(na(d.keys().get(0)) ? 1 : 0)\n\
             m.clear()\n\
             plot(m.contains(na) ? 1 : 0)\n"
        );
        // `na` is the second key of `m`, and the later `put` keeps it there.
        // The copy keeps 3. The loops read 4 and then 7 (17 with the `na`
        // mark). `d` keeps its own first `na` key, takes 7 for it and gains
        // the other key once.
        assert_eq!(first(&body), [0, 1, 7, 3, 417, 407, 2, 7, 1, 0], "{ty}");
    }
}

#[test]
fn a_map_loop_that_writes_values_reads_the_na_key_from_its_snapshot() {
    // The body writes the `na` key while the loop walks the map. The values
    // come from the snapshot (1, 2), and the map ends with 20 under `na`.
    let body = "m = map.new<string, int>()\n\
                m.put(\"x\", 1)\n\
                m.put(na, 2)\n\
                int total = 0\n\
                for [k, v] in m\n    \
                    m.put(k, v * 10)\n    \
                    total := total * 10 + v\n\
                plot(total)\n\
                plot(m.get(na))\n";
    assert_eq!(first(body), [12, 20]);
}

#[test]
fn an_empty_string_and_na_are_the_same_key() {
    // The first and the second key of one pair, in every order: `na` itself, a
    // variable declared with `na` and its cast to a string (both an empty
    // string) and a literal empty string. A blank is another key.
    let keys = ["na", "missing", "string(na)", "\"\""];
    for first_key in keys {
        for second_key in keys {
            let body = format!(
                "string missing = na\n\
                 m = map.new<string, int>()\n\
                 plot(m.put({first_key}, 5))\n\
                 plot(m.get({second_key}))\n\
                 plot(m.contains({second_key}) ? 1 : 0)\n\
                 m.put(\" \", 9)\n\
                 plot(m.put({second_key}, 6))\n\
                 plot(m.size())\n\
                 plot(m.get({first_key}))\n\
                 d = map.new<string, int>()\n\
                 d.put({second_key}, 1)\n\
                 d.put_all(m)\n\
                 plot(d.size() * 10 + d.get({second_key}))\n\
                 plot(m.remove({second_key}))\n\
                 plot(m.contains({first_key}) ? 1 : 0)\n\
                 plot(m.size())\n"
            );
            assert_eq!(
                first(&body),
                [-1, 5, 1, 5, 2, 6, 26, 6, 0, 1],
                "{first_key} then {second_key}"
            );
        }
    }
}

#[test]
fn the_missing_string_key_reads_back_as_first_stored() {
    // A later `put` replaces the value, not the key. An empty string equals an
    // empty string; `na` equals nothing.
    let body = "string missing = bar_index == 0 ? na : \"x\"\n\
                a = map.new<string, int>()\n\
                a.put(\"\", 1)\n\
                a.put(missing, 2)\n\
                b = map.new<string, int>()\n\
                b.put(missing, 1)\n\
                b.put(\"\", 2)\n\
                plot(a.keys().get(0) == \"\" ? 1 : 0)\n\
                plot(b.keys().get(0) == \"\" ? 1 : 0)\n\
                plot(na(a.keys().get(0)) and na(b.keys().get(0)) ? 1 : 0)\n\
                plot(a.size() * 10 + b.size())\n";
    assert_eq!(first(body), [1, 0, 1, 11]);
}

#[test]
fn an_enum_member_with_an_empty_title_is_not_the_na_key() {
    let source = "//@version=6\nindicator(\"M\")\nenum Signal\n    a = \"\"\n    b\n\
                  m = map.new<Signal, int>()\n\
                  m.put(Signal.a, 1)\n\
                  m.put(na, 2)\n\
                  plot(m.size())\n\
                  plot(m.get(Signal.a))\n\
                  plot(m.get(na))\n";
    let outcome = run(
        &compile(source),
        &data_from_close(&[1.0]),
        &RunOptions::default(),
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let rows = outcome.plots.iter().map(|plot| floats(&plot.values)[0]);
    assert_eq!(rows.collect::<Vec<_>>(), [2.0, 1.0, 2.0].map(Some));
}

#[test]
fn every_missing_number_is_the_same_key() {
    // Three different ways to get no number: one pair, last value 3. Zero is
    // another key.
    let body = "m = map.new<float, int>()\n\
                m.put(math.log(-1), 1)\n\
                m.put(close[1], 2)\n\
                m.put(1.0 / 0.0, 3)\n\
                m.put(0.0, 4)\n\
                plot(m.size())\n\
                plot(m.get(na))\n\
                plot(m.get(0.0))\n";
    assert_eq!(first(body), [2, 3, 4]);
}

#[test]
fn a_live_tick_rolls_back_a_pair_under_na() {
    // The key is `na` while the close is above 100. Bar 3 has such a tick and
    // then closes at 1, so its `na` pair must be gone again and `Signal.a`
    // counts bars 0 to 3. Bar 4 has two such ticks but counts once.
    let body = "var m = map.new<Signal, int>()\n\
                Signal s = close > 100 ? na : Signal.a\n\
                m.put(s, nz(m.get(s)) + 1)\n\
                plot(m.get(Signal.a))\n\
                plot(m.get(na))\n\
                plot(m.size())\n";
    let options = RunOptions {
        realtime: Some(RealtimeSim {
            ticks: vec![
                tick(3, 500.0, false),
                tick(3, 1.0, true),
                tick(4, 500.0, false),
                tick(4, 500.0, true),
            ],
        }),
        ..RunOptions::default()
    };
    let outcome = outcome(body, 3, &options);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let rows = outcome.plots.iter().map(|plot| floats(&plot.values));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            [1.0, 2.0, 3.0, 4.0, 4.0].map(Some).to_vec(),
            vec![None, None, None, None, Some(1.0)],
            [1.0, 1.0, 1.0, 1.0, 2.0].map(Some).to_vec(),
        ]
    );
}

#[test]
fn a_missing_bool_key_still_stops_the_run() {
    // A Pine bool has no `na`. A bool read from an absent key is still
    // missing at run time, and a map does not guess which key was meant.
    for call in ["m.put(b, 1)", "m.get(b)", "m.contains(b)", "m.remove(b)"] {
        let body = format!(
            "flags = map.new<string, bool>()\n\
             b = flags.get(\"absent\")\n\
             m = map.new<bool, int>()\n\
             {call}\n\
             plot(m.size())\n"
        );
        let outcome = outcome(&body, 1, &RunOptions::default());
        assert_eq!(outcome.errors.len(), 1, "{call}: {:?}", outcome.errors);
        assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::TypeMismatch);
        assert_eq!(
            outcome.errors[0].message,
            "a `bool` map key must not be `na`"
        );
    }
}

#[test]
fn an_na_bool_key_of_a_program_built_by_hand_stops_the_run() {
    for call in [
        "m.put(true, 1)",
        "m.get(true)",
        "m.contains(true)",
        "m.remove(true)",
    ] {
        let mut program = compile(&format!(
            "//@version=6\nindicator(\"M\")\nm = map.new<bool, int>()\n{call}\nplot(m.size())\n"
        ));
        let main = &mut program.functions[0];
        main.budget_reference = None;
        let key = main
            .code
            .iter()
            .position(|instr| *instr == CsilInstr::PushBool(true))
            .expect("the key");
        main.code[key] = CsilInstr::PushNa;
        let outcome = run(&program, &data_from_close(&[1.0]), &RunOptions::default());
        assert_eq!(outcome.errors.len(), 1, "{call}: {:?}", outcome.errors);
        assert_eq!(outcome.errors[0].kind, RuntimeErrorKind::TypeMismatch);
        assert_eq!(
            outcome.errors[0].message,
            "a `bool` map key must not be `na`"
        );
    }
}
