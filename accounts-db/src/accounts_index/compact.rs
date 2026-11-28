//! Exact single-version entries for the resident compact primary index.
//! The hash table stores offsets. A probe checks the complete key in a dense row.
use {ahash::RandomState, hashbrown::HashTable, solana_pubkey::Pubkey};

const CHUNK: usize = 256;
type Row<V> = (Pubkey, V);

// Most bins need four bytes per hash bucket. A bin that grows beyond the
// largest u32 row promotes its own table and keeps all rows in place.
enum RowOffsets {
    Narrow(HashTable<u32>),
    Wide(HashTable<usize>),
}

impl RowOffsets {
    fn len(&self) -> usize {
        match self {
            Self::Narrow(table) => table.len(),
            Self::Wide(table) => table.len(),
        }
    }

    fn allocation_size(&self) -> usize {
        match self {
            Self::Narrow(table) => table.allocation_size(),
            Self::Wide(table) => table.allocation_size(),
        }
    }

    fn insert(&mut self, index: usize, hash: u64, rehash: impl Fn(usize) -> u64) {
        if let Self::Narrow(table) = self {
            if let Ok(narrow) = u32::try_from(index) {
                table.insert_unique(hash, narrow, |&row| rehash(row as usize));
                return;
            }
            let mut wide = HashTable::with_capacity(table.len() + 1);
            for &narrow in table.iter() {
                let row = narrow as usize;
                wide.insert_unique(rehash(row), row, |&row| rehash(row));
            }
            *self = Self::Wide(wide);
        }
        let Self::Wide(table) = self else {
            unreachable!("overflow promoted this bin")
        };
        table.insert_unique(hash, index, |&row| rehash(row));
    }
}

pub(super) struct CompactBin<V> {
    // Full chunks have exactly CHUNK rows. Only the tail can have unused space.
    rows: Vec<Vec<Row<V>>>,
    offsets: RowOffsets,
    hasher: RandomState,
}

impl<V: Copy> Default for CompactBin<V> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            offsets: RowOffsets::Narrow(HashTable::new()),
            hasher: RandomState::default(),
        }
    }
}

impl<V: Copy> CompactBin<V> {
    fn position(&self, key: &Pubkey) -> Option<usize> {
        let hash = self.hasher.hash_one(key);
        let matches = |i: usize| self.rows[i / CHUNK][i % CHUNK].0 == *key;
        match &self.offsets {
            RowOffsets::Narrow(table) => table
                .find(hash, |&i| matches(i as usize))
                .map(|&i| i as usize),
            RowOffsets::Wide(table) => table.find(hash, |&i| matches(i)).copied(),
        }
    }

    pub(super) fn get(&self, key: &Pubkey) -> Option<V> {
        self.position(key)
            .map(|i| self.rows[i / CHUNK][i % CHUNK].1)
    }

    pub(super) fn keys(&self) -> Vec<Pubkey> {
        self.rows.iter().flatten().map(|(key, _)| *key).collect()
    }

    /// Returns the original value on duplicate. Startup needs that value for fork cleanup.
    pub(super) fn insert(&mut self, key: Pubkey, value: V, replace: bool) -> Option<V> {
        if let Some(i) = self.position(&key) {
            let old = &mut self.rows[i / CHUNK][i % CHUNK].1;
            return Some(if replace {
                std::mem::replace(old, value)
            } else {
                *old
            });
        }
        if self.rows.last().is_none_or(|tail| tail.len() == CHUNK) {
            self.rows.push(Vec::new());
        }
        let i = self.offsets.len();
        self.rows.last_mut().unwrap().push((key, value));
        let Self {
            offsets,
            hasher,
            rows,
        } = self;
        offsets.insert(i, hasher.hash_one(key), |idx| {
            hasher.hash_one(rows[idx / CHUNK][idx % CHUNK].0)
        });
        None
    }

    pub(super) fn remove(&mut self, key: &Pubkey) {
        let Self {
            offsets,
            hasher,
            rows,
        } = self;
        match offsets {
            RowOffsets::Narrow(table) => remove_row(rows, hasher, table, key, |idx| idx as usize),
            RowOffsets::Wide(table) => remove_row(rows, hasher, table, key, |idx| idx),
        }
    }

    /// Allocated row, chunk-directory and hash-table bytes, including empty buckets and controls.
    pub(super) fn allocation(&self) -> (usize, usize) {
        let allocated_rows = self
            .rows
            .last()
            .map_or(0, |last| (self.rows.len() - 1) * CHUNK + last.capacity());
        let bytes = allocated_rows * size_of::<Row<V>>()
            + self.rows.capacity() * size_of::<Vec<Row<V>>>()
            + self.offsets.allocation_size();
        (self.offsets.len(), bytes)
    }
}

fn remove_row<V, I: Copy>(
    rows: &mut Vec<Vec<Row<V>>>,
    hasher: &RandomState,
    offsets: &mut HashTable<I>,
    key: &Pubkey,
    to_index: impl Fn(I) -> usize,
) {
    let Ok(entry) = offsets.find_entry(hasher.hash_one(key), |&i| {
        let i = to_index(i);
        rows[i / CHUNK][i % CHUNK].0 == *key
    }) else {
        return;
    };
    let (encoded, _) = entry.remove();
    let i = to_index(encoded);
    let tail = rows.last_mut().unwrap();
    let moved = tail.pop().unwrap();
    if tail.is_empty() {
        rows.pop();
    }
    let last = offsets.len();
    if i != last {
        let position = offsets
            .find_mut(hasher.hash_one(moved.0), |&idx| to_index(idx) == last)
            .expect("last row is indexed");
        *position = encoded;
        rows[i / CHUNK][i % CHUNK] = moved;
    }
    // Release a substantially underused table without rehashing on normal churn.
    if offsets.len().saturating_mul(4) < offsets.capacity() {
        offsets.shrink_to_fit(|&idx| {
            let idx = to_index(idx);
            hasher.hash_one(rows[idx / CHUNK][idx % CHUNK].0)
        });
    }
    if rows.len().saturating_mul(4) < rows.capacity() {
        rows.shrink_to_fit();
    }
}

use {
    super::{DiskIndexValue, SlotList},
    solana_bucket_map::bucket_api::BucketApi,
    solana_clock::Slot,
    solana_measure::measure::Measure,
    std::sync::{Arc, RwLock},
};

pub(super) enum BackingBin<V: DiskIndexValue> {
    Disk(Arc<BucketApi<(Slot, V)>>),
    Compact(RwLock<CompactBin<(Slot, V)>>),
}

impl<V: DiskIndexValue> BackingBin<V> {
    pub(super) fn keys(&self) -> Vec<Pubkey> {
        match self {
            Self::Disk(disk) => disk.keys(),
            Self::Compact(bin) => bin.read().unwrap().keys(),
        }
    }

    pub(super) fn read_value(&self, key: &Pubkey) -> Option<SlotList<V>> {
        match self {
            Self::Disk(disk) => disk.read_value(key),
            Self::Compact(bin) => bin
                .read()
                .unwrap()
                .get(key)
                .map(|value| SlotList::from([value])),
        }
    }

    pub(super) fn delete_key(&self, key: &Pubkey) {
        match self {
            Self::Disk(disk) => disk.delete_key(key),
            Self::Compact(bin) => bin.write().unwrap().remove(key),
        }
    }

    pub(super) fn write(&self, key: &Pubkey, value: (Slot, V)) -> u64 {
        match self {
            Self::Compact(bin) => {
                bin.write().unwrap().insert(*key, value, true);
                0
            }
            Self::Disk(disk) => {
                let mut grow_us = 0;
                while let Err(error) = disk.try_write(key, &[value]) {
                    let timer = Measure::start("flush_grow");
                    disk.grow(error);
                    grow_us += timer.end_as_us();
                }
                grow_us
            }
        }
    }

    pub(super) fn batch_insert_non_duplicates(
        &self,
        incoming: &[(Pubkey, (Slot, V))],
    ) -> Vec<(usize, (Slot, V))> {
        match self {
            Self::Disk(disk) => disk.batch_insert_non_duplicates(incoming),
            Self::Compact(bin) => {
                let mut bin = bin.write().unwrap();
                incoming
                    .iter()
                    .enumerate()
                    .filter_map(|(n, &(key, value))| {
                        bin.insert(key, value, false).map(|existing| (n, existing))
                    })
                    .collect()
            }
        }
    }
}

#[cfg(test)]
mod tests;
