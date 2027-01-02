//! The standalone WebAssembly export family: the blob-side machinery behind the spec'd
//! `evaluate_indicator_cabi` surface (standalone WebAssembly ABI v1).
//!
//! The emitted glue in `pinewasm_aot::emit` sequences prepare → fill →
//! run → serialize; everything that would be miserable to hand-emit as
//! `wasm_encoder` instruction sequences — the JSON parser, the
//! shortest-roundtrip f64 printer, the arena allocator, the error slot —
//! lives here instead, for exactly the reason the numeric runtime exists
//! (`pinewasm_aot::runtime`, module doc). Blob code cannot call
//! artifact functions, so these helpers key off shared memory: the CSAW
//! header at address 0 carries every region base.
//!
//! # Discipline
//!
//! Everything here must stay **panic-free**: a reachable panic path drags
//! `core::fmt` vtables in, vtables need an indirect-call table, and the
//! splice rejects any runtime module with a table or element section
//! (`pinewasm_aot::runtime::Runtime::parse`). Hence no slice indexing
//! (only `get`), no `unwrap`, checked arithmetic where overflow is
//! representable, and raw-pointer memory access. `ryu` and `itoa` are the
//! two dependencies precisely because both are `no_std`, zero-dependency,
//! and documented never to panic.
//!
//! # Error classes
//!
//! Messages prefixed exactly `"Indicator failure: "` are the
//! expected-failure class (native exit-1); everything else — malformed
//! JSON, bad fraction/version, allocation failure — is infrastructure
//! (exit-2). Tokenizer failures are additionally prefixed
//! `"Invalid JSON: "` as required by the host contract.

use crate::arena_bounds::{allocation_bounds, relocation_delta};
use crate::calendar::{flag as timeframe_flag, ChartTimeframe};
use crate::security_clock::{calendar_bucket_id, clock_bucket_id, Calendar};
use crate::security_lanes::{engine_cells, lane_in, security_lane_plan, SecurityLanes};
use core::ptr;
use pinewasm_ta::{Decl, Engine, Lanes, Layout, State as TaState, TaFunc};

// ---------------------------------------------------------------------------
// CSAW header mirror.
//
// Byte offsets of the fields this module reads, mirrored from
// `pinewasm_aot::header` (crates/pinewasm_aot/src/lib.rs). That module
// is the authority; these constants exist because the blob builds outside
// the workspace. `tests/standalone_wasm.rs` on the workspace side asserts the two agree.
pub(crate) const OFF_BARS: u32 = 0x08;
pub(crate) const OFF_BUILTIN_BASE: u32 = 0x10;
pub(crate) const OFF_PLOTS_BASE: u32 = 0x18;
/// Base of the scratch region; a `request.security` lane's status cell and
/// the chart timeframe cells are among its 8-byte cells.
pub(crate) const OFF_SCRATCH_BASE: u32 = 0x40;
/// `header::SIZE`: the input table starts here, 8 bytes per input.
const INPUT_TABLE_BASE: u32 = 0x60;

/// Builtin lane order (`pinewasm_aot::BUILTIN_LANES`):
/// open, high, low, close, volume, time. `input.source` lanes follow at 6+.
const LANE_VOLUME: u32 = 4;
pub(crate) const LANE_CLOSE: u32 = 3;
pub(crate) const LANE_TIME: u32 = 5;
const BUILTIN_LANE_COUNT: u32 = 6;

/// Mirrors `pinewasm_aot::runtime::STACK_SIZE`: the spliced shadow stack
/// grows down from `align16(__heap_base) + STACK_SIZE`, so the arena floor
/// is that same boundary — the first byte no other occupant can touch.
const STACK_SIZE: u32 = 16 * 1024;

/// Mirrors `pinewasm_aot::status`: the glue maps non-OK prepare/run
/// statuses through [`standalone_wasm_set_status_error`].
mod status {
    pub const BUDGET_EXCEEDED: i32 = 1;
    pub const ALLOC_FAILED: i32 = 2;
    pub const TOO_MANY_BARS: i32 = 3;
    pub const HISTORY_LIMIT: i32 = 4;
    pub const HEAP_REROUTE: i32 = 7;
    pub const RUN_BUDGET_EXCEEDED: i32 = 9;
    pub const INVALID_TA_LENGTH: i32 = 12;
    pub const SECURITY_TIMEFRAME_UNAVAILABLE: i32 = 13;
    pub const SECURITY_LENGTH_OUT_OF_RANGE: i32 = 14;
    pub const INT_FRACTION_RANGE: i32 = 15;
    pub const SECURITY_SESSION_UNSETTLED: i32 = 16;
    pub const SECURITY_TIMEZONE_UNSUPPORTED: i32 = 17;
    pub const SECURITY_CALENDAR_CHART: i32 = 18;
    pub const SECURITY_BAR_OUTSIDE_SESSION: i32 = 19;
    pub const SECURITY_CLOCK_CHANGE: i32 = 20;
}

// ---------------------------------------------------------------------------
// Mutable state. Lives in this module's .bss, inside the reserved block the
// splice already protects, so no artifact global is needed (blob code could
// not reference one anyway).

const ERR_CAP: usize = 256;

pub(crate) struct State {
    /// Arena band start. 0 = not yet initialized (the floor depends on
    /// `__heap_base`, which is a link-time symbol, not a Rust const).
    pub(crate) arena_lo: u32,
    /// Bump pointer: next free byte.
    pub(crate) arena_ptr: u32,
    /// One resident immutable primary-lane set. Full reset invalidates it.
    resident_id: u64,
    resident_bars: u32,
    resident_base: u32,
    resident_valid: bool,
    /// The scanner consumed a valid lease for the current evaluation.
    resident_reuse: bool,
    /// Per-evaluation symbol quantity increment.
    #[cfg(feature = "broker")]
    pub(crate) mincontract: f64,
    #[cfg(feature = "broker")]
    pub(crate) symbol_currency: u32,
    #[cfg(feature = "broker")]
    pub(crate) pointvalue: f64,
    #[cfg(feature = "broker")]
    pub(crate) include_results: bool,
    #[cfg(feature = "broker")]
    pub(crate) binary_results: bool,
    #[cfg(feature = "broker")]
    pub(crate) objective_results: bool,
    #[cfg(feature = "broker")]
    pub(crate) trade_results: bool,
    /// The request's quote currency as given: at most eight uppercase
    /// letters, `symbol_currency_len` of them live.
    #[cfg(feature = "broker")]
    pub(crate) symbol_currency_text: [u8; 8],
    #[cfg(feature = "broker")]
    pub(crate) symbol_currency_len: u8,
    /// Heads of the broker allocator's free lists, one per size class; each
    /// free block's first four bytes link to the next (0 ends a list).
    #[cfg(feature = "broker")]
    free_heads: [u32; FREE_CLASSES],
    /// Error slot: length of the live message in `err_buf`, 0 = none.
    err_len: u32,
    err_buf: [u8; ERR_CAP],
    /// TA engine states of the `request.security` lane being filled,
    /// re-initialized by every fill.
    security_ta: [TaState; EXPR_MAX_TA_SLOTS],
}

static mut STATE: State = State {
    arena_lo: 0,
    arena_ptr: 0,
    resident_id: 0,
    resident_bars: 0,
    resident_base: 0,
    resident_valid: false,
    resident_reuse: false,
    #[cfg(feature = "broker")]
    mincontract: 1.0,
    #[cfg(feature = "broker")]
    symbol_currency: 0,
    #[cfg(feature = "broker")]
    pointvalue: 1.0,
    #[cfg(feature = "broker")]
    include_results: false,
    #[cfg(feature = "broker")]
    binary_results: false,
    #[cfg(feature = "broker")]
    objective_results: false,
    #[cfg(feature = "broker")]
    trade_results: false,
    #[cfg(feature = "broker")]
    symbol_currency_text: [0; 8],
    #[cfg(feature = "broker")]
    symbol_currency_len: 0,
    #[cfg(feature = "broker")]
    free_heads: [0; FREE_CLASSES],
    err_len: 0,
    err_buf: [0; ERR_CAP],
    security_ta: [TaState::Invalid; EXPR_MAX_TA_SLOTS],
};

/// Borrow the runtime's singleton state.
///
/// # Safety
///
/// The caller must ensure that no other reference derived from [`STATE`] is
/// live for the duration of the returned borrow. The borrow must remain local
/// to one synchronous runtime operation and must not cross a call that can
/// access [`STATE`]. The runtime blob's no-threads, no-callback execution model
/// lets its internal call sites uphold those requirements.
#[allow(clippy::mut_from_ref)]
pub(crate) unsafe fn state() -> &'static mut State {
    // SAFETY: the caller owns the uniqueness obligation documented above;
    // `addr_of_mut!` avoids first creating a reference to the mutable static.
    unsafe { &mut *ptr::addr_of_mut!(STATE) }
}

#[cfg(target_arch = "wasm32")]
extern "C" {
    /// Link-time symbol: first byte above this module's data + bss. The
    /// splice computes the same boundary from the exported global
    /// (`runtime.rs`); referencing the symbol here resolves to an
    /// `i32.const` at link time — no import.
    static __heap_base: u8;
}

/// First byte of the arena band: above rodata, bss, and the shadow stack.
#[cfg(target_arch = "wasm32")]
fn arena_floor() -> u32 {
    let heap_base = ptr::addr_of!(__heap_base) as u32;
    ((heap_base + 15) & !15) + STACK_SIZE
}

// Native builds exist only for the sanitizer harness. They never call the
// exported arena entry points: the sentinel keeps their code linkable while
// the tests exercise the target-independent scanner, serializer, and checked
// allocation arithmetic below.
#[cfg(not(target_arch = "wasm32"))]
fn arena_floor() -> u32 {
    STACK_SIZE
}

/// Initialize the arena, then borrow the runtime's singleton state.
///
/// # Safety
///
/// The caller must uphold [`state`]'s exclusivity and lifetime requirements.
/// In particular, the returned borrow must not span another state access or a
/// heap allocation that can enter [`arena_alloc_aligned`].
pub(crate) unsafe fn arena_init() -> &'static mut State {
    // SAFETY: `arena_init` forwards the caller's exclusive access to the same
    // singleton and does not create or retain another reference to it.
    let st = unsafe { state() };
    if st.arena_lo == 0 {
        st.arena_lo = arena_floor();
        st.arena_ptr = st.arena_lo;
    }
    st
}

/// Grow linear memory so `[0, end)` is addressable. False = grow refused
/// (the caller reports ALLOC-class failure; nothing traps).
fn growth_pages(current_pages: usize, end: u32) -> Option<usize> {
    const PAGE_SIZE: u64 = 1 << 16;
    let have = u64::try_from(current_pages).ok()?.checked_mul(PAGE_SIZE)?;
    let end = u64::from(end);
    if end <= have {
        return Some(0);
    }
    usize::try_from((end - have).div_ceil(PAGE_SIZE)).ok()
}

#[cfg(target_arch = "wasm32")]
fn ensure(end: u32) -> bool {
    let Some(pages) = growth_pages(core::arch::wasm32::memory_size::<0>(), end) else {
        return false;
    };
    if pages == 0 {
        return true;
    }
    core::arch::wasm32::memory_grow::<0>(pages) != usize::MAX
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure(_end: u32) -> bool {
    false
}

/// Validate a byte range before constructing a Rust slice over linear memory.
///
/// Wasm loads trap outside linear memory, but `slice::from_raw_parts` also
/// requires a non-null pointer and a length no greater than `isize::MAX`.
/// Check those Rust invariants explicitly at the host-facing boundary.
fn checked_linear_range(start: usize, len: usize, memory_end: u64) -> Option<(u32, u32)> {
    if start == 0 || len > isize::MAX as usize {
        return None;
    }
    let end = start.checked_add(len)?;
    if (end as u64) > memory_end {
        return None;
    }
    Some((u32::try_from(start).ok()?, u32::try_from(end).ok()?))
}

pub(crate) fn linear_memory_range(ptr: *const u8, len: usize) -> Option<(u32, u32)> {
    #[cfg(target_arch = "wasm32")]
    let memory_end = (core::arch::wasm32::memory_size::<0>() as u64) << 16;
    #[cfg(not(target_arch = "wasm32"))]
    let memory_end = 0;
    checked_linear_range(ptr as usize, len, memory_end)
}

// ---------------------------------------------------------------------------
// Error slot.

/// Compose the error message from `parts`, truncating at [`ERR_CAP`].
pub(crate) fn set_err(parts: &[&[u8]]) {
    // SAFETY: error recording is synchronous and non-reentrant, and this
    // function retains no other reference to `STATE`.
    let st = unsafe { state() };
    st.resident_valid = false;
    st.resident_reuse = false;
    let mut n = 0usize;
    'outer: for part in parts {
        for &byte in *part {
            match st.err_buf.get_mut(n) {
                Some(slot) => {
                    *slot = byte;
                    n += 1;
                }
                None => break 'outer,
            }
        }
    }
    st.err_len = n as u32;
}

/// Tokenizer-failure class: prefixed exactly `"Invalid JSON: "`.
fn set_json_err(detail: &[u8]) {
    set_err(&[b"Invalid JSON: ", detail]);
}

fn set_alloc_err() {
    set_err(&[b"memory allocation failed: memory.grow refused"]);
}

// ---------------------------------------------------------------------------
// Raw linear-memory access. Addresses come from the CSAW header `prepare`
// wrote (all 8-aligned by layout, but `read_unaligned` costs nothing on
// wasm and keeps the soundness argument local).

/// Read one copyable value from a caller-validated, possibly unaligned byte
/// address. Kept target-independent so the native safety harness executes the
/// same raw-pointer primitive as the Wasm wrappers below.
///
/// # Safety
///
/// `source` must be valid and initialized for `size_of::<T>()` bytes, and its
/// bytes must represent a valid `T`.
unsafe fn read_unaligned<T: Copy>(source: *const u8) -> T {
    // SAFETY: the caller supplies the validity, initialization, and value
    // representation guarantees documented above; unaligned reads impose no
    // additional alignment requirement.
    unsafe { ptr::read_unaligned(source.cast::<T>()) }
}

/// Write one copyable value to a caller-validated, possibly unaligned byte
/// address.
///
/// # Safety
///
/// `destination` must be valid and writable for `size_of::<T>()` bytes.
unsafe fn write_unaligned<T: Copy>(destination: *mut u8, value: T) {
    // SAFETY: the caller supplies the writable-range guarantee documented
    // above; unaligned writes impose no additional alignment requirement.
    unsafe { ptr::write_unaligned(destination.cast::<T>(), value) }
}

/// Copy bytes between caller-validated disjoint regions.
///
/// # Safety
///
/// `source` and `destination` must each be valid for `len` bytes and must not
/// overlap.
unsafe fn copy_bytes(source: *const u8, destination: *mut u8, len: usize) {
    // SAFETY: the caller supplies the validity and disjointness guarantees
    // documented above.
    unsafe { ptr::copy_nonoverlapping(source, destination, len) }
}

/// Move bytes between caller-validated regions that may overlap.
///
/// # Safety
///
/// `source` and `destination` must each be valid for `len` bytes.
unsafe fn move_bytes(source: *const u8, destination: *mut u8, len: usize) {
    // SAFETY: the caller supplies the validity guarantee documented above;
    // `ptr::copy` deliberately permits overlap.
    unsafe { ptr::copy(source, destination, len) }
}

pub(crate) fn load_u32(addr: u32) -> u32 {
    // SAFETY: callers use fixed CSAW-header fields or compiler-emitted table
    // entries inside the module's grown linear-memory layout. The access is
    // read-only and the helper imposes no alignment precondition.
    unsafe { read_unaligned(addr as *const u8) }
}

pub(crate) fn load_f64(addr: u32) -> f64 {
    // SAFETY: callers derive `addr` from a lane or cell region that `prepare`
    // sized inside linear memory. The access is read-only and the helper is
    // unaligned-safe.
    unsafe { read_unaligned(addr as *const u8) }
}

fn load_i64(addr: u32) -> i64 {
    // SAFETY: callers pass an input-table cell address inside the header
    // block `prepare` sized. The access is read-only and the helper is
    // unaligned-safe.
    unsafe { read_unaligned(addr as *const u8) }
}

#[cfg(feature = "broker")]
fn store_u32(addr: u32, v: u32) {
    // SAFETY: callers pass the first bytes of a freed arena block of at
    // least eight bytes; the helper imposes no alignment precondition.
    unsafe { write_unaligned(addr as *mut u8, v) }
}

pub(crate) fn store_i64(addr: u32, v: i64) {
    // SAFETY: callers pass a scratch cell address inside the region
    // `prepare` reserved; the helper imposes no alignment precondition.
    unsafe { write_unaligned(addr as *mut u8, v) }
}

fn store_f64(addr: u32, v: f64) {
    // SAFETY: callers derive `addr` from writable lane/cell regions reserved
    // by `prepare`; the helper imposes no alignment precondition.
    unsafe { write_unaligned(addr as *mut u8, v) }
}

fn store_cell(addr: u32, cell: &[u8; 8]) {
    // SAFETY: `addr` points at a writable eight-byte input-table cell and
    // `cell` is a distinct Rust array, so both regions are valid and disjoint.
    unsafe { copy_bytes(cell.as_ptr(), addr as *mut u8, cell.len()) }
}

// ---------------------------------------------------------------------------
// The allocator family. Exported by the artifact under the public names
// (`alloc`/`dealloc`/`last_error`/`reset`); the `standalone_wasm_` prefix is the blob's
// internal namespace, renamed at the artifact's export section.

/// Bump-allocate on the topmost arena band. `standalone_wasm_alloc(0)` returns a
/// dangling well-aligned pointer; failure returns null.
#[no_mangle]
pub extern "C" fn standalone_wasm_alloc(len: usize) -> *mut u8 {
    // SAFETY: this exported call is synchronous in the no-threads runtime and
    // keeps the sole `STATE` borrow within this function.
    let st = unsafe { arena_init() };
    let Some((base, end)) = allocation_bounds(st.arena_ptr, len, 8) else {
        return ptr::null_mut();
    };
    if len == 0 {
        return base as *mut u8;
    }
    if !ensure(end) {
        return ptr::null_mut();
    }
    st.arena_ptr = end;
    base as *mut u8
}

/// The broker allocator's size classes: class `k` holds freed blocks of
/// `8 << k` bytes, up to 64 MiB.
#[cfg(any(feature = "broker", test))]
const FREE_CLASSES: usize = 24;

/// The free-list class and block size of a broker allocation, or `None` for
/// one that bypasses the free lists (aligned past 8, or past the largest
/// class), whose block is exactly `size` bytes.
#[cfg(any(feature = "broker", test))]
fn size_class(size: usize, align: usize) -> Option<(usize, usize)> {
    if align > 8 {
        return None;
    }
    let block = size.max(8).checked_next_power_of_two()?;
    let class = (block.trailing_zeros() - 3) as usize;
    (class < FREE_CLASSES).then_some((class, block))
}

/// Bytes the arena holds for a broker allocation of `size` at `align`.
#[cfg(any(feature = "broker", test))]
fn block_size(size: usize, align: usize) -> usize {
    size_class(size, align).map_or(size, |(_, block)| block)
}

/// Drop every free-listed block. Called wherever the arena band is rewound
/// or moved under the blocks, so a stale entry is never handed out.
fn forget_free_blocks(st: &mut State) {
    #[cfg(feature = "broker")]
    {
        st.free_heads = [0; FREE_CLASSES];
    }
    #[cfg(not(feature = "broker"))]
    let _ = st;
}

/// Rewind the whole arena band to its floor, dropping every block in it.
#[cfg(feature = "broker")]
pub(crate) fn arena_rewind(st: &mut State) {
    st.arena_ptr = st.arena_lo;
    forget_free_blocks(st);
}

/// The diagnostic an exhausted broker allocation leaves before it traps.
#[cfg(feature = "broker")]
pub(crate) const BROKER_MEMORY_EXHAUSTED: &[u8] =
    b"memory allocation failed: the strategy run exceeded the module's memory maximum";

/// Band headroom the broker keeps for one bar's short-lived allocations
/// (4 MiB), on top of the room it keeps for its trade record to double. A
/// bar that cannot have it is refused with [`BROKER_MEMORY_EXHAUSTED`] as
/// an ordinary error instead of trapping part-way through.
#[cfg(feature = "broker")]
pub(crate) const BROKER_BAR_HEADROOM: u32 = 4 << 20;

/// Record [`BROKER_MEMORY_EXHAUSTED`], then trap.
#[cfg(feature = "broker")]
fn broker_memory_exhausted() -> ! {
    set_err(&[BROKER_MEMORY_EXHAUSTED]);
    core::arch::wasm32::unreachable()
}

/// Allocate `size` bytes at `align` (≥ 8 effective) on the arena band, for
/// the `broker` build's global allocator. A block freed earlier in the run
/// is reused first, split when only a larger one is free: the broker frees
/// short-lived vectors every bar and outgrown ones as its per-bar lanes
/// double, and a plain bump allocator held all of them until the run ended.
///
/// Never returns null: an exhausted memory **traps** (`unreachable`) after
/// leaving [`BROKER_MEMORY_EXHAUSTED`] in the error slot, the
/// infrastructure-class abort the standalone WebAssembly host maps. The
/// broker avoids reaching it: it reserves its per-bar lanes for the whole
/// run when it starts and refuses a bar without [`BROKER_BAR_HEADROOM`]
/// plus room for its trade record to double, both with that error as an
/// ordinary failure, so a trap needs one bar's other allocations to exceed
/// the headroom. Returning null instead would route
/// through `handle_alloc_error` → `panic!` → `core::fmt`, whose vtables
/// need the element section the runtime-blob splice rejects — and because
/// this can be proven never-null, LTO eliminates that path entirely.
#[cfg(feature = "broker")]
#[inline(never)]
pub(crate) fn arena_alloc_aligned(size: usize, align: usize) -> *mut u8 {
    // SAFETY: allocation is synchronous and non-reentrant; callers do not
    // allocate while retaining a reference derived from `STATE`.
    let st = unsafe { arena_init() };
    let class = size_class(size, align);
    if let Some((class, _)) = class {
        // The smallest free block that fits: one of this class, or a larger
        // one split in halves, whose unused halves go back on the lower
        // lists. Splitting reuses the blocks a doubling vector leaves behind.
        let mut from = class;
        while from < FREE_CLASSES && st.free_heads[from] == 0 {
            from += 1;
        }
        if from < FREE_CLASSES {
            let head = st.free_heads[from];
            st.free_heads[from] = load_u32(head);
            while from > class {
                from -= 1;
                let half = head + (8u32 << from);
                store_u32(half, st.free_heads[from]);
                st.free_heads[from] = half;
            }
            return head as *mut u8;
        }
    }
    let block = class.map_or(size, |(_, block)| block);
    let Some((base, end)) = allocation_bounds(st.arena_ptr, block, align.max(8)) else {
        broker_memory_exhausted()
    };
    if block == 0 {
        return base as *mut u8;
    }
    if !ensure(end) {
        broker_memory_exhausted()
    }
    st.arena_ptr = end;
    base as *mut u8
}

/// Free a broker allocation: rewind the band when it is the top block,
/// otherwise put it on its class's free list (a block outside every class
/// stays unused until the next evaluation rewinds the band).
#[cfg(feature = "broker")]
#[inline(never)]
pub(crate) fn arena_free(ptr_: *mut u8, size: usize, align: usize) {
    // SAFETY: allocation is synchronous and non-reentrant; callers do not
    // allocate while retaining a reference derived from `STATE`.
    let st = unsafe { arena_init() };
    let lo = ptr_ as u32;
    if lo < st.arena_lo || lo >= st.arena_ptr {
        return;
    }
    let Ok(block) = u32::try_from(block_size(size, align)) else {
        return;
    };
    if lo.checked_add(block) == Some(st.arena_ptr) {
        st.arena_ptr = lo;
        return;
    }
    if let Some((class, _)) = size_class(size, align) {
        store_u32(lo, st.free_heads[class]);
        st.free_heads[class] = lo;
    }
}

/// Resize the broker allocation at `ptr` from `old` to `new` bytes in place:
/// always when its block already holds `new` bytes, and by growing the band
/// when it is the top block. False leaves everything as it was, and the
/// caller moves the allocation instead.
#[cfg(feature = "broker")]
#[inline(never)]
pub(crate) fn arena_resize(ptr_: *mut u8, old: usize, new: usize, align: usize) -> bool {
    // SAFETY: allocation is synchronous and non-reentrant; callers do not
    // allocate while retaining a reference derived from `STATE`.
    let st = unsafe { arena_init() };
    let (Ok(old), Ok(new)) = (
        u32::try_from(block_size(old, align)),
        u32::try_from(block_size(new, align)),
    ) else {
        return false;
    };
    let lo = ptr_ as u32;
    let top = lo >= st.arena_lo && lo.checked_add(old) == Some(st.arena_ptr);
    if !top {
        return new <= old;
    }
    let Some(end) = lo.checked_add(new) else {
        return false;
    };
    if !ensure(end) {
        return false;
    }
    st.arena_ptr = end;
    true
}

/// Whether the band can still grow `headroom` bytes past its top.
#[cfg(feature = "broker")]
pub(crate) fn arena_has_headroom(headroom: u32) -> bool {
    // SAFETY: synchronous and non-reentrant; the borrow ends in this call.
    let st = unsafe { arena_init() };
    st.arena_ptr.checked_add(headroom).is_some_and(ensure)
}

/// LIFO rewind iff `[ptr, ptr+len)` is the top allocation; otherwise a
/// no-op, which is what makes the host's dealloc(input) after
/// dealloc(output) sequence land back at the band start.
#[no_mangle]
pub extern "C" fn standalone_wasm_dealloc(ptr_: *mut u8, len: usize) {
    // SAFETY: this exported call is synchronous in the no-threads runtime and
    // keeps the sole `STATE` borrow within this function.
    let st = unsafe { arena_init() };
    if len == 0 {
        return;
    }
    let Ok(len) = u32::try_from(len) else {
        return;
    };
    let lo = ptr_ as u32;
    if let Some(end) = lo.checked_add(len) {
        if end == st.arena_ptr && lo >= st.arena_lo {
            st.arena_ptr = lo;
        }
    }
}

/// Packed `(ptr << 32) | len` of the UTF-8 diagnostic, 0 if none. The
/// buffer is module-owned: it is static and never allocated.
#[no_mangle]
pub extern "C" fn standalone_wasm_last_error() -> u64 {
    // SAFETY: this exported call is synchronous in the no-threads runtime and
    // keeps the sole `STATE` borrow within this function.
    let st = unsafe { state() };
    if st.err_len == 0 {
        return 0;
    }
    ((st.err_buf.as_ptr() as u64) << 32) | st.err_len as u64
}

/// Full reset: rewind the arena to its floor and clear the error
/// slot. Post-reset `standalone_wasm_last_error()` is 0.
#[no_mangle]
pub extern "C" fn standalone_wasm_reset() {
    // SAFETY: this exported call is synchronous in the no-threads runtime and
    // keeps the sole `STATE` borrow within this function.
    let st = unsafe { state() };
    st.arena_lo = arena_floor();
    st.arena_ptr = st.arena_lo;
    forget_free_blocks(st);
    st.err_len = 0;
    st.resident_valid = false;
    st.resident_reuse = false;
}

/// Move the arena band above `min_base` (glue: `heap_end + pad`, read from
/// the header after `prepare`). The band holds only the live input JSON at
/// this point, so one memmove relocates everything; the return value is the
/// non-negative byte delta the glue adds to its JSON pointer (0 = no move),
/// or −1 when growth was refused (error slot set, infrastructure class).
#[no_mangle]
pub extern "C" fn standalone_wasm_arena_reloc(min_base: u32) -> i32 {
    // SAFETY: this exported call is synchronous in the no-threads runtime. On
    // either error branch below, `st` is dead before `set_alloc_err` takes a
    // fresh `STATE` borrow; the success path keeps this sole borrow local.
    let st = unsafe { arena_init() };
    let Some((target, _)) = allocation_bounds(min_base.max(arena_floor()), 0, 8) else {
        set_alloc_err();
        return -1;
    };
    if st.arena_lo >= target {
        return 0;
    }
    let Some(delta) = relocation_delta(st.arena_lo, target) else {
        set_alloc_err();
        return -1;
    };
    let live = st.arena_ptr - st.arena_lo;
    let Some(end) = target.checked_add(live) else {
        set_alloc_err();
        return -1;
    };
    if !ensure(end) {
        set_alloc_err();
        return -1;
    }
    // Overlap is possible (target may sit inside the old band's tail), so
    // this must be a memmove, not a memcpy.
    // SAFETY: `[arena_lo, arena_lo + live)` is the initialized live arena;
    // `ensure(end)` made `[target, target + live)` writable. `ptr::copy`
    // deliberately permits the possible overlap described above.
    unsafe { move_bytes(st.arena_lo as *const u8, target as *mut u8, live as usize) };
    st.arena_lo = target;
    st.arena_ptr = target + live;
    forget_free_blocks(st);
    delta
}

/// Map a non-OK `prepare`/`run` status to the error slot:
/// module-internal indicator conditions get the exact
/// `"Indicator failure: "` prefix; resource/layout refusals stay
/// infrastructure-class (unprefixed).
#[no_mangle]
pub extern "C" fn standalone_wasm_set_status_error(code: i32) {
    match code {
        status::BUDGET_EXCEEDED => {
            set_err(&[b"Indicator failure: per-bar instruction budget exceeded"])
        }
        status::RUN_BUDGET_EXCEEDED => {
            set_err(&[b"Indicator failure: cumulative instruction budget exceeded"])
        }
        status::HISTORY_LIMIT => {
            set_err(&[b"Indicator failure: history buffer limit exceeded (max_bars_back)"])
        }
        status::INVALID_TA_LENGTH => set_err(&[b"Indicator failure: TA input length out of range"]),
        status::SECURITY_TIMEFRAME_UNAVAILABLE => set_err(&[
            b"Indicator failure: this request.security timeframe is not available in standalone WebAssembly",
        ]),
        status::SECURITY_LENGTH_OUT_OF_RANGE => {
            set_err(&[b"Indicator failure: request.security length is out of range"])
        }
        status::INT_FRACTION_RANGE => set_err(&[
            b"Indicator failure: a whole number too large to hold exactly met the result of dividing two whole numbers",
        ]),
        status::SECURITY_SESSION_UNSETTLED => set_err(&[
            b"Indicator failure: where this market's session starts each requested bucket is not settled in PineWASM yet",
        ]),
        status::SECURITY_TIMEZONE_UNSUPPORTED => set_err(&[
            b"Indicator failure: standalone WebAssembly groups bars only on a fixed-offset exchange clock or a time zone the module carries, and this request's timezone is neither",
        ]),
        status::SECURITY_CALENDAR_CHART => set_err(&[
            b"Indicator failure: standalone WebAssembly does not regroup a monthly chart into calendar weeks",
        ]),
        status::SECURITY_BAR_OUTSIDE_SESSION => set_err(&[
            b"Indicator failure: a bar opens outside this market's session, so no requested bucket holds it",
        ]),
        status::SECURITY_CLOCK_CHANGE => set_err(&[
            b"Indicator failure: the exchange's clock changes during these bars, and where a requested bucket starts across a repeated or skipped hour is not settled in PineWASM yet",
        ]),
        status::HEAP_REROUTE => set_err(&[b"Indicator failure: native heap error"]),
        status::ALLOC_FAILED => set_alloc_err(),
        status::TOO_MANY_BARS => set_err(&[b"too many bars for layout arithmetic"]),
        other => {
            let mut buf = itoa::Buffer::new();
            set_err(&[b"unexpected status ", buf.format(other).as_bytes()]);
        }
    }
}

/// Refuse a request that would execute `bars` bars when the artifact admits
/// at most `limit`: the per-artifact bound under which its erased drawing
/// constructors provably stay inside the interpreter's heap caps (the
/// compiler bakes `limit` into the entry point and publishes it as
/// `max_bars` in the `pinewasm_capabilities` section). A request error, not
/// an indicator failure: the same request on fewer bars is accepted.
#[no_mangle]
pub extern "C" fn standalone_wasm_set_bar_bound_error(bars: u32, limit: u32) {
    let mut have = itoa::Buffer::new();
    let mut max = itoa::Buffer::new();
    set_err(&[
        b"request executes ",
        have.format(bars).as_bytes(),
        b" bars, but this artifact's drawing allocation bound admits at most ",
        max.format(limit).as_bytes(),
        b" (pinewasm_capabilities max_bars)",
    ]);
}

// ---------------------------------------------------------------------------
// JSON scanner. One implementation, two passes: `standalone_wasm_scan` validates the
// whole document and extracts version/fraction/bar-count; `standalone_wasm_fill_lanes`
// re-walks the (now known-valid) text and writes lanes and the input table.
// Errors set the slot at the failure site and unwind as `Err(())`.

/// Nesting bound: the wire format needs 3 levels; the shadow stack under the
/// standalone blob build is one page, so recursion is bounded well below it.
const MAX_DEPTH: u32 = 32;

struct Scan<'a> {
    b: &'a [u8],
    pos: usize,
}

/// Uniform tokenizer failure: sets the slot, returns the `Err` the caller
/// propagates.
fn bad<T>(detail: &[u8]) -> Result<T, ()> {
    set_json_err(detail);
    Err(())
}

impl<'a> Scan<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, want: u8) -> bool {
        if self.peek() == Some(want) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, want: u8, detail: &'static [u8]) -> Result<(), ()> {
        if self.eat(want) {
            Ok(())
        } else {
            bad(detail)
        }
    }

    /// `true`/`false`/`null`, first byte already peeked.
    fn literal(&mut self, word: &'static [u8]) -> Result<(), ()> {
        match self.b.get(self.pos..self.pos + word.len()) {
            Some(got) if got == word => {
                self.pos += word.len();
                Ok(())
            }
            _ => bad(b"bad literal"),
        }
    }

    /// A string token; returns the content span (quotes excluded, escapes
    /// left raw — keys are matched as raw bytes, so an escaped key simply
    /// fails to match and is ignored like any unknown key).
    fn string(&mut self) -> Result<(usize, usize), ()> {
        self.expect(b'"', b"expected string")?;
        let start = self.pos;
        loop {
            match self.peek() {
                None => return bad(b"unterminated string"),
                Some(b'"') => {
                    let end = self.pos;
                    self.pos += 1;
                    return Ok((start, end));
                }
                Some(b'\\') => {
                    self.pos += 1;
                    match self.peek() {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                            self.pos += 1
                        }
                        Some(b'u') => {
                            self.pos += 1;
                            for _ in 0..4 {
                                if !matches!(self.peek(), Some(c) if c.is_ascii_hexdigit()) {
                                    return bad(b"bad unicode escape");
                                }
                                self.pos += 1;
                            }
                        }
                        _ => return bad(b"bad escape"),
                    }
                }
                Some(c) if c < 0x20 => return bad(b"control character in string"),
                Some(_) => self.pos += 1,
            }
        }
    }

    /// A number token per the JSON grammar; returns its span.
    fn number(&mut self) -> Result<(usize, usize), ()> {
        let start = self.pos;
        self.eat(b'-');
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return bad(b"bad number"),
        }
        if self.eat(b'.') {
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return bad(b"bad number");
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return bad(b"bad number");
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        Ok((start, self.pos))
    }

    /// Validate and skip any value. Leading whitespace already skipped.
    fn value(&mut self, depth: u32) -> Result<(), ()> {
        if depth > MAX_DEPTH {
            return bad(b"nesting too deep");
        }
        match self.peek() {
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.eat(b'}') {
                    return Ok(());
                }
                loop {
                    self.string()?;
                    self.skip_ws();
                    self.expect(b':', b"expected ':'")?;
                    self.skip_ws();
                    self.value(depth + 1)?;
                    self.skip_ws();
                    if self.eat(b',') {
                        self.skip_ws();
                        continue;
                    }
                    return self.expect(b'}', b"expected ',' or '}'");
                }
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.eat(b']') {
                    return Ok(());
                }
                loop {
                    self.value(depth + 1)?;
                    self.skip_ws();
                    if self.eat(b',') {
                        self.skip_ws();
                        continue;
                    }
                    return self.expect(b']', b"expected ',' or ']'");
                }
            }
            Some(b'"') => self.string().map(drop),
            Some(b't') => self.literal(b"true"),
            Some(b'f') => self.literal(b"false"),
            Some(b'n') => self.literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.number().map(drop),
            Some(_) => bad(b"unexpected byte"),
            None => bad(b"truncated input"),
        }
    }

    fn span(&self, (start, end): (usize, usize)) -> &'a [u8] {
        self.b.get(start..end).unwrap_or(&[])
    }

    /// Exact f64 of a number token (core's correctly-rounded `dec2flt`;
    /// the token already matched the JSON grammar, a strict subset of
    /// Rust's float grammar, so parse failure is unreachable in practice).
    fn f64_of(&self, span: (usize, usize)) -> Result<f64, ()> {
        let bytes = self.span(span);
        // SAFETY: the tokenizer admits only ASCII bytes into number tokens.
        let text = unsafe { core::str::from_utf8_unchecked(bytes) };
        match text.parse::<f64>() {
            Ok(v) => Ok(v),
            Err(_) => bad(b"bad number"),
        }
    }

    /// Exact i64 of a number token. Integer-form tokens accumulate
    /// digit-by-digit (checked, so i64::MIN..=MAX round-trips exactly);
    /// float-form tokens (`14.0`, `1e3`) are accepted iff integral.
    fn i64_of(&self, span: (usize, usize)) -> Result<i64, ()> {
        let bytes = self.span(span);
        let (neg, digits) = match bytes.split_first() {
            Some((b'-', rest)) => (true, rest),
            _ => (false, bytes),
        };
        if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
            let mut acc: i64 = 0;
            for &d in digits {
                acc = acc
                    .checked_mul(10)
                    .and_then(|a| a.checked_sub((d - b'0') as i64))
                    .ok_or(())
                    .or_else(|_| bad(b"integer out of range"))?;
            }
            // Accumulated negative to reach i64::MIN without overflow.
            return if neg {
                Ok(acc)
            } else {
                acc.checked_neg()
                    .ok_or(())
                    .or_else(|_| bad(b"integer out of range"))
            };
        }
        let v = self.f64_of(span)?;
        // Exact-integral gate: representable, in range, no fraction.
        if v.is_finite() && (-9.007_199_254_740_992e15..=9.007_199_254_740_992e15).contains(&v) {
            let i = v as i64;
            if i as f64 == v {
                return Ok(i);
            }
        }
        set_err(&[b"number is not an integer"]);
        Err(())
    }
}

// ---------------------------------------------------------------------------
// Pass one: validate + count.

/// The four recognized top-level IN keys, as a presence bitmask. `version`,
/// `params`, and `bars` are required; `fraction` is optional and tracked only
/// so a repeat is caught. Required-field omissions remain input errors.
mod in_key {
    pub const VERSION: u32 = 1 << 0;
    pub const FRACTION: u32 = 1 << 1;
    pub const BARS: u32 = 1 << 2;
    pub const PARAMS: u32 = 1 << 3;
}

/// Claim a recognized top-level key, refusing a repeat (infrastructure
/// class, key named).
///
/// Reject rather than last-wins for two reasons. The module parses strictly
/// everywhere else, and neither this ABI nor RFC 8259 pins which occurrence
/// of a duplicate name wins — so "last wins" would be a rule [`scan_pass`]
/// and [`fill_pass`] would each have to implement, independently, forever.
/// They cannot disagree about a document that never reaches `fill_pass`: a
/// second `"bars"` used to add its elements to this pass's count while
/// `fill_pass` restarted its bar cursor at 0, so `slice_end` ran past the
/// bars actually written and stale lane bytes serialized as phantom signals.
///
/// Duplicated UNKNOWN keys stay tolerated: an unknown key is accepted and
/// ignored, so a second occurrence of one changes nothing in
/// either pass.
fn claim(seen: &mut u32, flag: u32, name: &'static [u8]) -> Result<(), ()> {
    if *seen & flag != 0 {
        set_err(&[b"duplicate top-level key: ", name]);
        return Err(());
    }
    *seen |= flag;
    Ok(())
}

/// Validate the IN document at `[ptr, ptr+len)`, count bars, and apply the
/// version/fraction rules. Returns `slice_end = max(1, floor(n × fraction))`
/// or −1 with the error slot set.
///
/// Also the per-evaluate prologue: clears the previous call's
/// error slot and drops any arena allocation above the live input buffer —
/// the previous output, if the host leaked it — so a resident instance
/// cannot grow monotonically.
///
/// # Safety
///
/// `ptr_` must point to `len` initialized bytes in this module's linear
/// memory, obtained from [`standalone_wasm_alloc`], for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_scan(ptr_: *const u8, len: usize) -> i64 {
    // SAFETY: this exported call is synchronous in the no-threads runtime. On
    // either invalid-range branch, `st` is dead before `set_err` takes a fresh
    // `STATE` borrow; the accepted range keeps this sole borrow local.
    let st = unsafe { arena_init() };
    st.err_len = 0;
    st.resident_reuse = st.resident_valid;
    st.resident_valid = false;
    let Some((lo, end)) = linear_memory_range(ptr_, len) else {
        set_err(&[b"input buffer is outside linear memory"]);
        return -1;
    };
    if lo < st.arena_lo || end > st.arena_ptr {
        set_err(&[b"input buffer is outside the active arena"]);
        return -1;
    }
    st.arena_ptr = end;

    // SAFETY: `linear_memory_range` checked the slice invariants and the arena
    // bounds above prove the host-owned range is an active allocation.
    let text = unsafe { core::slice::from_raw_parts(ptr_, len) };
    match scan_input(text) {
        Ok(slice_end) => slice_end as i64,
        Err(()) => -1,
    }
}

/// Versioned bulk input: magic[8], bar count u32, metadata length u32,
/// metadata JSON padded to 8 bytes, then six little-endian f64 lanes.
/// Metadata retains the JSON parameter/economics contract, without bars or
/// fraction. Shape and allocation ranges are checked before any lane access.
const BINARY_MAGIC: &[u8; 8] = b"PWSWBIN1";
/// Optional resident-data protocol through the existing ABI-v1 entry point.
/// BIN2 uploads lanes plus an opaque nonzero u64 dataset id; REF1 contains
/// only metadata and refers to the most recent successful upload on this
/// instance. Both add the id at byte 16, before metadata at byte 24.
const RESIDENT_UPLOAD_MAGIC: &[u8; 8] = b"PWSWBIN2";
const RESIDENT_REFERENCE_MAGIC: &[u8; 8] = b"PWSWREF1";

pub(crate) fn is_binary_input(bytes: &[u8]) -> bool {
    bytes.starts_with(BINARY_MAGIC)
        || bytes.starts_with(RESIDENT_UPLOAD_MAGIC)
        || bytes.starts_with(RESIDENT_REFERENCE_MAGIC)
}

pub(crate) struct BinaryInput<'a> {
    bars: u32,
    pub(crate) metadata: &'a [u8],
    lanes: &'a [u8],
    dataset_id: Option<u64>,
    reference: bool,
}

pub(crate) fn binary_input(bytes: &[u8]) -> Result<BinaryInput<'_>, ()> {
    let invalid = || set_err(&[b"invalid binary input layout"]);
    let read = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let bars = read(8).ok_or_else(invalid)?;
    let metadata_len = read(12).ok_or_else(invalid)? as usize;
    let reference = bytes.starts_with(RESIDENT_REFERENCE_MAGIC);
    let resident = reference || bytes.starts_with(RESIDENT_UPLOAD_MAGIC);
    let metadata_start = if resident { 24usize } else { 16usize };
    let dataset_id = if resident {
        let value = u64::from_le_bytes(
            bytes
                .get(16..24)
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
        );
        if value == 0 {
            return bad(b"resident dataset id must be nonzero");
        }
        Some(value)
    } else {
        None
    };
    let metadata_end = metadata_start
        .checked_add(metadata_len)
        .ok_or_else(invalid)?;
    let lanes_start = metadata_end.checked_add(7).ok_or_else(invalid)? & !7;
    let lanes_len = if reference {
        0
    } else {
        (bars as usize).checked_mul(48).ok_or_else(invalid)?
    };
    let end = lanes_start.checked_add(lanes_len).ok_or_else(invalid)?;
    if !is_binary_input(bytes) || bars == 0 || end != bytes.len() {
        invalid();
        return Err(());
    }
    Ok(BinaryInput {
        bars,
        metadata: bytes
            .get(metadata_start..metadata_end)
            .ok_or_else(invalid)?,
        lanes: bytes.get(lanes_start..end).ok_or_else(invalid)?,
        dataset_id,
        reference,
    })
}

fn scan_input(text: &[u8]) -> Result<u32, ()> {
    if is_binary_input(text) {
        let input = binary_input(text)?;
        if input.reference {
            // SAFETY: short synchronous read, ending before parser/error calls.
            let st = unsafe { state() };
            if !st.resident_reuse
                || Some(st.resident_id) != input.dataset_id
                || st.resident_bars != input.bars
            {
                return bad(b"resident dataset reference is stale or missing");
            }
        }
        scan_pass(input.metadata, Some(input.bars))
    } else {
        scan_pass(text, None)
    }
}

fn scan_pass(text: &[u8], binary_bars: Option<u32>) -> Result<u32, ()> {
    let s = &mut Scan { b: text, pos: 0 };
    let mut n_bars: u32 = binary_bars.unwrap_or(0);
    let mut seen: u32 = if binary_bars.is_some() {
        in_key::BARS
    } else {
        0
    };
    let mut fraction: f64 = 1.0;

    s.skip_ws();
    s.expect(b'{', b"expected object")?;
    s.skip_ws();
    if !s.eat(b'}') {
        loop {
            let key = s.string()?;
            s.skip_ws();
            s.expect(b':', b"expected ':'")?;
            s.skip_ws();
            match s.span(key) {
                b"bars" | b"fraction" if binary_bars.is_some() => {
                    return bad(b"binary metadata must omit bars and fraction");
                }
                b"version" => {
                    claim(&mut seen, in_key::VERSION, b"version")?;
                    let span = s.number()?;
                    let v = s.f64_of(span)?;
                    if v != 1.0 {
                        set_err(&[b"unsupported input version (expected 1)"]);
                        return Err(());
                    }
                }
                b"fraction" => {
                    claim(&mut seen, in_key::FRACTION, b"fraction")?;
                    let span = s.number()?;
                    fraction = s.f64_of(span)?;
                    if !fraction.is_finite() || fraction <= 0.0 || fraction > 1.0 {
                        set_err(&[b"fraction out of range (expected 0 < fraction <= 1)"]);
                        return Err(());
                    }
                }
                b"bars" => {
                    claim(&mut seen, in_key::BARS, b"bars")?;
                    s.expect(b'[', b"bars must be an array")?;
                    s.skip_ws();
                    if !s.eat(b']') {
                        loop {
                            if s.peek() != Some(b'{') {
                                // A well-formed non-object element is a shape
                                // error; anything else is a tokenizer error
                                // and keeps the `Invalid JSON: ` class.
                                s.value(1)?;
                                set_err(&[b"bars elements must be objects"]);
                                return Err(());
                            }
                            s.value(1)?;
                            n_bars = n_bars.saturating_add(1);
                            s.skip_ws();
                            if s.eat(b',') {
                                s.skip_ws();
                                continue;
                            }
                            s.expect(b']', b"expected ',' or ']'")?;
                            break;
                        }
                    }
                }
                b"params" => {
                    claim(&mut seen, in_key::PARAMS, b"params")?;
                    if s.peek() != Some(b'{') {
                        set_err(&[b"params must be an object"]);
                        return Err(());
                    }
                    s.value(0)?;
                }
                // Accept-and-ignore every unknown or inapplicable optional
                // field, including `override_kernel: null`
                // and `emit_debug`.
                _ => s.value(0)?,
            }
            s.skip_ws();
            if s.eat(b',') {
                s.skip_ws();
                continue;
            }
            s.expect(b'}', b"expected ',' or '}'")?;
            break;
        }
    }
    s.skip_ws();
    if s.pos != text.len() {
        return bad(b"trailing data");
    }

    // The three REQUIRED IN fields, in schema order. `fraction`,
    // `override_kernel` and `emit_debug` are optional; everything named as
    // required is checked here, and its omission is
    // an input error rather than a default.
    if seen & in_key::VERSION == 0 {
        set_err(&[b"missing required field: version"]);
        return Err(());
    }
    if seen & in_key::PARAMS == 0 {
        set_err(&[b"missing required field: params"]);
        return Err(());
    }
    if seen & in_key::BARS == 0 {
        set_err(&[b"missing required field: bars"]);
        return Err(());
    }
    if n_bars == 0 {
        set_err(&[b"bars array is empty"]);
        return Err(());
    }
    // Prefix rule: the cast truncates toward zero, which for a
    // non-negative product is exactly `floor`.
    let slice_end = ((n_bars as f64) * fraction) as u32;
    Ok(slice_end.max(1))
}

// ---------------------------------------------------------------------------
// Pass two: the key table and lane filling.

/// Cell-encoding kind codes carried by the key table (see the byte layout on
/// [`standalone_wasm_fill_lanes`]). 0–2 mirror the input-table encodings the artifact's
/// reads expect (`body.rs` `emit_read_input`): float/price cells are f64,
/// int/time/enum cells are exact little-endian i64, bool cells are f64 0/1.
/// 3 is not an input-table entry at all: it directs a builtin-lane copy into
/// an `input.source` lane.
mod kind {
    pub const F64: u8 = 0;
    pub const I64: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const SRC: u8 = 3;
    /// A same-symbol `request.security` lane (see [`fill_security_lane`]).
    pub const SEC: u8 = 4;

    /// Kinds below this carry a scalar input-table cell and a wire key.
    pub const FIRST_LANE_KIND: u8 = SRC;
}

struct KeyEntry<'a> {
    kind: u8,
    /// `kind` 0–2: input index (table cell at `INPUT_TABLE_BASE + index*8`).
    /// `kind` 3–4: lane ordinal `j` (the lane written is `6 + j`).
    index: u32,
    /// `kind` 0–2: the declaration's default, already cell-encoded.
    /// `kind` 3: bytes 0–3 are the LE u32 builtin lane to copy (0–5).
    /// `kind` 4: byte 0 is the source code (9 = a compound expression),
    /// byte 1 the flags, bytes 2–5 the timeframe (see [`security_seconds`]),
    /// bytes 6–7 the index of the lane's status cell in the scratch region
    /// (LE u16).
    cell: [u8; 8],
    /// `kind` 0–3: the derived wire key (`derive_keys` slug), matched
    /// byte-for-byte against `params` keys. `kind` 4: a payload counted in
    /// 8-byte words: a header word (option count and ta slot count, both
    /// LE u16), the per-option timeframe table, then the expression
    /// program (either may be empty).
    key: &'a [u8],
}

/// Walk one entry; `Ok(None)` at end of table. A short or misaligned table
/// is a compiler-side defect, reported unprefixed (infrastructure class).
fn key_entry<'a>(tab: &'a [u8], pos: &mut usize) -> Result<Option<KeyEntry<'a>>, ()> {
    if *pos == tab.len() {
        return Ok(None);
    }
    let head = tab.get(*pos..*pos + 12).ok_or(()).map_err(|_| {
        set_err(&[b"malformed key table"]);
    })?;
    let mut it = head.iter().copied();
    let kind = it.next().unwrap_or(0);
    let key_len = it.next().unwrap_or(0) as usize;
    let lo = it.next().unwrap_or(0);
    let hi = it.next().unwrap_or(0);
    let index = u32::from(lo) | (u32::from(hi) << 8);
    let mut cell = [0u8; 8];
    for slot in cell.iter_mut() {
        *slot = it.next().unwrap_or(0);
    }
    // A `request.security` entry's payload is counted in 8-byte words, so
    // an option table and an expression program fit the one length byte.
    let key_len = if kind == kind::SEC {
        key_len * 8
    } else {
        key_len
    };
    let key = tab
        .get(*pos + 12..*pos + 12 + key_len)
        .ok_or(())
        .map_err(|_| {
            set_err(&[b"malformed key table"]);
        })?;
    *pos += 12 + key_len;
    Ok(Some(KeyEntry {
        kind,
        index,
        cell,
        key,
    }))
}

/// Second parse pass: write the input table and the builtin/source lanes
/// directly, internalizing the host-side write sequence of `run_aot`
/// (`tests/differential.rs`) and host loaders.
///
/// # Key-table byte layout (defined here; emitted by `emit.rs` as a data
/// segment)
///
/// A packed sequence of entries, no padding, little-endian, `keytab_len`
/// bytes total; entry count is implicit. Each entry:
///
/// | offset | size | field |
/// |---|---|---|
/// | 0 | 1 | `kind` — compiler-emitted cell-encoding code |
/// | 1 | 1 | `key_len` — derived-key byte length |
/// | 2 | 2 | `index` (u16 LE) — input index, or source-lane ordinal for kind 3 |
/// | 4 | 8 | default cell — 8 input-table bytes (kinds 0–2), or LE u32 builtin lane in bytes 0–3 (kind 3) |
/// | 12 | `key_len` | the derived key (UTF-8 slug, matched as raw bytes) |
///
/// Fill order: every entry's default first, then the wire `params` overlay
/// (unknown wire keys ignored), then bars into the builtin lanes (only
/// `0..slice_end`; missing `volume` = NaN; `time`/`timestamp` both
/// accepted, i64 ms stored as exact f64), then kind-3 builtin-lane copies
/// into the `input.source` lanes. Returns 0, or −1 with the error slot set.
///
/// # Safety
///
/// `json_ptr` must point to `json_len` initialized bytes in this module's
/// linear memory. `keytab_ptr` must point to an initialized, compiler-emitted
/// key table of `keytab_len` bytes. Both regions must remain valid for the
/// duration of the call and must be disjoint from the input-table and
/// builtin/source-lane cells that this function writes. The emitted caller
/// establishes that separation by relocating the JSON into the active arena
/// above the complete run layout and materializing the key table below the
/// lane floor before calling this function.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_lanes(
    json_ptr: *const u8,
    json_len: usize,
    slice_end: u32,
    keytab_ptr: *const u8,
    keytab_len: usize,
) -> i32 {
    if linear_memory_range(json_ptr, json_len).is_none()
        || linear_memory_range(keytab_ptr, keytab_len).is_none()
    {
        set_err(&[b"lane input range is outside linear memory"]);
        return -1;
    }
    // SAFETY: `linear_memory_range` checked the JSON slice invariants; the
    // function contract additionally keeps the relocated input live.
    let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };
    // SAFETY: `linear_memory_range` checked the table slice invariants; the
    // compiler-emitted table remains initialized and immutable during the call.
    let tab = unsafe { core::slice::from_raw_parts(keytab_ptr, keytab_len) };
    let result = if is_binary_input(text) {
        binary_input(text).and_then(|input| {
            if input.bars != slice_end || input.bars != load_u32(OFF_BARS) {
                return bad(b"binary bar count does not match prepared layout");
            }
            if input.reference {
                // prepare may reset execution state, but must retain the same
                // primary-lane layout. No host-supplied pointer is accepted.
                // SAFETY: this borrow ends before fill_pass or any error call.
                let st = unsafe { state() };
                if !st.resident_reuse
                    || Some(st.resident_id) != input.dataset_id
                    || st.resident_bars != slice_end
                    || st.resident_base != load_u32(OFF_BUILTIN_BASE)
                {
                    return bad(b"resident dataset layout changed");
                }
            }
            fill_pass(
                input.metadata,
                slice_end,
                tab,
                if input.reference {
                    None
                } else {
                    Some(input.lanes)
                },
            )?;
            if let Some(id) = input.dataset_id {
                // SAFETY: fill_pass completed all validation and writes. Only
                // scalar fields are retained, never a Rust slice or reference.
                let st = unsafe { state() };
                st.resident_id = id;
                st.resident_bars = slice_end;
                st.resident_base = load_u32(OFF_BUILTIN_BASE);
                st.resident_valid = true;
                st.resident_reuse = false;
            }
            Ok(())
        })
    } else {
        fill_pass(text, slice_end, tab, None)
    };
    match result {
        Ok(()) => 0,
        Err(()) => -1,
    }
}

fn fill_pass(
    text: &[u8],
    slice_end: u32,
    tab: &[u8],
    binary_lanes: Option<&[u8]>,
) -> Result<(), ()> {
    #[cfg(feature = "broker")]
    {
        // SAFETY: this synchronous fill pass owns the short state borrow.
        let st = unsafe { state() };
        st.mincontract = 1.0;
        st.symbol_currency = 0;
        st.pointvalue = 1.0;
        st.include_results = false;
        st.binary_results = false;
        st.objective_results = false;
        st.trade_results = false;
        st.symbol_currency_len = 0;
    }
    let mut economics_seen = 0u32;
    let bars = load_u32(OFF_BARS);
    let builtin_base = load_u32(OFF_BUILTIN_BASE);
    let lane_addr = |lane: u32, bar: u32| builtin_base + lane * 8 * bars + bar * 8;
    let fill = slice_end.min(bars);

    // Defaults for every scalar input.
    let mut pos = 0usize;
    while let Some(entry) = key_entry(tab, &mut pos)? {
        if entry.kind < kind::FIRST_LANE_KIND {
            store_cell(INPUT_TABLE_BASE + entry.index * 8, &entry.cell);
        }
    }

    // One top-level walk: `params` overlays the table, `bars` fills lanes.
    // Structure was validated by `scan_pass`, but every shape check is
    // repeated (cheap) so a bug here degrades to an error, never UB.
    let s = &mut Scan { b: text, pos: 0 };
    s.skip_ws();
    s.expect(b'{', b"expected object")?;
    s.skip_ws();
    if !s.eat(b'}') {
        loop {
            let key = s.string()?;
            s.skip_ws();
            s.expect(b':', b"expected ':'")?;
            s.skip_ws();
            match s.span(key) {
                #[cfg(feature = "broker")]
                b"currency" => {
                    if economics_seen & 64 != 0 {
                        return bad(b"duplicate currency field");
                    }
                    economics_seen |= 64;
                    let span = s.string()?;
                    let value = s.span(span);
                    if value.is_empty()
                        || value.len() > 8
                        || !value.iter().all(u8::is_ascii_uppercase)
                    {
                        return bad(b"currency must be an uppercase quote currency code");
                    }
                    let code = if value.len() == 3 {
                        u32::from(value[0])
                            | (u32::from(value[1]) << 8)
                            | (u32::from(value[2]) << 16)
                    } else {
                        0
                    };
                    // SAFETY: the parser owns the short synchronous state borrow.
                    let st = unsafe { state() };
                    st.symbol_currency = code;
                    // At most eight bytes, checked above; the text itself is
                    // kept for the compact trade record to report.
                    for (slot, byte) in st.symbol_currency_text.iter_mut().zip(value) {
                        *slot = *byte;
                    }
                    st.symbol_currency_len = value.len() as u8;
                }
                b"mintick" | b"mincontract" | b"pointvalue" => {
                    let field = s.span(key);
                    let flag = if field == b"mintick" {
                        1
                    } else if field == b"mincontract" {
                        2
                    } else {
                        4
                    };
                    if economics_seen & flag != 0 {
                        return bad(b"duplicate symbol economics field");
                    }
                    economics_seen |= flag;
                    let span = s.number()?;
                    let value = s.f64_of(span)?;
                    if !value.is_finite() || value <= 0.0 {
                        return bad(b"symbol economics must be positive finite numbers");
                    }
                    if flag == 1 {
                        store_f64(0x38, value);
                    } else {
                        #[cfg(feature = "broker")]
                        {
                            // SAFETY: this borrow ends before continuing the parser.
                            let st = unsafe { state() };
                            if flag == 2 {
                                st.mincontract = value;
                            } else {
                                st.pointvalue = value;
                            }
                        }
                    }
                }
                #[cfg(feature = "broker")]
                b"include_results" | b"binary_results" | b"objective_results"
                | b"trade_results" => {
                    let binary = s.span(key) == b"binary_results";
                    let objective = s.span(key) == b"objective_results";
                    let trade = s.span(key) == b"trade_results";
                    let flag = if trade {
                        128
                    } else if objective {
                        32
                    } else if binary {
                        16
                    } else {
                        8
                    };
                    if economics_seen & flag != 0 {
                        return bad(b"duplicate result format field");
                    }
                    economics_seen |= flag;
                    let enabled = s.peek() == Some(b't');
                    s.literal(if enabled { b"true" } else { b"false" })?;
                    // SAFETY: this assignment retains no state borrow.
                    let st = unsafe { state() };
                    if trade {
                        st.trade_results = enabled;
                    } else if objective {
                        st.objective_results = enabled;
                    } else if binary {
                        st.binary_results = enabled;
                    } else {
                        st.include_results = enabled;
                    }
                }
                b"params" => fill_params(s, tab)?,
                b"bars" => fill_bars(s, fill, &lane_addr)?,
                _ => s.value(0)?,
            }
            s.skip_ws();
            if s.eat(b',') {
                s.skip_ws();
                continue;
            }
            s.expect(b'}', b"expected ',' or '}'")?;
            break;
        }
    }

    #[cfg(feature = "broker")]
    {
        // SAFETY: short state borrow, no calls while it is live.
        let st = unsafe { state() };
        if st.trade_results && (st.include_results || st.binary_results || st.objective_results) {
            return bad(b"trade_results cannot be combined with another result format");
        }
        if st.binary_results && !st.include_results {
            return bad(b"binary_results requires include_results");
        }
        if st.objective_results && (st.include_results || st.binary_results) {
            return bad(b"objective_results cannot be combined with full results");
        }
    }

    if let Some(lanes) = binary_lanes {
        // The same layout calculation used by prepare guarantees destination
        // capacity; check it again before writing host-provided numeric bytes.
        let count = (bars as usize)
            .checked_mul(6)
            .ok_or_else(|| set_err(&[b"binary lane count overflow"]))?;
        let byte_len = count
            .checked_mul(8)
            .ok_or_else(|| set_err(&[b"binary lane length overflow"]))?;
        if lanes.len() != byte_len
            || linear_memory_range(builtin_base as *const u8, byte_len).is_none()
        {
            return bad(b"binary lanes outside prepared memory");
        }
        for (i, bytes) in lanes.chunks_exact(8).enumerate() {
            let cell: [u8; 8] = bytes
                .try_into()
                .map_err(|_| set_err(&[b"invalid binary cell"]))?;
            let mut value = f64::from_le_bytes(cell);
            if i >= (bars as usize) * 5 {
                // Binary timestamps are exact JS-safe integer milliseconds.
                if !value.is_finite()
                    || value.abs() > 9_007_199_254_740_991.0
                    || value != (value as i64) as f64
                {
                    return bad(b"binary time must be a safe integer");
                }
            } else if !value.is_finite() {
                value = f64::NAN;
            }
            store_f64(builtin_base + (i as u32) * 8, value);
        }
    }

    // `input.source` lanes: copy the declaration's default builtin lane
    // (non-builtin defaults were refused at compile time).
    let mut pos = 0usize;
    while let Some(entry) = key_entry(tab, &mut pos)? {
        if entry.kind != kind::SRC {
            continue;
        }
        let src = u32::from_le_bytes([entry.cell[0], entry.cell[1], entry.cell[2], entry.cell[3]]);
        if src >= BUILTIN_LANE_COUNT {
            set_err(&[b"malformed key table"]);
            return Err(());
        }
        for bar in 0..fill {
            store_f64(
                lane_addr(BUILTIN_LANE_COUNT + entry.index, bar),
                load_f64(lane_addr(src, bar)),
            );
        }
    }

    Ok(())
}

/// The request bytes a lane fill reads its fields from: a binary packet's
/// JSON metadata, or the JSON request itself. Returns `None` with the error
/// slot set.
///
/// # Safety
///
/// As for [`standalone_wasm_fill_lanes`]'s `json_ptr` and `json_len`.
unsafe fn request_text<'a>(json_ptr: *const u8, json_len: usize) -> Option<&'a [u8]> {
    if linear_memory_range(json_ptr, json_len).is_none() {
        set_err(&[b"lane input range is outside linear memory"]);
        return None;
    }
    // SAFETY: `linear_memory_range` checked the slice invariants; the caller
    // keeps the relocated input live for the call.
    let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };
    if is_binary_input(text) {
        binary_input(text).ok().map(|input| input.metadata)
    } else {
        Some(text)
    }
}

/// The key table a lane fill walks. Returns `None` with the error slot set.
///
/// # Safety
///
/// As for [`standalone_wasm_fill_lanes`]'s `keytab_ptr` and `keytab_len`.
unsafe fn key_table<'a>(keytab_ptr: *const u8, keytab_len: usize) -> Option<&'a [u8]> {
    if linear_memory_range(keytab_ptr, keytab_len).is_none() {
        set_err(&[b"lane input range is outside linear memory"]);
        return None;
    }
    // SAFETY: `linear_memory_range` checked the table slice invariants; the
    // compiler-emitted table remains initialized and immutable during the call.
    Some(unsafe { core::slice::from_raw_parts(keytab_ptr, keytab_len) })
}

/// Fill every same-symbol `request.security` lane from the bars
/// [`standalone_wasm_fill_lanes`] wrote, over the same request and key
/// table. Returns 0, or −1 with the error slot set.
///
/// The emitted entry point calls it after [`standalone_wasm_fill_lanes`]
/// (and, in a module with a calendar lane,
/// [`standalone_wasm_fill_calendar_buckets`]), and only in a module with a
/// lane, so that a module without one links no resampler.
///
/// # Safety
///
/// As for [`standalone_wasm_fill_lanes`], whose call over the same request
/// and key table must have returned 0. For a nonzero `zones_len`, the
/// module's zone table must be readable at `zones_ptr` for the instance's
/// life (`zone_table`).
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_security_lanes(
    json_ptr: *const u8,
    json_len: usize,
    slice_end: u32,
    keytab_ptr: *const u8,
    keytab_len: usize,
    zones_ptr: *const u8,
    zones_len: usize,
) -> i32 {
    // SAFETY: the caller upholds this function's contract.
    let tables = unsafe {
        (
            request_text(json_ptr, json_len),
            key_table(keytab_ptr, keytab_len),
        )
    };
    let (Some(text), Some(tab)) = tables else {
        return -1;
    };
    // SAFETY: the caller passes the module's zone table, which lives for
    // the instance, or a zero length.
    let zones = unsafe { zone_table(zones_ptr, zones_len) };
    match fill_security_pass(text, slice_end, tab, zones) {
        Ok(()) => 0,
        Err(()) => -1,
    }
}

/// The module's zone table (`carried_zone`), empty for a zero length.
///
/// # Safety
///
/// For a nonzero `len`, `ptr..ptr + len` must be readable for the rest of
/// the instance's life: the emitted entry point passes its static tables.
pub(crate) unsafe fn zone_table(ptr: *const u8, len: usize) -> &'static [u8] {
    if len == 0 || ptr.is_null() {
        return &[];
    }
    // SAFETY: guaranteed by the caller.
    unsafe { core::slice::from_raw_parts(ptr, len) }
}

/// What a calendar lane's status cell holds once
/// [`standalone_wasm_fill_calendar_buckets`] has written its buckets: never
/// a charge, which is not negative, nor a negated status code.
const CALENDAR_BUCKETS_WRITTEN: i64 = i64::MIN;

fn fill_security_pass(
    text: &[u8],
    slice_end: u32,
    tab: &[u8],
    zones: &'static [u8],
) -> Result<(), ()> {
    let bars = load_u32(OFF_BARS);
    let builtin_base = load_u32(OFF_BUILTIN_BASE);
    let lane_addr = |lane: u32, bar: u32| builtin_base + lane * 8 * bars + bar * 8;
    let fill = slice_end.min(bars);
    // Same-symbol `request.security` lanes, resampled from the bars.
    // The interpreter resolves a request when its instruction first runs:
    // an unservable timeframe or length is an error only if the request
    // executes, and the resample is charged to the budget at that point.
    // So each lane leaves a status cell for its sites to act on: the
    // one-time budget charge, or a negated status code.
    let scratch_base = load_u32(OFF_SCRATCH_BASE);
    let mut exchange = None;
    let mut pos = 0usize;
    while let Some(entry) = key_entry(tab, &mut pos)? {
        if entry.kind != kind::SEC {
            continue;
        }
        // A module with lanes requires the exchange's clock and session.
        let exchange = match exchange {
            Some(exchange) => exchange,
            None => *exchange.insert(request_exchange(text, zones)?),
        };
        let cell = u32::from(u16::from_le_bytes([entry.cell[6], entry.cell[7]]));
        // A calendar lane's cell: its written buckets' marker, or the status
        // the calendar fill refused it with.
        let prior = load_i64(scratch_base + cell * 8);
        let written = prior == CALENDAR_BUCKETS_WRITTEN;
        let outcome = match fill_security_lane(&entry, fill, &lane_addr, exchange, written) {
            Ok(charge) => charge,
            Err(SecurityError::Status(code)) => -i64::from(code),
            Err(SecurityError::Calendar) if prior < 0 && !written => prior,
            Err(SecurityError::Malformed | SecurityError::Calendar) => {
                set_err(&[b"malformed key table"]);
                return Err(());
            }
            Err(SecurityError::Request) => return Err(()),
        };
        store_i64(scratch_base + cell * 8, outcome);
    }
    Ok(())
}

/// Write the bucket of every bar of each calendar week and month
/// `request.security` lane into the lane's output, for
/// [`standalone_wasm_fill_security_lanes`] to resample by, or the status a
/// site reading it stops with. Returns 0, or −1 with the error slot set.
///
/// The emitted entry point calls it between [`standalone_wasm_fill_lanes`]
/// and [`standalone_wasm_fill_security_lanes`], and only in a module with a
/// calendar lane, so that a module without one links none of the calendar
/// bucketing.
///
/// # Safety
///
/// As for [`standalone_wasm_fill_security_lanes`].
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_calendar_buckets(
    json_ptr: *const u8,
    json_len: usize,
    slice_end: u32,
    keytab_ptr: *const u8,
    keytab_len: usize,
    zones_ptr: *const u8,
    zones_len: usize,
) -> i32 {
    // SAFETY: the caller upholds this function's contract.
    let tables = unsafe {
        (
            request_text(json_ptr, json_len),
            key_table(keytab_ptr, keytab_len),
        )
    };
    let (Some(text), Some(tab)) = tables else {
        return -1;
    };
    // SAFETY: the caller passes the module's zone table, which lives for
    // the instance, or a zero length.
    let zones = unsafe { zone_table(zones_ptr, zones_len) };
    match fill_calendar_pass(text, slice_end, tab, zones) {
        Ok(()) => 0,
        Err(()) => -1,
    }
}

fn fill_calendar_pass(
    text: &[u8],
    slice_end: u32,
    tab: &[u8],
    zones: &'static [u8],
) -> Result<(), ()> {
    let bars = load_u32(OFF_BARS);
    let builtin_base = load_u32(OFF_BUILTIN_BASE);
    let lane_addr = |lane: u32, bar: u32| builtin_base + lane * 8 * bars + bar * 8;
    let fill = slice_end.min(bars);
    let scratch_base = load_u32(OFF_SCRATCH_BASE);
    let malformed = || set_err(&[b"malformed key table"]);
    let mut exchange = None;
    let mut pos = 0usize;
    while let Some(entry) = key_entry(tab, &mut pos)? {
        if entry.kind != kind::SEC {
            continue;
        }
        let header = security_header(entry.key).map_err(|_| malformed())?;
        let calendar = match security_period(&entry, header.options) {
            Ok(Period::Calendar(calendar)) => calendar,
            // `standalone_wasm_fill_security_lanes` fills or refuses it.
            Ok(_) | Err(SecurityError::Status(_)) => continue,
            Err(_) => {
                malformed();
                return Err(());
            }
        };
        let exchange = match exchange {
            Some(exchange) => exchange,
            None => *exchange.insert(request_exchange(text, zones)?),
        };
        if exchange.matches_chart(Period::Calendar(calendar)) {
            check_nominal_closes(exchange.chart.seconds, fill, &lane_addr).map_err(|_| ())?;
            continue;
        }
        let cell = u32::from(u16::from_le_bytes([entry.cell[6], entry.cell[7]]));
        let out = BUILTIN_LANE_COUNT
            .checked_add(entry.index)
            .ok_or_else(malformed)?;
        let outcome = match calendar_buckets(calendar, exchange, fill, &lane_addr, out) {
            Ok(()) => CALENDAR_BUCKETS_WRITTEN,
            Err(SecurityError::Status(code)) => -i64::from(code),
            Err(SecurityError::Request) => return Err(()),
            Err(SecurityError::Malformed | SecurityError::Calendar) => {
                malformed();
                return Err(());
            }
        };
        store_i64(scratch_base + cell * 8, outcome);
    }
    Ok(())
}

/// Write the calendar bucket of each of the first `bars` bars into lane
/// `out`, or stop as the interpreter does.
fn calendar_buckets(
    calendar: Calendar,
    exchange: Exchange,
    bars: u32,
    lane_addr: &impl Fn(u32, u32) -> u32,
    out: u32,
) -> Result<(), SecurityError> {
    // The interpreter refuses such market data whatever runs, so this comes
    // before any refusal a site would only report if it ran.
    check_nominal_closes(exchange.chart.seconds, bars, lane_addr)?;
    let zone = exchange.calendar_grouping(calendar)?;
    let chart_seconds = exchange.chart.seconds;
    // What dates a bar (`BarDates` in the interpreter's resampler).
    let by_day = chart_seconds == 86_400
        && (matches!(calendar, Calendar::Months(_)) || exchange.session.has_explicit_week());
    let covered = exchange.session.daily_hours().filter(|_| by_day);
    let period = exchange.calendar_period();
    let week = exchange.session.week_calendar();
    for bar in 0..bars {
        let open = load_f64(lane_addr(LANE_TIME, bar)) as i64;
        let dated = |day: i64| (day.saturating_mul(86_400_000), 0);
        let (instant, offset) = if let Some(hours) = covered {
            dated(hours.date_of(&zone, open))
        } else {
            let width = chart_seconds.saturating_mul(1000);
            let Some(close) = exchange.session.span_end(&zone, open, width, period) else {
                set_err(&[b"timeframe close time exceeds the i64 timestamp range"]);
                return Err(SecurityError::Request);
            };
            if let Some(period) = period {
                dated(exchange.session.last_date(&zone, open, period))
            } else {
                // The exchange's offset where the bar ends (`MarketData::span_end_at`).
                let close = close.saturating_sub(1);
                (close, i64::from(zone.offset_at(close.div_euclid(1000))))
            }
        };
        store_i64(
            lane_addr(out, bar),
            calendar_bucket_id(instant, offset, calendar, week),
        );
    }
    Ok(())
}

/// Write the request's chart timeframe into the four scratch cells from
/// `cell`: its length in seconds, its multiplier, its `timeframe.is*` bits
/// and what reading `timeframe.period` adds to a call's budget charge
/// (`calendar::ChartTimeframe`). Returns 0, or −1 with the error slot set.
///
/// The emitted entry point calls it after [`standalone_wasm_fill_lanes`],
/// and only in a module whose program reads the chart timeframe. When
/// `required` is zero, only `isticks` needs this data and a missing field
/// gives the daily default. All other timeframe reads need an explicit
/// value to avoid silently mismeasuring an intraday feed.
///
/// The interpreter refuses market data whose timeframe has no millisecond
/// length, or puts some bar's nominal close (`open + length`) outside `i64`,
/// before the script runs; the same request is refused here. So the emitted
/// `time_close` cannot overflow.
///
/// # Safety
///
/// `json_ptr` must point to `json_len` initialized bytes in this module's
/// linear memory for the duration of the call: the request that
/// [`standalone_wasm_fill_lanes`] has just filled the lanes from.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_timeframe(
    json_ptr: *const u8,
    json_len: usize,
    slice_end: u32,
    cell: u32,
    required: u32,
) -> i32 {
    if linear_memory_range(json_ptr, json_len).is_none() {
        set_err(&[b"lane input range is outside linear memory"]);
        return -1;
    }
    // SAFETY: `linear_memory_range` checked the slice invariants; the
    // function contract keeps the request live.
    let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };
    let metadata = if is_binary_input(text) {
        binary_input(text).map(|input| input.metadata)
    } else {
        Ok(text)
    };
    match metadata
        .and_then(|text| request_timeframe(text, required != 0))
        .and_then(|timeframe| fill_chart_timeframe(cell, timeframe, slice_end))
    {
        Ok(()) => 0,
        Err(()) => -1,
    }
}

/// The request's `timeframe`, from a walk of its top-level keys. Structure
/// was validated by [`scan_pass`], but every shape check is repeated, as in
/// [`fill_pass`].
fn request_timeframe(text: &[u8], required: bool) -> Result<crate::calendar::ChartTimeframe, ()> {
    let s = &mut Scan { b: text, pos: 0 };
    let mut timeframe = None;
    s.skip_ws();
    s.expect(b'{', b"expected object")?;
    s.skip_ws();
    if !s.eat(b'}') {
        loop {
            let key = s.string()?;
            s.skip_ws();
            s.expect(b':', b"expected ':'")?;
            s.skip_ws();
            if s.span(key) == b"timeframe" {
                if timeframe.is_some() {
                    set_err(&[b"duplicate top-level key: ", b"timeframe"]);
                    return Err(());
                }
                if s.peek() != Some(b'"') {
                    set_err(&[b"timeframe must be a string"]);
                    return Err(());
                }
                let span = s.string()?;
                let Some(parsed) = crate::calendar::chart_timeframe(s.span(span)) else {
                    set_err(&[b"timeframe must be ASCII text without escapes"]);
                    return Err(());
                };
                timeframe = Some(parsed);
            } else {
                s.value(0)?;
            }
            s.skip_ws();
            if s.eat(b',') {
                s.skip_ws();
                continue;
            }
            s.expect(b'}', b"expected ',' or '}'")?;
            break;
        }
    }
    // Only a module that reads isticks alone can omit the field. Invalid
    // supplied metadata has already failed the ordinary checks above.
    if !required && timeframe.is_none() {
        timeframe = crate::calendar::chart_timeframe(b"1D");
    }
    timeframe.ok_or_else(|| set_err(&[b"missing required field: ", b"timeframe"]))
}

/// The exchange clock and session a module with lanes groups bars on.
#[derive(Clone, Copy)]
struct Exchange {
    /// The exchange's clock: a fixed offset, or the rules of a time zone the
    /// module carries; `None` for any other name, which the sites that
    /// group on it refuse.
    zone: Option<pinewasm_tz::TimeZone<'static>>,
    session: pinewasm_tz::SessionShape,
    /// The chart timeframe: its nominal length (a month is 30 days),
    /// multiplier and unit class.
    chart: ChartTimeframe,
}

impl Exchange {
    /// The weeks or months of the chart, `None` for bars of a fixed width
    /// (`MarketData::calendar_period`).
    fn calendar_period(self) -> Option<pinewasm_tz::CalendarPeriod> {
        use pinewasm_tz::CalendarPeriod;
        if self.chart.flags & timeframe_flag::MONTHLY != 0 {
            Some(CalendarPeriod::Months(self.chart.multiplier))
        } else if self.chart.flags & timeframe_flag::WEEKLY != 0 {
            Some(CalendarPeriod::Weeks(self.chart.multiplier))
        } else {
            None
        }
    }

    /// Whether `period` is the chart's own timeframe. A chart whose text names
    /// no timeframe, such as a tick chart, matches only a chart-relative one.
    fn matches_chart(self, period: Period) -> bool {
        match period {
            Period::Own => true,
            _ if !self.chart.exact => false,
            Period::Fixed(seconds) => {
                self.calendar_period().is_none() && self.chart.seconds == seconds
            }
            Period::Calendar(Calendar::Weeks(weeks)) => matches!(
                self.calendar_period(),
                Some(pinewasm_tz::CalendarPeriod::Weeks(count)) if count == i64::from(weeks)
            ),
            Period::Calendar(Calendar::Months(months)) => matches!(
                self.calendar_period(),
                Some(pinewasm_tz::CalendarPeriod::Months(count)) if count == i64::from(months)
            ),
        }
    }

    /// How the bars `0..bars` (opening at `time_at`) are grouped into buckets
    /// of `seconds`, mirroring `pinewasm_vm`'s `MarketData::bucket_refusal`
    /// and `resample` for a module, which has no trading-day lane or
    /// host-supplied requested bars: `Ok` with the rule, or the status a
    /// reading site stops with.
    fn grouping(
        self,
        seconds: i64,
        bars: u32,
        time_at: &impl Fn(u32) -> i64,
    ) -> Result<Rule, SecurityError> {
        use pinewasm_tz::SessionShape as S;
        let step_ms = seconds.saturating_mul(1000);
        // No longer than the chart's: never refused, and grouped on its grid
        // at the first bar's offset, so a repeated hour cannot merge two bars.
        // The chart's own period (`Period::Own`) never reaches here.
        if seconds <= self.chart.seconds {
            let shift_ms = match (self.zone, bars) {
                (Some(zone), 1..) => offset_ms_at(&zone, time_at(0)),
                _ => 0,
            };
            return Ok(Rule::Clock { shift_ms, step_ms });
        }
        let zone = self
            .zone
            .ok_or(SecurityError::Status(status::SECURITY_TIMEZONE_UNSUPPORTED))?;
        let intraday = seconds < 86_400;
        if let (true, S::SinglePeriod(session)) = (intraday, self.session) {
            return session_miss(session, &zone, bars, time_at).map(|()| Rule::Session {
                session,
                zone,
                width_ms: step_ms,
            });
        }
        if intraday && clock_changes(&zone, bars, time_at) {
            return Err(SecurityError::Status(status::SECURITY_CLOCK_CHANGE));
        }
        let continuous = matches!(self.session, S::Continuous(_))
            || (self.session == S::Absent && zone == pinewasm_tz::TimeZone::Fixed(0));
        if continuous || (seconds == 86_400 && self.session.within_one_day()) {
            Ok(Rule::Local { zone, step_ms })
        } else {
            Err(SecurityError::Status(status::SECURITY_SESSION_UNSETTLED))
        }
    }

    /// Whether bars can be grouped into `calendar` weeks or months: `Ok`
    /// with the clock to date bars on, or the status a reading site stops
    /// with. This mirrors `bucket_refusal_with` for a calendar request and
    /// never consults the chart's length: the interpreter exempts a
    /// calendar request only when its calendar is the chart's own (`W` on a
    /// `1W` chart), not when the chart is merely as long (`W` on `7D`).
    fn calendar_grouping(
        self,
        calendar: Calendar,
    ) -> Result<pinewasm_tz::TimeZone<'static>, SecurityError> {
        use pinewasm_tz::SessionShape as S;
        // A weekly grid can straddle a monthly chart bar.
        if self.chart.flags & timeframe_flag::MONTHLY != 0 && matches!(calendar, Calendar::Weeks(_))
        {
            return Err(SecurityError::Status(status::SECURITY_CALENDAR_CHART));
        }
        // The interpreter stops a request whose nominal length is below the
        // chart's (`check_security_timeframe`). For a fixed width the module
        // leaves that to the host (`request_timeframes`); a calendar lane
        // refuses it here, rather than group weeks on a two-week chart.
        if calendar.nominal_seconds() < self.chart.seconds {
            return Err(SecurityError::Status(
                status::SECURITY_TIMEFRAME_UNAVAILABLE,
            ));
        }
        // Every calendar bucket follows the exchange's date, so even the
        // chart's own calendar needs its clock: no UTC fallback here.
        let zone = self
            .zone
            .ok_or(SecurityError::Status(status::SECURITY_TIMEZONE_UNSUPPORTED))?;
        let own = match calendar {
            Calendar::Weeks(weeks) => {
                self.chart.flags & timeframe_flag::WEEKLY != 0
                    && self.chart.multiplier == i64::from(weeks)
            }
            Calendar::Months(months) => {
                self.chart.flags & timeframe_flag::MONTHLY != 0
                    && self.chart.multiplier == i64::from(months)
            }
        };
        let continuous = matches!(self.session, S::Continuous(_))
            || (self.session == S::Absent && zone == pinewasm_tz::TimeZone::Fixed(0));
        if own || continuous || self.session.within_one_day() {
            Ok(zone)
        } else {
            Err(SecurityError::Status(status::SECURITY_SESSION_UNSETTLED))
        }
    }
}

/// The offset of `zone` east of UTC at the instant `time_ms`, in
/// milliseconds (`pinewasm_vm::session::offset_at_ms`).
fn offset_ms_at(zone: &pinewasm_tz::TimeZone<'_>, time_ms: i64) -> i64 {
    i64::from(zone.offset_at(time_ms.div_euclid(1000))).saturating_mul(1000)
}

/// `time_ms` on the exchange's wall clock (`MarketData::local_time_at`).
fn local_ms(zone: &pinewasm_tz::TimeZone<'_>, time_ms: i64) -> i64 {
    time_ms.saturating_add(offset_ms_at(zone, time_ms))
}

/// Whether the offset differs from bar 0's at any later bar
/// (`MarketData::clock_changes`).
fn clock_changes(
    zone: &pinewasm_tz::TimeZone<'_>,
    bars: u32,
    time_at: &impl Fn(u32) -> i64,
) -> bool {
    if matches!(zone, pinewasm_tz::TimeZone::Fixed(_)) || bars == 0 {
        return false;
    }
    let first = offset_ms_at(zone, time_at(0));
    (1..bars).any(|bar| offset_ms_at(zone, time_at(bar)) != first)
}

/// Whether every bar has an intraday bucket of `session`, and which status
/// the first one without stops with (`MarketData::session_miss`): a bar
/// outside the session, or a day whose clock changes between the session's
/// open and close, including a day whose session opens twice because the
/// clock went back.
fn session_miss(
    session: pinewasm_tz::DaySession,
    zone: &pinewasm_tz::TimeZone<'_>,
    bars: u32,
    time_at: &impl Fn(u32) -> i64,
) -> Result<(), SecurityError> {
    const DAY_MS: i64 = 86_400_000;
    let mut last_open: Option<i64> = None;
    for bar in 0..bars {
        match session.bucket(zone, time_at(bar), DAY_MS) {
            Err(pinewasm_tz::SessionMiss::Outside) => {
                return Err(SecurityError::Status(status::SECURITY_BAR_OUTSIDE_SESSION));
            }
            Err(pinewasm_tz::SessionMiss::ClockChange) => {
                return Err(SecurityError::Status(status::SECURITY_CLOCK_CHANGE));
            }
            Ok(day)
                if last_open.is_some_and(|open| {
                    day.open_ms != open && day.open_ms.saturating_sub(open) < DAY_MS / 2
                }) =>
            {
                return Err(SecurityError::Status(status::SECURITY_CLOCK_CHANGE));
            }
            Ok(day) => last_open = Some(day.open_ms),
        }
    }
    Ok(())
}

/// The request's `timezone`, `session_hours` and `timeframe`, all required,
/// from walks of its top-level keys: a fixed-offset timezone in the forms
/// `pinewasm_tz::parse_fixed` reads or a zone the module carries (anything
/// else is kept as `None`, for the sites that group on it to refuse), a
/// session specification, and the chart timeframe.
fn request_exchange(text: &[u8], zones: &'static [u8]) -> Result<Exchange, ()> {
    read_exchange(text, zones, true)
}

fn read_exchange(text: &[u8], zones: &'static [u8], required: bool) -> Result<Exchange, ()> {
    let chart = request_timeframe(text, true)?;
    let field = |name: &[u8], default: &'static [u8]| match request_string_field(text, name)? {
        Some(value) => Ok(value),
        None if required => {
            set_err(&[b"missing required field: ", name]);
            Err(())
        }
        None => Ok(default),
    };
    let timezone = field(b"timezone", b"UTC")?;
    let session = field(b"session_hours", b"")?;
    let name = utf8_field(timezone, b"timezone")?;
    let zone = match pinewasm_tz::parse_fixed(name) {
        Some(offset) => Some(pinewasm_tz::TimeZone::Fixed(offset)),
        None => carried_zone(zones, name),
    };
    let session =
        pinewasm_tz::session_shape(utf8_field(session, b"session_hours")?).ok_or_else(|| {
            set_err(&[
                b"session_hours must be a session specification such as 24x7 or 0930-1600:23456",
            ]);
        })?;
    Ok(Exchange {
        zone,
        session,
        chart,
    })
}

/// The time zone `name` denotes in the module's zone table, matched without
/// regard to ASCII case after surrounding whitespace is removed, as
/// `pinewasm_tz::resolve` matches it: a fixed offset when the zone has only
/// ever kept one. `None` for a name the table does not hold.
fn carried_zone(zones: &'static [u8], name: &str) -> Option<pinewasm_tz::TimeZone<'static>> {
    let zone = pinewasm_tz::Zone::from_tzif(carried_zone_bytes(zones, name)?)?;
    Some(match zone.constant_offset() {
        Some(offset) => pinewasm_tz::TimeZone::Fixed(offset),
        None => pinewasm_tz::TimeZone::Rules(zone),
    })
}

/// The table (`pinewasm_aot::zones`): a little-endian `u32` count, then per
/// entry a `u8` name length, the lowercase ASCII name, and the `u32` offset
/// and `u32` length of its TZif bytes from the table's start.
fn carried_zone_bytes<'a>(zones: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let name = name.trim().as_bytes();
    let read_u32 = |at: usize| -> Option<usize> {
        let bytes = zones.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    let count = read_u32(0)?;
    let mut at = 4usize;
    for _ in 0..count {
        let len = usize::from(*zones.get(at)?);
        let entry = zones.get(at + 1..at + 1 + len)?;
        let data_at = read_u32(at + 1 + len)?;
        let data_len = read_u32(at + 5 + len)?;
        at += 9 + len;
        if entry.eq_ignore_ascii_case(name) {
            return zones.get(data_at..data_at.checked_add(data_len)?);
        }
    }
    None
}

/// A request field's bytes as text, or the error that it is not UTF-8.
fn utf8_field<'a>(bytes: &'a [u8], what: &[u8]) -> Result<&'a str, ()> {
    core::str::from_utf8(bytes).map_err(|_| set_err(&[what, b" must be UTF-8 text"]))
}

/// The bytes of the top-level string field `key`, or `None` when the request
/// has none. Structure was validated by [`scan_pass`]; a duplicate key, a
/// value that is not a string, or a string with an escape is refused.
pub(crate) fn request_string_field<'a>(text: &'a [u8], key: &[u8]) -> Result<Option<&'a [u8]>, ()> {
    let s = &mut Scan { b: text, pos: 0 };
    let mut found = None;
    s.skip_ws();
    s.expect(b'{', b"expected object")?;
    s.skip_ws();
    if !s.eat(b'}') {
        loop {
            let name = s.string()?;
            s.skip_ws();
            s.expect(b':', b"expected ':'")?;
            s.skip_ws();
            if s.span(name) == key {
                if found.is_some() {
                    set_err(&[b"duplicate top-level key: ", key]);
                    return Err(());
                }
                if s.peek() != Some(b'"') {
                    set_err(&[key, b" must be a string"]);
                    return Err(());
                }
                let span = s.string()?;
                let bytes = s.span(span);
                if bytes.contains(&b'\\') {
                    set_err(&[key, b" must be text without escapes"]);
                    return Err(());
                }
                found = Some(bytes);
            } else {
                s.value(0)?;
            }
            s.skip_ws();
            if s.eat(b',') {
                s.skip_ws();
                continue;
            }
            s.expect(b'}', b"expected ',' or '}'")?;
            break;
        }
    }
    Ok(found)
}

/// Check `timeframe` against the bars the interpreter would run, then store
/// it from scratch cell `cell`.
fn fill_chart_timeframe(
    cell: u32,
    timeframe: crate::calendar::ChartTimeframe,
    slice_end: u32,
) -> Result<(), ()> {
    // The interpreter's two messages, one shared prefix.
    const OUT_OF_RANGE: &[u8] = b"timeframe close time exceeds the i64 timestamp range";
    let Some(millis) = timeframe.seconds.checked_mul(1000) else {
        set_err(&[
            OUT_OF_RANGE,
            b": the timeframe has no representable millisecond duration",
        ]);
        return Err(());
    };
    let bars = load_u32(OFF_BARS);
    let time_lane = load_u32(OFF_BUILTIN_BASE) + LANE_TIME * 8 * bars;
    for bar in 0..slice_end.min(bars) {
        // Integer milliseconds stored as f64 (`fill_bar`, binary lanes).
        let open = load_f64(time_lane + bar * 8) as i64;
        if open.checked_add(millis).is_none() {
            let mut buf = itoa::Buffer::new();
            set_err(&[OUT_OF_RANGE, b" at bar ", buf.format(bar).as_bytes()]);
            return Err(());
        }
    }
    let base = load_u32(OFF_SCRATCH_BASE) + cell * 8;
    store_i64(base, timeframe.seconds);
    store_i64(base + 8, timeframe.multiplier);
    store_i64(base + 16, timeframe.flags);
    store_i64(base + 24, timeframe.period_extra);
    Ok(())
}

/// Resolve the exchange timezone for numeric timestamps once per request.
/// The low word is a signed offset or an address in the module's static
/// table, the high word is 1 (fixed) or the TZif length. Zero means error.
/// No chart timeframe or session is required to interpret calendar fields.
///
/// # Safety
///
/// `json_ptr` must refer to `json_len` readable bytes of the scanned request.
/// The module's zone table at `zones_ptr` must be readable for `zones_len`
/// bytes for the instance's life. Only a bounded slice of that table can
/// supply an address to `standalone_wasm_timestamp`.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_timestamp_zone(
    json_ptr: *const u8,
    json_len: usize,
    zones_ptr: *const u8,
    zones_len: usize,
) -> u64 {
    // SAFETY: the evaluator supplies the scanned request and the module's
    // static zone table after relocation, as for chart closes.
    let (Some(text), zones) = (unsafe {
        (
            request_text(json_ptr, json_len),
            zone_table(zones_ptr, zones_len),
        )
    }) else {
        return 0;
    };
    let Ok(name) = request_string_field(text, b"timezone")
        .and_then(|value| utf8_field(value.unwrap_or(b"UTC"), b"timezone"))
    else {
        return 0;
    };
    if let Some(offset) = pinewasm_tz::parse_fixed(name) {
        return (1_u64 << 32) | u64::from(u32::from_ne_bytes(offset.to_ne_bytes()));
    }
    if let Some(bytes) = carried_zone_bytes(zones, name) {
        if let (Ok(ptr), Ok(len)) = (
            u32::try_from(bytes.as_ptr().addr()),
            u32::try_from(bytes.len()),
        ) {
            if len > 1 {
                return (u64::from(len) << 32) | u64::from(ptr);
            }
        }
    }
    set_err(&[b"timestamp needs a fixed offset or a time zone the module carries"]);
    0
}

/// Fill the private `time_close` lane. Modules without grouped requests have
/// always accepted just the timeframe. Their optional exchange fields default
/// to UTC with no declared hours, as in the interpreter.
///
/// # Safety
///
/// As for [`standalone_wasm_fill_security_lanes`] for the request and zone
/// table. `out` is the separate, 8-byte-per-bar lane the emitter reserved
/// after every source and security lane. Only the prepared prefix is written.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_chart_close(
    json_ptr: *const u8,
    json_len: usize,
    slice_end: u32,
    out: u32,
    zones_ptr: *const u8,
    zones_len: usize,
) -> i32 {
    // SAFETY: the same relocated request and static zone table are live for
    // this call as for the preceding lane fills.
    let (Some(text), zones) = (unsafe {
        (
            request_text(json_ptr, json_len),
            zone_table(zones_ptr, zones_len),
        )
    }) else {
        return -1;
    };
    let Ok(exchange) = read_exchange(text, zones, false) else {
        return -1;
    };
    let period = exchange.calendar_period();
    // A bar that follows no session only needs its width. A missing zone must never
    // turn an exchange date into a UTC date.
    // The bars of a tick chart have the nominal length of a day, but cover no session.
    let ticks = exchange.chart.flags & timeframe_flag::TICKS != 0;
    let follows_session = match exchange.session {
        _ if ticks => false,
        pinewasm_tz::SessionShape::SinglePeriod(_) => exchange.chart.seconds <= 86_400,
        pinewasm_tz::SessionShape::SeveralPeriods(_)
        | pinewasm_tz::SessionShape::Overnight(Some(_)) => exchange.chart.seconds == 86_400,
        _ => false,
    };
    let zone = match exchange.zone {
        Some(zone) => zone,
        None if period.is_none() && !follows_session => pinewasm_tz::TimeZone::Fixed(0),
        None => {
            set_err(&[b"time_close needs a fixed offset or a time zone the module carries"]);
            return -1;
        }
    };
    let bars = load_u32(OFF_BARS);
    let time_lane = load_u32(OFF_BUILTIN_BASE) + LANE_TIME * 8 * bars;
    let width = exchange.chart.seconds.saturating_mul(1000);
    let filled = slice_end.min(bars);
    let open_of = |bar: u32| load_f64(time_lane + bar * 8) as i64;
    for bar in 0..filled {
        let open = open_of(bar);
        // A direct call each: this runtime has no table for a function pointer.
        let close = if ticks {
            exchange.session.span_end(&zone, open, width, period)
        } else {
            let next = (bar + 1 < filled).then(|| open_of(bar + 1));
            exchange
                .session
                .chart_close_before(&zone, open, next, width, period)
        };
        let Some(close) = close else {
            set_err(&[b"timeframe close time exceeds the i64 timestamp range"]);
            return -1;
        };
        store_i64(out + bar * 8, close);
    }
    0
}

/// Why a `request.security` lane was not filled.
enum SecurityError {
    /// A compiler-side defect in the key table: fatal.
    Malformed,
    /// The run status a site reading this lane must stop with.
    Status(i32),
    /// The interpreter refuses the request itself, whatever runs; the error
    /// is set.
    Request,
    /// A calendar lane whose buckets were not written.
    Calendar,
}

/// `request.security` source codes (key-table kind 4, cell byte 0). Mirrors
/// the emitter's `SecuritySpec` and the source selection in `htf_source`.
mod security_source {
    pub const HL2: u8 = 5;
    pub const HLC3: u8 = 6;
    pub const OHLC4: u8 = 7;
    pub const HLCC4: u8 = 8;
    /// Not a series: the lane is a compound expression evaluated once per
    /// higher-timeframe bucket (see [`eval_security_expr`]).
    pub const EXPR: u8 = 9;
    /// A `time(timeframe)` call: where each bar's bucket opens, which is the
    /// open of its first bar unless the bucket belongs to a day session.
    pub const TIME_OPEN: u8 = 10;
}

const SECURITY_GAPS_ON: u8 = 1;
const SECURITY_LOOKAHEAD_ON: u8 = 2;
/// The timeframe is the selected option of a finite string input.
const SECURITY_FROM_INPUT: u8 = 4;

/// A kind-4 payload's header word, four LE u16s.
struct SecurityHeader {
    options: usize,
    ta_slots: u32,
    engine_lanes: u32,
    history_slots: u32,
}

/// Decode a kind-4 payload's header word.
fn security_header(key: &[u8]) -> Result<SecurityHeader, SecurityError> {
    let word = key.get(..8).ok_or(SecurityError::Malformed)?;
    let mut it = word.iter().copied();
    let mut next = || u32::from(it.next().unwrap_or(0));
    let mut field = || next() | (next() << 8);
    Ok(SecurityHeader {
        options: field() as usize,
        ta_slots: field(),
        engine_lanes: field(),
        history_slots: field(),
    })
}

/// The grouping of one `request.security` lane for this evaluation.
#[derive(Clone, Copy)]
enum Period {
    /// The chart's own period: every bar is its own bucket.
    Own,
    /// Fixed-width buckets of this many seconds, at least 1.
    Fixed(i64),
    /// Calendar weeks or months.
    Calendar(Calendar),
}

/// Calendar weeks: cell byte 1 flag, with the count in bytes 2–5.
const SECURITY_CALENDAR_WEEKS: u8 = 8;
/// Calendar months: cell byte 1 flag, with the count in bytes 2–5.
const SECURITY_CALENDAR_MONTHS: u8 = 16;
/// Tag bits of a calendar option word, above the count's 32 bits (a fixed
/// width is below `2^32`). Mirrors the emitter's `OPTION_WEEKS_TAG` and
/// `OPTION_MONTHS_TAG`.
const OPTION_WEEKS_TAG: i64 = 1 << 40;
const OPTION_MONTHS_TAG: i64 = 1 << 41;
const OPTION_COUNT_MASK: i64 = (1 << 32) - 1;

/// Decode the [`Period`] of one `request.security` lane for this evaluation.
///
/// With a fixed timeframe, cell bytes 2–5 are its seconds (LE u32; 0 is the
/// chart's own period), or, under a calendar flag, its count of weeks or
/// months. With `SECURITY_FROM_INPUT`, bytes 2–3 are the input index and
/// bytes 4–5 the default option (both LE u16), and the payload carries one
/// LE i64 word per option after its header word: seconds (0 = the chart's
/// own period), a calendar tag and count, or negative = not servable.
fn security_period(entry: &KeyEntry<'_>, options: usize) -> Result<Period, SecurityError> {
    let cell = &entry.cell;
    let flags = cell[1];
    let calendar = flags & (SECURITY_CALENDAR_WEEKS | SECURITY_CALENDAR_MONTHS);
    if flags & SECURITY_FROM_INPUT == 0 {
        let value = u32::from_le_bytes([cell[2], cell[3], cell[4], cell[5]]);
        return match calendar {
            0 if value == 0 => Ok(Period::Own),
            0 => Ok(Period::Fixed(i64::from(value))),
            _ if value == 0 => Err(SecurityError::Malformed),
            SECURITY_CALENDAR_WEEKS => Ok(Period::Calendar(Calendar::Weeks(value))),
            SECURITY_CALENDAR_MONTHS => Ok(Period::Calendar(Calendar::Months(value))),
            _ => Err(SecurityError::Malformed),
        };
    }
    if calendar != 0 {
        return Err(SecurityError::Malformed);
    }
    let input = u32::from(u16::from_le_bytes([cell[2], cell[3]]));
    let default = usize::from(u16::from_le_bytes([cell[4], cell[5]]));
    // The option index the params overlay left in the input table; an
    // index outside the declaration falls back to its default, as the
    // emitted input read does.
    let selected = load_i64(INPUT_TABLE_BASE + input * 8);
    let index = match usize::try_from(selected) {
        Ok(index) if index < options => index,
        _ => default,
    };
    let bytes = entry
        .key
        .get(8 + index * 8..16 + index * 8)
        .ok_or(SecurityError::Malformed)?;
    let mut word = [0u8; 8];
    word.copy_from_slice(bytes);
    let word = i64::from_le_bytes(word);
    if word < 0 {
        return Err(SecurityError::Status(
            status::SECURITY_TIMEFRAME_UNAVAILABLE,
        ));
    }
    let count = (word & OPTION_COUNT_MASK) as u32;
    match word & !OPTION_COUNT_MASK {
        0 if word == 0 => Ok(Period::Own),
        0 => Ok(Period::Fixed(word)),
        _ if count == 0 => Err(SecurityError::Malformed),
        OPTION_WEEKS_TAG => Ok(Period::Calendar(Calendar::Weeks(count))),
        OPTION_MONTHS_TAG => Ok(Period::Calendar(Calendar::Months(count))),
        _ => Err(SecurityError::Malformed),
    }
}

/// One aggregated higher-timeframe bar.
#[derive(Clone, Copy)]
struct HtfBar {
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

/// A plain source over one aggregated bar, `na` when not finite.
fn htf_source(bar: &HtfBar, source: u8) -> f64 {
    let raw = match source {
        0 => bar.open,
        1 => bar.high,
        2 => bar.low,
        3 => bar.close,
        4 => bar.volume,
        security_source::HL2 => f64::midpoint(bar.high, bar.low),
        security_source::HLC3 => (bar.high + bar.low + bar.close) / 3.0,
        security_source::OHLC4 => (bar.open + bar.high + bar.low + bar.close) / 4.0,
        security_source::HLCC4 => (bar.high + bar.low + bar.close + bar.close) / 4.0,
        _ => f64::NAN,
    };
    if raw.is_finite() {
        raw
    } else {
        f64::NAN
    }
}

/// Compound-expression opcodes (kind-4 payload after the option table). Each
/// instruction is one 8-byte word `[op, a, b: u16, c: u32]`, little-endian;
/// `CONST` is followed by one word holding the f64. The program is the
/// expression in postfix order, so every node is evaluated exactly once per
/// bucket, as the recursive `eval_security_expr` does.
mod expr_op {
    pub const CONST: u8 = 0;
    /// `a` = source code.
    pub const SOURCE: u8 = 1;
    pub const NEG: u8 = 2;
    /// `a` = operator.
    pub const BINARY: u8 = 3;
    /// `b` = history slot, `c` = offset in buckets.
    pub const HISTORY: u8 = 4;
    /// `a` = function, `b` = ta slot, `c` = length.
    pub const TA: u8 = 5;
    /// `a` = function, `b` = ta slot, `c` = index of the `input.int` length.
    pub const TA_INPUT: u8 = 6;
    /// `a` = function, `b` = ta slot, `c` = byte length of the length
    /// formula that follows inline (a multiple of 8). Formula words are
    /// `[op, 0, 0: u16, c: u32]`: op 0 reads `input.int` `c`, op 1 is a
    /// constant held in the next 8-byte little-endian `i64`, ops 2..=8 are
    /// negate, add, subtract, multiply, remainder, larger and smaller over
    /// the formula's own postfix stack.
    pub const TA_FORMULA: u8 = 7;
}

/// Formula operation codes inside a `TA_FORMULA` word.
mod formula_op {
    pub const INPUT: u8 = 0;
    pub const CONST: u8 = 1;
    pub const NEG: u8 = 2;
    pub const ADD: u8 = 3;
    pub const SUB: u8 = 4;
    pub const MUL: u8 = 5;
    pub const REM: u8 = 6;
    pub const MAX: u8 = 7;
    pub const MIN: u8 = 8;
}

/// Most operations one length formula may hold; also bounds its stack.
const EXPR_MAX_FORMULA_OPS: usize = 32;

const EXPR_TA_EMA: u8 = 0;
const EXPR_TA_SMA: u8 = 1;
const EXPR_TA_CHANGE: u8 = 2;
const EXPR_TA_RSI: u8 = 3;
const EXPR_TA_WMA: u8 = 4;
const EXPR_TA_HMA: u8 = 5;
const EXPR_TA_VWMA: u8 = 6;
const EXPR_TA_ATR: u8 = 7;
/// Bounds the emitter enforces; the evaluator's fixed state is sized by them.
const EXPR_MAX_TA_SLOTS: usize = 16;
const EXPR_MAX_STACK: usize = 32;
/// A lane cell and an engine cell are both one `f64`.
const _: () = assert!(core::mem::size_of::<f64>() == 8);

/// The engine function behind a `ta.*` code and the engine lanes the
/// emitter reserves for it, or `None` for a function with its own
/// evaluator. [`BucketLanes`] serves only what these functions read.
fn expr_engine_func(code: u8) -> Option<(TaFunc, u32)> {
    match code {
        EXPR_TA_RSI => Some((TaFunc::Rsi, 0)),
        EXPR_TA_WMA => Some((TaFunc::Wma, 1)),
        EXPR_TA_HMA => Some((TaFunc::Hma, 2)),
        EXPR_TA_VWMA => Some((TaFunc::Vwma, 2)),
        EXPR_TA_ATR => Some((TaFunc::Atr, 0)),
        _ => None,
    }
}

/// The secondary context's EMA: seeded with the mean of the first `length`
/// values, then smoothed.
#[derive(Clone, Copy)]
struct ExprEma {
    sum: f64,
    value: f64,
    count: u32,
    seeded: bool,
}

struct ExprInstr {
    op: u8,
    a: u8,
    b: u32,
    c: u32,
}

fn expr_instr(code: &[u8], pos: usize) -> Option<ExprInstr> {
    let word = code.get(pos..pos + 8)?;
    let mut it = word.iter().copied();
    let op = it.next()?;
    let a = it.next()?;
    let b = u32::from(it.next()?) | (u32::from(it.next()?) << 8);
    let mut c = 0u32;
    let mut shift = 0;
    for byte in it {
        c |= u32::from(byte) << shift;
        shift += 8;
    }
    Some(ExprInstr { op, a, b, c })
}

/// A `ta.*` length, from the instruction, from its `input.int` cell, or from
/// the inline formula at `formula_at`, or `None` outside 1..=100000
/// (2..=100000 for `ta.hma`), an invalid length, or when the formula is
/// malformed or overflows.
fn expr_ta_length(instr: &ExprInstr, code: &[u8], formula_at: usize) -> Option<u32> {
    let length = match instr.op {
        expr_op::TA_INPUT => load_i64(INPUT_TABLE_BASE + instr.c * 8),
        expr_op::TA_FORMULA => {
            let end = formula_at.checked_add(instr.c as usize)?;
            expr_formula(code.get(formula_at..end)?)?
        }
        _ => i64::from(instr.c),
    };
    let min = if instr.a == EXPR_TA_HMA { 2 } else { 1 };
    (min..=100_000).contains(&length).then_some(length as u32)
}

/// Evaluate an inline length formula over the `input.int` cells with checked
/// `i64` arithmetic. Overflow, a zero divisor, `i64::MIN % -1`, more than
/// [`EXPR_MAX_FORMULA_OPS`] operations or a malformed stack give `None`.
fn expr_formula(code: &[u8]) -> Option<i64> {
    let mut stack = [0i64; EXPR_MAX_FORMULA_OPS];
    let mut depth = 0usize;
    let mut ops = 0usize;
    let mut pos = 0usize;
    while pos < code.len() {
        let instr = expr_instr(code, pos)?;
        pos += 8;
        ops += 1;
        if ops > EXPR_MAX_FORMULA_OPS {
            return None;
        }
        match instr.op {
            formula_op::INPUT | formula_op::CONST => {
                let value = if instr.op == formula_op::INPUT {
                    load_i64(INPUT_TABLE_BASE.checked_add(instr.c.checked_mul(8)?)?)
                } else {
                    let bytes = code.get(pos..pos + 8)?;
                    pos += 8;
                    let mut raw = [0u8; 8];
                    raw.copy_from_slice(bytes);
                    i64::from_le_bytes(raw)
                };
                *stack.get_mut(depth)? = value;
                depth += 1;
            }
            formula_op::NEG => {
                let top = stack.get_mut(depth.checked_sub(1)?)?;
                *top = top.checked_neg()?;
            }
            formula_op::ADD
            | formula_op::SUB
            | formula_op::MUL
            | formula_op::REM
            | formula_op::MAX
            | formula_op::MIN => {
                depth = depth.checked_sub(1)?;
                let rhs = *stack.get(depth)?;
                let lhs = stack.get_mut(depth.checked_sub(1)?)?;
                *lhs = match instr.op {
                    formula_op::ADD => lhs.checked_add(rhs)?,
                    formula_op::SUB => lhs.checked_sub(rhs)?,
                    formula_op::MUL => lhs.checked_mul(rhs)?,
                    formula_op::MAX => (*lhs).max(rhs),
                    formula_op::MIN => (*lhs).min(rhs),
                    // Guard MIN % -1 explicitly, as the compiler's evaluator does.
                    _ => {
                        if *lhs == i64::MIN && rhs == -1 {
                            return None;
                        }
                        lhs.checked_rem(rhs)?
                    }
                };
            }
            _ => return None,
        }
    }
    (depth == 1).then_some(stack[0])
}

/// Validate an expression program against its header and total its work:
/// `(nodes, per_bucket)`, where binding the
/// expression's inputs costs one unit per node once per request, and each
/// bucket costs one unit per node plus a `ta.*` node's length.
///
/// Every slot must lie inside the header's counts, every `ta.*` code must be
/// known, and the engine lanes the program's functions need must equal the
/// header's; otherwise the table is malformed.
fn expr_work(code: &[u8], header: &SecurityHeader) -> Result<(u64, u64), SecurityError> {
    let malformed = SecurityError::Malformed;
    if header.ta_slots as usize > EXPR_MAX_TA_SLOTS
        || header.engine_lanes as usize > 2 * EXPR_MAX_TA_SLOTS
    {
        return Err(malformed);
    }
    let mut nodes = 0u64;
    let mut work = 0u64;
    let mut engine_lanes = 0u32;
    let mut pos = 0usize;
    while pos < code.len() {
        let instr = expr_instr(code, pos).ok_or(SecurityError::Malformed)?;
        pos += 8;
        nodes = nodes.saturating_add(1);
        work = work.saturating_add(1);
        match instr.op {
            expr_op::CONST => pos += 8,
            expr_op::HISTORY if instr.b >= header.history_slots => return Err(malformed),
            expr_op::TA | expr_op::TA_INPUT | expr_op::TA_FORMULA => {
                if instr.b >= header.ta_slots || instr.a > EXPR_TA_ATR {
                    return Err(malformed);
                }
                if let Some((_, lanes)) = expr_engine_func(instr.a) {
                    engine_lanes = engine_lanes.saturating_add(lanes);
                }
                let length = expr_ta_length(&instr, code, pos)
                    .ok_or(SecurityError::Status(status::SECURITY_LENGTH_OUT_OF_RANGE))?;
                work = work.saturating_add(u64::from(length));
                if instr.op == expr_op::TA_FORMULA {
                    pos = pos
                        .checked_add(instr.c as usize)
                        .ok_or(SecurityError::Malformed)?;
                }
            }
            _ => {}
        }
    }
    if engine_lanes != header.engine_lanes {
        return Err(malformed);
    }
    Ok((nodes, work))
}

/// The engine declarations of an expression program over `fill` buckets,
/// one per engine-function ta slot, and the slots that are `na` on every
/// bucket. A windowed function longer than the number of buckets never
/// fills its window, so its slot keeps the default (stateless) declaration
/// and needs no cells. Lengths were validated by [`expr_work`].
fn security_engine_decls(
    code: &[u8],
    fill: u32,
    decls: &mut [Decl; EXPR_MAX_TA_SLOTS],
) -> Result<u32, SecurityError> {
    let malformed = || SecurityError::Malformed;
    let mut always_na = 0u32;
    let mut pos = 0usize;
    while pos < code.len() {
        let instr = expr_instr(code, pos).ok_or_else(malformed)?;
        pos += 8;
        match instr.op {
            expr_op::CONST => pos += 8,
            expr_op::TA | expr_op::TA_INPUT | expr_op::TA_FORMULA => {
                let formula_at = pos;
                if instr.op == expr_op::TA_FORMULA {
                    pos = pos.checked_add(instr.c as usize).ok_or_else(malformed)?;
                }
                let Some((func, lanes)) = expr_engine_func(instr.a) else {
                    continue;
                };
                let length = expr_ta_length(&instr, code, formula_at).ok_or_else(malformed)?;
                let decl = decls.get_mut(instr.b as usize).ok_or_else(malformed)?;
                if lanes > 0 && length > fill {
                    always_na |= 1 << instr.b;
                } else {
                    *decl = Decl::new(func, &[i64::from(length)]).ok_or_else(malformed)?;
                }
            }
            _ => {}
        }
    }
    Ok(always_na)
}

/// Bind the TA engine for one fill over `cells`, refusing a layout the
/// cells cannot hold. `states` is re-initialized.
fn bind_security_engine<'a>(
    decls: &'a [Decl],
    states: &'a mut [TaState],
    cells: &'a mut [f64],
) -> Result<Engine<'a>, SecurityError> {
    let layout = Layout::plan(decls);
    if layout.scratch != 0 || layout.cells as usize > cells.len() || states.len() != decls.len() {
        return Err(SecurityError::Malformed);
    }
    Ok(Engine::init(decls, states, cells, &mut []))
}

/// The TA engine's market data in the secondary context: the current
/// bucket's aggregated bar and the previous bucket's close. Every other
/// read, including `open` and `time_ms`, is `na`. That is all the engine
/// functions of [`expr_engine_func`] read; another function must extend
/// this before it joins them.
struct BucketLanes {
    bucket: u32,
    bar: HtfBar,
    prev_close: f64,
}

impl BucketLanes {
    fn current(&self, bar: u32, value: f64) -> f64 {
        if bar == self.bucket {
            value
        } else {
            f64::NAN
        }
    }
}

impl Lanes for BucketLanes {
    fn open(&self, _: u32) -> f64 {
        f64::NAN
    }
    fn high(&self, bar: u32) -> f64 {
        self.current(bar, self.bar.high)
    }
    fn low(&self, bar: u32) -> f64 {
        self.current(bar, self.bar.low)
    }
    fn close(&self, bar: u32) -> f64 {
        if self.bucket.checked_sub(1) == Some(bar) {
            self.prev_close
        } else {
            self.current(bar, self.bar.close)
        }
    }
    fn volume(&self, bar: u32) -> f64 {
        self.current(bar, self.bar.volume)
    }
    fn time_ms(&self, _: u32) -> i64 {
        0
    }
}

/// The per-request state [`eval_security_expr`] carries across buckets.
struct ExprState<'a> {
    emas: [ExprEma; EXPR_MAX_TA_SLOTS],
    engine: Engine<'a>,
    /// Bit `t` set: engine slot `t` is `na` on every bucket.
    always_na: u32,
    /// The previous bucket's close, `na` before the first.
    prev_close: f64,
}

/// Evaluate a compound expression over one higher-timeframe bucket.
///
/// `bucket` is the bucket's ordinal, which indexes the per-bucket histories:
/// ta slot `t` keeps its source history in lane `t` of `lanes.ta`, and
/// history slot `h` keeps its values in lane `h` of `lanes.history`, one
/// cell per bucket. `NaN` is the secondary context's `na`.
fn eval_security_expr(
    code: &[u8],
    bar: &HtfBar,
    bucket: u32,
    lanes: &SecurityLanes,
    state: &mut ExprState<'_>,
    lane_addr: &impl Fn(u32, u32) -> u32,
) -> Result<f64, SecurityError> {
    let malformed = || SecurityError::Malformed;
    let mut stack = [f64::NAN; EXPR_MAX_STACK];
    let mut depth = 0usize;
    let mut pos = 0usize;
    while pos < code.len() {
        let instr = expr_instr(code, pos).ok_or_else(malformed)?;
        pos += 8;
        let value = match instr.op {
            expr_op::CONST => {
                let bytes = code.get(pos..pos + 8).ok_or_else(malformed)?;
                pos += 8;
                let mut raw = [0u8; 8];
                raw.copy_from_slice(bytes);
                f64::from_le_bytes(raw)
            }
            expr_op::SOURCE => htf_source(bar, instr.a),
            expr_op::NEG => {
                depth = depth.checked_sub(1).ok_or_else(malformed)?;
                -stack.get(depth).copied().unwrap_or(f64::NAN)
            }
            expr_op::BINARY => {
                depth = depth.checked_sub(2).ok_or_else(malformed)?;
                let l = stack.get(depth).copied().unwrap_or(f64::NAN);
                let r = stack.get(depth + 1).copied().unwrap_or(f64::NAN);
                expr_binary(instr.a, l, r)
            }
            expr_op::HISTORY => {
                depth = depth.checked_sub(1).ok_or_else(malformed)?;
                let current = stack.get(depth).copied().unwrap_or(f64::NAN);
                let lane = lane_in(lanes.history, instr.b).ok_or_else(malformed)?;
                store_f64(lane_addr(lane, bucket), current);
                match bucket.checked_sub(instr.c) {
                    Some(index) => load_f64(lane_addr(lane, index)),
                    None => f64::NAN,
                }
            }
            expr_op::TA | expr_op::TA_INPUT | expr_op::TA_FORMULA => {
                depth = depth.checked_sub(1).ok_or_else(malformed)?;
                let source = stack.get(depth).copied().unwrap_or(f64::NAN);
                // `expr_work` validated every length before the first bucket.
                let length = expr_ta_length(&instr, code, pos).ok_or_else(malformed)?;
                if instr.op == expr_op::TA_FORMULA {
                    pos = pos.checked_add(instr.c as usize).ok_or_else(malformed)?;
                }
                if instr.a == EXPR_TA_EMA {
                    let ema = state.emas.get_mut(instr.b as usize).ok_or_else(malformed)?;
                    expr_ema(ema, source, length)
                } else if expr_engine_func(instr.a).is_some() {
                    if state.always_na & (1 << (instr.b & 31)) != 0 {
                        f64::NAN
                    } else {
                        let market = BucketLanes {
                            bucket,
                            bar: *bar,
                            prev_close: state.prev_close,
                        };
                        state
                            .engine
                            .advance(instr.b, [source, f64::NAN, f64::NAN], &market, bucket)
                            .map_or(f64::NAN, |out| {
                                if out.value.is_finite() {
                                    out.value
                                } else {
                                    f64::NAN
                                }
                            })
                    }
                } else {
                    let lane = lane_in(lanes.ta, instr.b).ok_or_else(malformed)?;
                    store_f64(lane_addr(lane, bucket), source);
                    expr_window(instr.a, lane, bucket, length, lane_addr)
                }
            }
            _ => return Err(malformed()),
        };
        *stack.get_mut(depth).ok_or_else(malformed)? = value;
        depth += 1;
    }
    if depth != 1 {
        return Err(malformed());
    }
    // A non-finite result is read as `na`.
    Ok(if stack[0].is_finite() {
        stack[0]
    } else {
        f64::NAN
    })
}

/// The secondary context's binary operators over `na`-propagating floats:
/// comparisons yield 1 or 0, a division
/// keeps its fractional quotient whatever its static type, and a non-finite
/// arithmetic result is `na`.
fn expr_binary(op: u8, l: f64, r: f64) -> f64 {
    if l.is_nan() || r.is_nan() {
        return f64::NAN;
    }
    let flag = |truth: bool| if truth { 1.0 } else { 0.0 };
    let value = match op {
        0 => l + r,
        1 => l - r,
        2 => l * r,
        3 => l / r,
        4 => l % r,
        5 => return flag(l < r),
        6 => return flag(l <= r),
        7 => return flag(l > r),
        8 => return flag(l >= r),
        9 => return flag(l == r),
        10 => return flag(l != r),
        _ => return f64::NAN,
    };
    if value.is_finite() {
        value
    } else {
        f64::NAN
    }
}

fn expr_ema(ema: &mut ExprEma, source: f64, length: u32) -> f64 {
    if source.is_nan() {
        return f64::NAN;
    }
    let alpha = 2.0 / (f64::from(length) + 1.0);
    if ema.seeded {
        ema.value = alpha * source + (1.0 - alpha) * ema.value;
    } else {
        ema.sum += source;
        ema.count += 1;
        if ema.count >= length {
            ema.value = ema.sum / f64::from(length);
            ema.seeded = true;
        }
    }
    if ema.seeded && ema.value.is_finite() {
        ema.value
    } else {
        f64::NAN
    }
}

/// `ta.sma` and `ta.change` over a ta slot's per-bucket source history, whose
/// newest cell is `bucket`.
fn expr_window(
    func: u8,
    lane: u32,
    bucket: u32,
    length: u32,
    lane_addr: &impl Fn(u32, u32) -> u32,
) -> f64 {
    let seen = bucket + 1;
    let value = match func {
        EXPR_TA_SMA => {
            if seen < length {
                return f64::NAN;
            }
            let mut sum = 0.0f64;
            let mut index = seen - length;
            while index < seen {
                let cell = load_f64(lane_addr(lane, index));
                if cell.is_nan() {
                    return f64::NAN;
                }
                sum += cell;
                index += 1;
            }
            sum / f64::from(length)
        }
        EXPR_TA_CHANGE => {
            if seen <= length {
                return f64::NAN;
            }
            load_f64(lane_addr(lane, bucket)) - load_f64(lane_addr(lane, bucket - length))
        }
        _ => return f64::NAN,
    };
    if value.is_finite() {
        value
    } else {
        f64::NAN
    }
}

/// Fill one `request.security` lane: the chart bars aggregated into
/// fixed-width higher-timeframe buckets and mapped back per chart bar, the
/// same-feed model of `pinewasm_vm::resample`, without its intermediate
/// vectors.
///
/// Buckets follow the exchange's clock ([`clock_bucket_id`]), not the feed's
/// first bar, and intraday buckets of a day session start at its open
/// ([`pinewasm_tz::DaySession::bucket`]); a bucket is a run of consecutive
/// bars with the same bucket id. Its value is the requested
/// source over the aggregated bar (open first, high max, low min, close
/// last, volume summed), or the compound expression evaluated once for the
/// bucket. With lookahead off the chart sees a completed bucket on the
/// first supplied bar that reaches its close. Without a successor the last
/// chart bar shows its developing bucket. With lookahead on the final value
/// is visible throughout the bucket. Gaps on emits only when the visible
/// bucket changes.
///
/// Returns the budget units the lane's first read charges.
///
/// A calendar lane is resampled by the buckets
/// [`standalone_wasm_fill_calendar_buckets`] wrote into its output lane,
/// when `written`; otherwise it is [`SecurityError::Calendar`].
fn fill_security_lane(
    entry: &KeyEntry<'_>,
    bars: u32,
    lane_addr: &impl Fn(u32, u32) -> u32,
    exchange: Exchange,
    written: bool,
) -> Result<i64, SecurityError> {
    let source = entry.cell[0];
    let flags = entry.cell[1];
    if source > security_source::TIME_OPEN {
        return Err(SecurityError::Malformed);
    }
    let header = security_header(entry.key)?;
    let options = header.options;
    if flags & SECURITY_FROM_INPUT == 0 && options != 0 {
        return Err(SecurityError::Malformed);
    }
    let period = security_period(entry, options)?;
    // A `time(timeframe)` lane is a fixed width; the emitter never gives one
    // a calendar.
    if source == security_source::TIME_OPEN && matches!(period, Period::Calendar(_)) {
        return Err(SecurityError::Malformed);
    }
    // A compound expression's program follows the option table; its scratch
    // lanes follow the output lane.
    let code = entry.key.get(8 + options * 8..).unwrap_or(&[]);
    // What the first read of this lane charges: one unit per bar for a plain
    // resample; for a compound one, the expression's work plus two per bar,
    // and one unit per node for binding its inputs.
    let (once, per_bar) = if source == security_source::EXPR {
        let (nodes, work) = expr_work(code, &header)?;
        (nodes, work.saturating_add(2))
    } else if header.ta_slots | header.engine_lanes | header.history_slots != 0 {
        return Err(SecurityError::Malformed);
    } else {
        (0, 1)
    };
    let charge = i64::try_from(u64::from(bars).saturating_mul(per_bar).saturating_add(once))
        .unwrap_or(i64::MAX);
    // A request for the chart's period uses each chart bar as its own bucket.
    //
    // Fixed buckets follow the exchange's clock: each bar's open on that
    // clock, for a session whose bucket starts are settled, or walked from
    // the open of a day session that holds every bar. Calendar buckets date
    // each bar on that clock (`calendar_buckets`).
    let time_at = |bar: u32| load_f64(lane_addr(LANE_TIME, bar)) as i64;
    let rule = match period {
        Period::Own => Rule::Own,
        _ if source != security_source::TIME_OPEN && exchange.matches_chart(period) => Rule::Own,
        Period::Fixed(seconds) => exchange.grouping(seconds, bars, &time_at)?,
        Period::Calendar(_) if written => Rule::Written,
        Period::Calendar(_) => return Err(SecurityError::Calendar),
    };
    let out = BUILTIN_LANE_COUNT
        .checked_add(entry.index)
        .ok_or(SecurityError::Malformed)?;
    let lanes = security_lane_plan(
        out,
        header.ta_slots,
        header.history_slots,
        header.engine_lanes,
    )
    .ok_or(SecurityError::Malformed)?;
    // The open of the bucket that holds `bar`, which also identifies it: no
    // two days share it. `Exchange::grouping` has already refused a feed
    // with a bar that no bucket holds.
    let session_open = |session: pinewasm_tz::DaySession,
                        zone: &pinewasm_tz::TimeZone<'_>,
                        width_ms: i64,
                        bar: u32| {
        session
            .bucket(zone, time_at(bar), width_ms)
            .map_or(0, |bucket| bucket.open_ms)
    };

    let gaps_on = flags & SECURITY_GAPS_ON != 0;
    let lookahead_on = flags & SECURITY_LOOKAHEAD_ON != 0;
    let first = if bars > 0 { time_at(0) } else { 0 };
    let bucket_of = |bar: u32| match rule {
        Rule::Own => i64::from(bar),
        Rule::Clock { shift_ms, step_ms } => clock_bucket_id(
            time_at(bar).saturating_add(shift_ms),
            first.saturating_add(shift_ms),
            step_ms,
        ),
        Rule::Local { zone, step_ms } => clock_bucket_id(
            local_ms(&zone, time_at(bar)),
            local_ms(&zone, first),
            step_ms,
        ),
        Rule::Session {
            session,
            zone,
            width_ms,
        } => session_open(session, &zone, width_ms, bar),
        // Every read of a bar's bucket precedes the store of its value
        // below, which overwrites it.
        Rule::Written => load_i64(lane_addr(lanes.out, bar)),
    };

    // The TA engine of a compound expression: its declarations, its states
    // in the singleton, and its cells in the request's engine lanes.
    let mut decls = [Decl::default(); EXPR_MAX_TA_SLOTS];
    let always_na = if source == security_source::EXPR {
        security_engine_decls(code, bars, &mut decls)?
    } else {
        0
    };
    let slots = header.ta_slots as usize;
    let decls = decls.get(..slots).ok_or(SecurityError::Malformed)?;
    let cells: &mut [f64] = match engine_cells(bars, load_u32(OFF_BARS), header.engine_lanes) {
        Some(len) => {
            let base = lane_addr(lanes.engine.0, 0);
            if base == 0 || base % 8 != 0 {
                return Err(SecurityError::Malformed);
            }
            // SAFETY: `security_lane_plan` placed the engine range after this
            // request's output, ta and history lanes, and the emitter reserved
            // all of them for this request alone (`SecuritySpec::lanes`).
            // `engine_cells` bounds `len` by `engine_lanes * capacity`, the
            // engine range's cells inside the builtin region `prepare` sized,
            // and `base` is non-null and 8-aligned. The bucket loop below
            // touches only the input lanes and this request's other lanes
            // through `load_f64`/`store_f64`, so the slice is not aliased.
            unsafe { core::slice::from_raw_parts_mut(base as *mut f64, len as usize) }
        }
        None if header.engine_lanes == 0 => &mut [],
        None => return Err(SecurityError::Malformed),
    };
    // SAFETY: the borrow ends with this synchronous fill, which makes no
    // other `state()` access, and no caller holds a state reference across
    // it.
    let st = unsafe { state() };
    let states = st
        .security_ta
        .get_mut(..slots)
        .ok_or(SecurityError::Malformed)?;
    let mut expr_state = ExprState {
        emas: [ExprEma {
            sum: 0.0,
            value: 0.0,
            count: 0,
            seeded: false,
        }; EXPR_MAX_TA_SLOTS],
        engine: bind_security_engine(decls, states, cells)?,
        always_na,
        prev_close: f64::NAN,
    };
    let mut previous = f64::NAN;
    let mut previous_deferred = false;
    let mut bucket = 0u32;
    let mut start = 0u32;
    while start < bars {
        let id = bucket_of(start);
        let mut htf = HtfBar {
            open: load_f64(lane_addr(0, start)),
            high: load_f64(lane_addr(1, start)),
            low: load_f64(lane_addr(2, start)),
            close: load_f64(lane_addr(LANE_CLOSE, start)),
            volume: load_f64(lane_addr(LANE_VOLUME, start)),
        };
        let mut end = start;
        while end + 1 < bars && bucket_of(end + 1) == id {
            end += 1;
            htf.high = htf.high.max(load_f64(lane_addr(1, end)));
            htf.low = htf.low.min(load_f64(lane_addr(2, end)));
            htf.close = load_f64(lane_addr(LANE_CLOSE, end));
            htf.volume += load_f64(lane_addr(LANE_VOLUME, end));
        }
        let value = if source == security_source::EXPR {
            let value = eval_security_expr(code, &htf, bucket, &lanes, &mut expr_state, lane_addr)?;
            expr_state.prev_close = htf.close;
            value
        } else if source == security_source::TIME_OPEN {
            // Integer milliseconds stored as f64, exact below 2^53. A day
            // session's bucket opens on the clock, also when its first bars
            // are missing; any other opens with its first bar.
            match rule {
                Rule::Session { .. } => id as f64,
                _ => load_f64(lane_addr(LANE_TIME, start)),
            }
        } else {
            htf_source(&htf, source)
        };
        // A historical bucket with no trade at its scheduled end
        // becomes visible on the first chart bar of the next bucket.
        // A feed ending in the current bucket still sees it developing.
        let deferred = if !lookahead_on && end + 1 < bars {
            let open = time_at(end);
            let close = open.saturating_add(exchange.chart.seconds.saturating_mul(1000));
            close < time_at(end + 1) && rule.intraday_end(open).is_some_and(|target| close < target)
        } else {
            false
        };
        let mut bar = start;
        while bar <= end {
            let closes = bar == end && !deferred;
            let visible = if lookahead_on || closes {
                value
            } else {
                previous
            };
            // If both are due at once, only the newer value appears.
            let appears =
                (bar == start && (lookahead_on || previous_deferred)) || (!lookahead_on && closes);
            store_f64(
                lane_addr(lanes.out, bar),
                if gaps_on && !appears {
                    f64::NAN
                } else {
                    visible
                },
            );
            bar += 1;
        }
        previous = value;
        previous_deferred = deferred;
        bucket += 1;
        start = end + 1;
    }
    Ok(charge)
}

/// How [`fill_security_lane`] assigns bars to buckets.
#[derive(Clone, Copy)]
enum Rule {
    /// Each bar is its own bucket.
    Own,
    /// Fixed-width buckets of bar opens shifted by one offset (a width no
    /// longer than the chart's, at the first bar's offset).
    Clock { shift_ms: i64, step_ms: i64 },
    /// Fixed-width buckets of each bar's open on the exchange's wall clock.
    Local {
        zone: pinewasm_tz::TimeZone<'static>,
        step_ms: i64,
    },
    /// Intraday buckets from the open of a day session.
    Session {
        session: pinewasm_tz::DaySession,
        zone: pinewasm_tz::TimeZone<'static>,
        width_ms: i64,
    },
    /// The buckets [`calendar_buckets`] wrote into the output lane.
    Written,
}

impl Rule {
    /// End of a higher intraday bucket, as in `MarketData::intraday_bucket_end`.
    /// Only the grouping rules for timeframes above the chart's can defer
    /// publication. An intraday continuous grid restarts at local midnight.
    fn intraday_end(self, open: i64) -> Option<i64> {
        const DAY_MS: i64 = 86_400_000;
        match self {
            Self::Session {
                session,
                zone,
                width_ms,
            } => session
                .bucket(&zone, open, width_ms)
                .ok()
                .map(|b| b.close_ms),
            Self::Local { zone, step_ms } if (1..DAY_MS).contains(&step_ms) => {
                Some(pinewasm_tz::midnight_grid_end(&zone, open, step_ms))
            }
            _ => None,
        }
    }
}

/// Refuse the request, as the interpreter refuses its market data before
/// any script runs, when the chart timeframe has no millisecond length or
/// some bar's nominal close (its open plus that length) leaves `i64`. A
/// calendar lane also checks the actual exchange close when computing
/// each bucket's date.
fn check_nominal_closes(
    chart_seconds: i64,
    bars: u32,
    lane_addr: &impl Fn(u32, u32) -> u32,
) -> Result<(), SecurityError> {
    const OUT_OF_RANGE: &[u8] = b"timeframe close time exceeds the i64 timestamp range";
    let Some(millis) = chart_seconds.checked_mul(1000) else {
        set_err(&[
            OUT_OF_RANGE,
            b": the timeframe has no representable millisecond duration",
        ]);
        return Err(SecurityError::Request);
    };
    for bar in 0..bars {
        let open = load_f64(lane_addr(LANE_TIME, bar)) as i64;
        if open.checked_add(millis).is_none() {
            let mut buf = itoa::Buffer::new();
            set_err(&[OUT_OF_RANGE, b" at bar ", buf.format(bar).as_bytes()]);
            return Err(SecurityError::Request);
        }
    }
    Ok(())
}

/// A number token in `params` value position, with a param-shaped
/// diagnostic replacing the raw tokenizer one.
fn param_number(s: &mut Scan) -> Result<(usize, usize), ()> {
    s.number().map_err(|_| {
        set_err(&[b"param value must be a number"]);
    })
}

/// The `params` object: overlay wire values onto the input table, matched
/// by derived key. Unknown keys are ignored (the schema, not the wire, is
/// authoritative for what exists).
fn fill_params(s: &mut Scan, tab: &[u8]) -> Result<(), ()> {
    if s.peek() != Some(b'{') {
        set_err(&[b"params must be an object"]);
        return Err(());
    }
    s.pos += 1;
    s.skip_ws();
    if s.eat(b'}') {
        return Ok(());
    }
    loop {
        let key = s.string()?;
        s.skip_ws();
        s.expect(b':', b"expected ':'")?;
        s.skip_ws();

        let mut matched = None;
        let mut pos = 0usize;
        while let Some(entry) = key_entry(tab, &mut pos)? {
            if entry.kind < kind::FIRST_LANE_KIND && entry.key == s.span(key) {
                matched = Some(entry);
                break;
            }
        }
        match matched {
            Some(entry) => {
                let addr = INPUT_TABLE_BASE + entry.index * 8;
                match entry.kind {
                    kind::F64 => {
                        let span = param_number(s)?;
                        let v = s.f64_of(span)?;
                        store_f64(addr, v);
                    }
                    kind::I64 => {
                        let span = param_number(s)?;
                        let v = s.i64_of(span)?;
                        // MIN is the artifact's integer na cell. Refusing it
                        // is what lets the compiler lower unbounded int
                        // inputs natively without aliasing a valid value.
                        if v == i64::MIN {
                            return bad(b"integer param collides with na");
                        }
                        store_cell(addr, &v.to_le_bytes());
                    }
                    kind::BOOL => {
                        // true/false, with 0/1 numbers tolerated the way
                        // the artifact's own read is (`v != 0.0`).
                        let v = match s.peek() {
                            Some(b't') => {
                                s.literal(b"true")?;
                                1.0
                            }
                            Some(b'f') => {
                                s.literal(b"false")?;
                                0.0
                            }
                            Some(b'-' | b'0'..=b'9') => {
                                let span = s.number()?;
                                if s.f64_of(span)? != 0.0 {
                                    1.0
                                } else {
                                    0.0
                                }
                            }
                            _ => {
                                set_err(&[b"param value must be a boolean"]);
                                return Err(());
                            }
                        };
                        store_f64(addr, v);
                    }
                    _ => {
                        set_err(&[b"malformed key table"]);
                        return Err(());
                    }
                }
            }
            None => s.value(0)?,
        }
        s.skip_ws();
        if s.eat(b',') {
            s.skip_ws();
            continue;
        }
        return s.expect(b'}', b"expected ',' or '}'");
    }
}

/// The `bars` array: fill the six builtin lanes for bars `0..fill`, skip
/// (but still tokenize past) the rest.
fn fill_bars(s: &mut Scan, fill: u32, lane_addr: &dyn Fn(u32, u32) -> u32) -> Result<(), ()> {
    s.expect(b'[', b"bars must be an array")?;
    s.skip_ws();
    if s.eat(b']') {
        return Ok(());
    }
    let mut bar: u32 = 0;
    loop {
        if bar < fill {
            fill_bar(s, bar, lane_addr)?;
        } else {
            s.value(1)?;
        }
        bar = bar.saturating_add(1);
        s.skip_ws();
        if s.eat(b',') {
            s.skip_ws();
            continue;
        }
        return s.expect(b']', b"expected ',' or ']'");
    }
}

/// One bar object into lane cells at `bar`. Non-finite values normalize to
/// NaN (the binary loader does the same); `time` accepts the `timestamp` alias; unknown bar
/// keys are ignored.
fn fill_bar(s: &mut Scan, bar: u32, lane_addr: &dyn Fn(u32, u32) -> u32) -> Result<(), ()> {
    const F_OPEN: u32 = 1 << 0;
    const F_HIGH: u32 = 1 << 1;
    const F_LOW: u32 = 1 << 2;
    const F_CLOSE: u32 = 1 << 3;
    const F_TIME: u32 = 1 << 4;
    const REQUIRED: u32 = F_OPEN | F_HIGH | F_LOW | F_CLOSE | F_TIME;

    // Volume is optional; default the cell before the overlay.
    store_f64(lane_addr(LANE_VOLUME, bar), f64::NAN);

    if s.peek() != Some(b'{') {
        set_err(&[b"bars elements must be objects"]);
        return Err(());
    }
    s.pos += 1;
    s.skip_ws();
    let mut seen: u32 = 0;
    if !s.eat(b'}') {
        loop {
            let key = s.string()?;
            s.skip_ws();
            s.expect(b':', b"expected ':'")?;
            s.skip_ws();
            let field = match s.span(key) {
                b"open" => Some((0u32, F_OPEN)),
                b"high" => Some((1, F_HIGH)),
                b"low" => Some((2, F_LOW)),
                b"close" => Some((LANE_CLOSE, F_CLOSE)),
                b"volume" => Some((LANE_VOLUME, 0)),
                // The host contract accepts either timestamp spelling.
                b"time" | b"timestamp" => Some((LANE_TIME, F_TIME)),
                _ => None,
            };
            match field {
                Some((LANE_TIME, flag)) if flag == F_TIME => {
                    let span = s.number().map_err(|_| {
                        set_err(&[b"bar time must be a number"]);
                    })?;
                    let t = s.i64_of(span)?;
                    // The lane holds an f64, exact for safe integers only:
                    // the bound binary times already have.
                    if t.unsigned_abs() > 9_007_199_254_740_991 {
                        set_err(&[b"bar time must be a safe integer"]);
                        return Err(());
                    }
                    store_f64(lane_addr(LANE_TIME, bar), t as f64);
                    seen |= F_TIME;
                }
                Some((lane, flag)) => {
                    let span = s.number().map_err(|_| {
                        set_err(&[b"bar field must be a number"]);
                    })?;
                    let v = s.f64_of(span)?;
                    let v = if v.is_finite() { v } else { f64::NAN };
                    store_f64(lane_addr(lane, bar), v);
                    seen |= flag;
                }
                None => s.value(1)?,
            }
            s.skip_ws();
            if s.eat(b',') {
                s.skip_ws();
                continue;
            }
            s.expect(b'}', b"expected ',' or '}'")?;
            break;
        }
    }
    if seen & REQUIRED != REQUIRED {
        let mut buf = itoa::Buffer::new();
        set_err(&[
            b"bar ",
            buf.format(bar).as_bytes(),
            b" is missing a required field (open/high/low/close/time)",
        ]);
        return Err(());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Output serialization.

/// Append-only writer over the top of the arena. The output is always the
/// topmost allocation, so it can grow byte-by-byte and claim the band
/// (`arena_ptr = pos`) only once it is complete.
pub(crate) struct Out {
    pub(crate) start: u32,
    pub(crate) pos: u32,
}

trait ByteSink {
    fn push(&mut self, bytes: &[u8]) -> Result<(), ()>;
}

impl Out {
    #[cfg(feature = "broker")]
    pub(crate) fn number(&mut self, value: f64) -> Result<(), ()> {
        if value.is_finite() {
            self.push(ryu::Buffer::new().format_finite(value).as_bytes())
        } else {
            self.push(b"null")
        }
    }
    #[cfg(feature = "broker")]
    pub(crate) fn string(&mut self, value: &str) -> Result<(), ()> {
        serialize_string(value, self)
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let Ok(len) = u32::try_from(bytes.len()) else {
            set_alloc_err();
            return Err(());
        };
        let Some(end) = self.pos.checked_add(len) else {
            set_alloc_err();
            return Err(());
        };
        if !ensure(end) {
            set_alloc_err();
            return Err(());
        }
        // SAFETY: `ensure(end)` made `[pos, end)` writable. All callers pass
        // static/stack data, the disjoint const pool, or initialized numeric
        // regions below `start` (checked by the binary serializer). None of
        // those source slices can overlap this append-only output allocation.
        unsafe { copy_bytes(bytes.as_ptr(), self.pos as *mut u8, bytes.len()) };
        self.pos = end;
        Ok(())
    }
}

impl ByteSink for Out {
    fn push(&mut self, bytes: &[u8]) -> Result<(), ()> {
        Out::push(self, bytes)
    }
}

/// Copy ordinary UTF-8 spans together; only JSON escape bytes need separate
/// appends. Every append still passes through the sink's checked allocation.
#[cfg(any(feature = "broker", test))]
fn serialize_string(value: &str, out: &mut impl ByteSink) -> Result<(), ()> {
    out.push(b"\"")?;
    let bytes = value.as_bytes();
    let mut start = 0;
    for (index, &byte) in bytes.iter().enumerate() {
        if byte > 31 && byte != b'"' && byte != b'\\' {
            continue;
        }
        if start < index {
            out.push(&bytes[start..index])?;
        }
        match byte {
            b'"' => out.push(b"\\\"")?,
            b'\\' => out.push(b"\\\\")?,
            _ => {
                let hex = b"0123456789abcdef";
                out.push(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    hex[(byte >> 4) as usize],
                    hex[(byte & 15) as usize],
                ])?;
            }
        }
        start = index + 1;
    }
    if start < bytes.len() {
        out.push(&bytes[start..])?;
    }
    out.push(b"\"")
}

/// Edge-detect the designated plot lane into the OUT document and return it
/// packed `(ptr << 32) | len`, or 0 with the
/// error slot set.
///
/// The lane is a per-bar posture in {1, −1, 0, NaN} (NaN = na = flat).
/// `posture_events == 0` preserves the original sparse position-event
/// contract: only transitions into +1 or −1 are emitted. A non-zero flag
/// emits every posture transition, including `0` exits (but never a leading
/// or repeated flat). Any other lane value is the expected-failure class,
/// prefixed exactly `"Indicator failure: "`.
/// `price` is the bar's close, shortest-roundtrip (ryu); `time` the bar's
/// time, printed as an integer. The empty series serializes as
/// `{"version":1,"signals":[]}` — a valid non-zero return.
#[no_mangle]
pub extern "C" fn standalone_wasm_serialize(
    plot_idx: u32,
    slice_end: u32,
    posture_events: u32,
) -> u64 {
    // SAFETY: this exported call is synchronous in the no-threads runtime;
    // the borrow ends after `start` is computed, before serialization begins.
    let st = unsafe { arena_init() };
    let Some((start, _)) = allocation_bounds(st.arena_ptr, 0, 8) else {
        set_alloc_err();
        return 0;
    };
    let mut out = Out { start, pos: start };
    match serialize_signals(plot_idx, slice_end, posture_events != 0, &mut out) {
        Ok(()) => {
            // SAFETY: the initial arena borrow ended before serialization;
            // serialization retains no `STATE` reference.
            let st = unsafe { state() };
            st.arena_ptr = out.pos;
            ((out.start as u64) << 32) | u64::from(out.pos - out.start)
        }
        Err(()) => 0,
    }
}

fn serialize_signals(
    plot_idx: u32,
    slice_end: u32,
    posture_events: bool,
    out: &mut Out,
) -> Result<(), ()> {
    let bars = load_u32(OFF_BARS);
    let builtin_base = load_u32(OFF_BUILTIN_BASE);
    let plots_base = load_u32(OFF_PLOTS_BASE);
    let plot_base = plots_base + plot_idx * 8 * bars;
    let close_base = builtin_base + LANE_CLOSE * 8 * bars;
    let time_base = builtin_base + LANE_TIME * 8 * bars;

    serialize_samples(
        slice_end.min(bars),
        posture_events,
        out,
        |bar| load_f64(plot_base + bar * 8),
        |bar| load_f64(close_base + bar * 8),
        |bar| load_f64(time_base + bar * 8),
    )
}

/// Target-independent serialization state machine. The Wasm export supplies
/// raw linear-memory loads; native sanitizer tests supply ordinary slices, so
/// both paths execute this exact transition/formatting implementation.
fn serialize_samples(
    bars: u32,
    posture_events: bool,
    out: &mut impl ByteSink,
    mut posture: impl FnMut(u32) -> f64,
    mut price: impl FnMut(u32) -> f64,
    mut time: impl FnMut(u32) -> f64,
) -> Result<(), ()> {
    out.push(b"{\"version\":1,\"signals\":[")?;
    let mut prev: i32 = 0;
    let mut first = true;
    for bar in 0..bars {
        let v = posture(bar);
        let cur = if v.is_nan() {
            0
        } else if v == 1.0 {
            1
        } else if v == -1.0 {
            -1
        } else if v == 0.0 {
            0
        } else {
            let mut buf = itoa::Buffer::new();
            set_err(&[
                b"Indicator failure: designated signal lane produced non-posture value at bar ",
                buf.format(bar).as_bytes(),
            ]);
            return Err(());
        };
        let emit = if posture_events {
            cur != prev && (cur != 0 || prev != 0)
        } else {
            cur != 0 && cur != prev
        };
        if emit {
            let price = price(bar);
            if !price.is_finite() {
                let mut buf = itoa::Buffer::new();
                set_err(&[
                    b"non-finite close price at bar ",
                    buf.format(bar).as_bytes(),
                ]);
                return Err(());
            }
            // The time lane holds an i64 stored as an exact f64, so the
            // cast back is exact.
            let time = time(bar) as i64;
            if !first {
                out.push(b",")?;
            }
            first = false;
            let mut ibuf = itoa::Buffer::new();
            let mut rbuf = ryu::Buffer::new();
            out.push(b"{\"time\":")?;
            out.push(ibuf.format(time).as_bytes())?;
            out.push(b",\"direction\":")?;
            out.push(ibuf.format(cur).as_bytes())?;
            out.push(b",\"price\":")?;
            out.push(rbuf.format_finite(price).as_bytes())?;
            out.push(b"}")?;
        }
        prev = cur;
    }
    out.push(b"]}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    #[derive(Default)]
    struct VecSink(Vec<u8>);

    impl ByteSink for VecSink {
        fn push(&mut self, bytes: &[u8]) -> Result<(), ()> {
            self.0.extend_from_slice(bytes);
            Ok(())
        }
    }

    #[test]
    fn string_spans_preserve_escaping_and_propagate_sink_failure() {
        let controls: String = (0u8..32).map(char::from).collect();
        let long = "plain α🙂 text".repeat(1000);
        for value in [
            "",
            "ordinary trade id",
            "\"\\\n\r\t",
            "α🙂\"世界",
            &controls,
            &long,
        ] {
            let mut expected = Vec::from(b"\"");
            for byte in value.bytes() {
                match byte {
                    b'"' => expected.extend_from_slice(b"\\\""),
                    b'\\' => expected.extend_from_slice(b"\\\\"),
                    0..=31 => {
                        let hex = b"0123456789abcdef";
                        expected.extend_from_slice(&[
                            b'\\',
                            b'u',
                            b'0',
                            b'0',
                            hex[(byte >> 4) as usize],
                            hex[(byte & 15) as usize],
                        ]);
                    }
                    _ => expected.push(byte),
                }
            }
            expected.push(b'"');
            let mut sink = VecSink::default();
            serialize_string(value, &mut sink).expect("valid string");
            assert_eq!(sink.0, expected);
        }
        struct LimitedSink {
            remaining: usize,
            calls: usize,
        }
        impl ByteSink for LimitedSink {
            fn push(&mut self, _: &[u8]) -> Result<(), ()> {
                self.calls += 1;
                if self.remaining == 0 {
                    return Err(());
                }
                self.remaining -= 1;
                Ok(())
            }
        }
        // Opening quote, ordinary span, escape, ordinary span, closing quote.
        for limit in 0..5 {
            let mut sink = LimitedSink {
                remaining: limit,
                calls: 0,
            };
            assert_eq!(serialize_string("left\"right", &mut sink), Err(()));
            assert_eq!(sink.calls, limit + 1, "stop immediately on sink failure");
        }
        let mut sink = LimitedSink {
            remaining: 3,
            calls: 0,
        };
        assert_eq!(serialize_string(&long, &mut sink), Ok(()));
        assert_eq!(sink.calls, 3, "ordinary UTF-8 uses one span append");
    }

    fn error_text() -> String {
        // SAFETY: this is the only test using the singleton, the test runner is
        // forced to one thread by the safety command, and the borrow ends
        // before any helper that can access the singleton runs.
        let st = unsafe { state() };
        String::from_utf8(st.err_buf[..st.err_len as usize].to_vec()).expect("ASCII error")
    }

    /// The broker allocator's blocks: powers of two from 8 bytes through the
    /// largest class, so a freed block always fits a later request of its
    /// class; anything aligned past 8 or larger keeps its exact size.
    /// One formula word, plus the inline constant of a `CONST` word.
    fn formula_word(out: &mut Vec<u8>, op: u8, constant: Option<i64>) {
        out.extend_from_slice(&[op, 0, 0, 0, 0, 0, 0, 0]);
        if let Some(value) = constant {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    /// A `TA_FORMULA` header word for `ta.sma` followed by `formula`.
    fn formula_program(formula: &[u8]) -> Vec<u8> {
        let mut code = Vec::new();
        // The source: `close`.
        code.extend_from_slice(&[expr_op::SOURCE, 3, 0, 0, 0, 0, 0, 0]);
        code.push(expr_op::TA_FORMULA);
        code.push(EXPR_TA_SMA);
        code.extend_from_slice(&[0, 0]);
        code.extend_from_slice(&(formula.len() as u32).to_le_bytes());
        code.extend_from_slice(formula);
        code
    }

    #[test]
    fn length_formulas_are_checked() {
        use formula_op::*;
        let constants = |values: &[i64], op: u8| {
            let mut out = Vec::new();
            for value in values {
                formula_word(&mut out, CONST, Some(*value));
            }
            formula_word(&mut out, op, None);
            out
        };
        assert_eq!(expr_formula(&constants(&[3, 4], MUL)), Some(12));
        assert_eq!(expr_formula(&constants(&[-7, 3], REM)), Some(-1));
        assert_eq!(expr_formula(&constants(&[i64::MIN, 1], REM)), Some(0));
        // `i64::MIN % -1` is rejected explicitly, like the compiler's
        // evaluator.
        assert_eq!(expr_formula(&constants(&[i64::MIN, -1], REM)), None);
        assert_eq!(expr_formula(&constants(&[7, 0], REM)), None);
        assert_eq!(expr_formula(&constants(&[i64::MIN, -1], MUL)), None);
        assert_eq!(expr_formula(&constants(&[-1, i64::MIN], MUL)), None);
        assert_eq!(expr_formula(&constants(&[i64::MAX, 1], ADD)), None);
        assert_eq!(expr_formula(&constants(&[i64::MIN, 1], SUB)), None);
        assert_eq!(expr_formula(&constants(&[i64::MIN], NEG)), None);
        // The larger and the smaller value never fail.
        assert_eq!(expr_formula(&constants(&[-5, 1], MAX)), Some(1));
        assert_eq!(expr_formula(&constants(&[7, 1], MAX)), Some(7));
        assert_eq!(expr_formula(&constants(&[-5, 1], MIN)), Some(-5));
        assert_eq!(expr_formula(&constants(&[7, 1], MIN)), Some(1));
        assert_eq!(
            expr_formula(&constants(&[i64::MIN, i64::MAX], MAX)),
            Some(i64::MAX)
        );
        assert_eq!(
            expr_formula(&constants(&[i64::MIN, i64::MAX], MIN)),
            Some(i64::MIN)
        );
        // A malformed stack, an unknown op or a truncated constant.
        assert_eq!(expr_formula(&constants(&[1], ADD)), None);
        assert_eq!(expr_formula(&constants(&[1], MAX)), None);
        assert_eq!(expr_formula(&constants(&[1], MIN)), None);
        assert_eq!(expr_formula(&constants(&[1, 2], 9)), None);
        let truncated = constants(&[5], NEG);
        assert_eq!(expr_formula(&truncated[..12]), None);
        // At most 32 operations.
        let mut long = Vec::new();
        formula_word(&mut long, CONST, Some(1));
        for _ in 0..15 {
            formula_word(&mut long, CONST, Some(1));
            formula_word(&mut long, ADD, None);
        }
        assert_eq!(expr_formula(&long), Some(16));
        formula_word(&mut long, NEG, None);
        formula_word(&mut long, NEG, None);
        assert_eq!(expr_formula(&long), None);
    }

    #[test]
    fn a_length_formula_word_is_validated_before_the_first_bucket() {
        let mut formula = Vec::new();
        formula_word(&mut formula, formula_op::CONST, Some(4));
        formula_word(&mut formula, formula_op::CONST, Some(3));
        formula_word(&mut formula, formula_op::MUL, None);
        let Ok((nodes, _)) = expr_work(&formula_program(&formula), &header(1, 0, 0)) else {
            panic!("a valid length");
        };
        assert_eq!(nodes, 2);
        let mut overflow = Vec::new();
        formula_word(&mut overflow, formula_op::CONST, Some(i64::MIN));
        formula_word(&mut overflow, formula_op::CONST, Some(-1));
        formula_word(&mut overflow, formula_op::REM, None);
        assert!(matches!(
            expr_work(&formula_program(&overflow), &header(1, 0, 0)),
            Err(SecurityError::Status(status::SECURITY_LENGTH_OUT_OF_RANGE))
        ));
        let mut zero = Vec::new();
        formula_word(&mut zero, formula_op::CONST, Some(0));
        assert!(matches!(
            expr_work(&formula_program(&zero), &header(1, 0, 0)),
            Err(SecurityError::Status(status::SECURITY_LENGTH_OUT_OF_RANGE))
        ));
        // A header whose formula runs past the end of the code.
        let mut code = formula_program(&formula);
        code.truncate(code.len() - 8);
        assert!(expr_work(&code, &header(1, 0, 0)).is_err());
    }

    /// A `TA_FORMULA` word for engine function `func` in ta slot 0, over
    /// `close`, whose length is the constant `length`.
    fn engine_formula_program(func: u8, length: i64) -> Vec<u8> {
        let mut formula = Vec::new();
        formula_word(&mut formula, formula_op::CONST, Some(length));
        let mut code = formula_program(&formula);
        code[9] = func;
        code
    }

    #[test]
    fn engine_functions_take_formula_lengths() {
        for (func, tfunc, lanes) in ENGINE_CODES {
            let code = engine_formula_program(func, 3);
            let Ok((nodes, work)) = expr_work(&code, &header(1, lanes, 0)) else {
                panic!("function {func}: a valid formula length");
            };
            assert_eq!((nodes, work), (2, 5), "function {func}");
            // The formula's bytes are skipped, not read as words, and the
            // engine declaration carries the formula's length.
            let mut decls = [Decl::default(); EXPR_MAX_TA_SLOTS];
            let always_na = security_engine_decls(&code, 10, &mut decls)
                .ok()
                .expect("decls");
            assert_eq!(always_na, 0, "function {func}");
            assert_eq!(decls[0], Decl::new(tfunc, &[3]).unwrap(), "function {func}");
            assert_eq!(decls[1], Decl::default(), "function {func}");
            // A windowed function longer than the buckets stays `na`.
            let mut decls = [Decl::default(); EXPR_MAX_TA_SLOTS];
            let always_na = security_engine_decls(&code, 2, &mut decls)
                .ok()
                .expect("decls");
            assert_eq!(always_na, u32::from(lanes > 0), "function {func}");
        }
    }

    #[test]
    fn a_formula_hma_length_below_two_is_out_of_range() {
        let refused = |length: i64| {
            matches!(
                expr_work(
                    &engine_formula_program(EXPR_TA_HMA, length),
                    &header(1, 2, 0)
                ),
                Err(SecurityError::Status(status::SECURITY_LENGTH_OUT_OF_RANGE))
            )
        };
        assert!(refused(1));
        assert!(refused(0));
        assert!(!refused(2));
        // `ta.wma` accepts a length of 1.
        assert!(expr_work(&engine_formula_program(EXPR_TA_WMA, 1), &header(1, 1, 0)).is_ok());
    }

    #[test]
    fn broker_size_classes_round_up_to_powers_of_two() {
        assert_eq!(size_class(0, 8), Some((0, 8)));
        assert_eq!(size_class(1, 1), Some((0, 8)));
        assert_eq!(size_class(8, 8), Some((0, 8)));
        assert_eq!(size_class(9, 4), Some((1, 16)));
        assert_eq!(size_class(330, 8), Some((6, 512)));
        let largest = 8 << (FREE_CLASSES - 1);
        assert_eq!(size_class(largest, 8), Some((FREE_CLASSES - 1, largest)));
        assert_eq!(size_class(largest + 1, 8), None);
        assert_eq!(size_class(usize::MAX, 8), None);
        assert_eq!(size_class(24, 16), None);
        for (size, align) in [(1, 1), (24, 8), (330, 8), (24, 16), (largest + 1, 8)] {
            let block = block_size(size, align);
            assert!(block >= size, "{size}/{align}");
            assert_eq!(
                size_class(size, align).is_some(),
                block.is_power_of_two() && block >= 8 && align <= 8,
                "{size}/{align}"
            );
        }
        assert_eq!(block_size(24, 16), 24);
    }

    #[test]
    fn native_safety_harness_covers_shared_scanner_serializer_and_allocation_logic() {
        assert_eq!(growth_pages(0, 1), Some(1));
        assert_eq!(growth_pages(1, 1 << 16), Some(0));
        assert_eq!(growth_pages(1, (1 << 16) + 1), Some(1));
        assert_eq!(growth_pages(65_536, u32::MAX), Some(0));
        if usize::BITS > u32::BITS {
            assert_eq!(growth_pages(usize::MAX, u32::MAX), None);
        }

        assert_eq!(allocation_bounds(1, 7, 8), Some((8, 15)));
        assert_eq!(allocation_bounds(8, 0, 8), Some((8, 8)));
        assert_eq!(allocation_bounds(u32::MAX - 6, 0, 8), None);
        assert_eq!(allocation_bounds(1, 1, 3), None);
        if usize::BITS > u32::BITS {
            assert_eq!(allocation_bounds(8, u32::MAX as usize + 1, 8), None);
        }
        assert_eq!(relocation_delta(8, 16), Some(8));
        assert_eq!(relocation_delta(16, 8), None);
        assert_eq!(relocation_delta(0, i32::MAX as u32), Some(i32::MAX));
        assert_eq!(relocation_delta(0, i32::MAX as u32 + 1), None);

        assert_eq!(checked_linear_range(8, 8, 16), Some((8, 16)));
        assert_eq!(checked_linear_range(0, 0, 16), None);
        assert_eq!(checked_linear_range(8, usize::MAX, u64::MAX), None);
        assert_eq!(
            checked_linear_range(u32::MAX as usize, 1, u64::from(u32::MAX) + 1),
            None,
            "an exclusive end at 2^32 cannot fit the runtime's u32 arena pointer"
        );

        let mut raw = [0u8; 32];
        // SAFETY: offsets 1..=8 and 9..=16 lie inside `raw`; the first range
        // receives a valid f64 bit pattern before it is read, and the two
        // ranges are disjoint for the byte copy.
        unsafe {
            let base = raw.as_mut_ptr();
            write_unaligned(base.add(1), -123.5f64);
            assert_eq!(read_unaligned::<f64>(base.add(1)), -123.5);
            copy_bytes(base.add(1), base.add(9), 8);
            assert_eq!(read_unaligned::<f64>(base.add(9)), -123.5);
        }
        raw[..8].copy_from_slice(b"abcdefgh");
        // SAFETY: both eight-byte ranges lie inside `raw`; overlap is the
        // behavior this production relocation primitive is designed for.
        unsafe {
            let base = raw.as_mut_ptr();
            move_bytes(base, base.add(2), 8);
        }
        assert_eq!(&raw[2..10], b"abcdefgh");

        let valid =
            br#"{"version":1,"params":{},"bars":[{"time":1,"open":1,"high":2,"low":0,"close":1}]}"#;
        assert_eq!(scan_pass(valid, None), Ok(1));
        for end in 0..valid.len() {
            assert!(
                scan_pass(&valid[..end], None).is_err(),
                "prefix {end} accepted"
            );
        }
        for byte in 0u8..=u8::MAX {
            assert!(
                scan_pass(&[byte], None).is_err(),
                "single byte {byte:#04x} accepted"
            );
        }

        let posture = [f64::NAN, 1.0, 1.0, 0.0, -1.0, -1.0, 1.0];
        let price = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];
        let time = [100.0, 101.0, 102.0, 103.0, 104.0, 105.0, 106.0];
        let mut sparse = VecSink::default();
        serialize_samples(
            posture.len() as u32,
            false,
            &mut sparse,
            |bar| posture[bar as usize],
            |bar| price[bar as usize],
            |bar| time[bar as usize],
        )
        .expect("valid sparse posture serialization");
        assert_eq!(
            String::from_utf8(sparse.0).expect("serializer emits UTF-8"),
            "{\"version\":1,\"signals\":[{\"time\":101,\"direction\":1,\"price\":11.0},{\"time\":104,\"direction\":-1,\"price\":14.0},{\"time\":106,\"direction\":1,\"price\":16.0}]}"
        );

        let mut transitions = VecSink::default();
        serialize_samples(
            posture.len() as u32,
            true,
            &mut transitions,
            |bar| posture[bar as usize],
            |bar| price[bar as usize],
            |bar| time[bar as usize],
        )
        .expect("valid transition serialization");
        assert_eq!(
            String::from_utf8(transitions.0).expect("serializer emits UTF-8"),
            "{\"version\":1,\"signals\":[{\"time\":101,\"direction\":1,\"price\":11.0},{\"time\":103,\"direction\":0,\"price\":13.0},{\"time\":104,\"direction\":-1,\"price\":14.0},{\"time\":106,\"direction\":1,\"price\":16.0}]}"
        );

        let mut invalid = VecSink::default();
        assert!(serialize_samples(
            1,
            false,
            &mut invalid,
            |_| 2.0,
            |_| panic!("price must not be loaded after an invalid posture"),
            |_| panic!("time must not be loaded after an invalid posture"),
        )
        .is_err());
        assert!(error_text().contains("non-posture value"));
        let mut invalid = VecSink::default();
        assert!(serialize_samples(
            1,
            false,
            &mut invalid,
            |_| 1.0,
            |_| f64::INFINITY,
            |_| panic!("time must not be loaded after an invalid price"),
        )
        .is_err());
        assert!(error_text().contains("non-finite close"));

        let mut out = Out {
            start: u32::MAX - 3,
            pos: u32::MAX - 3,
        };
        assert!(out.push(&[0; 8]).is_err());
        assert_eq!(
            out.pos,
            u32::MAX - 3,
            "failed writes leave the cursor unchanged"
        );

        let mut out = Out { start: 8, pos: 8 };
        assert!(out.push(b"x").is_err());
        assert_eq!(
            out.pos, 8,
            "refused memory growth must not advance the cursor"
        );
    }

    /// One expression-program word: `op`, `a`, `b` (LE u16), `c` (LE u32).
    fn word(op: u8, a: u8, b: u16, c: u32) -> [u8; 8] {
        let mut w = [op, a, 0, 0, 0, 0, 0, 0];
        w[2..4].copy_from_slice(&b.to_le_bytes());
        w[4..8].copy_from_slice(&c.to_le_bytes());
        w
    }

    fn header(ta_slots: u32, engine_lanes: u32, history_slots: u32) -> SecurityHeader {
        SecurityHeader {
            options: 0,
            ta_slots,
            engine_lanes,
            history_slots,
        }
    }

    const ENGINE_CODES: [(u8, TaFunc, u32); 5] = [
        (EXPR_TA_RSI, TaFunc::Rsi, 0),
        (EXPR_TA_WMA, TaFunc::Wma, 1),
        (EXPR_TA_HMA, TaFunc::Hma, 2),
        (EXPR_TA_VWMA, TaFunc::Vwma, 2),
        (EXPR_TA_ATR, TaFunc::Atr, 0),
    ];

    #[test]
    fn the_payload_header_decodes_four_counts() {
        let got = security_header(&[2, 0, 3, 0, 4, 0, 5, 1, 9, 9])
            .ok()
            .expect("decodes");
        assert_eq!(
            (
                got.options,
                got.ta_slots,
                got.engine_lanes,
                got.history_slots
            ),
            (2, 3, 4, 0x105)
        );
        assert!(matches!(
            security_header(&[0; 7]),
            Err(SecurityError::Malformed)
        ));
    }

    #[test]
    fn exactly_five_functions_run_on_the_engine() {
        // `BucketLanes` serves only what these five read; a new engine
        // function must revisit it before joining this list.
        let mut found = Vec::new();
        for code in 0..=u8::MAX {
            if let Some((func, lanes)) = expr_engine_func(code) {
                found.push((code, func, lanes));
            }
        }
        assert_eq!(found, ENGINE_CODES);
    }

    #[test]
    fn the_engine_footprint_fits_the_reserved_lanes_at_every_length() {
        // The always-na rule binds a windowed slot only when its length is
        // at most the number of buckets, so `lanes * length` cells suffice.
        let step = if cfg!(miri) { 997 } else { 1 };
        for (_, func, lanes) in ENGINE_CODES {
            let min = if func == TaFunc::Hma { 2 } else { 1 };
            let lengths = (min..=100_000i64).step_by(step).chain(
                [1, 2, 3, 99_999, 100_000]
                    .into_iter()
                    .filter(|len| *len >= min),
            );
            for length in lengths {
                let decl = Decl::new(func, &[length]).expect("one param");
                let layout = Layout::plan(&[decl]);
                assert_eq!(layout.scratch, 0, "{func:?} {length}");
                assert!(
                    u64::from(layout.cells) <= u64::from(lanes) * length as u64,
                    "{func:?} {length}: {} cells",
                    layout.cells
                );
            }
        }
        let cells = Layout {
            states: 0,
            cells: 7,
            scratch: 0,
        };
        assert_eq!(cells.region_bytes(), 56);
    }

    #[test]
    fn the_engine_binds_over_exactly_its_cells() {
        for (_, func, lanes) in ENGINE_CODES {
            for length in [2i64, 5, 17] {
                for fill in [length as u32, length as u32 + 3] {
                    let decls = [Decl::new(func, &[length]).unwrap()];
                    let need = Layout::plan(&decls).cells as usize;
                    let mut states = [TaState::Invalid];
                    let mut cells = std::vec![f64::NAN; (lanes * fill) as usize];
                    let mut engine = bind_security_engine(&decls, &mut states, &mut cells)
                        .ok()
                        .expect("binds");
                    // The tightly bound engine matches one with room to spare.
                    let mut wide_states = [TaState::Invalid];
                    let mut wide = std::vec![f64::NAN; 4 * fill as usize + 64];
                    let mut reference = Engine::init(&decls, &mut wide_states, &mut wide, &mut []);
                    let mut prev_close = f64::NAN;
                    for bucket in 0..fill {
                        let x = f64::from(bucket % 7) + 0.25 * f64::from(bucket);
                        let market = BucketLanes {
                            bucket,
                            bar: HtfBar {
                                open: x,
                                high: x + 2.0,
                                low: x - 1.0,
                                close: x + 0.5,
                                volume: 10.0 + f64::from(bucket % 3),
                            },
                            prev_close,
                        };
                        let got = engine.advance(0, [x, f64::NAN, f64::NAN], &market, bucket);
                        let want = reference.advance(0, [x, f64::NAN, f64::NAN], &market, bucket);
                        assert_eq!(
                            got.map(|o| o.value.to_bits()),
                            want.map(|o| o.value.to_bits()),
                            "{func:?} {length} {fill} {bucket}"
                        );
                        prev_close = market.bar.close;
                    }
                    if need > 0 {
                        let mut states = [TaState::Invalid];
                        let mut short = std::vec![f64::NAN; need - 1];
                        assert!(matches!(
                            bind_security_engine(&decls, &mut states, &mut short),
                            Err(SecurityError::Malformed)
                        ));
                    } else {
                        let mut states = [TaState::Invalid];
                        assert!(bind_security_engine(&decls, &mut states, &mut []).is_ok());
                    }
                }
            }
        }
    }

    #[test]
    fn bucket_lanes_read_only_the_current_bucket_and_the_previous_close() {
        let bar = HtfBar {
            open: 1.0,
            high: 4.0,
            low: 0.5,
            close: 2.0,
            volume: 9.0,
        };
        let first = BucketLanes {
            bucket: 0,
            bar,
            prev_close: 7.0,
        };
        assert!(first.close(u32::MAX).is_nan());
        assert_eq!(first.close(0), 2.0);
        let later = BucketLanes {
            bucket: 5,
            bar,
            prev_close: 7.0,
        };
        assert_eq!(later.close(4), 7.0);
        assert_eq!(
            (later.high(5), later.low(5), later.volume(5)),
            (4.0, 0.5, 9.0)
        );
        for other in [0, 3, 4, 6, u32::MAX] {
            assert!(later.high(other).is_nan() && later.low(other).is_nan());
            assert!(later.volume(other).is_nan());
        }
        assert!(later.close(3).is_nan() && later.close(6).is_nan());
        assert!(later.open(5).is_nan());
        assert_eq!(later.time_ms(5), 0);
    }

    #[test]
    fn engine_declarations_skip_windows_longer_than_the_buckets() {
        let mut code = Vec::new();
        code.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
        code.extend_from_slice(&word(expr_op::TA, EXPR_TA_WMA, 0, 10));
        code.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
        code.extend_from_slice(&word(expr_op::TA, EXPR_TA_RSI, 1, 10));
        code.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
        code.extend_from_slice(&word(expr_op::TA, EXPR_TA_SMA, 2, 10));
        for (fill, always_na) in [(9, 0b001), (10, 0), (11, 0)] {
            let mut decls = [Decl::default(); EXPR_MAX_TA_SLOTS];
            let got = security_engine_decls(&code, fill, &mut decls)
                .ok()
                .expect("decls");
            assert_eq!(got, always_na, "fill {fill}");
            let wma = Decl::new(TaFunc::Wma, &[10]).unwrap();
            let expected = if always_na == 0 { wma } else { Decl::default() };
            assert_eq!(decls[0], expected, "fill {fill}");
            assert_eq!(decls[1], Decl::new(TaFunc::Rsi, &[10]).unwrap());
            assert_eq!(decls[2], Decl::default(), "SMA has its own evaluator");
        }
    }

    #[test]
    fn programs_that_disagree_with_their_header_are_malformed() {
        let ta = |a: u8, b: u16| {
            let mut code = Vec::new();
            code.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
            code.extend_from_slice(&word(expr_op::TA, a, b, 4));
            code
        };
        let history = {
            let mut code = Vec::new();
            code.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
            code.extend_from_slice(&word(expr_op::HISTORY, 0, 1, 2));
            code
        };
        let ok = |code: &[u8], h: SecurityHeader| expr_work(code, &h).is_ok();
        let malformed = |code: &[u8], h: SecurityHeader| {
            matches!(expr_work(code, &h), Err(SecurityError::Malformed))
        };
        assert!(ok(&ta(EXPR_TA_HMA, 0), header(1, 2, 0)));
        assert!(malformed(&ta(EXPR_TA_HMA, 0), header(1, 1, 0)));
        assert!(malformed(&ta(EXPR_TA_HMA, 0), header(1, 3, 0)));
        assert!(malformed(&ta(EXPR_TA_HMA, 1), header(1, 2, 0)));
        assert!(ok(&ta(EXPR_TA_RSI, 0), header(1, 0, 0)));
        assert!(malformed(&ta(EXPR_TA_ATR + 1, 0), header(1, 0, 0)));
        assert!(malformed(&ta(EXPR_TA_EMA, 16), header(17, 0, 0)));
        assert!(malformed(&ta(EXPR_TA_EMA, 0), header(1, 33, 0)));
        assert!(ok(&history, header(0, 0, 2)));
        assert!(malformed(&history, header(0, 0, 1)));
        // A literal `ta.hma` length of 1 is an invalid length, not malformed.
        let mut hma1 = Vec::new();
        hma1.extend_from_slice(&word(expr_op::SOURCE, 3, 0, 0));
        hma1.extend_from_slice(&word(expr_op::TA, EXPR_TA_HMA, 0, 1));
        assert!(matches!(
            expr_work(&hma1, &header(1, 2, 0)),
            Err(SecurityError::Status(status::SECURITY_LENGTH_OUT_OF_RANGE))
        ));
    }
}
