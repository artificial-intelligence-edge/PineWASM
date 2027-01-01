//! [`TaFunc::feed_lanes`] against the engine: an expression on bars that have only some
//! of the values depends on it.

use pinewasm_ta::{Decl, Engine, FeedLane, Lanes, Layout, State, TaFunc, TaParamRule};

const LANES: [FeedLane; 6] = [
    FeedLane::Open,
    FeedLane::High,
    FeedLane::Low,
    FeedLane::Close,
    FeedLane::Volume,
    FeedLane::Time,
];

/// Bars with rises and falls. One lane can hold other values, or none.
struct Bars {
    changed: Option<FeedLane>,
    missing: bool,
}

impl Bars {
    fn read(&self, lane: FeedLane, value: f64, bar: u32) -> f64 {
        match self.changed {
            Some(changed) if changed == lane && self.missing => f64::NAN,
            // These rise where they fell before.
            Some(FeedLane::Volume) if lane == FeedLane::Volume => 500.0 - value,
            Some(FeedLane::Close) if lane == FeedLane::Close => 210.0 - value,
            Some(changed) if changed == lane => value * 1.5 + f64::from(bar * 5 % 7),
            _ => value,
        }
    }
}

fn close(bar: u32) -> f64 {
    100.0 + f64::from(bar * 7 % 11) - f64::from(bar * 3 % 5)
}

impl Lanes for Bars {
    fn open(&self, bar: u32) -> f64 {
        self.read(FeedLane::Open, close(bar) - 1.0 + f64::from(bar % 3), bar)
    }
    fn high(&self, bar: u32) -> f64 {
        self.read(FeedLane::High, close(bar) + 3.0 + f64::from(bar % 2), bar)
    }
    fn low(&self, bar: u32) -> f64 {
        self.read(FeedLane::Low, close(bar) - 3.0 - f64::from(bar % 4), bar)
    }
    fn close(&self, bar: u32) -> f64 {
        self.read(FeedLane::Close, close(bar), bar)
    }
    fn volume(&self, bar: u32) -> f64 {
        self.read(FeedLane::Volume, 50.0 + f64::from(bar * 13 % 29), bar)
    }
    fn time_ms(&self, bar: u32) -> i64 {
        let minutes = if self.changed == Some(FeedLane::Time) {
            7
        } else {
            1
        };
        i64::from(bar) * minutes * 60_000
    }
}

fn params(func: TaFunc, flag: i64) -> Vec<i64> {
    let param = |rule: &TaParamRule| match rule {
        TaParamRule::Length { .. } => 3,
        // Five minutes for a timeframe, and an occurrence that a short run reaches.
        TaParamRule::IntRange { max, .. } if *max == i64::MAX => 300,
        TaParamRule::IntRange { .. } => 1,
        TaParamRule::FloatBits { .. } | TaParamRule::Percent => 0.5_f64.to_bits() as i64,
        TaParamRule::Bool01 => flag,
    };
    func.engine_param_rules().iter().map(param).collect()
}

fn run(func: TaFunc, params: &[i64], bars: &Bars) -> Vec<Option<[u64; 3]>> {
    let decls = [Decl::new(func, params).expect("the params fit")];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; 1];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    let outputs = (0..40).map(|bar| {
        let source = f64::from(bar * 37 % 11) - 5.0;
        let condition = f64::from(u8::from(bar % 9 == 0));
        let args = match func {
            TaFunc::VwapAnchored | TaFunc::VwapBands => [source, condition, 1.0],
            _ => [source, source * 0.5, 1.0],
        };
        let out = engine.advance(0, args, bars, bar)?;
        Some([out.value, out.extra[0], out.extra[1]].map(f64::to_bits))
    });
    outputs.collect()
}

#[test]
fn feed_lanes_are_what_the_engine_reads() {
    for func in TaFunc::ALL {
        if !func.is_engine() {
            assert_eq!(func.feed_lanes(&[]), [], "{func:?}");
            continue;
        }
        for flag in [0, 1] {
            let params = params(func, flag);
            let listed = func.feed_lanes(&params);
            let with = |changed, missing| run(func, &params, &Bars { changed, missing });
            let usual = with(None, false);
            for lane in LANES {
                let of = format!("{lane:?} of {func:?} {params:?}");
                if listed.contains(&lane) {
                    assert_ne!(with(Some(lane), false), usual, "{of} is listed, not read");
                } else {
                    assert_eq!(with(Some(lane), false), usual, "{of} is read, not listed");
                    assert_eq!(with(Some(lane), true), usual, "{of} is read, not listed");
                }
            }
        }
    }
}
