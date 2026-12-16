use crate::resample::{resample, Lookahead};
use crate::MarketData;

fn hourly(close: &[f64]) -> MarketData {
    const HOUR_MS: i64 = 3_600_000;
    let base = 1_700_000_000_000 - 1_700_000_000_000 % (2 * HOUR_MS);
    MarketData {
        open: close.to_vec(),
        high: close.to_vec(),
        low: close.to_vec(),
        close: close.to_vec(),
        volume: vec![1.0; close.len()],
        time: (0..close.len() as i64)
            .map(|i| base + i * HOUR_MS)
            .collect(),
        timeframe: "60".to_string(),
        ..MarketData::default()
    }
}

/// A chart bar past the end of the feed reads no bucket and closes none,
/// under either lookahead mode.
#[test]
fn bucket_queries_past_the_feed_are_empty() {
    let resampled = resample(&hourly(&[1.0, 2.0, 3.0, 4.0]), 7_200);
    assert_eq!(resampled.bucket_of, vec![0, 0, 1, 1]);
    assert_eq!(resampled.visible_bucket(0, Lookahead::Off), None);
    assert_eq!(resampled.visible_bucket(1, Lookahead::Off), Some(0));
    assert_eq!(resampled.visible_bucket(2, Lookahead::On), Some(1));
    assert!(resampled.is_bucket_close(1));
    assert!(!resampled.is_bucket_close(2));
    for chart_bar in [4, 5, usize::MAX] {
        assert_eq!(resampled.visible_bucket(chart_bar, Lookahead::On), None);
        assert_eq!(resampled.visible_bucket(chart_bar, Lookahead::Off), None);
        assert!(!resampled.is_bucket_close(chart_bar));
    }
}

/// A feed with no bars resamples to no buckets, also when the requested
/// timeframe is no longer than the chart's (the chart-grid branch).
#[test]
fn an_empty_feed_resamples_to_no_buckets() {
    let empty = MarketData {
        timeframe: "60".to_string(),
        ..MarketData::default()
    };
    for seconds in [60, 3_600, 7_200] {
        let resampled = resample(&empty, seconds);
        assert!(resampled.bars.is_empty(), "{seconds}");
        assert!(resampled.bucket_of.is_empty(), "{seconds}");
        assert_eq!(resampled.visible_bucket(0, Lookahead::On), None);
        assert!(!resampled.is_bucket_close(0));
    }
}
