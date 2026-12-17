//! A declaration whose tag names no [`TaFunc`] variant owns no cells and
//! initializes to [`State::Invalid`], and executing it is a structured
//! refusal rather than a read of someone else's cells.
//!
//! [`Decl::new`] and [`Decl::from_le_bytes`] never produce such a record, but
//! an emitted artifact's engine reads its declaration table straight from
//! linear memory, so the layout and reset code fail closed on one.

extern crate std;

use super::{cells_for, init_shape, site_shape, Layout, Shape, State};
use crate::engine::{Engine, Lanes};
use crate::{Decl, TaFunc, MAX_PARAMS};
use std::{vec, vec::Vec};

struct NoLanes;

impl Lanes for NoLanes {
    fn open(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn high(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn low(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn close(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn volume(&self, _bar: u32) -> f64 {
        f64::NAN
    }
    fn time_ms(&self, bar: u32) -> i64 {
        i64::from(bar)
    }
}

fn unknown_tag_decl() -> Decl {
    let decl = Decl {
        tag: u16::MAX,
        nparams: 1,
        _pad: 0,
        params: [100_000; MAX_PARAMS],
    };
    assert_eq!(decl.func(), None);
    assert_eq!(Decl::from_le_bytes(&decl.to_le_bytes()), None);
    decl
}

/// An unknown tag takes no cells, plans no scratch, and has the invalid
/// shape at any base; the reset step for it (and for a missing declaration)
/// leaves the next site's base where it was.
#[test]
fn unknown_tag_declaration_owns_no_cells_and_has_the_invalid_shape() {
    let bad = unknown_tag_decl();
    assert_eq!(cells_for(&bad), 0);
    for base in [0, 7, u32::MAX] {
        assert_eq!(init_shape(&bad, base), Shape::Invalid);
        assert_eq!(site_shape(Some(&bad), base), (Shape::Invalid, base));
        assert_eq!(site_shape(None, base), (Shape::Invalid, base));
    }
    let sma = Decl::new(TaFunc::Sma, &[5]).unwrap();
    let alone = Layout::plan(&[bad]);
    assert_eq!((alone.states, alone.cells), (1, 0));
    // Between two real windows it changes nothing but the state count.
    let around = Layout::plan(&[sma, bad, sma]);
    let without = Layout::plan(&[sma, sma]);
    assert_eq!(around.states, 3);
    assert_eq!(
        (around.cells, around.scratch),
        (without.cells, without.scratch)
    );
    assert_eq!(site_shape(Some(&sma), 3).1, 3 + cells_for(&sma));
}

/// The engine initializes an unknown-tag site to [`State::Invalid`] and
/// refuses to advance it on every bar, while its neighbours run as usual.
#[test]
fn engine_refuses_to_advance_an_unknown_tag_site() {
    let bad = unknown_tag_decl();
    let cum = Decl::new(TaFunc::Cum, &[]).unwrap();
    let decls = [cum, bad, cum];
    let layout = Layout::plan(&decls);
    let mut states = vec![State::Invalid; decls.len()];
    let mut cells = vec![f64::NAN; layout.cells as usize];
    let mut scratch = vec![f64::NAN; layout.scratch as usize];
    let mut engine = Engine::init(&decls, &mut states, &mut cells, &mut scratch);
    let mut totals = Vec::new();
    for bar in 0..3u32 {
        let x = f64::from(bar) + 1.0;
        assert!(engine.advance(1, [x; 3], &NoLanes, bar).is_none());
        totals.push(engine.advance(0, [x; 3], &NoLanes, bar).unwrap().value);
        assert!(engine.advance(1, [x; 3], &NoLanes, bar).is_none());
    }
    assert_eq!(totals, [1.0, 3.0, 6.0]);
    assert_eq!(states[1], State::Invalid);
}
