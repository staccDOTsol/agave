//! Reconstruct the frozen Bank from a startup stream whose notification order is arbitrary.
#[cfg(feature = "audit-token-memberships")]
mod token_memberships;

use {
    super::{BASE, Error, visit},
    holosol::site::Site,
    holosol_geyser::archive::{self, Record},
    serde_json::{Value, json},
    solana_lattice_hash::batch::Accumulator,
    std::{
        cmp::Reverse,
        collections::BinaryHeap,
        fs::File,
        io::{BufRead, BufReader, Read, Seek, Write},
        path::Path,
    },
};

// A big-endian sort key followed by a zero-based position within the original stream.
// No account payloads or per-account lattice hashes are written to scratch.
type Row = [u8; 52];
const RUN_ROWS: usize = 8 * 1024 * 1024;
const MAX_RECORDS: u64 = u32::MAX as u64 + 1;
const HEADER_BYTES: u64 = 106;

fn row(key: Site, slot: u64, version: u64, ordinal: u32) -> Row {
    let mut row = [0; 52];
    row[..32].copy_from_slice(&key.0);
    row[32..40].copy_from_slice(&slot.to_be_bytes());
    row[40..48].copy_from_slice(&version.to_be_bytes());
    row[48..].copy_from_slice(&ordinal.to_be_bytes());
    row
}

struct Run {
    input: BufReader<File>,
    remaining: usize,
}

impl Run {
    fn spill(rows: &mut Vec<Row>, scratch: &Path) -> Result<Self, Error> {
        rows.sort_unstable();
        let mut file = tempfile::tempfile_in(scratch)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // Some filesystems require tempfile's create-and-unlink fallback.
            // Require actual unlink before writing potentially large scratch runs.
            if file.metadata()?.nlink() != 0 {
                return Err("scratch filesystem did not unlink the private sort run".into());
            }
        }
        file.write_all(rows.as_flattened())?;
        file.rewind()?;
        let remaining = rows.len();
        rows.clear();
        Ok(Self {
            input: BufReader::with_capacity(64 * 1024, file),
            remaining,
        })
    }

    fn next(&mut self) -> Result<Option<Row>, Error> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let mut row = [0u8; 52];
        self.input.read_exact(&mut row)?;
        self.remaining -= 1;
        Ok(Some(row))
    }
}

struct Winners {
    bits: Vec<u64>,
    keys: u64,
}

impl Winners {
    fn new(records: u64) -> Result<Self, Error> {
        let mut bits = Vec::new();
        let words = usize::try_from(records.div_ceil(64))?;
        bits.try_reserve_exact(words)?;
        bits.resize(words, 0);
        Ok(Self { bits, keys: 0 })
    }

    fn select(&mut self, row: &Row) {
        let i = u32::from_be_bytes(row[48..].try_into().unwrap()) as usize;
        self.bits[i / 64] |= 1 << (i % 64);
        self.keys += 1;
    }

    fn contains(&self, i: usize) -> bool {
        self.bits[i / 64] & (1 << (i % 64)) != 0
    }
}

fn select_winners(mut runs: Vec<Run>, records: u64) -> Result<Winners, Error> {
    let mut winners = Winners::new(records)?;
    let mut heap = BinaryHeap::new();
    for (index, run) in runs.iter_mut().enumerate() {
        if let Some(row) = run.next()? {
            heap.push(Reverse((row, index)));
        }
    }
    let mut previous: Option<Row> = None;
    while let Some(Reverse((current, index))) = heap.pop() {
        if let Some(old) = &previous {
            if old[..32] != current[..32] {
                winners.select(old);
            } else if old[..48] == current[..48] {
                // Native startup assigns a distinct write version to every retained record in
                // a slot's storage. A repeated coordinate cannot be resolved by arrival order.
                return Err("duplicate startup pubkey, slot and write version".into());
            }
        }
        previous = Some(current);
        if let Some(next) = runs[index].next()? {
            heap.push(Reverse((next, index)));
        }
    }
    if let Some(last) = previous {
        winners.select(&last);
    }
    Ok(winners)
}

fn read_witness(path: &Path, slot: u64) -> Result<Value, Error> {
    let mut matched = None;
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = String::new();
    const MAX_WITNESS_LINE: u64 = 64 * 1024;
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_WITNESS_LINE + 1)
            .read_line(&mut line)?;
        if n == 0 {
            break;
        }
        if n as u64 > MAX_WITNESS_LINE {
            return Err("oversized frozen Bank witness row".into());
        }
        let record: Value = serde_json::from_str(&line)?;
        if record["slot"].as_u64() == Some(slot) {
            if matched.is_some() {
                return Err("ambiguous frozen Bank witness".into());
            }
            matched = Some(record);
        }
    }
    matched.ok_or_else(|| "no frozen Bank witness for the startup slot".into())
}

pub(super) fn audit(base: &Path, witness: &Path, scratch: &Path) -> Result<Value, Error> {
    audit_with_run_size(base, witness, scratch, RUN_ROWS)
}

fn audit_with_run_size(
    base: &Path,
    witness: &Path,
    scratch: &Path,
    run_rows: usize,
) -> Result<Value, Error> {
    if std::fs::metadata(base)?.len() > 1024 * 1024 {
        return Err("oversized startup manifest".into());
    }
    let (manifest, _) = archive::manifest(base)?;
    if manifest["format"] != BASE {
        return Err("expected a startup base manifest".into());
    }
    let slot = manifest["slot"].as_u64().ok_or("missing base slot")?;
    let records = manifest["records"]
        .as_u64()
        .ok_or("missing base record count")?;
    let pack = archive::pack_from_manifest(&manifest)?;
    if records > MAX_RECORDS || records > pack.bytes / HEADER_BYTES {
        return Err("base exceeds the audit record bound or declared stream length".into());
    }
    let witness = read_witness(witness, slot)?;
    let bank_hash: Site = witness["bank_hash"]
        .as_str()
        .ok_or("missing Bank hash")?
        .parse()?;
    let blockhash: Site = witness["blockhash"]
        .as_str()
        .ok_or("missing blockhash")?
        .parse()?;
    if manifest["blockhash"].as_str() != Some(&blockhash.to_string()) {
        return Err("startup blockhash differs from frozen Bank witness".into());
    }
    let expected_capitalization = witness["capitalization"]
        .as_u64()
        .ok_or("missing capitalization")?;
    let expected_checksum: Site = witness["accounts_lt_hash_checksum"]
        .as_str()
        .ok_or("missing AccountsLtHash checksum")?
        .parse()?;

    eprintln!("Indexing {records} startup records at slot {slot}");
    let mut runs = Vec::new();
    let mut rows = Vec::new();
    rows.try_reserve_exact(run_rows.min(usize::try_from(records)?))?;
    let mut ordinal = 0u64;
    visit(base, &manifest, |record| {
        let Record::Account {
            key, slot, version, ..
        } = record
        else {
            return Err("non-account in startup base".into());
        };
        if ordinal >= records {
            return Err("more startup records than declared".into());
        }
        rows.push(row(key, slot, version, u32::try_from(ordinal)?));
        ordinal += 1;
        if rows.len() == run_rows {
            runs.push(Run::spill(&mut rows, scratch)?);
            eprintln!("Indexed {ordinal} of {records} records");
        }
        Ok(())
    })?;
    if !rows.is_empty() {
        runs.push(Run::spill(&mut rows, scratch)?);
    }
    drop(rows);
    let run_count = runs.len();
    eprintln!("Merging {run_count} sorted runs");
    let winners = select_winners(runs, records)?;
    eprintln!("Hashing the latest state of {} pubkeys", winners.keys);

    let mut ordinal = 0usize;
    let mut capitalization = 0u64;
    let mut live = 0u64;
    #[cfg(feature = "audit-token-memberships")]
    let mut memberships = token_memberships::Memberships::default();
    let mut hash = Accumulator::new();
    visit(base, &manifest, |record| {
        let Record::Account {
            key,
            owner,
            balance,
            executable,
            data,
            ..
        } = record
        else {
            return Err("non-account in startup base".into());
        };
        if u64::try_from(ordinal)? >= records {
            return Err("more startup records than declared".into());
        }
        if winners.contains(ordinal) && balance != 0 {
            live += 1;
            #[cfg(feature = "audit-token-memberships")]
            memberships.observe(owner, &data);
            capitalization = capitalization
                .checked_add(balance)
                .ok_or("capitalization overflow")?;
            // AccountsDb::write_account_hash_input. Zero-lamport deletions contribute the identity.
            let mut message = hash.start_message();
            message
                .add_part(&balance.to_le_bytes())
                .add_part(&data)
                .add_part(&[u8::from(executable)])
                .add_part(&owner.0)
                .add_part(&key.0);
            message.finish();
        }
        ordinal += 1;
        if ordinal.is_multiple_of(RUN_ROWS) {
            eprintln!("Checked {ordinal} of {records} frozen-state records");
        }
        Ok(())
    })?;
    let checksum = hash.into_lt_hash().checksum().to_string();
    if capitalization != expected_capitalization || checksum != expected_checksum.to_string() {
        return Err(format!("startup state differs from frozen Bank {bank_hash}: capitalization {capitalization} (expected {expected_capitalization}), AccountsLtHash {checksum} (expected {expected_checksum})").into());
    }
    let result = json!({"slot":slot,"bank_hash":bank_hash.to_string(),"blockhash":blockhash.to_string(),
        "capitalization":capitalization,"accounts_lt_hash_checksum":checksum,"records":records,
        "distinct_pubkeys":winners.keys,"superseded_records":records-winners.keys,"live_accounts":live,
        "latest_zero_lamport_accounts":winners.keys-live,"pack_hash":pack.hash.to_string(),
        "logical_pack_bytes":pack.bytes,"sorted_runs":run_count,"scratch_row_bytes":records*52,
        "winner_bitmap_bytes":winners.bits.len()*8});
    #[cfg(feature = "audit-token-memberships")]
    let result = {
        let mut result = result;
        result["token_index_memberships"] = memberships.report();
        result
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_latest_across_sorted_runs() {
        let scratch = tempfile::tempdir().unwrap();
        let [a, b, c] = [1, 2, 3].map(|v| Site([v; 32]));
        let batches = [
            vec![row(b, 2, 0, 0), row(a, 9, 1, 1)],
            vec![row(a, 1, 9, 2), row(c, 1, 1, 3)],
            vec![row(b, 2, 9, 4), row(a, 9, 0, 5)],
        ];
        let runs = batches
            .into_iter()
            .map(|mut rows| Run::spill(&mut rows, scratch.path()).unwrap())
            .collect();
        let winners = select_winners(runs, 6).unwrap();
        assert_eq!(winners.keys, 3);
        assert_eq!(
            (0..6).filter(|&n| winners.contains(n)).collect::<Vec<_>>(),
            [1, 3, 4]
        );
        assert_eq!(select_winners(vec![], 0).unwrap().keys, 0);
        assert_eq!(scratch.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn ambiguous_coordinate_is_rejected_across_runs() {
        let dir = tempfile::tempdir().unwrap();
        let runs = (0..2)
            .map(|ordinal| {
                Run::spill(&mut vec![row(Site([0; 32]), 5, 0, ordinal)], dir.path()).unwrap()
            })
            .collect();
        assert!(select_winners(runs, 2).is_err());
    }

    #[test]
    fn shuffled_account_versions_reconstruct_live_state_and_tombstones() {
        use holosol::{
            file,
            screen::{LtHash, account_term},
        };
        use holosol_geyser::archive::{PackCodec, PackWriter};
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let base = dir.join("startup.holo");
        let witness = dir.join("native.jsonl");
        let [a, b, c, bank, block] = [1, 2, 3, 5, 6].map(|v| Site([v; 32]));
        let owner: Site = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb"
            .parse()
            .unwrap();
        let mut token_data = [7; 1200];
        token_data[165] = 2;
        // Two version ties on slot are resolved by write version; the older slot appears last.
        let records: [(Site, u64, u64, u64, &[u8], bool); 7] = [
            (a, 5, 0, 21, &token_data, false),
            (b, 9, 9, 0, &token_data, true),
            (c, 2, 3, 7, &token_data, true),
            (a, 8, 2, 13, b"current", false),
            (a, 8, 1, 99, b"earlier", true),
            (b, 9, 2, 6, &token_data, false),
            (a, 3, 9, 5, b"oldest", true),
        ];
        let mut pack = PackWriter::with_codec(dir, PackCodec::E8Lz4).unwrap();
        for (key, slot, version, balance, data, executable) in records {
            for field in [
                &[1][..],
                &slot.to_le_bytes(),
                &version.to_le_bytes(),
                &key.0,
                &owner.0,
                &balance.to_le_bytes(),
                &[u8::from(executable)],
                &100u64.to_le_bytes(),
                &(data.len() as u64).to_le_bytes(),
                data,
            ] {
                pack.write_all(field).unwrap();
            }
        }
        let pack = pack.finish(dir).unwrap();
        let manifest = json!({"format":BASE,"slot":10,"blockhash":block.to_string(),
            "records":7,"pack_hash":pack.hash.to_string(),"pack_bytes":pack.bytes});
        std::fs::write(
            &base,
            file::encode(&serde_json::to_vec(&manifest).unwrap(), 64, 4),
        )
        .unwrap();
        let mut expected = LtHash::default();
        expected.mix_in(&account_term(&a, 13, b"current", false, &owner));
        expected.mix_in(&account_term(&c, 7, &token_data, true, &owner));
        let state = json!({"slot":10,"bank_hash":bank.to_string(),"blockhash":block.to_string(),
            "capitalization":20,"accounts_lt_hash_checksum":expected.checksum().to_string()});
        std::fs::write(&witness, state.to_string()).unwrap();
        let r = audit_with_run_size(&base, &witness, dir, 2).unwrap();
        #[cfg(feature = "audit-token-memberships")]
        assert_eq!(
            r["token_index_memberships"]["token_2022"],
            json!({"program_owned":2,"owner_memberships":1,"mint_memberships":1,"both":1})
        );
        assert_eq!(
            (
                r["live_accounts"].as_u64(),
                r["latest_zero_lamport_accounts"].as_u64(),
                r["superseded_records"].as_u64(),
                r["sorted_runs"].as_u64()
            ),
            (Some(2), Some(1), Some(4), Some(4))
        );
        std::fs::write(&witness, format!("{state}\n{state}")).unwrap();
        assert!(audit_with_run_size(&base, &witness, dir, 1).is_err());
    }
}
