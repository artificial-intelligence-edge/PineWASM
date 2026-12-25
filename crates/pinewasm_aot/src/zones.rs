//! The time zones a standalone module that groups bars carries, so that it
//! groups them on an exchange's clock the way the interpreter does
//! (`standalone_wasm.rs`, `carried_zone`).
//!
//! The list is the exchange time zones that charting hosts offer: every
//! named zone a host is expected to send, less `Asia/Astana`, which the
//! IANA database does not name and the interpreter refuses too. A module also
//! carries every other name the embedded database gives one of these zones,
//! such as `America/Denver` for `US/Mountain`: a name whose `TZif` bytes are
//! the same. It refuses any other name (status 17) where the interpreter,
//! which embeds the whole database, would accept it. Fixed offsets (`UTC-5`)
//! need no entry.
//!
//! The table: a little-endian `u32` count, then per entry a `u8` name
//! length, the lowercase ASCII name, and the `u32` offset and `u32` length of
//! its `TZif` bytes from the table's start; then the `TZif` bytes. Names that
//! share a zone share its bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// The zones a module carries.
pub(crate) const EXCHANGE_ZONES: [&str; 97] = [
    "Etc/UTC",
    "Africa/Cairo",
    "Africa/Casablanca",
    "Africa/Johannesburg",
    "Africa/Lagos",
    "Africa/Nairobi",
    "Africa/Tunis",
    "America/Anchorage",
    "America/Argentina/Buenos_Aires",
    "America/Bogota",
    "America/Caracas",
    "America/Chicago",
    "America/El_Salvador",
    "America/Halifax",
    "America/Juneau",
    "America/Lima",
    "America/Los_Angeles",
    "America/Mexico_City",
    "America/New_York",
    "America/Phoenix",
    "America/Santiago",
    "America/Sao_Paulo",
    "America/Toronto",
    "America/Vancouver",
    "Asia/Ashkhabad",
    "Asia/Bahrain",
    "Asia/Bangkok",
    "Asia/Chongqing",
    "Asia/Colombo",
    "Asia/Dhaka",
    "Asia/Dubai",
    "Asia/Ho_Chi_Minh",
    "Asia/Hong_Kong",
    "Asia/Jakarta",
    "Asia/Jerusalem",
    "Asia/Karachi",
    "Asia/Kabul",
    "Asia/Kathmandu",
    "Asia/Kolkata",
    "Asia/Kuala_Lumpur",
    "Asia/Kuwait",
    "Asia/Manila",
    "Asia/Muscat",
    "Asia/Nicosia",
    "Asia/Qatar",
    "Asia/Riyadh",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Taipei",
    "Asia/Tehran",
    "Asia/Tokyo",
    "Asia/Yangon",
    "Atlantic/Azores",
    "Atlantic/Reykjavik",
    "Australia/Adelaide",
    "Australia/Brisbane",
    "Australia/Perth",
    "Australia/Sydney",
    "Europe/Amsterdam",
    "Europe/Athens",
    "Europe/Belgrade",
    "Europe/Berlin",
    "Europe/Bratislava",
    "Europe/Brussels",
    "Europe/Bucharest",
    "Europe/Budapest",
    "Europe/Copenhagen",
    "Europe/Dublin",
    "Europe/Helsinki",
    "Europe/Istanbul",
    "Europe/Lisbon",
    "Europe/Ljubljana",
    "Europe/London",
    "Europe/Luxembourg",
    "Europe/Madrid",
    "Europe/Malta",
    "Europe/Moscow",
    "Europe/Oslo",
    "Europe/Paris",
    "Europe/Prague",
    "Europe/Riga",
    "Europe/Rome",
    "Europe/Sofia",
    "Europe/Stockholm",
    "Europe/Tallinn",
    "Europe/Vienna",
    "Europe/Vilnius",
    "Europe/Warsaw",
    "Europe/Zagreb",
    "Europe/Zurich",
    "Pacific/Auckland",
    "Pacific/Chatham",
    "Pacific/Fakaofo",
    "Pacific/Honolulu",
    "Pacific/Norfolk",
    "US/Mountain",
];

/// The zone table every module that groups bars embeds.
pub(crate) fn zone_table() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(build)
}

fn build() -> Vec<u8> {
    let listed: BTreeSet<&'static [u8]> = EXCHANGE_ZONES
        .iter()
        .map(|name| match pinewasm_tz::bundled_tzif(name) {
            Some((_, tzif)) => tzif,
            None => panic!("{name} is not in the embedded database"),
        })
        .collect();
    let names: BTreeMap<String, &'static [u8]> = pinewasm_tz::bundled_names()
        .filter_map(|name| {
            Some((
                name.to_ascii_lowercase(),
                pinewasm_tz::bundled_tzif(name)?.1,
            ))
        })
        .filter(|(_, tzif)| listed.contains(tzif))
        .collect();
    let header: usize = 4 + names.keys().map(|name| 9 + name.len()).sum::<usize>();
    let mut offsets: BTreeMap<&'static [u8], (u32, u32)> = BTreeMap::new();
    let mut blobs = Vec::new();
    for tzif in listed {
        let at = u32::try_from(header + blobs.len()).expect("the table fits in u32");
        let len = u32::try_from(tzif.len()).expect("a zone fits in u32");
        offsets.insert(tzif, (at, len));
        blobs.extend_from_slice(tzif);
    }
    let mut table = Vec::with_capacity(header + blobs.len());
    table.extend_from_slice(&u32::try_from(names.len()).expect("few names").to_le_bytes());
    for (name, tzif) in &names {
        let (at, len) = offsets[tzif];
        table.push(u8::try_from(name.len()).expect("a zone name fits in u8"));
        table.extend_from_slice(name.as_bytes());
        table.extend_from_slice(&at.to_le_bytes());
        table.extend_from_slice(&len.to_le_bytes());
    }
    table.extend_from_slice(&blobs);
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the table's entries, with the bytes each points to.
    fn entries() -> Vec<(&'static str, &'static [u8])> {
        let table = zone_table();
        let u32_at = |at: usize| -> usize {
            let bytes = table[at..at + 4].try_into().expect("four bytes");
            u32::from_le_bytes(bytes) as usize
        };
        let mut at = 4;
        (0..u32_at(0))
            .map(|_| {
                let end = at + 1 + usize::from(table[at]);
                let name = std::str::from_utf8(&table[at + 1..end]).expect("an ASCII name");
                let data = u32_at(end);
                at = end + 8;
                (name, &table[data..data + u32_at(end + 4)])
            })
            .collect()
    }

    /// The table holds every listed zone, each under every name the embedded
    /// database gives it and no other, and its size stays near what a module
    /// can carry.
    #[test]
    fn the_table_holds_every_name_of_the_listed_zones() {
        let entries = entries();
        for (name, tzif) in &entries {
            let (_, own) = pinewasm_tz::bundled_tzif(name).expect("a database name");
            assert_eq!(*tzif, own, "{name}");
        }
        let carried = |name: &str| {
            let name = name.to_ascii_lowercase();
            entries.iter().any(|(entry, _)| *entry == name)
        };
        let listed: Vec<&[u8]> = EXCHANGE_ZONES
            .iter()
            .map(|name| pinewasm_tz::bundled_tzif(name).expect("a listed zone").1)
            .collect();
        for name in pinewasm_tz::bundled_names() {
            let (_, tzif) = pinewasm_tz::bundled_tzif(name).expect("a database name");
            assert_eq!(carried(name), listed.contains(&tzif), "{name}");
        }
        for name in EXCHANGE_ZONES {
            assert!(carried(name), "{name}");
        }
        for name in ["America/Denver", "Asia/Ashgabat", "Asia/Calcutta", "UTC"] {
            assert!(carried(name), "{name}");
        }
        assert!(!carried("Pacific/Pitcairn"));
        let table = zone_table();
        assert!(table.len() < 96 * 1024, "{} bytes", table.len());
    }
}
