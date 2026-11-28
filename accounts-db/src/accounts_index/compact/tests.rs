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
    assert_eq!(results[0], results[1]);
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
        _ => panic!("set HOLOSOL_NATIVE_INDEX_MODE to unlimited or compact"),
    };
    let compact = matches!(limit, IndexLimit::Compact);
    let bins = env::var("HOLOSOL_NATIVE_INDEX_BINS").map_or(2, |s| s.parse().unwrap());
    let mut idx = index(limit, bins);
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
