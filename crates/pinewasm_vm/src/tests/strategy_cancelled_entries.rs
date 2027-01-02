//! `strategy.cancel` and `strategy.cancel_all` free the place of a waiting
//! entry under the pyramiding limit at once, so the same script run can place
//! another entry with a limit or a stop price.
use super::{compile, floats, ohlc_data, run, run_strategy, run_strategy_full};
use crate::{IncrementalSession, RealtimeSim, RunOptions, Tick};

type Ohlc = (f64, f64, f64, f64);

const FLAT: Ohlc = (10.0, 10.0, 10.0, 10.0);
/// Reaches every buy limit from 5 up. The open is above all of them.
const DIP: Ohlc = (10.0, 10.0, 4.0, 6.0);
/// Reaches every sell limit and buy stop up to 16.
const SPIKE: Ohlc = (10.0, 16.0, 10.0, 14.0);

fn header(props: &str) -> String {
    format!("//@version=6\nstrategy(\"S\", initial_capital=10000{props})\n")
}

/// The signed size and the average price of the position after the run.
fn position(source: &str, bars: &[Ohlc]) -> (f64, f64) {
    let position = run_strategy(source, bars).position;
    (position.size, position.avg_price)
}

/// `flat` bars without a fill, then `last`.
fn then(flat: usize, last: Ohlc) -> Vec<Ohlc> {
    let mut bars = vec![FLAT; flat];
    bars.push(last);
    bars
}

#[test]
fn an_entry_that_is_cancelled_and_placed_again_on_every_bar_stays_in_the_book() {
    for pyramiding in 0..=3 {
        for cancel in ["strategy.cancel_all()", "strategy.cancel(\"L\")"] {
            for (entry, last, expected) in [
                ("strategy.long, limit=8", DIP, (1.0, 8.0)),
                ("strategy.short, limit=12", SPIKE, (-1.0, 12.0)),
                ("strategy.long, stop=12", SPIKE, (1.0, 12.0)),
                ("strategy.short, stop=8", DIP, (-1.0, 8.0)),
            ] {
                for placed in 1..=6 {
                    let source = format!(
                        "{}if bar_index < {placed}\n    {cancel}\n    \
                         strategy.entry(\"L\", {entry})\nplot(close)\n",
                        header(&format!(", pyramiding={pyramiding}"))
                    );
                    assert_eq!(
                        position(&source, &then(placed, last)),
                        expected,
                        "pyramiding {pyramiding}, {cancel}, {entry}, {placed} bars"
                    );
                }
            }
        }
    }
}

/// Another id can take the place too, and only the cancelled order gives its
/// place back.
#[test]
fn only_the_cancelled_order_gives_its_place_back() {
    // (pyramiding, the cancel, (size, average price))
    for (pyramiding, cancel, expected) in [
        // A waits with a limit of 5 and keeps the only place. B was dropped.
        (1, "strategy.cancel(\"B\")", (1.0, 5.0)),
        (1, "strategy.cancel(\"none\")", (1.0, 5.0)),
        // C (limit 9) takes the place of A.
        (1, "strategy.cancel(\"A\")", (1.0, 9.0)),
        (1, "strategy.cancel_all()", (1.0, 9.0)),
        // A (5) and B (7) wait and leave no place.
        (2, "strategy.cancel(\"none\")", (2.0, 6.0)),
        // One place: B and C, then A and C.
        (2, "strategy.cancel(\"A\")", (2.0, 8.0)),
        (2, "strategy.cancel(\"B\")", (2.0, 7.0)),
        (2, "strategy.cancel_all()", (1.0, 9.0)),
        (3, "strategy.cancel(\"A\")", (2.0, 8.0)),
        (3, "strategy.cancel(\"none\")", (3.0, 7.0)),
    ] {
        let source = format!(
            "{}if bar_index == 0\n    strategy.entry(\"A\", strategy.long, limit=5)\n\
             if bar_index == 1\n    strategy.entry(\"B\", strategy.long, limit=7)\n\
             if bar_index == 2\n    {cancel}\n    \
             strategy.entry(\"C\", strategy.long, limit=9)\nplot(close)\n",
            header(&format!(", pyramiding={pyramiding}"))
        );
        assert_eq!(
            position(&source, &then(3, DIP)),
            expected,
            "pyramiding {pyramiding}, {cancel}"
        );
    }
}

/// With a limit of two, two entries with one id can wait. One cancel removes
/// both and gives both places back.
#[test]
fn one_cancel_gives_back_the_places_of_all_entries_with_the_id() {
    let source = format!(
        "{}if bar_index <= 1\n    strategy.entry(\"L\", strategy.long, limit=5 + bar_index)\n\
         if bar_index == 2\n    strategy.cancel(\"L\")\n    \
         strategy.entry(\"L\", strategy.long, limit=9)\n\
         if bar_index == 3\n    strategy.entry(\"M\", strategy.long, limit=7)\nplot(close)\n",
        header(", pyramiding=2")
    );
    assert_eq!(position(&source, &then(4, DIP)), (2.0, 8.0));
}

/// An open trade keeps its place, whatever is cancelled.
#[test]
fn a_cancel_does_not_give_back_the_place_of_an_open_trade() {
    for (pyramiding, expected) in [(1, (1.0, 10.0)), (2, (2.0, 9.0)), (3, (2.0, 9.0))] {
        let source = format!(
            "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
             if bar_index >= 1 and bar_index < 5\n    strategy.cancel(\"L\")\n    \
             strategy.cancel_all()\n    \
             strategy.entry(\"L\", strategy.long, limit=8)\nplot(close)\n",
            header(&format!(", pyramiding={pyramiding}"))
        );
        assert_eq!(
            position(&source, &then(5, DIP)),
            expected,
            "pyramiding {pyramiding}"
        );
    }
}

/// An order that the run places and cancels itself never had a place, so its
/// cancel frees none. `X` below starts as a `strategy.order`, which takes no
/// place, and becomes an entry in the run that cancels it.
#[test]
fn an_order_placed_in_the_same_run_gives_back_no_place() {
    let source = format!(
        "{}if bar_index == 0\n    strategy.entry(\"A\", strategy.long, limit=5)\n    \
         strategy.order(\"X\", strategy.long, limit=6)\n\
         if bar_index == 1\n    strategy.entry(\"X\", strategy.long, limit=7)\n    \
         strategy.cancel(\"X\")\n    \
         strategy.entry(\"B\", strategy.long, limit=9)\nplot(close)\n",
        header(", pyramiding=1")
    );
    assert_eq!(position(&source, &then(2, DIP)), (1.0, 5.0));

    // Placed and cancelled over and over in one run: the last one stays.
    let source = format!(
        "{}if bar_index < 4\n    for i = 1 to 3\n        \
         strategy.cancel_all()\n        \
         strategy.entry(\"L\", strategy.long, limit=5 + i)\nplot(close)\n",
        header("")
    );
    assert_eq!(position(&source, &then(4, DIP)), (1.0, 8.0));
}

/// A waiting entry that the run changes first and cancels then still gives
/// its place back: a new price, the other direction, or a `strategy.order`
/// with the same id.
#[test]
fn a_changed_entry_gives_its_place_back_when_it_is_cancelled() {
    for change in [
        "strategy.entry(\"L\", strategy.long, limit=6)",
        "strategy.entry(\"L\", strategy.short, limit=15)",
        "strategy.order(\"L\", strategy.long, limit=6)",
    ] {
        for cancel in ["strategy.cancel(\"L\")", "strategy.cancel_all()"] {
            let source = format!(
                "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit=5)\n\
                 if bar_index == 1\n    {change}\n    {cancel}\n    \
                 strategy.entry(\"L\", strategy.long, limit=9)\nplot(close)\n",
                header("")
            );
            assert_eq!(
                position(&source, &then(2, DIP)),
                (1.0, 9.0),
                "{change}, {cancel}"
            );
        }
    }
}

/// Long and short entries have separate places. Cancelling one side leaves
/// the other side as it is.
#[test]
fn both_directions_get_their_own_places_back() {
    let source = |cancel: &str| {
        format!(
            "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit=5)\n    \
             strategy.entry(\"S\", strategy.short, limit=15)\n\
             if bar_index == 1\n    {cancel}\n    \
             strategy.entry(\"L2\", strategy.long, limit=8)\n    \
             strategy.entry(\"S2\", strategy.short, limit=12)\nplot(close)\n",
            header("")
        )
    };
    for (cancel, long, short) in [
        ("strategy.cancel(\"L\")", 8.0, 15.0),
        ("strategy.cancel(\"S\")", 5.0, 12.0),
        ("strategy.cancel_all()", 8.0, 12.0),
    ] {
        let source = source(cancel);
        assert_eq!(position(&source, &then(2, DIP)), (1.0, long), "{cancel}");
        assert_eq!(
            position(&source, &then(2, SPIKE)),
            (-1.0, short),
            "{cancel}"
        );
    }
}

/// A reversal that waits with a price is an entry in the other direction.
#[test]
fn a_waiting_reversal_can_be_cancelled_and_placed_again() {
    for placed in 1..=5 {
        let source = format!(
            "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long)\n\
             if bar_index >= 1 and bar_index <= {placed}\n    strategy.cancel(\"S\")\n    \
             strategy.entry(\"S\", strategy.short, limit=12)\nplot(close)\n",
            header("")
        );
        let strategy = run_strategy(&source, &then(placed + 1, SPIKE));
        assert_eq!(strategy.trades.len(), 1, "{placed}");
        assert_eq!(strategy.trades[0].pnl, 2.0, "{placed}");
        assert_eq!(
            (strategy.position.size, strategy.position.avg_price),
            (-1.0, 12.0),
            "{placed}"
        );
    }
}

/// The orders of one run still share the places that were free when it began:
/// both new entries are accepted after the cancel, and both can fill.
#[test]
fn entries_with_a_price_after_the_cancel_share_the_freed_place() {
    let source = format!(
        "{}if bar_index <= 2\n    strategy.cancel_all()\n    \
         strategy.entry(\"A\", strategy.long, limit=9)\n    \
         strategy.entry(\"B\", strategy.long, limit=7)\nplot(close)\n",
        header("")
    );
    assert_eq!(position(&source, &then(3, DIP)), (2.0, 8.0));
}

/// Market entries never used the count from the start of the run. They and
/// `strategy.order` give the same results as before.
#[test]
fn market_entries_and_basic_orders_after_a_cancel() {
    for (call, last, expected) in [
        ("strategy.entry(\"M\", strategy.long)", FLAT, (1.0, 10.0)),
        (
            "strategy.order(\"O\", strategy.long, limit=9)",
            DIP,
            (1.0, 9.0),
        ),
    ] {
        let source = format!(
            "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit=5)\n\
             if bar_index == 1\n    strategy.cancel(\"L\")\n    {call}\nplot(close)\n",
            header("")
        );
        assert_eq!(position(&source, &then(2, last)), expected, "{call}");
    }
    // A waiting `strategy.order` takes no place, so its cancel frees none.
    let source = format!(
        "{}if bar_index == 0\n    strategy.entry(\"L\", strategy.long, limit=5)\n    \
         strategy.order(\"O\", strategy.long, limit=6)\n\
         if bar_index == 1\n    strategy.cancel(\"O\")\n    \
         strategy.entry(\"M\", strategy.long, limit=9)\nplot(close)\n",
        header("")
    );
    assert_eq!(position(&source, &then(2, DIP)), (1.0, 5.0));
}

/// Both entries of an OCA group are cancelled and placed again on every bar.
/// A fill then removes the peer.
#[test]
fn entries_of_an_oca_group_can_be_placed_again_on_every_bar() {
    for placed in 1..=5 {
        let source = format!(
            "{}if bar_index < {placed}\n    strategy.cancel_all()\n    \
             strategy.entry(\"L\", strategy.long, stop=12, oca_name=\"g\", oca_type=strategy.oca.cancel)\n    \
             strategy.entry(\"S\", strategy.short, stop=8, oca_name=\"g\", oca_type=strategy.oca.cancel)\n\
             plot(close)\n",
            header("")
        );
        let bars = |last| {
            let mut bars = then(placed, last);
            bars.push(FLAT);
            bars
        };
        assert_eq!(position(&source, &bars(SPIKE)), (1.0, 12.0), "{placed}");
        assert_eq!(position(&source, &bars(DIP)), (-1.0, 8.0), "{placed}");
    }
}

/// The fill of `L` on bar 1 cancels its OCA peer `S`. The run of that bar finds
/// the short place free without a cancel call, and with one.
#[test]
fn an_oca_fill_frees_the_place_of_the_peer() {
    for cancel in ["", "strategy.cancel(\"S\")", "strategy.cancel_all()"] {
        let source = format!(
            "{}if bar_index == 0\n    \
             strategy.entry(\"L\", strategy.long, limit=8, oca_name=\"g\", oca_type=strategy.oca.cancel)\n    \
             strategy.entry(\"S\", strategy.short, limit=15, oca_name=\"g\", oca_type=strategy.oca.cancel)\n\
             if bar_index == 1\n    {cancel}\n    \
             strategy.entry(\"S2\", strategy.short, limit=12)\nplot(close)\n",
            header("")
        );
        assert_eq!(position(&source, &[FLAT, DIP]), (1.0, 8.0), "{cancel:?}");
        assert_eq!(
            position(&source, &[FLAT, DIP, SPIKE]),
            (-1.0, 12.0),
            "{cancel:?}"
        );
    }
}

/// Without a cancel, a place that is taken when a run begins stays taken for
/// the entries with a price of that run. The next run can use it. Market
/// entries use the count at the time of the call.
#[test]
fn a_place_that_is_freed_without_a_cancel_is_free_in_the_next_run() {
    let limit = "strategy.entry(\"B\", strategy.long, limit=8)";
    let market = "strategy.entry(\"B\", strategy.long)";
    let open = "strategy.entry(\"A\", strategy.long)";
    let waiting = "strategy.entry(\"A\", strategy.long, limit=5)";
    // (bar 0, bar 1, the entry B, position with B on bar 1, with B on bar 2)
    for (first, change, entry, same_run, next_run) in [
        (
            open,
            "strategy.close_all(immediately=true)",
            limit,
            None,
            (1.0, 8.0),
        ),
        (
            open,
            "strategy.close(\"A\", immediately=true)",
            limit,
            None,
            (1.0, 8.0),
        ),
        (
            open,
            "strategy.close_all(immediately=true)",
            market,
            Some((1.0, 10.0)),
            (1.0, 10.0),
        ),
        (
            waiting,
            "strategy.entry(\"A\", strategy.short, limit=20)",
            limit,
            None,
            (1.0, 8.0),
        ),
        (
            waiting,
            "strategy.order(\"A\", strategy.long, limit=6)",
            limit,
            Some((1.0, 6.0)),
            (2.0, 7.0),
        ),
    ] {
        let run = |bar: usize| {
            let source = format!(
                "{}if bar_index == 0\n    {first}\nif bar_index == 1\n    {change}\n\
                 if bar_index == {bar}\n    {entry}\nplot(close)\n",
                header("")
            );
            run_strategy(&source, &then(3, DIP)).position
        };
        let (same, next) = (run(1), run(2));
        // A flat position has no average price.
        assert_eq!(
            same.size,
            same_run.map_or(0.0, |(size, _)| size),
            "{change}, {entry}"
        );
        if let Some((_, avg_price)) = same_run {
            assert_eq!(same.avg_price, avg_price, "{change}, {entry}");
        }
        assert_eq!((next.size, next.avg_price), next_run, "{change}, {entry}");
    }
}

/// Several runs on one bar: each run cancels the order of the run before it.
#[test]
fn every_run_of_a_bar_can_cancel_and_place_the_entry() {
    for props in [
        ", calc_on_every_history_tick=true",
        ", calc_on_order_fills=true",
        ", calc_on_order_fills=true, calc_on_every_history_tick=true",
        ", process_orders_on_close=true",
    ] {
        for placed in 1..=6 {
            let source = format!(
                "{}if bar_index < {placed}\n    strategy.cancel(\"L\")\n    \
                 strategy.entry(\"L\", strategy.long, limit=8)\nplot(strategy.position_size)\n",
                header(props)
            );
            let outcome = run_strategy_full(&source, &then(placed, DIP));
            let strategy = outcome.strategy.expect("strategy");
            assert_eq!(
                (strategy.position.size, strategy.position.avg_price),
                (1.0, 8.0),
                "{props}, {placed} bars"
            );
        }
    }
}

/// The run that a fill starts on the same bar can move the waiting entry. The
/// base entry fills at the open of bar 1, 10. That run replaces the limit of
/// 5 by 9, and the low of the same bar reaches it.
#[test]
fn a_run_after_a_fill_can_move_the_waiting_entry() {
    let source = format!(
        "{}if bar_index == 0\n    strategy.entry(\"Base\", strategy.long)\n    \
         strategy.entry(\"L\", strategy.long, limit=5)\n\
         if bar_index == 1 and strategy.position_size == 1\n    strategy.cancel(\"L\")\n    \
         strategy.entry(\"L2\", strategy.long, limit=9)\nplot(close)\n",
        header(", pyramiding=2, calc_on_order_fills=true")
    );
    assert_eq!(
        position(&source, &[FLAT, (10.0, 10.0, 8.0, 9.5)]),
        (2.0, 9.5)
    );
}

/// `ohlc_data` has no times, so its bars are daily from 2020-01-01.
fn tick(bar_index: usize, price: f64, is_bar_close: bool) -> Tick {
    Tick {
        bar_index,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: 1.0,
        time: 1_577_836_800_000 + bar_index as i64 * 86_400_000,
        time_now: None,
        trading_day: None,
        is_bar_close,
        standard_ohlc: None,
    }
}

/// Each live tick runs the script again on the broker's current orders.
#[test]
fn live_ticks_can_cancel_and_place_the_entry() {
    let source = format!(
        "{}strategy.cancel_all()\nif strategy.position_size == 0\n    \
         strategy.entry(\"L\", strategy.long, limit=8)\nplot(strategy.position_size)\n",
        header("")
    );
    let program = compile(&source);
    for history in 1..=3 {
        let data = ohlc_data(&vec![FLAT; history]);
        for forming in 0..=4 {
            let mut ticks: Vec<Tick> = (0..forming).map(|_| tick(history, 10.0, false)).collect();
            ticks.push(tick(history, 7.0, false));
            ticks.push(tick(history, 9.0, true));
            let mut session =
                IncrementalSession::new(&program, &data, &RunOptions::default()).expect("session");
            for tick in &ticks {
                session.advance(std::slice::from_ref(tick));
            }
            let one_shot = run(
                &program,
                &data,
                &RunOptions {
                    realtime: Some(RealtimeSim { ticks }),
                    ..RunOptions::default()
                },
            );
            for outcome in [session.result(), one_shot] {
                assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
                let strategy = outcome.strategy.as_ref().expect("strategy");
                // The tick at 7 opens below the limit, so it fills there.
                assert_eq!(
                    (strategy.position.size, strategy.position.avg_price),
                    (1.0, 7.0),
                    "{history} bars, {forming} ticks"
                );
                assert_eq!(
                    floats(&outcome.plots[0].values).last(),
                    Some(&Some(1.0)),
                    "{history} bars, {forming} ticks"
                );
            }
        }
    }
}

/// A strategy that replaces a limit and a stop entry on every bar, checked
/// against a model that knows only the last bar's prices: while the position
/// is flat, exactly the two orders of the bar before wait.
#[test]
fn replaced_entries_trade_like_a_model_without_an_order_book() {
    let source = format!(
        "{}strategy.cancel_all()\nif strategy.position_size == 0\n    \
         strategy.entry(\"L\", strategy.long, limit=close - 3)\n    \
         strategy.entry(\"S\", strategy.short, limit=close + 3)\nelse\n    \
         strategy.close_all()\nplot(close)\n",
        header("")
    );
    let mut state = 7_u64;
    let mut below = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % n) as f64
    };
    let mut close = 1000.0;
    let bars: Vec<Ohlc> = (0..600)
        .map(|_| {
            let open = close;
            // One side of the bar only, so one bar reaches one of the orders.
            let reach = below(6);
            let up = below(2) == 1.0;
            let back = below(3).min(reach);
            close = if up {
                open + reach - back
            } else {
                open - reach + back
            };
            if up {
                (open, open + reach, open, close)
            } else {
                (open, open, open - reach, close)
            }
        })
        .collect();

    let mut expected = Vec::new();
    let mut open_trade: Option<(usize, f64, f64)> = None;
    for bar in 1..bars.len() {
        let placed = bars[bar - 1].3;
        let (open, high, low, _) = bars[bar];
        if let Some((entry_bar, price, sign)) = open_trade.take() {
            // The run of the entry bar closes the trade at this open.
            expected.push((entry_bar as u32, bar as u32, price, open, sign));
        } else if low <= placed - 3.0 {
            open_trade = Some((bar, placed - 3.0, 1.0));
        } else if high >= placed + 3.0 {
            open_trade = Some((bar, placed + 3.0, -1.0));
        }
    }
    assert!(expected.len() > 100, "{} trades", expected.len());
    let trades: Vec<_> = run_strategy(&source, &bars)
        .trades
        .iter()
        .map(|t| {
            let sign = if t.entry_id == "L" { 1.0 } else { -1.0 };
            (t.entry_bar, t.exit_bar, t.entry_price, t.exit_price, sign)
        })
        .collect();
    assert_eq!(trades, expected);
}
