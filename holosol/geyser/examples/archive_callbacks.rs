//! Time the release Geyser library on a trace from tests/sample_archive.py.
//! No validator keys, public transactions, or network connection are used.
use {
    agave_geyser_plugin_host::load_plugin_from_config,
    agave_geyser_plugin_interface::{
        geyser_plugin_interface::*,
        transaction_status_meta::{RewardsAndNumPartitions, TransactionStatusMeta},
    },
    base64::{Engine, engine::general_purpose::STANDARD},
    holosol::site::Site,
    serde::Deserialize,
    serde_json::json,
    solana_message::v0::LoadedAddresses,
    solana_transaction::versioned::VersionedTransaction,
    solana_transaction_error::TransactionError,
    std::{collections::BTreeMap, env, fs, path::Path, time::Instant},
};

#[derive(Deserialize)]
struct Tape {
    blocks: Vec<Block>,
    spaces: BTreeMap<String, Option<usize>>,
}

#[derive(Deserialize)]
struct Block {
    slot: u64,
    parent: u64,
    parent_hash: String,
    hash: String,
    txs: Vec<Transaction>,
    writes: BTreeMap<String, u64>,
}

#[derive(Deserialize)]
struct Transaction {
    wire: String,
    loaded: LookupKeys,
    ok: bool,
    fee: u64,
}

#[derive(Deserialize)]
struct LookupKeys {
    writable: Vec<String>,
    readonly: Vec<String>,
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    assert!(
        args.len() >= 2,
        "usage: archive_callbacks LIBRARY TRACE.json [--tx-only] [--e8-lz4]"
    );
    let mut accounts_on = true;
    let mut codec = "e8";
    for option in &args[2..] {
        match option.to_str() {
            Some("--tx-only") => accounts_on = false,
            Some("--e8-lz4") => codec = "e8-lz4",
            _ => panic!("unknown archive_callbacks option {option:?}"),
        }
    }
    let lib = fs::canonicalize(&args[0]).unwrap();
    let tape: Tape = serde_json::from_reader(fs::File::open(&args[1]).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("archive");
    let config = dir.path().join("config.json");
    fs::write(
        &config,
        json!({"libpath": lib, "output_dir": output, "archive_codec": codec}).to_string(),
    )
    .unwrap();
    // SAFETY: use the library built from this checkout with the same toolchain and interface.
    let (mut plugin, path) = unsafe { load_plugin_from_config(&config) }.unwrap();
    plugin.on_load(path, true).unwrap();

    let largest = tape.spaces.values().flatten().max().copied().unwrap_or(0);
    assert!(largest <= 10 * 1024 * 1024);
    let mut data = vec![0u8; largest];
    blake3::Hasher::new()
        .update(b"holosol capacity sample")
        .finalize_xof()
        .fill(&mut data);
    for block in tape.blocks {
        let mut wire_bytes = 0;
        let transactions: Vec<_> = block
            .txs
            .iter()
            .map(|row| {
                let bytes = STANDARD.decode(&row.wire).unwrap();
                wire_bytes += bytes.len();
                let tx: VersionedTransaction = wincode::deserialize(&bytes).unwrap();
                let loaded = LoadedAddresses {
                    writable: row
                        .loaded
                        .writable
                        .iter()
                        .map(|k| k.parse().unwrap())
                        .collect(),
                    readonly: row
                        .loaded
                        .readonly
                        .iter()
                        .map(|k| k.parse().unwrap())
                        .collect(),
                };
                (tx, loaded, row.ok, row.fee)
            })
            .collect();
        let writes: Vec<_> = block
            .writes
            .iter()
            .map(|(addr, n)| {
                (
                    addr.parse::<Site>().unwrap(),
                    tape.spaces[addr].unwrap_or_default(),
                    *n,
                )
            })
            .collect();

        let slot = block.slot;
        let start = Instant::now();
        plugin
            .notify_bank_creation(slot, Some(block.parent), slot)
            .unwrap();
        let mut notifications = 0;
        let mut account_bytes = 0;
        let mut spooled_account_bytes = 0;
        if accounts_on {
            for (key, len, revisions) in &writes {
                account_bytes += len;
                for version in 1..=*revisions {
                    let account = ReplicaAccountInfoV3 {
                        pubkey: &key.0,
                        owner: &[5; 32],
                        lamports: version,
                        executable: false,
                        rent_epoch: u64::MAX,
                        txn: None,
                        write_version: version,
                        data: &data[..*len],
                    };
                    plugin
                        .update_account_for_bank(
                            ReplicaAccountInfoVersions::V0_0_3(&account),
                            slot,
                            slot,
                        )
                        .unwrap();
                    notifications += 1;
                    spooled_account_bytes += len + 106;
                }
            }
        }
        let account_ms = start.elapsed().as_secs_f64() * 1000.0;
        for (index, (tx, loaded, ok, fee)) in transactions.iter().enumerate() {
            // The archive's receipt commits success/failure. Other status fields are unused.
            let meta = TransactionStatusMeta {
                status: if *ok {
                    Ok(())
                } else {
                    Err(&TransactionError::AccountNotFound)
                },
                fee: *fee,
                pre_balances: &[],
                post_balances: &[],
                inner_instructions: None,
                log_messages: None,
                pre_token_balances: None,
                post_token_balances: None,
                rewards: None,
                loaded_addresses: loaded,
                return_data: None,
                compute_units_consumed: None,
                cost_units: None,
            };
            let info = ReplicaTransactionInfoV5 {
                index,
                transaction: tx,
                signature: &tx.signatures[0],
                message_hash: &Default::default(),
                transaction_status_meta: &meta,
            };
            plugin
                .notify_transaction_for_bank(
                    ReplicaTransactionInfoVersions::V0_0_5(&info),
                    slot,
                    slot,
                )
                .unwrap();
        }
        let info = ReplicaBlockInfoV5 {
            parent_slot: block.parent,
            parent_blockhash: &block.parent_hash,
            slot,
            blockhash: &block.hash,
            rewards: &RewardsAndNumPartitions {
                rewards: &[],
                num_partitions: None,
            },
            block_time: None,
            block_height: None,
            executed_transaction_count: transactions.len() as u64,
            entry_count: 0,
        };
        plugin
            .notify_block_metadata_for_bank(ReplicaBlockInfoVersions::V0_0_5(&info), slot)
            .unwrap();
        let root = Instant::now();
        plugin
            .update_bank_status(slot, Some(block.parent), &SlotStatus::Rooted, slot)
            .unwrap();
        let total_ms = start.elapsed().as_secs_f64() * 1000.0;
        let root_ms = root.elapsed().as_secs_f64() * 1000.0;
        let manifest = output.join(format!("archive-{slot}.holo"));
        let (raw, _) = holosol::file::decode(&fs::read(&manifest).unwrap()).unwrap();
        let summary: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(summary["transactions"], transactions.len());
        let unique = if accounts_on { writes.len() } else { 0 };
        assert_eq!(summary["changed_accounts"], unique);
        assert_eq!(
            summary["pack_bytes"],
            wire_bytes + 17 * transactions.len() + account_bytes + 106 * unique
        );
        let pack = output.join(format!(
            "data-{}.hpack",
            summary["pack_hash"].as_str().unwrap()
        ));
        let files = [manifest, output.join(format!("rooted-{slot}.holo")), pack];
        let physical: u64 = files.iter().map(|p| fs::metadata(p).unwrap().len()).sum();
        println!(
            "{}",
            json!({"slot":slot,"transactions":transactions.len(),"wire_bytes":wire_bytes,
            "changed_keys":unique,"account_bytes":account_bytes,"account_callbacks":notifications,
            "spooled_accounts_bytes":spooled_account_bytes,"pack_input":summary["pack_bytes"],
            "archive_bytes":physical,"manifest_hash":blake3::hash(&raw).to_hex().as_str(),
            "account_ms":account_ms,"root_ms":root_ms,"total_ms":total_ms})
        );
        // A separate directory per run and unlinking only published test data bound disk use.
        for path in files {
            fs::remove_file(path).unwrap();
        }
    }
    plugin.on_unload();
    assert!(Path::new(&output).read_dir().unwrap().next().is_none());
}
