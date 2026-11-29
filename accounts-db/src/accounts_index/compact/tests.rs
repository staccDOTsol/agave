use {
    super::*,
    crate::{
        account_info::{AccountInfo, StorageLocation},
        accounts_index::{AccountsIndex, AccountsIndexConfig, IndexLimit, Startup, UpsertReclaim},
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

#[cfg(target_pointer_width = "64")]
#[test]
fn a_bin_promotes_exactly_at_the_first_unrepresentable_offset() {
    let mut bin = CompactBin::default();
    let keys: Vec<_> = (0..(2 * CHUNK + 7)).map(|_| Pubkey::new_unique()).collect();
    for (i, &key) in keys.iter().enumerate() {
        assert_eq!(bin.insert(key, i, false), None);
    }

    // Exercise the real overflow branch without allocating four billion rows.
    let last_narrow = u32::MAX as usize;
    let first_wide = last_narrow + 1;
    let hash = |i: usize| {
        if i < keys.len() {
            bin.hasher.hash_one(keys[i])
        } else {
            bin.hasher.hash_one(i)
        }
    };
    bin.offsets.insert(last_narrow, hash(last_narrow), hash);
    assert!(matches!(bin.offsets, RowOffsets::Narrow(_)));
    bin.offsets.insert(first_wide, hash(first_wide), hash);
    let RowOffsets::Wide(table) = &mut bin.offsets else {
        panic!("overflow must promote the table");
    };
    for i in [last_narrow, first_wide] {
        let entry = table.find_entry(hash(i), |&stored| stored == i).unwrap();
        assert_eq!(entry.remove().0, i);
    }
    for (i, key) in keys.iter().enumerate() {
        assert_eq!(bin.get(key), Some(i));
    }
    for key in keys.iter().step_by(2) {
        bin.remove(key);
        assert_eq!(bin.get(key), None);
    }
    for (i, &key) in keys.iter().enumerate() {
        assert_eq!(bin.insert(key, 2 * i, true), (i % 2 == 1).then_some(i));
        assert_eq!(bin.get(&key), Some(2 * i));
    }
    assert_eq!(bin.allocation().0, keys.len());
}

#[test]
fn file_rows_reopen_after_growth_and_preserve_exact_flag_limits() {
    let directory = tempfile::tempdir().unwrap();
    let mut file = CompactBin::file(Arc::new(directory.path().to_path_buf()), 0);
    let mut resident = CompactBin::default();
    let rows: Vec<_> = (0..3600)
        .map(|i| {
            let key = Pubkey::new_unique();
            let store = if i % 2 == 0 { u32::MAX } else { i };
            let offset = if i % 3 == 0 {
                crate::account_info::MAX_OFFSET
            } else {
                i
            };
            let value = (
                u64::MAX - u64::from(i),
                AccountInfo::new(StorageLocation::AccountsFile(store, offset), i % 7 == 0),
            );
            (key, value)
        })
        .collect();
    for &(key, value) in &rows {
        assert_eq!(
            file.insert(key, value, false),
            resident.insert(key, value, false)
        );
    }
    let full = file.mapped_bytes();
    assert!(full >= rows.len() * 48);
    #[cfg(target_os = "linux")]
    file.drop_cached_pages();
    assert_eq!(file.keys(), resident.keys());
    for &(key, value) in &rows {
        assert_eq!(file.get(&key), Some(value));
    }
    for &(key, _) in rows.iter().skip(3).rev() {
        file.remove(&key);
        resident.remove(&key);
    }
    assert!(file.mapped_bytes() < full / 4);
    for &(key, value) in &rows[..3] {
        assert_eq!(file.get(&key), Some(value));
        file.remove(&key);
    }
    assert_eq!(file.mapped_bytes(), 0);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    assert_eq!(file.insert(rows[0].0, rows[0].1, false), None);
    assert_eq!(file.get(&rows[0].0), Some(rows[0].1));
}

fn index_with_hint(
    limit: IndexLimit,
    bins: usize,
    count: Option<usize>,
) -> AccountsIndex<AccountInfo, AccountInfo> {
    AccountsIndex::new(
        &AccountsIndexConfig {
            bins: Some(bins),
            num_initial_accounts: count,
            drives: std::env::var_os("HOLOSOL_NATIVE_INDEX_DIRECTORY").map(|p| vec![p.into()]),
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
    for (limit, hint) in [
        (IndexLimit::InMemOnly, None),
        (IndexLimit::Compact, None),
        (IndexLimit::CompactFile, None),
        (IndexLimit::Compact, Some(1_000)),
        (IndexLimit::CompactFile, Some(16_000)),
        (IndexLimit::CompactFile, Some(64)),
    ] {
        let compact = matches!(limit, IndexLimit::Compact | IndexLimit::CompactFile);
        let idx = index_with_hint(limit, 2, hint);
        if let Some(hint) = hint {
            for bin in &idx.account_maps {
                assert_eq!(bin.len_and_cap_for_startup(), (0, 0));
                assert!(bin.compact_allocation().1 >= (hint / 2) * size_of::<u32>());
                assert_eq!(bin.mapped_compact_bytes(), 0);
            }
        }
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
        idx.populate_and_retrieve_duplicate_keys_from_startup(|v| dups.lock().unwrap().extend(v));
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
    for result in &results[1..] {
        assert_eq!(&results[0], result);
    }
}

fn fixture_batches(
    path: impl AsRef<std::path::Path>,
) -> BTreeMap<Slot, Vec<(Pubkey, AccountInfo)>> {
    let fixture = std::fs::read(path).unwrap();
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
    batches
}

/// A fixture record is the 32-byte account key, native slot (u64 LE), store
/// ID (u32 LE), aligned logical offset (u32 LE) and a zero-lamport byte.
#[test]
#[ignore = "needs a native AccountsFile locator sample supplied by HOLOSOL_NATIVE_INDEX_FIXTURE"]
fn native_locator_sample() {
    use std::{env, time::Instant};
    let batches = fixture_batches(env::var_os("HOLOSOL_NATIVE_INDEX_FIXTURE").unwrap());
    let limit = match env::var("HOLOSOL_NATIVE_INDEX_MODE").unwrap().as_str() {
        "unlimited" => IndexLimit::InMemOnly,
        "compact" => IndexLimit::Compact,
        "compact-file" => IndexLimit::CompactFile,
        "25GB" => IndexLimit::Threshold(crate::accounts_index::IndexLimitThreshold {
            num_bytes: 25_000_000_000,
            num_entries_overhead: crate::accounts_index::DEFAULT_NUM_ENTRIES_OVERHEAD,
            num_entries_to_evict: crate::accounts_index::DEFAULT_NUM_ENTRIES_TO_EVICT,
        }),
        _ => panic!("set HOLOSOL_NATIVE_INDEX_MODE to unlimited or compact"),
    };
    let compact = matches!(limit, IndexLimit::Compact | IndexLimit::CompactFile);
    let bins = env::var("HOLOSOL_NATIVE_INDEX_BINS").map_or(2, |s| s.parse().unwrap());
    let hint = env::var("HOLOSOL_NATIVE_INDEX_INITIAL_ACCOUNTS")
        .ok()
        .map(|s| s.parse().unwrap());
    let mut idx = index_with_hint(limit, bins, hint);
    // Use the same partition for both modes. Production chooses a random
    // offset at boot, which affects occupancy of the smaller sample.
    let offset = env::var("HOLOSOL_NATIVE_INDEX_BIN_OFFSET").map_or(0, |s| s.parse().unwrap());
    idx.bin_calculator = crate::pubkey_bins::PubkeyBinCalculatorBuilder::with_bins_and_offset(
        NonZeroUsize::new(bins).unwrap(),
        offset,
    );
    let start = Instant::now();
    idx.set_startup(Startup::Startup);
    for (&slot, batch) in &batches {
        idx.insert_new_if_missing_into_primary_index(slot, &mut batch.clone());
    }
    idx.set_startup(Startup::Normal);
    idx.populate_and_retrieve_duplicate_keys_from_startup(|v| assert!(v.is_empty()));
    let startup_ms = start.elapsed().as_millis();
    let mapped: usize = idx
        .account_maps
        .iter()
        .map(|b| b.mapped_compact_bytes())
        .sum();
    #[cfg(unix)]
    println!(
        "file_physical_bytes={}",
        idx.account_maps
            .iter()
            .map(|b| b.compact_file_disk_bytes())
            .sum::<u64>()
    );
    println!(
        "compact_bin_fixed_bytes={} file_row_box_bytes={}",
        size_of::<CompactBin<(Slot, AccountInfo)>>(),
        size_of::<FileRows<(Slot, AccountInfo)>>()
    );
    println!("file_mapped_bytes={mapped}");
    #[cfg(target_os = "linux")]
    if env::var_os("HOLOSOL_NATIVE_INDEX_MEMORY_PROBE").is_some() {
        memory_probe("built");
        if env::var_os("HOLOSOL_NATIVE_INDEX_COLD_READ").is_some() {
            for bin in &idx.account_maps {
                bin.drop_cached_file_pages();
            }
            memory_probe("evicted");
        }
    }
    #[cfg(unix)]
    if let Some(directory) = std::env::var_os("HOLOSOL_NATIVE_INDEX_DIRECTORY") {
        use std::os::unix::fs::MetadataExt;
        let mut named_count = 0;
        let mut named_apparent = 0;
        let mut named_physical = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            let meta = entry.unwrap().metadata().unwrap();
            if meta.is_file() {
                named_count += 1;
                named_apparent += meta.len();
                named_physical += meta.blocks() * 512;
            }
        }
        println!(
            "named_files={named_count} named_apparent_bytes={named_apparent} named_physical_bytes={named_physical}"
        );
    }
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
    let ancestors = crate::ancestors::Ancestors::from(vec![*batches.last_key_value().unwrap().0]);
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
    #[cfg(target_os = "linux")]
    if env::var_os("HOLOSOL_NATIVE_INDEX_MEMORY_PROBE").is_some() {
        memory_probe("read");
    }
    if let Some(trace_path) = env::var_os("HOLOSOL_NATIVE_INDEX_TRACE") {
        let trace = std::fs::read(trace_path).unwrap();
        assert!(trace.len().is_multiple_of(32));
        let expected: std::collections::HashMap<_, _> = batches
            .iter()
            .flat_map(|(&slot, rows)| rows.iter().map(move |&(key, info)| (key, (slot, info))))
            .collect();
        for pass in 1..=2 {
            let start = Instant::now();
            for bytes in trace.chunks_exact(32) {
                let key = Pubkey::new_from_array(bytes.try_into().unwrap());
                let value =
                    idx.get_with_and_then(&key, &ancestors, true, |loc| (loc.slot(), loc.info()));
                assert_eq!(value, Some(expected[&key]));
            }
            let elapsed = start.elapsed().as_nanos();
            println!(
                "cache_requested={pass} accesses={} ns_per_key={:.1}",
                trace.len() / 32,
                elapsed as f64 / (trace.len() / 32) as f64
            );
        }
    }
    if let Some(writes) = env::var_os("HOLOSOL_NATIVE_INDEX_WRITES") {
        let writes = fixture_batches(writes);
        let mut expected = std::collections::HashMap::new();
        let mut n = 0;
        let mut hits = 0;
        let start = Instant::now();
        for (&slot, batch) in &writes {
            let ancestors = crate::ancestors::Ancestors::from(vec![slot]);
            let mut touched = Vec::with_capacity(batch.len());
            for &(key, value) in batch {
                let old =
                    idx.get_with_and_then(&key, &ancestors, true, |loc| (loc.slot(), loc.info()));
                assert_eq!(old, expected.insert(key, (slot, value)));
                hits += usize::from(old.is_some());
                idx.upsert(
                    slot,
                    slot,
                    &key,
                    value,
                    &mut vec![],
                    UpsertReclaim::ReclaimOldSlots,
                );
                touched.push(key);
                n += 1;
            }
            idx.write_through_pubkeys(touched);
        }
        let elapsed = start.elapsed().as_nanos();
        for (key, value) in expected {
            assert_eq!(locations(&idx, &key), [value]);
        }
        println!(
            "native_writes={n} prewrite_hits={hits} root_batches={} ns_per_read_upsert_flush={:.1}",
            writes.len(),
            elapsed as f64 / n as f64
        );
    }

    println!(
        "compact={compact} bins={bins} bin_offset={offset} keys={count} cold={cold_count} allocated_bytes={allocation} bytes_per_key={:.3} startup_ms={startup_ms} lookup_ns_per_key={:.1}",
        allocation as f64 / count as f64,
        lookup_ns as f64 / count as f64
    );
}

#[cfg(target_os = "linux")]
fn memory_probe(stage: &str) {
    let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let io = std::fs::read_to_string("/proc/self/io").unwrap();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    for line in smaps.lines().chain(io.lines()).chain(status.lines()) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            name,
            "Pss_Anon"
                | "Pss_File"
                | "Rss"
                | "read_bytes"
                | "write_bytes"
                | "VmHWM"
                | "RssAnon"
                | "RssFile"
        ) {
            let amount = rest.split_whitespace().next().unwrap();
            println!("probe={stage} {name}={amount}");
        }
    }
}

#[test]
fn file_offset_rebuild_visits_dense_rows_in_order_under_collisions() {
    use std::cell::Cell;
    for wide in [false, true] {
        let mut offsets = if wide {
            RowOffsets::Wide(HashTable::new())
        } else {
            RowOffsets::Narrow(DenseU32Table::new())
        };
        // Every key collides. The offset remains the final equality check.
        for i in 0..1024 {
            let next = Cell::new(0);
            offsets.prepare_file_insert(i, &|j| {
                assert_eq!(j, next.get());
                next.set(j + 1);
                0
            });
            assert!(next.get() == 0 || next.get() == i);
            offsets.insert(i, 0, |_| 0);
        }
        for i in 0..1024 {
            match &offsets {
                RowOffsets::Narrow(t) => {
                    assert_eq!(t.find(0, |&j| j == i as u32), Some(&(i as u32)))
                }
                RowOffsets::Wide(t) => assert_eq!(t.find(0, |&j| j == i), Some(&i)),
            }
        }
    }
}

#[test]
fn file_growth_preserves_dense_order_after_replacements_and_tail_moves() {
    let directory = tempfile::tempdir().unwrap();
    let mut file = CompactBin::file(Arc::new(directory.path().to_path_buf()), 48);
    let mut resident = CompactBin::default();
    let keys: Vec<_> = (0..800).map(|_| Pubkey::new_unique()).collect();
    let value = |i: usize| {
        (
            i as Slot,
            AccountInfo::new(StorageLocation::AccountsFile(33, i as u32), false),
        )
    };
    for (i, &key) in keys.iter().enumerate() {
        assert_eq!(
            file.insert(key, value(i), false),
            resident.insert(key, value(i), false)
        );
        if i > 8 && i % 5 == 0 {
            let previous = keys[i - 2];
            for replace in [false, true] {
                assert_eq!(
                    file.insert(previous, value(i + 1), replace),
                    resident.insert(previous, value(i + 1), replace)
                );
            }
            let removed = keys[i / 2];
            file.remove(&removed);
            resident.remove(&removed);
        }
    }
    assert_eq!(file.keys(), resident.keys());
    for &key in &keys {
        assert_eq!(file.get(&key), resident.get(&key));
    }
}

#[cfg(target_pointer_width = "64")]
#[test]
fn file_offsets_promote_existing_dense_rows_before_a_wide_insert() {
    let mut offsets = RowOffsets::Narrow(DenseU32Table::new());
    for i in 0..123 {
        offsets.insert(i, 9, |_| 9);
    }
    let large = u32::MAX as usize + 1;
    let visits = std::cell::RefCell::new(Vec::new());
    offsets.prepare_file_insert(large, &|i| {
        visits.borrow_mut().push(i);
        9
    });
    offsets.insert(large, 9, |_| 9);
    let RowOffsets::Wide(table) = offsets else {
        panic!("the new position must be representable");
    };
    assert!(visits.into_inner().into_iter().eq(0..123));
    for i in (0..123).chain([large]) {
        assert_eq!(table.find(9, |&row| row == i), Some(&i));
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the genuine native locator fixture and a dedicated index directory"]
fn native_file_growth_at_114688_rows() {
    use std::{
        env,
        fs::File,
        io::{BufReader, Read},
        path::Path,
        time::Instant,
    };
    const BEFORE: usize = 114_688;
    let fixture = env::var_os("HOLOSOL_NATIVE_INDEX_FIXTURE").unwrap();
    let directory = PathBuf::from(env::var_os("HOLOSOL_NATIVE_INDEX_DIRECTORY").unwrap());
    let variant = env::var("HOLOSOL_GROWTH_MODE").unwrap();
    let cold = env::var("HOLOSOL_GROWTH_CACHE").unwrap() == "cold";
    fn for_each(fixture: &Path, mut visit: impl FnMut(Pubkey, (Slot, AccountInfo))) {
        let calculator = crate::pubkey_bins::PubkeyBinCalculatorBuilder::with_bins_and_offset(
            NonZeroUsize::new(2).unwrap(),
            178,
        );
        let f = File::open(fixture).unwrap();
        let n = f.metadata().unwrap().len();
        assert_eq!(n % 49, 0);
        let mut f = BufReader::new(f);
        let mut selected = 0;
        for _ in 0..n / 49 {
            let mut raw = [0; 49];
            f.read_exact(&mut raw).unwrap();
            let k = Pubkey::new_from_array(raw[..32].try_into().unwrap());
            if calculator.bin_from_pubkey(&k) != 0 {
                continue;
            }
            let slot = u64::from_le_bytes(raw[32..40].try_into().unwrap());
            let store = u32::from_le_bytes(raw[40..44].try_into().unwrap());
            let offset = u32::from_le_bytes(raw[44..48].try_into().unwrap());
            visit(
                k,
                (
                    slot,
                    AccountInfo::new(StorageLocation::AccountsFile(store, offset), raw[48] != 0),
                ),
            );
            selected += 1;
            if selected == BEFORE + 1 {
                return;
            }
        }
        panic!("fixture only had {selected} records in selected bin");
    }
    fn counters() -> (u64, u64, u64) {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let parts: Vec<_> = stat
            .rsplit_once(") ")
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        let io = std::fs::read_to_string("/proc/self/io").unwrap();
        let read = io
            .lines()
            .find_map(|l| l.strip_prefix("read_bytes: "))
            .unwrap();
        (
            parts[9].parse().unwrap(),
            read.parse().unwrap(),
            std::fs::read_to_string("/proc/thread-self/schedstat")
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap(),
        )
    }
    let mut bin = CompactBin::file(Arc::new(directory), 0);
    bin.hasher = RandomState::with_seeds(17, 29, 43, 61);
    for_each(Path::new(&fixture), |key, v| {
        if bin.offsets.len() < BEFORE {
            assert!(bin.insert(key, v, false).is_none());
            return;
        }
        assert!(
            matches!(&bin.offsets, RowOffsets::Narrow(t) if t.len() == BEFORE && t.capacity() == BEFORE)
        );
        if cold {
            bin.drop_cached_pages();
        }
        let before = counters();
        let start = Instant::now();
        match variant.as_str() {
            "dense" => {
                assert!(bin.insert(key, v, false).is_none());
            }
            "bucket" => {
                // The original operation from 74f4860f8c, including full-key lookup.
                assert!(bin.position(&key).is_none());
                bin.rows.push((key, v));
                let CompactBin {
                    rows,
                    offsets,
                    hasher,
                } = &mut bin;
                offsets.insert(BEFORE, hasher.hash_one(key), |i| {
                    hasher.hash_one(rows.key(i))
                });
            }
            _ => panic!("unknown growth variant"),
        }
        let elapsed = start.elapsed().as_nanos();
        let after = counters();
        println!(
            "growth_mode={variant} cold={cold} before={BEFORE} elapsed_ns={elapsed} major_faults={} read_bytes={} thread_cpu_ns={}",
            after.0 - before.0,
            after.1 - before.1,
            after.2 - before.2
        );
    });
    assert_eq!(bin.offsets.len(), BEFORE + 1);
    for_each(Path::new(&fixture), |key, v| {
        assert_eq!(bin.get(&key), Some(v));
    });
}

#[test]
fn dense_u32_table_avoids_pow2_slack_and_handles_tombstone_churn() {
    // Exact jemalloc-aligned bucket progression avoids the 131,072 -> 262,144 doubling jump.
    assert_eq!(dense_table::cap_for_entries(0), 0);
    assert_eq!(dense_table::cap_for_entries(14), 16);
    assert_eq!(dense_table::cap_for_entries(15), 32);
    assert_eq!(dense_table::cap_for_entries(114_688), 131_072);
    assert_eq!(dense_table::cap_for_entries(114_689), 157_248);
    assert_eq!(dense_table::cap_for_entries(137_592), 157_248);
    assert_eq!(dense_table::cap_for_entries(137_593), 183_488);
    // Mainnet's ~151,550 keys/bin fits in 183,488 buckets (896 KiB/bin = 7.00 GiB across 8,192 bins),
    // saving 30.0% RAM versus power-of-2 262,144 buckets (1,280 KiB/bin = 10.00 GiB).
    let mainnet_bin = DenseU32Table::with_capacity(151_550);
    assert_eq!(mainnet_bin.num_buckets(), 183_488);
    assert!(mainnet_bin.capacity() >= 160_000);
    assert!(mainnet_bin.allocation_size() <= 896 * 1024);

    // Exercise SWAR tag matching across all boundary low bytes (0x00, 0x01, 0x02, 0x7f, 0x80, 0xff)
    // placed in the exact same starting group (same high bits) to verify zero cross-lane borrow bugs.
    let mut table = DenseU32Table::with_capacity(16);
    let edge_hashes: Vec<u64> = [0x00u8, 0x01, 0x02, 0x03, 0x7f, 0x80, 0xfe, 0xff]
        .into_iter()
        .map(|low| 0x1234_5678_0000_0000u64 | u64::from(low))
        .collect();
    for (idx, &h) in edge_hashes.iter().enumerate() {
        table.insert_unique(h, idx as u32, |&s| edge_hashes[s as usize]);
    }
    for (idx, &h) in edge_hashes.iter().enumerate() {
        assert_eq!(table.find(h, |&s| s == idx as u32), Some(&(idx as u32)));
        assert_eq!(table.find(h, |&s| s == 999), None);
    }

    // Heavy delete/reinsert tombstone churn at steady population must never grow runaway or lose keys.
    let mut churn = DenseU32Table::new();
    let hasher = RandomState::with_seeds(1, 2, 3, 4);
    let mut live = BTreeMap::new();
    for k in 0u32..1_500 {
        let h = hasher.hash_one(k);
        churn.insert_unique(h, k, |&s| hasher.hash_one(s));
        live.insert(k, h);
    }
    let initial_buckets = churn.num_buckets();
    for round in 0u32..8_000 {
        let old = round;
        let new_key = round + 1_500;
        let old_h = live.remove(&old).unwrap();
        assert_eq!(churn.remove(old_h, |&s| s == old), Some(old));
        assert_eq!(churn.find(old_h, |&s| s == old), None);
        let new_h = hasher.hash_one(new_key);
        churn.insert_unique(new_h, new_key, |&s| hasher.hash_one(s));
        live.insert(new_key, new_h);
    }
    assert_eq!(churn.len(), 1_500);
    assert_eq!(churn.num_buckets(), initial_buckets);
    for (&k, &h) in &live {
        assert_eq!(churn.find(h, |&s| s == k), Some(&k));
    }
    for (&k, &h) in &live {
        assert_eq!(churn.remove(h, |&s| s == k), Some(k));
    }
    churn.shrink_to_fit(|&s| hasher.hash_one(s));
    assert_eq!(churn.len(), 0);
    assert_eq!(churn.allocation_size(), 0);
}
