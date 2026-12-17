//! The handle a standalone module's `timeframe.period` read loads when the
//! program only compares it with strings known when the module was built.
//!
//! The interpreter's `timeframe.period` is the request's timeframe text,
//! trimmed and otherwise unchanged, and `==` compares bytes. The module
//! compares known strings by constant-pool handle, so the emitter passes the
//! texts the period can be compared with, each with its handle
//! (`pinewasm_aot`'s `projection/period_handle.rs`), and this picks the
//! entry equal to the trimmed request text, or [`NO_MATCH`].

use crate::standalone_wasm::{
    binary_input, is_binary_input, linear_memory_range, load_u32, request_string_field, set_err,
    store_i64, OFF_SCRATCH_BASE,
};

/// What the cell holds when no entry matches: neither the emitter's `na`
/// string handle (−1) nor a pool handle, which is never negative.
const NO_MATCH: i64 = -2;

/// Write to scratch cell `cell` the handle of the entry of the match table
/// at `table_ptr` whose text equals the request's trimmed `timeframe`, or
/// [`NO_MATCH`]. Returns 0, or −1 with the error slot set.
///
/// The table is a run of entries, each a little-endian `u32` handle, a
/// little-endian `u32` length, then that many bytes of text. A table that
/// does not parse is a compiler defect and fails the evaluation.
///
/// The emitted entry point calls it right after
/// `standalone_wasm_fill_timeframe` has accepted the same request, so the
/// field is present and is ASCII text without escapes; that is checked
/// again here. The scanner refused raw control bytes, so the space is the
/// only byte the interpreter's `str::trim` would remove.
///
/// # Safety
///
/// `json_ptr` must point to `json_len` initialized bytes, and `table_ptr`
/// to `table_len` initialized bytes, in this module's linear memory for the
/// duration of the call.
#[no_mangle]
pub unsafe extern "C" fn standalone_wasm_fill_period(
    json_ptr: *const u8,
    json_len: usize,
    cell: u32,
    table_ptr: *const u8,
    table_len: usize,
) -> i32 {
    if linear_memory_range(json_ptr, json_len).is_none()
        || linear_memory_range(table_ptr, table_len).is_none()
    {
        set_err(&[b"period input range is outside linear memory"]);
        return -1;
    }
    // SAFETY: `linear_memory_range` checked the slice invariants; the
    // function contract keeps the request live.
    let text = unsafe { core::slice::from_raw_parts(json_ptr, json_len) };
    // SAFETY: as above, for the emitter's match table.
    let table = unsafe { core::slice::from_raw_parts(table_ptr, table_len) };
    let metadata = if is_binary_input(text) {
        binary_input(text).map(|input| input.metadata)
    } else {
        Ok(text)
    };
    let Ok(metadata) = metadata else {
        return -1;
    };
    let timeframe = match request_string_field(metadata, b"timeframe") {
        Ok(Some(timeframe)) => timeframe,
        Ok(None) => {
            set_err(&[b"missing required field: ", b"timeframe"]);
            return -1;
        }
        Err(()) => return -1,
    };
    if !timeframe.is_ascii() {
        set_err(&[b"timeframe must be ASCII text without escapes"]);
        return -1;
    }
    let Some(handle) = matched_handle(table, trim_spaces(timeframe)) else {
        set_err(&[b"malformed period table"]);
        return -1;
    };
    store_i64(load_u32(OFF_SCRATCH_BASE) + cell * 8, handle);
    0
}

fn trim_spaces(mut bytes: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = bytes {
        bytes = rest;
    }
    while let [rest @ .., b' '] = bytes {
        bytes = rest;
    }
    bytes
}

/// The handle of the first entry of `table` whose text is `period`, or
/// [`NO_MATCH`]; `None` when `table` does not parse.
fn matched_handle(mut table: &[u8], period: &[u8]) -> Option<i64> {
    let mut found = None;
    while !table.is_empty() {
        let handle = u32::from_le_bytes(table.get(..4)?.try_into().ok()?);
        let len = u32::from_le_bytes(table.get(4..8)?.try_into().ok()?) as usize;
        let end = len.checked_add(8)?;
        let text = table.get(8..end)?;
        table = table.get(end..)?;
        // Every entry is read, so a defect anywhere in the table fails.
        if found.is_none() && text == period {
            found = Some(i64::from(handle));
        }
    }
    Some(found.unwrap_or(NO_MATCH))
}

#[cfg(test)]
mod tests {
    use super::{matched_handle, trim_spaces, NO_MATCH};

    fn entry(handle: u32, text: &[u8]) -> Vec<u8> {
        let mut bytes = handle.to_le_bytes().to_vec();
        bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
        bytes.extend_from_slice(text);
        bytes
    }

    #[test]
    fn the_period_matches_byte_for_byte() {
        let table = [entry(4, b"D"), entry(7, b"1D"), entry(9, b"")].concat();
        assert_eq!(matched_handle(&table, b"1D"), Some(7));
        assert_eq!(matched_handle(&table, b"D"), Some(4));
        assert_eq!(matched_handle(&table, b""), Some(9));
        assert_eq!(matched_handle(&table, b"1d"), Some(NO_MATCH));
        assert_eq!(matched_handle(&table, b"1D1"), Some(NO_MATCH));
        assert_eq!(matched_handle(&[], b"1D"), Some(NO_MATCH));
    }

    #[test]
    fn a_malformed_table_fails() {
        let good = entry(7, b"1D");
        assert_eq!(matched_handle(&good[..good.len() - 1], b"1D"), None);
        assert_eq!(matched_handle(&good[..3], b"1D"), None);
        let mut long = good.clone();
        long[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(matched_handle(&long, b"1D"), None);
        let trailing = [good.clone(), vec![0]].concat();
        assert_eq!(matched_handle(&trailing, b"1D"), None);
    }

    #[test]
    fn only_spaces_are_trimmed() {
        assert_eq!(trim_spaces(b"  1D "), b"1D");
        assert_eq!(trim_spaces(b"   "), b"");
        assert_eq!(trim_spaces(b"\t1D"), b"\t1D");
    }
}
