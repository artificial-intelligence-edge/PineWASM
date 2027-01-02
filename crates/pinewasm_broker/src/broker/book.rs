//! The lists of the order state, each with the running total of what its parts
//! count in [`Broker::order_memory_bytes`](super::Broker::order_memory_bytes),
//! so that an order call does not have to go through all of them.
use super::DONE_EXIT_BYTES;
use super::{text_len, ExitRecipe, FilledEntry, Lot, NamedExits, PendingOrder};
use alloc::vec::Vec;
use core::ops::Index;

/// What the parts of a list count, without the fixed size of each part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Total {
    /// Their texts, and the exits that have filled for a filled entry. A waiting
    /// entry has its id twice: its lot and its filled entry both keep it.
    pub bytes: u64,
    /// The waiting entries.
    pub entries: u64,
    /// The waiting entries whose named exits leave a part of them to the exits
    /// for every entry.
    pub open_entries: u64,
    /// The ids of those.
    pub open_entry_ids: u64,
    /// The exit orders that the named exits of the waiting entries can create.
    pub exits: u64,
    /// The texts of those exit orders.
    pub exit_texts: u64,
}

impl Total {
    pub fn add(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.entries += other.entries;
        self.open_entries += other.open_entries;
        self.open_entry_ids += other.open_entry_ids;
        self.exits += other.exits;
        self.exit_texts += other.exit_texts;
    }

    pub fn subtract(&mut self, other: Self) {
        self.bytes -= other.bytes;
        self.entries -= other.entries;
        self.open_entries -= other.open_entries;
        self.open_entry_ids -= other.open_entry_ids;
        self.exits -= other.exits;
        self.exit_texts -= other.exit_texts;
    }

    /// Put `exits` in the place of the named exits of one waiting entry.
    pub fn set_exits(&mut self, entry_id: u64, before: NamedExits, exits: NamedExits) {
        self.add(Self::of_exits(entry_id, exits));
        self.subtract(Self::of_exits(entry_id, before));
    }

    /// What the named exits of one waiting entry add.
    fn of_exits(entry_id: u64, exits: NamedExits) -> Self {
        let open = u64::from(!exits.complete);
        Self {
            open_entries: open,
            open_entry_ids: open * entry_id,
            exits: exits.later.orders,
            exit_texts: exits.later.orders * entry_id + exits.later.text,
            ..Self::default()
        }
    }
}

/// A part of the order state.
pub(super) trait Part {
    fn total(&self) -> Total;
    /// The texts that a closed-trade row can copy from it.
    fn row_text(&self) -> u64;
}

impl Part for PendingOrder {
    fn total(&self) -> Total {
        let mut total = Total {
            bytes: self.text_bytes(),
            ..Total::default()
        };
        if self.opens_trade() {
            let entry_id = self.id.len() as u64;
            total.entries = 1;
            total.bytes += entry_id;
            total.add(Total::of_exits(entry_id, self.named_exits));
        }
        total
    }

    fn row_text(&self) -> u64 {
        self.trade_text_bytes()
    }
}

impl Part for Lot {
    fn total(&self) -> Total {
        Total {
            bytes: self.row_text(),
            ..Total::default()
        }
    }

    fn row_text(&self) -> u64 {
        self.entry_id.len() as u64 + text_len(self.entry_comment.as_ref())
    }
}

impl Part for ExitRecipe {
    fn total(&self) -> Total {
        Total {
            bytes: self.text_bytes() + text_len(self.from_entry.as_ref()),
            ..Total::default()
        }
    }

    fn row_text(&self) -> u64 {
        self.trade_text_bytes()
    }
}

impl Part for FilledEntry {
    fn total(&self) -> Total {
        let done = |id: &alloc::string::String| DONE_EXIT_BYTES + id.len() as u64;
        Total {
            bytes: self.entry_id.len() as u64 + self.done_exits.iter().map(done).sum::<u64>(),
            ..Total::default()
        }
    }

    /// The row of a closed trade copies its texts from the lot.
    fn row_text(&self) -> u64 {
        0
    }
}

/// How many parts have a row text of each length, in ascending order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RowTexts(Vec<(u64, usize)>);

impl RowTexts {
    fn add(&mut self, len: u64) {
        match self.0.binary_search_by_key(&len, |(len, _)| *len) {
            Ok(index) => self.0[index].1 += 1,
            Err(index) => self.0.insert(index, (len, 1)),
        }
    }

    fn remove(&mut self, len: u64) {
        if let Ok(index) = self.0.binary_search_by_key(&len, |(len, _)| *len) {
            self.0[index].1 -= 1;
            if self.0[index].1 == 0 {
                self.0.remove(index);
            }
        }
    }
}

/// A list of the order state with its [`Total`]. Every change that can change
/// the total goes through a method that keeps it.
#[derive(Clone)]
pub(super) struct Book<T> {
    parts: Vec<T>,
    total: Total,
    row_texts: RowTexts,
}

/// As the list of its parts: the rest follows from them.
impl<T: core::fmt::Debug> core::fmt::Debug for Book<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.parts.fmt(f)
    }
}

/// The total of a list without the parts that one order call removes.
#[derive(Debug, Default)]
pub(super) struct Removed {
    pub parts: u64,
    pub total: Total,
    row_texts: Vec<u64>,
}

impl Removed {
    pub fn add(&mut self, part: &impl Part) {
        self.parts += 1;
        self.total.add(part.total());
        self.row_texts.push(part.row_text());
    }
}

impl<T> Default for Book<T> {
    fn default() -> Self {
        Self {
            parts: Vec::new(),
            total: Total::default(),
            row_texts: RowTexts::default(),
        }
    }
}

// Plain methods instead of `Deref`, so that the list shows only what it offers.
impl<T> Book<T> {
    pub fn as_slice(&self) -> &[T] {
        &self.parts
    }

    pub fn iter(&self) -> core::slice::Iter<'_, T> {
        self.parts.iter()
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

impl<T: Part> Book<T> {
    pub fn total(&self) -> Total {
        self.total
    }

    /// The longest row text of the parts that are not `removed`.
    pub fn longest_row_text(&self, mut removed: Removed) -> u64 {
        removed.row_texts.sort_unstable();
        for (len, count) in self.row_texts.0.iter().rev() {
            let gone = removed.row_texts.partition_point(|other| other <= len)
                - removed.row_texts.partition_point(|other| other < len);
            if gone < *count {
                return *len;
            }
        }
        0
    }

    fn count(&mut self, part: &T) {
        self.total.add(part.total());
        self.row_texts.add(part.row_text());
    }

    fn discount(&mut self, part: &T) {
        self.total.subtract(part.total());
        self.row_texts.remove(part.row_text());
    }

    pub fn push(&mut self, part: T) {
        self.count(&part);
        self.parts.push(part);
    }

    pub fn replace(&mut self, index: usize, part: T) {
        self.count(&part);
        let replaced = core::mem::replace(&mut self.parts[index], part);
        self.discount(&replaced);
    }

    pub fn remove(&mut self, index: usize) -> T {
        let part = self.parts.remove(index);
        self.discount(&part);
        part
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let (total, row_texts) = (&mut self.total, &mut self.row_texts);
        self.parts.retain(|part| {
            let kept = keep(part);
            if !kept {
                total.subtract(part.total());
                row_texts.remove(part.row_text());
            }
            kept
        });
    }

    /// Empty the list. Its room stays.
    pub fn clear(&mut self) {
        self.parts.clear();
        self.total = Total::default();
        self.row_texts.0.clear();
    }

    /// Change a part in a way that can change what it counts.
    pub fn update(&mut self, index: usize, change: impl FnOnce(&mut T)) {
        let before = (self.parts[index].total(), self.parts[index].row_text());
        change(&mut self.parts[index]);
        self.total.add(self.parts[index].total());
        self.total.subtract(before.0);
        self.row_texts.add(self.parts[index].row_text());
        self.row_texts.remove(before.1);
    }

    /// A part, for changes of what does not count: prices, quantities and marks.
    pub fn part_mut(&mut self, index: usize) -> &mut T {
        &mut self.parts[index]
    }

    /// Take the parts out. The total stays for [`Self::put_back`].
    pub fn take_parts(&mut self) -> Vec<T> {
        core::mem::take(&mut self.parts)
    }

    /// Return all parts that [`Self::take_parts`] took out, none of them changed
    /// in what it counts.
    pub fn put_back(&mut self, parts: Vec<T>) {
        self.parts = parts;
    }
}

impl<T: Part> FromIterator<T> for Book<T> {
    fn from_iter<I: IntoIterator<Item = T>>(parts: I) -> Self {
        let mut book = Self::default();
        for part in parts {
            book.push(part);
        }
        book
    }
}

impl<T> Index<usize> for Book<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        &self.parts[index]
    }
}

impl<'a, T> IntoIterator for &'a Book<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.parts.iter()
    }
}

/// For the same changes as [`Book::part_mut`].
impl<'a, T> IntoIterator for &'a mut Book<T> {
    type Item = &'a mut T;
    type IntoIter = core::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.parts.iter_mut()
    }
}

impl<T> IntoIterator for Book<T> {
    type Item = T;
    type IntoIter = alloc::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.parts.into_iter()
    }
}
