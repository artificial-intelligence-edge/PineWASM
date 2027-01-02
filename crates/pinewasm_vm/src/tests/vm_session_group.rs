//! Rollback, calendar, resampling and snapshot properties whose earlier
//! tests compared against removed reference copies. Every expected value
//! here comes from a batch run, a stated contract or arithmetic in the test.

mod bar_magnifier;
mod calendar_sweeps;
mod fill_recalculation;
mod missing_prices;
mod random_rollback;
mod request_memos;
mod resample_extremes;
mod snapshot_round_trip;
mod strategy_rerun;
