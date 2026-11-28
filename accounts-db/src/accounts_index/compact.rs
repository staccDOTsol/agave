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
mod tests {
    use {
        super::*,
        crate::{
            account_info::{AccountInfo, StorageLocation},
            accounts_index::{
                AccountsIndex, AccountsIndexConfig, IndexLimit, Startup, UpsertReclaim,
            },
        },
        std::{collections::BTreeMap, num::NonZeroUsize},
    };

    #[test]
    fn packed_rows_survive_tail_moves_deletions_and_reinsertion() {
        let mut rows = CompactBin::default();
        let mut expected = BTreeMap::new();
        let keys: Vec<_> = (0..4099).map(|_| Pubkey::new_unique()).collect();
        for (i, &key) in keys.iter().enumerate() {
            assert_eq!(rows.insert(key, i, false), None);
            expected.insert(key, i);
        }
        let full = rows.allocation().1;
        for i in (0..keys.len()).step_by(3) {
            assert_eq!(rows.insert(keys[i], i + 1, false), Some(i));
            assert_eq!(rows.insert(keys[i], i + 1, true), Some(i));
            expected.insert(keys[i], i + 1);
        }
        for i in (0..keys.len()).map(|x| (997 * x) % keys.len()).take(4050) {
            rows.remove(&keys[i]);
            rows.remove(&keys[i]);
            expected.remove(&keys[i]);
        }
        assert!(rows.allocation().1 < full / 8);
        for (&key, &value) in &expected {
            assert_eq!(rows.get(&key), Some(value));
        }
        for &key in &keys {
            rows.remove(&key);
        }
        assert_eq!(rows.allocation(), (0, 0));
        for (i, &key) in keys.iter().enumerate() {
            assert_eq!(rows.insert(key, i, false), None);
        }
        assert_eq!(rows.keys(), keys);
    }

    fn index(limit: IndexLimit, bins: usize) -> AccountsIndex<AccountInfo, AccountInfo> {
        AccountsIndex::new(
            &AccountsIndexConfig {
                bins: Some(bins),
                num_flush_threads: NonZeroUsize::new(1),
                index_limit: limit,
                ..Default::default()
            },
            Arc::default(),
        )
    }

    fn locations(
        idx: &AccountsIndex<AccountInfo, AccountInfo>,
        key: &Pubkey,
    ) -> Vec<(Slot, AccountInfo)> {
        let mut values = idx.get_and_then(key, |e| {
            (
                false,
                e.map_or_else(Vec::new, |e| e.slot_list_read_lock().to_vec()),
            )
        });
        values.sort_unstable_by_key(|x| x.0);
        values
    }

    #[test]
    fn native_compact_restore_fork_reclaim_shrink_and_deletion_match_unlimited() {
        let keys: Vec<_> = (0..9000).map(|_| Pubkey::new_unique()).collect();
        let loc = |i: usize| {
            AccountInfo::new(
                StorageLocation::AccountsFile(i as u32, i as u32),
                i % 5 == 0,
            )
        };
        let mut results = Vec::new();
        for limit in [IndexLimit::InMemOnly, IndexLimit::Compact] {
            let compact = matches!(limit, IndexLimit::Compact);
            let idx = index(limit, 2);
            idx.set_startup(Startup::Startup);
            for (slot, count) in [(100, keys.len()), (101, 128)] {
                let mut records = keys[..count]
                    .iter()
                    .enumerate()
                    .map(|(i, &k)| (k, loc(i + slot as usize)))
                    .collect();
                idx.insert_new_if_missing_into_primary_index(slot, &mut records);
            }
            idx.set_startup(Startup::Normal);
            let dups = std::sync::Mutex::new(Vec::new());
            idx.populate_and_retrieve_duplicate_keys_from_startup(|v| {
                dups.lock().unwrap().extend(v)
            });
            let mut duplicates = dups.into_inner().unwrap();
            duplicates.sort_unstable();
            assert_eq!(duplicates.len(), 256);
            if compact {
                assert_eq!(
                    idx.account_maps
                        .iter()
                        .map(|b| b.compact_allocation().0)
                        .sum::<usize>(),
                    keys.len()
                );
            }
            let mut history = Vec::new();
            for (i, key) in keys.iter().enumerate() {
                if i % 3 == 0 {
                    idx.upsert(
                        103,
                        103,
                        key,
                        loc(i),
                        &mut Vec::new(),
                        UpsertReclaim::IgnoreReclaims,
                    );
                    history.push(locations(&idx, key));
                    assert!(!idx.purge_exact(key, 103_u64, &mut Vec::new()));
                    idx.write_through_pubkeys(vec![*key]);
                }
                if i % 5 == 0 {
                    idx.replace(100, 100, key, loc(i + 1));
                }
                if i % 7 == 0 {
                    let mut reclaims = Vec::new();
                    idx.delete(key, &mut reclaims);
                    reclaims.sort_unstable_by_key(|x| x.0);
                    history.push(reclaims);
                }
                history.push(locations(&idx, key));
            }
            results.push((duplicates, history));
        }
        assert_eq!(results[0], results[1]);
    }

    /// A fixture record is the 32-byte account key, native slot (u64 LE), store
    /// ID (u32 LE), aligned logical offset (u32 LE) and a zero-lamport byte.
    #[test]
    #[ignore = "needs a native AccountsFile locator sample supplied by HOLOSOL_NATIVE_INDEX_FIXTURE"]
    fn native_locator_sample() {
        use std::{env, fs, time::Instant};
        let fixture = fs::read(env::var_os("HOLOSOL_NATIVE_INDEX_FIXTURE").unwrap()).unwrap();
        let records = fixture.chunks_exact(49);
        assert!(records.remainder().is_empty());
        let mut batches = BTreeMap::<Slot, Vec<(Pubkey, AccountInfo)>>::new();
        for row in records {
            let key = Pubkey::new_from_array(row[..32].try_into().unwrap());
            let slot = u64::from_le_bytes(row[32..40].try_into().unwrap());
            let store = u32::from_le_bytes(row[40..44].try_into().unwrap());
            let offset = u32::from_le_bytes(row[44..48].try_into().unwrap());
            let info = AccountInfo::new(StorageLocation::AccountsFile(store, offset), row[48] != 0);
            batches.entry(slot).or_default().push((key, info));
        }
        let limit = match env::var("HOLOSOL_NATIVE_INDEX_MODE").unwrap().as_str() {
            "unlimited" => IndexLimit::InMemOnly,
            "compact" => IndexLimit::Compact,
            _ => panic!("set HOLOSOL_NATIVE_INDEX_MODE to unlimited or compact"),
        };
        let compact = matches!(limit, IndexLimit::Compact);
        let bins = env::var("HOLOSOL_NATIVE_INDEX_BINS").map_or(2, |s| s.parse().unwrap());
        let idx = index(limit, bins);
        let start = Instant::now();
        idx.set_startup(Startup::Startup);
        for (&slot, batch) in &batches {
            idx.insert_new_if_missing_into_primary_index(slot, &mut batch.clone());
        }
        idx.set_startup(Startup::Normal);
        idx.populate_and_retrieve_duplicate_keys_from_startup(|v| assert!(v.is_empty()));
        let startup_ms = start.elapsed().as_millis();
        let allocation: usize = idx
            .account_maps
            .iter()
            .map(|b| b.singleton_heap_bytes())
            .sum();
        let cold_count: usize = idx
            .account_maps
            .iter()
            .map(|b| b.compact_allocation().0)
            .sum();
        let mut count = 0;
        let ancestors =
            crate::ancestors::Ancestors::from(vec![*batches.last_key_value().unwrap().0]);
        let start = Instant::now();
        for (&slot, batch) in &batches {
            for (key, info) in batch {
                let value = idx.get_with_and_then(key, &ancestors, false, |location| {
                    (location.slot(), location.info())
                });
                assert_eq!(value, Some((slot, *info)));
                count += 1;
            }
        }
        let lookup_ns = start.elapsed().as_nanos();
        println!(
            "compact={compact} bins={bins} keys={count} cold={cold_count} allocated_bytes={allocation} bytes_per_key={:.3} startup_ms={startup_ms} lookup_ns_per_key={:.1}",
            allocation as f64 / count as f64,
            lookup_ns as f64 / count as f64
        );
    }
}
