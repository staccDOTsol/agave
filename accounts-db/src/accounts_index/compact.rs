//! Exact single-version entries for the resident compact primary index.
//! The hash table stores offsets. A probe checks the complete key in a dense row.
use {ahash::RandomState, hashbrown::HashTable, solana_pubkey::Pubkey};

mod dense_table;
mod file_rows;
use {dense_table::DenseU32Table, file_rows::FileRows, std::path::PathBuf};

const CHUNK: usize = 256;
type Row<V> = (Pubkey, V);

// Most bins need five bytes per hash bucket (4-byte offset + 1-byte SWAR tag)
// in jemalloc-sized increments. A bin that grows beyond the largest u32 row
// promotes its own table and keeps all rows in place.
enum RowOffsets {
    Narrow(DenseU32Table),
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

    fn prepare_file_insert(&mut self, next_offset: usize, rehash: &impl Fn(usize) -> u64) {
        match self {
            Self::Narrow(table) if u32::try_from(next_offset).is_err() => {
                *self = Self::Wide(rebuild_file_offsets(table.len(), |i| i, rehash));
            }
            Self::Narrow(table) if table.needs_file_rebuild() => {
                // The match above established that the next row fits too.
                *table = rebuild_dense_file_offsets(
                    table.len(),
                    table.target_cap_for_rehash(),
                    rehash,
                );
            }
            Self::Wide(table) if full_file_table(table) => {
                *table = rebuild_file_offsets(table.len(), |i| i, rehash);
            }
            _ => {}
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

fn full_file_table<I>(table: &HashTable<I>) -> bool {
    // hashbrown 0.17 fills a large table to 7/8. A lower usable capacity can
    // come from tombstones; let hashbrown reuse those normally under churn.
    let buckets = table.num_buckets();
    table.len() == table.capacity() && buckets >= 16 && table.len() == buckets - buckets / 8
}

fn rebuild_dense_file_offsets(
    len: usize,
    bucket_cap: usize,
    rehash: &impl Fn(usize) -> u64,
) -> DenseU32Table {
    // Swap removal keeps every index in 0..len live. Reading these keys in row
    // order avoids probing reclaimed mmap pages in the old table's bucket order.
    let mut new = DenseU32Table::with_bucket_cap(bucket_cap);
    for row in 0..len {
        new.insert_without_rehash(rehash(row), row as u32);
    }
    new
}

fn rebuild_file_offsets<I>(
    len: usize,
    encode: impl Fn(usize) -> I,
    rehash: &impl Fn(usize) -> u64,
) -> HashTable<I> {
    // Swap removal keeps every index in 0..len live. Reading these keys in row
    // order avoids probing reclaimed mmap pages in the old table's bucket order.
    let mut new = HashTable::with_capacity(len + 1);
    for row in 0..len {
        new.insert_unique(rehash(row), encode(row), |_| {
            unreachable!("capacity was reserved for all rows and the next insert")
        });
    }
    new
}

enum Rows<V> {
    Resident(Vec<Vec<Row<V>>>),
    File(Box<FileRows<V>>),
}

impl<V: Copy> Rows<V> {
    fn key(&self, i: usize) -> Pubkey {
        match self {
            Self::Resident(rows) => rows[i / CHUNK][i % CHUNK].0,
            Self::File(rows) => rows.key(i),
        }
    }

    fn value(&self, i: usize) -> V {
        match self {
            Self::Resident(rows) => rows[i / CHUNK][i % CHUNK].1,
            Self::File(rows) => rows.value(i),
        }
    }

    fn write(&mut self, i: usize, row: Row<V>) {
        match self {
            Self::Resident(rows) => rows[i / CHUNK][i % CHUNK] = row,
            Self::File(rows) => rows.write(i, row),
        }
    }

    fn push(&mut self, row: Row<V>) {
        match self {
            Self::Resident(rows) => {
                if rows.last().is_none_or(|tail| tail.len() == CHUNK) {
                    rows.push(Vec::new());
                }
                rows.last_mut().unwrap().push(row);
            }
            Self::File(rows) => rows.push(row),
        }
    }

    fn pop(&mut self) -> Row<V> {
        match self {
            Self::Resident(rows) => {
                let tail = rows.last_mut().unwrap();
                let moved = tail.pop().unwrap();
                if tail.is_empty() {
                    rows.pop();
                    if rows.len().saturating_mul(4) < rows.capacity() {
                        rows.shrink_to_fit();
                    }
                }
                moved
            }
            Self::File(rows) => rows.pop(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Resident(rows) => {
                let capacity = rows
                    .last()
                    .map_or(0, |tail| (rows.len() - 1) * CHUNK + tail.capacity());
                capacity * size_of::<Row<V>>() + rows.capacity() * size_of::<Vec<Row<V>>>()
            }
            Self::File(_) => size_of::<FileRows<V>>(),
        }
    }
}

pub(super) struct CompactBin<V> {
    // Full chunks have exactly CHUNK rows. Only the tail can have unused space.
    rows: Rows<V>,
    offsets: RowOffsets,
    hasher: RandomState,
}

impl<V: Copy> Default for CompactBin<V> {
    fn default() -> Self {
        Self::with_initial_capacity(0)
    }
}

impl<V: Copy> CompactBin<V> {
    pub(super) fn with_initial_capacity(accounts: usize) -> Self {
        // A new bin uses narrow offsets until an actual row needs a wide one.
        let capacity = accounts.min((u32::MAX as usize).saturating_add(1));
        Self {
            rows: Rows::Resident(Vec::new()),
            offsets: RowOffsets::Narrow(DenseU32Table::with_capacity(capacity)),
            hasher: RandomState::default(),
        }
    }
}

impl<V: Copy> CompactBin<V> {
    fn position(&self, key: &Pubkey) -> Option<usize> {
        let hash = self.hasher.hash_one(key);
        let matches = |i: usize| self.rows.key(i) == *key;
        match &self.offsets {
            RowOffsets::Narrow(table) => table
                .find(hash, |&i| matches(i as usize))
                .map(|&i| i as usize),
            RowOffsets::Wide(table) => table.find(hash, |&i| matches(i)).copied(),
        }
    }

    pub(super) fn get(&self, key: &Pubkey) -> Option<V> {
        self.position(key).map(|i| self.rows.value(i))
    }

    pub(super) fn keys(&self) -> Vec<Pubkey> {
        (0..self.offsets.len()).map(|i| self.rows.key(i)).collect()
    }

    /// Returns the original value on duplicate. Startup needs that value for fork cleanup.
    pub(super) fn insert(&mut self, key: Pubkey, value: V, replace: bool) -> Option<V> {
        if let Some(i) = self.position(&key) {
            let old = self.rows.value(i);
            if replace {
                self.rows.write(i, (key, value));
            }
            return Some(old);
        }
        let i = self.offsets.len();
        self.rows.push((key, value));
        let Self {
            offsets,
            hasher,
            rows,
        } = self;
        let rehash = |idx| hasher.hash_one(rows.key(idx));
        if matches!(rows, Rows::File(_)) {
            offsets.prepare_file_insert(i, &rehash);
        }
        offsets.insert(i, hasher.hash_one(key), rehash);
        None
    }

    pub(super) fn remove(&mut self, key: &Pubkey) {
        let Self {
            offsets,
            hasher,
            rows,
        } = self;
        match offsets {
            RowOffsets::Narrow(table) => remove_narrow_row(rows, hasher, table, key),
            RowOffsets::Wide(table) => remove_wide_row(rows, hasher, table, key),
        }
    }

    /// Allocated row, chunk-directory and hash-table bytes, including empty buckets and controls.
    pub(super) fn allocation(&self) -> (usize, usize) {
        let bytes = self.rows.heap_bytes() + self.offsets.allocation_size();
        (self.offsets.len(), bytes)
    }
}

fn remove_narrow_row<V: Copy>(
    rows: &mut Rows<V>,
    hasher: &RandomState,
    offsets: &mut DenseU32Table,
    key: &Pubkey,
) {
    let Some(encoded) = offsets.remove(hasher.hash_one(key), |&i| rows.key(i as usize) == *key)
    else {
        return;
    };
    let i = encoded as usize;
    let moved = rows.pop();
    let last = offsets.len();
    if i != last {
        let position = offsets
            .find_mut(hasher.hash_one(moved.0), |&idx| idx as usize == last)
            .expect("last row is indexed");
        *position = encoded;
        rows.write(i, moved);
    }
    // Release a substantially underused table without rehashing on normal churn.
    if offsets.len().saturating_mul(4) < offsets.capacity() {
        offsets.shrink_to_fit(|&idx| hasher.hash_one(rows.key(idx as usize)));
    }
}

fn remove_wide_row<V: Copy>(
    rows: &mut Rows<V>,
    hasher: &RandomState,
    offsets: &mut HashTable<usize>,
    key: &Pubkey,
) {
    let Ok(entry) = offsets.find_entry(hasher.hash_one(key), |&i| rows.key(i) == *key) else {
        return;
    };
    let (i, _) = entry.remove();
    let moved = rows.pop();
    let last = offsets.len();
    if i != last {
        let position = offsets
            .find_mut(hasher.hash_one(moved.0), |&idx| idx == last)
            .expect("last row is indexed");
        *position = i;
        rows.write(i, moved);
    }
    // Release a substantially underused table without rehashing on normal churn.
    if offsets.len().saturating_mul(4) < offsets.capacity() {
        offsets.shrink_to_fit(|&idx| hasher.hash_one(rows.key(idx)));
    }
}

use {
    super::{DiskIndexValue, SlotList},
    solana_bucket_map::bucket_api::BucketApi,
    solana_clock::Slot,
    solana_measure::measure::Measure,
    std::sync::{Arc, RwLock},
};

impl<V: DiskIndexValue> CompactBin<(Slot, V)> {
    pub(super) fn file(directory: Arc<PathBuf>, initial_capacity: usize) -> Self {
        assert!(
            V::COMPACT_FILE_CODEC.is_some(),
            "unsupported compact-file locator type"
        );
        Self {
            rows: Rows::File(Box::new(FileRows::new(
                directory,
                |(slot, value): (Slot, V)| {
                    let mut bytes = [0; 16];
                    bytes[..8].copy_from_slice(&slot.to_le_bytes());
                    bytes[8..].copy_from_slice(&(V::COMPACT_FILE_CODEC.unwrap().0)(value));
                    bytes
                },
                |bytes| {
                    (
                        Slot::from_le_bytes(bytes[..8].try_into().unwrap()),
                        (V::COMPACT_FILE_CODEC.unwrap().1)(bytes[8..].try_into().unwrap()),
                    )
                },
            ))),
            ..Self::with_initial_capacity(initial_capacity)
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn drop_cached_pages(&mut self) {
        if let Rows::File(rows) = &mut self.rows {
            rows.drop_cached_pages().unwrap();
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn file_disk_bytes(&self) -> u64 {
        match &self.rows {
            Rows::File(rows) => rows.disk_bytes(),
            Rows::Resident(_) => 0,
        }
    }

    #[cfg(test)]
    pub(super) fn mapped_bytes(&self) -> usize {
        match &self.rows {
            Rows::File(rows) => rows.mapped_bytes(),
            Rows::Resident(_) => 0,
        }
    }
}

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
