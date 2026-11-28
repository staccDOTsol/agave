//! Exact single-version entries for the resident compact primary index.
//! The hash table stores offsets. A probe checks the complete key in a dense row.
use {ahash::RandomState, hashbrown::HashTable, solana_pubkey::Pubkey};

const CHUNK: usize = 256;
type Row<V> = (Pubkey, V);

pub(super) struct CompactBin<V> {
    // Full chunks have exactly CHUNK rows. Only the tail can have unused space.
    rows: Vec<Vec<Row<V>>>,
    offsets: HashTable<usize>,
    hasher: RandomState,
}

impl<V: Copy> Default for CompactBin<V> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            offsets: HashTable::new(),
            hasher: RandomState::default(),
        }
    }
}

impl<V: Copy> CompactBin<V> {
    fn position(&self, key: &Pubkey) -> Option<usize> {
        self.offsets
            .find(self.hasher.hash_one(key), |&i| {
                self.rows[i / CHUNK][i % CHUNK].0 == *key
            })
            .copied()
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
        offsets.insert_unique(hasher.hash_one(key), i, |&idx| {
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
        let Ok(entry) = offsets.find_entry(hasher.hash_one(key), |&i| {
            rows[i / CHUNK][i % CHUNK].0 == *key
        }) else {
            return;
        };
        let (i, _) = entry.remove();
        let tail = rows.last_mut().unwrap();
        let moved = tail.pop().unwrap();
        if tail.is_empty() {
            rows.pop();
        }
        let last = offsets.len();
        if i != last {
            let position = offsets
                .find_mut(hasher.hash_one(moved.0), |&idx| idx == last)
                .expect("last row is indexed");
            *position = i;
            rows[i / CHUNK][i % CHUNK] = moved;
        }
        // Release a substantially underused table without rehashing on normal churn.
        if offsets.len().saturating_mul(4) < offsets.capacity() {
            offsets.shrink_to_fit(|&idx| hasher.hash_one(rows[idx / CHUNK][idx % CHUNK].0));
        }
        if rows.len().saturating_mul(4) < rows.capacity() {
            rows.shrink_to_fit();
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
