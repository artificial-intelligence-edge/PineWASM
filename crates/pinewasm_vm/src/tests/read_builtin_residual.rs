//! The residual paths of `Vm::read_builtin` and `Vm::strategy_value` that
//! no script reaches: the OHLC loads that precede every non-feed series (a
//! short market lane panics there, before any series logic), and the
//! `strategy_value` fallback arm for a series that is not a `strategy.*`
//! getter (its caller guards on `is_strategy()`).
//!
//! The feed-series arm of the residual match in `read_builtin`
//! (`unreachable!("feed series are read by vm_ops::feed_series_read")`) is
//! dead code: every feed series returns from the feed dispatch above it. Its
//! coverage counter is an expression (the count entering the OHLC loads
//! minus the other arms), so it only counts the reads that panic in those
//! loads, which `short_lane_panics_before_any_series_logic` pins.

use super::{compile, data_from_close};
use crate::{broker, RunOptions, Vm};
use pinewasm_hir::BuiltinSeries;
use pinewasm_mir::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Whether `s` is a `strategy.*` broker getter. An exhaustive match with no
/// wildcard, so a new `BuiltinSeries` variant does not compile until it is
/// classified here.
fn is_strategy_getter(s: BuiltinSeries) -> bool {
    match s {
        BuiltinSeries::StrategyPositionSize
        | BuiltinSeries::StrategyPositionAvgPrice
        | BuiltinSeries::StrategyOpenProfit
        | BuiltinSeries::StrategyNetProfit
        | BuiltinSeries::StrategyGrossProfit
        | BuiltinSeries::StrategyGrossLoss
        | BuiltinSeries::StrategyEquity
        | BuiltinSeries::StrategyInitialCapital
        | BuiltinSeries::StrategyWinTrades
        | BuiltinSeries::StrategyLossTrades
        | BuiltinSeries::StrategyEvenTrades
        | BuiltinSeries::StrategyClosedTrades
        | BuiltinSeries::StrategyOpenTrades
        | BuiltinSeries::StrategyMaxDrawdown
        | BuiltinSeries::StrategyMaxRunup
        | BuiltinSeries::StrategyAvgTrade
        | BuiltinSeries::StrategyAvgWinningTrade
        | BuiltinSeries::StrategyAvgLosingTrade
        | BuiltinSeries::StrategyMaxContractsHeldAll
        | BuiltinSeries::StrategyMaxContractsHeldLong
        | BuiltinSeries::StrategyMaxContractsHeldShort
        | BuiltinSeries::StrategyAccountCurrency
        | BuiltinSeries::StrategyAvgLosingTradePercent
        | BuiltinSeries::StrategyAvgTradePercent
        | BuiltinSeries::StrategyAvgWinningTradePercent
        | BuiltinSeries::StrategyClosedTradesFirstIndex
        | BuiltinSeries::StrategyGrossLossPercent
        | BuiltinSeries::StrategyGrossProfitPercent
        | BuiltinSeries::StrategyMarginLiquidationPrice
        | BuiltinSeries::StrategyMaxDrawdownPercent
        | BuiltinSeries::StrategyMaxRunupPercent
        | BuiltinSeries::StrategyNetProfitPercent
        | BuiltinSeries::StrategyOpenProfitPercent
        | BuiltinSeries::StrategyOpenTradesCapitalHeld
        | BuiltinSeries::StrategyPositionEntryName => true,
        BuiltinSeries::Open
        | BuiltinSeries::High
        | BuiltinSeries::Low
        | BuiltinSeries::Close
        | BuiltinSeries::Volume
        | BuiltinSeries::BarIndex
        | BuiltinSeries::Hl2
        | BuiltinSeries::Hlc3
        | BuiltinSeries::Ohlc4
        | BuiltinSeries::Hlcc4
        | BuiltinSeries::Time
        | BuiltinSeries::TimeClose
        | BuiltinSeries::Timenow
        | BuiltinSeries::LastBarIndex
        | BuiltinSeries::LastBarTime
        | BuiltinSeries::DayOfWeek
        | BuiltinSeries::DayOfMonth
        | BuiltinSeries::Month
        | BuiltinSeries::Year
        | BuiltinSeries::Hour
        | BuiltinSeries::Minute
        | BuiltinSeries::Second
        | BuiltinSeries::WeekOfYear
        | BuiltinSeries::BarstateIsfirst
        | BuiltinSeries::BarstateIslast
        | BuiltinSeries::BarstateIshistory
        | BuiltinSeries::BarstateIsrealtime
        | BuiltinSeries::BarstateIsconfirmed
        | BuiltinSeries::BarstateIsnew
        | BuiltinSeries::BarstateIslastconfirmedhistory
        | BuiltinSeries::TimeframePeriod
        | BuiltinSeries::TimeframeMultiplier
        | BuiltinSeries::TimeframeMainPeriod
        | BuiltinSeries::TimeframeIsdwm
        | BuiltinSeries::TimeframeIsdaily
        | BuiltinSeries::TimeframeIsweekly
        | BuiltinSeries::TimeframeIsmonthly
        | BuiltinSeries::TimeframeIsintraday
        | BuiltinSeries::TimeframeIsminutes
        | BuiltinSeries::TimeframeIsseconds
        | BuiltinSeries::TimeframeIsticks
        | BuiltinSeries::SyminfoTicker
        | BuiltinSeries::SyminfoTickerid
        | BuiltinSeries::SyminfoBasecurrency
        | BuiltinSeries::SyminfoCurrency
        | BuiltinSeries::SyminfoDescription
        | BuiltinSeries::SyminfoCountry
        | BuiltinSeries::SyminfoIndustry
        | BuiltinSeries::SyminfoSector
        | BuiltinSeries::SyminfoType
        | BuiltinSeries::SyminfoRoot
        | BuiltinSeries::SyminfoPrefix
        | BuiltinSeries::SyminfoSession
        | BuiltinSeries::SyminfoTimezone
        | BuiltinSeries::SyminfoVolumetype
        | BuiltinSeries::SyminfoMainTickerid
        | BuiltinSeries::SyminfoMintick
        | BuiltinSeries::SyminfoMinmove
        | BuiltinSeries::SyminfoPricescale
        | BuiltinSeries::SyminfoPointvalue
        | BuiltinSeries::SyminfoMincontract
        | BuiltinSeries::SessionIsfirstbar
        | BuiltinSeries::SessionIsfirstbarRegular
        | BuiltinSeries::SessionIslastbar
        | BuiltinSeries::SessionIslastbarRegular
        | BuiltinSeries::SessionIsmarket
        | BuiltinSeries::SessionIspremarket
        | BuiltinSeries::SessionIspostmarket
        | BuiltinSeries::TimeTradingday
        | BuiltinSeries::Bid
        | BuiltinSeries::Ask
        | BuiltinSeries::SyminfoExpirationDate
        | BuiltinSeries::SyminfoEmployees
        | BuiltinSeries::SyminfoShareholders
        | BuiltinSeries::SyminfoSharesOutstandingFloat
        | BuiltinSeries::SyminfoSharesOutstandingTotal
        | BuiltinSeries::SyminfoRecommendationsBuy
        | BuiltinSeries::SyminfoRecommendationsBuyStrong
        | BuiltinSeries::SyminfoRecommendationsDate
        | BuiltinSeries::SyminfoRecommendationsHold
        | BuiltinSeries::SyminfoRecommendationsSell
        | BuiltinSeries::SyminfoRecommendationsSellStrong
        | BuiltinSeries::SyminfoRecommendationsTotal
        | BuiltinSeries::SyminfoTargetPriceAverage
        | BuiltinSeries::SyminfoTargetPriceDate
        | BuiltinSeries::SyminfoTargetPriceEstimates
        | BuiltinSeries::SyminfoTargetPriceHigh
        | BuiltinSeries::SyminfoTargetPriceLow
        | BuiltinSeries::SyminfoTargetPriceMedian
        | BuiltinSeries::ChartLeftVisibleBarTime
        | BuiltinSeries::ChartRightVisibleBarTime
        | BuiltinSeries::DividendsFutureAmount
        | BuiltinSeries::DividendsFutureExDate
        | BuiltinSeries::DividendsFuturePayDate
        | BuiltinSeries::EarningsFutureEps
        | BuiltinSeries::EarningsFuturePeriodEndTime
        | BuiltinSeries::EarningsFutureRevenue
        | BuiltinSeries::EarningsFutureTime
        | BuiltinSeries::SyminfoIsin
        | BuiltinSeries::SyminfoCurrentContract
        | BuiltinSeries::SyminfoCftcCode => false,
    }
}

/// The series `read_builtin` answers before its OHLC loads: `close`
/// (`close_value`) and the feed series (`feed_series_read`), as listed in the
/// residual match's feed arm.
const EARLY: [BuiltinSeries; 16] = [
    BuiltinSeries::Close,
    BuiltinSeries::Open,
    BuiltinSeries::High,
    BuiltinSeries::Low,
    BuiltinSeries::Volume,
    BuiltinSeries::Hl2,
    BuiltinSeries::Hlc3,
    BuiltinSeries::Ohlc4,
    BuiltinSeries::Hlcc4,
    BuiltinSeries::BarIndex,
    BuiltinSeries::Time,
    BuiltinSeries::LastBarTime,
    BuiltinSeries::LastBarIndex,
    BuiltinSeries::BarstateIsfirst,
    BuiltinSeries::Bid,
    BuiltinSeries::Ask,
];

/// A snapshot whose every field holds a finite, non-`na` value, so any
/// getter that read it would return something other than `Value::Na`.
fn full_snapshot() -> broker::StrategySnapshot {
    broker::StrategySnapshot {
        position_size: 3.0,
        position_avg_price: 101.5,
        open_profit: 7.25,
        net_profit: 42.0,
        gross_profit: 60.0,
        gross_loss: 18.0,
        equity: 10_042.0,
        initial_capital: 10_000.0,
        win_trades: 4,
        loss_trades: 2,
        even_trades: 1,
        closed_trades: 7,
        open_trades: 1,
        max_drawdown: 12.0,
        max_runup: 50.0,
        avg_trade: 6.0,
        avg_winning_trade: 15.0,
        avg_losing_trade: 9.0,
        max_contracts_held: 3.0,
        max_contracts_held_long: 3.0,
        max_contracts_held_short: 1.0,
        account_currency: "USD".into(),
        avg_losing_trade_percent: 0.09,
        avg_trade_percent: 0.06,
        avg_winning_trade_percent: 0.15,
        closed_trades_first_index: 0,
        gross_loss_percent: 0.18,
        gross_profit_percent: 0.6,
        margin_liquidation_price: 50.0,
        max_drawdown_percent: 0.12,
        max_runup_percent: 0.5,
        net_profit_percent: 0.42,
        open_profit_percent: 0.0725,
        open_trades_capital_held: 304.5,
        position_entry_name: Some("L".into()),
    }
}

/// The registry and `is_strategy()` agree with the enumeration above: 35
/// `strategy.*` getters among 136 series.
#[test]
fn strategy_classification_matches_the_registry() {
    assert_eq!(BuiltinSeries::ALL.len(), 136);
    let mut strategy = 0usize;
    for s in BuiltinSeries::ALL {
        assert_eq!(s.is_strategy(), is_strategy_getter(s), "{s:?}");
        strategy += usize::from(is_strategy_getter(s));
    }
    assert_eq!(strategy, 35);
}

/// `strategy_value` on every series that is not a `strategy.*` getter is
/// `na`, even on a snapshot with every field set; the two text getters read
/// the snapshot's strings.
#[test]
fn strategy_value_is_na_for_every_non_strategy_series() {
    let snap = full_snapshot();
    let mut non_strategy = 0usize;
    for s in BuiltinSeries::ALL {
        if is_strategy_getter(s) {
            continue;
        }
        assert!(
            matches!(Vm::strategy_value(s, &snap), Value::Na),
            "{s:?} read the strategy snapshot"
        );
        non_strategy += 1;
    }
    assert_eq!(non_strategy, 101);
    assert!(matches!(
        Vm::strategy_value(BuiltinSeries::StrategyAccountCurrency, &snap),
        Value::String(ref c) if c.as_str() == "USD"
    ));
    assert!(matches!(
        Vm::strategy_value(BuiltinSeries::StrategyPositionEntryName, &snap),
        Value::String(ref n) if n.as_str() == "L"
    ));
}

fn three_bar_vm() -> Vm {
    let prog = compile("indicator(\"T\")\nplot(close)\n");
    let data = data_from_close(&[1.0, 2.0, 3.0]);
    Vm::new(&prog, &data, &RunOptions::default()).expect("vm")
}

/// A residual series on a bar past the end of a short `open` lane panics in
/// the OHLC loads, before the series is matched.
#[test]
#[should_panic(expected = "index out of bounds")]
fn short_open_lane_panics_on_a_residual_read() {
    let mut vm = three_bar_vm();
    vm.data.open = vec![1.0];
    vm.bar = 2;
    let _ = vm.read_builtin(BuiltinSeries::TimeClose, 0);
}

/// Every series that reaches the OHLC loads (neither `close`, a feed series
/// nor a `strategy.*` getter) panics there when any one of the four OHLC
/// lanes is short, whatever its own logic; on full lanes none of them
/// panics.
#[test]
fn short_lane_panics_before_any_series_logic() {
    let residual: Vec<BuiltinSeries> = BuiltinSeries::ALL
        .into_iter()
        .filter(|s| !EARLY.contains(s) && !is_strategy_getter(*s))
        .collect();
    assert_eq!(residual.len(), 136 - 35 - EARLY.len());
    let mut vm = three_bar_vm();
    vm.bar = 2;
    for &s in &residual {
        let read = catch_unwind(AssertUnwindSafe(|| vm.read_builtin(s, 0)));
        assert!(read.is_ok(), "{s:?} panicked on full lanes");
    }
    for lane in 0..4 {
        let short = vec![1.0, 2.0];
        match lane {
            0 => vm.data.open = short,
            1 => vm.data.high = short,
            2 => vm.data.low = short,
            _ => vm.data.close = short,
        }
        for &s in &residual {
            let read = catch_unwind(AssertUnwindSafe(|| vm.read_builtin(s, 0)));
            assert!(read.is_err(), "{s:?} read past a short lane {lane}");
        }
        vm = three_bar_vm();
        vm.bar = 2;
    }
}
