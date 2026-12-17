//! Fixed-width resampling of host-supplied bar times at the `i64` edges and
//! out of order. `fixed_bucket_id` saturates where the exact bucket number
//! would leave `i64`, and grouping only compares neighbouring ids, so an
//! unsorted feed opens a new bucket wherever the id changes.
//!
//! The expected ids are worked out from the documented bucket rule:
//! - Under a day: `floor(local / DAY) * per_day + floor((local mod DAY) / step)`.
//!   `i64::MIN` is day `-106_751_991_168` at `60_424_192` ms into the day,
//!   minute `1_007`; `i64::MAX` is day `106_751_991_167` at `25_975_807` ms,
//!   minute `432`. With `1_440` minutes a day that gives
//!   `-153_722_867_281_920 + 1_007` and `153_722_867_280_480 + 432`.
//! - A day or more: `floor((local - anchor) / step)` with `anchor` the local
//!   midnight of the first bar. Midnight of `i64::MIN`'s day lies below
//!   `i64::MIN`, so the anchor saturates to `i64::MIN`; `i64::MAX - anchor`
//!   saturates to `i64::MAX`.
use crate::resample::{fixed_bucket_ids, resample};
use crate::MarketData;

const MIN: i64 = i64::MIN;
const MAX: i64 = i64::MAX;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// A UTC midnight.
const T0: i64 = 18_518 * DAY;

/// The one-minute bucket ids of `i64::MIN` (and `i64::MIN + 1`) and of
/// `i64::MAX` (and `i64::MAX - 1`) at a zero offset.
const MIN_MINUTE: i64 = -153_722_867_281_920 + 1_007;
const MAX_MINUTE: i64 = 153_722_867_280_480 + 432;

fn feed(times: &[i64], timeframe: &str, timezone: &str) -> MarketData {
    let close: Vec<f64> = (0..times.len()).map(|i| 10.0 + i as f64).collect();
    let mut data = MarketData {
        open: close.clone(),
        high: close.clone(),
        low: close.clone(),
        close,
        volume: vec![1.0; times.len()],
        time: times.to_vec(),
        timeframe: timeframe.to_string(),
        ..MarketData::default()
    };
    data.syminfo.timezone = timezone.to_string();
    data
}

/// `resample(data, htf)` groups bars by `bucket_of`, each bucket opening at
/// its first bar's time and ending at `last`.
fn assert_groups(data: &MarketData, htf: i64, bucket_of: &[usize], last: &[usize]) {
    let r = resample(data, htf);
    assert_eq!(r.bucket_of, bucket_of, "htf {htf}");
    let last_chart_bar: Vec<usize> = r.bars.iter().map(|bar| bar.last_chart_bar).collect();
    assert_eq!(last_chart_bar, last, "htf {htf}");
    let opens: Vec<i64> = r.bars.iter().map(|bar| bar.time).collect();
    let first_of: Vec<i64> = (0..last.len())
        .map(|k| data.time[bucket_of.iter().position(|&b| b == k).expect("bucket bar")])
        .collect();
    assert_eq!(opens, first_of, "htf {htf}");
}

#[test]
fn epoch_extreme_times_alternate_between_two_buckets() {
    let data = feed(&[MIN, MAX, MIN], "1", "UTC");
    assert_eq!(
        fixed_bucket_ids(&data, 60, 0),
        [MIN_MINUTE, MAX_MINUTE, MIN_MINUTE]
    );
    assert_eq!(
        fixed_bucket_ids(&data, 86_400, 0),
        [0, MAX / DAY, 0],
        "anchor and difference saturate"
    );
    assert_eq!(MAX / DAY, 106_751_991_167);
    assert_eq!(
        fixed_bucket_ids(&data, 7 * 86_400, 0),
        [0, 15_250_284_452, 0]
    );
    for htf in [60, 86_400, 7 * 86_400] {
        assert_groups(&data, htf, &[0, 1, 2], &[0, 1, 2]);
    }
}

#[test]
fn neighbours_of_the_epoch_extremes_share_their_buckets() {
    let data = feed(&[MIN, MIN + 1, MAX - 1, MAX, MIN], "1", "UTC");
    assert_eq!(
        fixed_bucket_ids(&data, 60, 0),
        [MIN_MINUTE, MIN_MINUTE, MAX_MINUTE, MAX_MINUTE, MIN_MINUTE]
    );
    // `MAX - 1 - MIN` and `MAX - MIN` both saturate to `MAX`.
    assert_eq!(
        fixed_bucket_ids(&data, 86_400, 0),
        [0, 0, 106_751_991_167, 106_751_991_167, 0]
    );
    for htf in [60, 86_400, 7 * 86_400] {
        assert_groups(&data, htf, &[0, 0, 1, 1, 2], &[1, 3, 4]);
    }
}

/// An exchange five hours east moves `i64::MIN` five hours (300 minutes)
/// later, and saturates `i64::MAX` and `i64::MAX - 1` at `i64::MAX`, on both
/// the chart-clock path (width up to the chart period, offset added in
/// `fixed_bucket_id`) and the wall-clock path (offset added to each open).
#[test]
fn an_exchange_offset_saturates_at_the_top_of_the_epoch() {
    let times = [MIN, MAX - 1, MAX, MIN];
    // A one-minute width is within a daily chart's period and longer than a
    // one-second chart's.
    assert_eq!(crate::session::timeframe_in_seconds("1D"), 86_400);
    assert_eq!(crate::session::timeframe_in_seconds("1S"), 1);
    for chart in ["1D", "1S"] {
        let data = feed(&times, chart, "UTC+5");
        assert_eq!(data.exchange_offset_at(0), 5 * 3_600);
        assert_eq!(
            fixed_bucket_ids(&data, 60, 5 * HOUR),
            [MIN_MINUTE + 300, MAX_MINUTE, MAX_MINUTE, MIN_MINUTE + 300]
        );
        assert_groups(&data, 60, &[0, 1, 1, 2], &[0, 2, 3]);
    }
}

#[test]
fn an_unsorted_sub_day_feed_opens_a_bucket_wherever_the_hour_changes() {
    let minute = 60_000;
    let times = [
        T0 + 3 * HOUR + 5 * minute,
        T0 + HOUR,
        T0 + HOUR + 59 * minute,
        T0 + 2 * HOUR + 30 * minute,
        T0 + HOUR + 10 * minute,
        T0 + HOUR + 20 * minute,
    ];
    let data = feed(&times, "1", "UTC");
    let hour0 = 18_518 * 24;
    assert_eq!(
        fixed_bucket_ids(&data, 3_600, 0),
        [
            hour0 + 3,
            hour0 + 1,
            hour0 + 1,
            hour0 + 2,
            hour0 + 1,
            hour0 + 1
        ]
    );
    assert_groups(&data, 3_600, &[0, 1, 1, 2, 3, 3], &[0, 2, 3, 5]);
}

/// A width of a day or more walks from the first bar's midnight, so bars
/// before it get negative ids.
#[test]
fn an_unsorted_daily_feed_counts_days_from_the_first_bar() {
    let times = [
        T0 + 2 * DAY + 5 * HOUR,
        T0 + 2 * DAY + HOUR,
        T0 + DAY + 3 * HOUR,
        T0 + DAY + 23 * HOUR,
        T0 + 3 * DAY,
        T0 - 1,
    ];
    let data = feed(&times, "60", "UTC");
    assert_eq!(fixed_bucket_ids(&data, 86_400, 0), [0, 0, -1, -1, 1, -3]);
    assert_groups(&data, 86_400, &[0, 0, 1, 1, 2, 3], &[1, 3, 4, 5]);
}

/// A daily or weekly width on the chart clock moves the first bar to local
/// time before taking its midnight. With the first bar at `i64::MAX` and an
/// exchange five hours east, that sum saturates at `i64::MAX`, so the anchor
/// is `i64::MAX`'s own midnight, `106_751_991_167` days. `i64::MAX` and
/// `i64::MAX - 1` (also saturated) sit `25_975_807` ms past it, bucket 0.
/// `i64::MIN + 5h` minus the anchor saturates to `i64::MIN`, which is day
/// `-106_751_991_168` and week `floor(i64::MIN / 7 days) = -15_250_284_453`.
#[test]
fn a_first_bar_at_the_top_of_the_epoch_anchors_at_its_own_midnight() {
    let data = feed(&[MAX, MAX - 1, MIN], "1W", "UTC+5");
    assert_eq!(crate::session::timeframe_in_seconds("1W"), 7 * 86_400);
    assert_eq!(MIN.div_euclid(DAY), -106_751_991_168);
    assert_eq!(MIN.div_euclid(7 * DAY), -15_250_284_453);
    assert_eq!(
        fixed_bucket_ids(&data, 86_400, 5 * HOUR),
        [0, 0, -106_751_991_168]
    );
    assert_eq!(
        fixed_bucket_ids(&data, 7 * 86_400, 5 * HOUR),
        [0, 0, -15_250_284_453]
    );
    for htf in [86_400, 7 * 86_400] {
        assert_groups(&data, htf, &[0, 0, 1], &[1, 2]);
    }
}
