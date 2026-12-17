//! Fixed-offset parsing and `weekofyear` over the whole reachable input
//! range, against the contracts stated on `fixed_offset_seconds` and
//! `week_of_year_at`.
use crate::session::{fixed_offset_seconds, timezone_offset_seconds, week_of_year_at};

/// Largest offset `timezone_offset_seconds` resolves: 14h59m.
const MAX_OFFSET: i64 = 14 * 3600 + 59 * 60;
const DAY_MS: i64 = 86_400_000;

/// SplitMix64.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// An `i64` biased toward the edges and toward small values.
    fn i64(&mut self) -> i64 {
        match self.below(4) {
            0 => self.next() as i64,
            1 => [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX][self.below(7) as usize],
            2 => self.below(200) as i64 - 100,
            _ => self.below(1 << 40) as i64 - (1 << 39),
        }
    }
    /// A uniform value in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = u64::try_from(i128::from(hi) - i128::from(lo) + 1).expect("non-empty range");
        lo.wrapping_add(self.below(span) as i64)
    }
}

#[test]
fn fixed_offset_seconds_is_bounded_and_matches_reference_formula() {
    let mut rng = Rng(0xF1CE);
    for _ in 0..200_000 {
        let negative = rng.below(2) == 0;
        let pick = |rng: &mut Rng| match rng.below(3) {
            0 => None,
            1 => Some(rng.below(80) as i64 - 10),
            _ => Some(rng.i64()),
        };
        let (hh, mm) = (pick(&mut rng), pick(&mut rng));
        let sign = if negative { -1 } else { 1 };
        let expected = match (hh, mm) {
            (Some(h), Some(m)) if (0..=14).contains(&h) && (0..=59).contains(&m) => {
                sign * (h * 3600 + m * 60)
            }
            _ => 0,
        };
        let got = fixed_offset_seconds(negative, hh, mm);
        assert_eq!(got, expected, "{negative} {hh:?} {mm:?}");
        assert!(got.abs() <= 53_940);
    }
}

/// A signed hour or minute field parses to a negative number, which is out
/// of range and resolves to UTC like any other out-of-range field.
#[test]
fn negative_offset_fields_resolve_to_utc() {
    assert_eq!(timezone_offset_seconds("UTC+-1"), 0);
    assert_eq!(timezone_offset_seconds("+05:-1"), 0);
    assert_eq!(timezone_offset_seconds("GMT--3:00"), 0);
    assert_eq!(timezone_offset_seconds("-05:-30"), 0);
    // The same strings without the inner sign are in range.
    assert_eq!(timezone_offset_seconds("UTC+1"), 3_600);
    assert_eq!(timezone_offset_seconds("+05:01"), 5 * 3_600 + 60);
    assert_eq!(timezone_offset_seconds("-05:30"), -(5 * 3_600 + 30 * 60));
}

/// `weekofyear` is an ISO week, 1..=53, for every bar time and resolvable
/// offset. Only the first day of the epoch-ms range has its ISO Thursday
/// before `i64::MIN` (-292275055-05-16 is a Sunday; the existing
/// `iso_week_of_year_is_none_past_the_thursday_limit` pins that date), so
/// `na` is allowed only there.
#[test]
fn weekofyear_is_an_iso_week_everywhere_but_the_first_epoch_day() {
    let mut rng = Rng(0x0B5E_55ED_0003);
    let mut none = 0u32;
    let mut check = |ms: i64, off: i64| match week_of_year_at(ms, off) {
        Some(w) => assert!((1..=53).contains(&w), "{ms} {off}: {w}"),
        None => {
            assert!(ms < i64::MIN + 2 * DAY_MS, "{ms} {off}: na");
            none += 1;
        }
    };
    for _ in 0..200_000 {
        let off = rng.range(-MAX_OFFSET, MAX_OFFSET);
        check(rng.i64(), off);
        check(rng.range(i64::MIN, i64::MIN + 30 * DAY_MS), off);
        check(rng.range(i64::MAX - 30 * DAY_MS, i64::MAX), off);
        // 1900..2100, the realistic range.
        check(rng.range(-2_208_988_800_000, 4_102_444_800_000), off);
    }
    assert!(none > 0);
    assert_eq!(week_of_year_at(i64::MIN, 0), None);
    for off in [-MAX_OFFSET, 0, MAX_OFFSET] {
        let ms = i64::MIN + 10 * DAY_MS;
        let week = week_of_year_at(ms, off);
        assert!(matches!(week, Some(1..=53)), "{off}: {week:?}");
        let ms = i64::MAX;
        let week = week_of_year_at(ms, off);
        assert!(matches!(week, Some(1..=53)), "{off}: {week:?}");
    }
}
