//! Load the compiled library through the same loader that the validator uses.
use {
    agave_geyser_plugin_host::load_plugin_from_config,
    agave_geyser_plugin_interface::{
        geyser_plugin_interface::*,
        transaction_status_meta::{RewardsAndNumPartitions, TransactionStatusMeta},
    },
    holosol::{
        diamond::{Kind, Relation},
        screen::{LtHash, account_term, relations_term},
        site::Site,
    },
    serde_json::{Value, json},
    solana_message::{
        VersionedMessage,
        compiled_instruction::CompiledInstruction,
        v0::{LoadedAddresses, Message},
    },
    solana_transaction::versioned::VersionedTransaction,
    std::{env, fs, process::Command},
};

fn account(plugin: &dyn GeyserPlugin, bank: u64, balance: u64, version: u64) {
    let update = ReplicaAccountInfoV3 {
        pubkey: &[9; 32],
        lamports: balance,
        owner: &[8; 32],
        executable: false,
        data: &[7],
        txn: None,
        rent_epoch: 0,
        write_version: version,
    };
    plugin
        .update_account_for_bank(ReplicaAccountInfoVersions::V0_0_3(&update), 20, bank)
        .unwrap();
}

fn block(plugin: &dyn GeyserPlugin, bank: u64, hash: Site) {
    let parent_hash = Site([1; 32]).to_string();
    let block_hash = hash.to_string();
    let block = ReplicaBlockInfoV5 {
        parent_slot: 18,
        parent_blockhash: &parent_hash,
        slot: 20,
        blockhash: &block_hash,
        rewards: &RewardsAndNumPartitions {
            rewards: &[],
            num_partitions: None,
        },
        block_time: None,
        block_height: None,
        executed_transaction_count: 1,
        entry_count: 2,
    };
    plugin
        .notify_block_metadata_for_bank(ReplicaBlockInfoVersions::V0_0_5(&block), bank)
        .unwrap();
}

fn transaction_data() -> VersionedTransaction {
    let msg = Message {
        header: solana_message::MessageHeader {
            num_required_signatures: 1,
            num_readonly_signed_accounts: 0,
            num_readonly_unsigned_accounts: 1,
        },
        account_keys: vec![[3; 32].into(), [4; 32].into()],
        instructions: vec![CompiledInstruction {
            program_id_index: 1,
            accounts: vec![0, 2, 3],
            data: vec![1],
        }],
        address_table_lookups: vec![solana_message::v0::MessageAddressTableLookup {
            account_key: [13; 32].into(),
            writable_indexes: vec![0],
            readonly_indexes: vec![1],
        }],
        ..Message::default()
    };
    VersionedTransaction {
        signatures: vec![[3; 64].into()],
        message: VersionedMessage::V0(msg),
    }
}

fn transaction(plugin: &dyn GeyserPlugin, bank: u64) -> std::result::Result<(), GeyserPluginError> {
    let tx = transaction_data();
    let loaded = LoadedAddresses {
        writable: vec![[5; 32].into()],
        readonly: vec![[6; 32].into()],
    };
    let meta = TransactionStatusMeta {
        status: Ok(()),
        fee: 5000,
        pre_balances: &[],
        post_balances: &[],
        inner_instructions: None,
        log_messages: None,
        pre_token_balances: None,
        post_token_balances: None,
        rewards: None,
        loaded_addresses: &loaded,
        return_data: None,
        compute_units_consumed: None,
        cost_units: None,
    };
    let receipt = ReplicaTransactionInfoV5 {
        index: 0,
        transaction: &tx,
        signature: &tx.signatures[0],
        message_hash: &Default::default(),
        transaction_status_meta: &meta,
    };
    plugin.notify_transaction_for_bank(ReplicaTransactionInfoVersions::V0_0_5(&receipt), 20, bank)
}

#[test]
fn archive_only_the_complete_rooted_bank_and_preserve_it_on_replay() {
    exercise_host(None, false);
}

#[test]
fn compact_snapshot_and_rooted_packs_survive_native_replay_and_extraction() {
    exercise_host(Some("e8-lz4"), false);
}

#[cfg(target_os = "linux")]
#[test]
fn releasing_snapshot_write_cache_preserves_rooted_packs() {
    exercise_host(Some("e8-lz4"), true);
}

fn exercise_host(codec: Option<&str>, release_write_cache: bool) {
    let lib = env::current_exe().unwrap().with_file_name(format!(
        "{}holosol_geyser{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX,
    ));
    assert!(lib.exists(), "missing cdylib at {}", lib.display());
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let mut settings = json!({"libpath": lib, "output_dir": "archive"});
    if release_write_cache {
        settings["release_snapshot_write_cache"] = json!(true);
    }
    if let Some(codec) = codec {
        settings["archive_codec"] = json!(codec);
    }
    fs::write(&config, settings.to_string()).unwrap();
    let output = dir.path().join("archive/rooted-20.holo");
    let canonical = Site([2; 32]);
    for replay in 0..3 {
        // SAFETY: this test loads its sibling cdylib compiled with the same toolchain and lockfile.
        let (mut plugin, path) = unsafe { load_plugin_from_config(&config) }.unwrap();
        plugin.on_load(path, replay != 0).unwrap();
        assert!(plugin.transaction_notifications_enabled());
        assert!(plugin.account_data_snapshot_notifications_enabled());
        if replay == 0 {
            for (slot, version, balance) in [(12, 3, 19), (12, 2, 31), (5, 8, 45)] {
                let account = ReplicaAccountInfoV3 {
                    pubkey: &[9; 32],
                    owner: &[8; 32],
                    lamports: balance,
                    executable: true,
                    rent_epoch: 88,
                    data: &[0, 1, 2, 255],
                    write_version: version,
                    txn: None,
                };
                plugin
                    .update_account_from_snapshot(
                        ReplicaAccountInfoVersions::V0_0_3(&account),
                        slot,
                    )
                    .unwrap();
            }
            let deleted = ReplicaAccountInfoV3 {
                pubkey: &[7; 32],
                owner: &[4; 32],
                lamports: 0,
                executable: false,
                rent_epoch: 0,
                data: &[],
                write_version: 0,
                txn: None,
            };
            plugin
                .update_account_from_snapshot(ReplicaAccountInfoVersions::V0_0_3(&deleted), 15)
                .unwrap();
            plugin.notify_end_of_startup().unwrap();
            plugin.notify_bank_creation(18, Some(16), 12).unwrap();
        }

        let winner = 40 + replay;
        let competitor = 80 + replay;
        plugin
            .notify_bank_creation(20, Some(18), competitor)
            .unwrap();
        account(&*plugin, competitor, 99, 100);
        transaction(&*plugin, competitor).unwrap();
        block(&*plugin, competitor, Site([13; 32]));
        plugin
            .update_bank_status(
                20,
                Some(18),
                &SlotStatus::Dead("discarded".into()),
                competitor,
            )
            .unwrap();

        // Even a complete-looking bank that began before hot reload is ineligible.
        block(&*plugin, 0, Site([13; 32]));
        plugin
            .update_bank_status(20, Some(18), &SlotStatus::Rooted, 0)
            .unwrap();
        transaction(&*plugin, 0).unwrap();

        plugin.notify_bank_creation(20, Some(18), winner).unwrap();
        account(&*plugin, winner, 29 + u64::from(replay == 2), 125 + replay);
        account(&*plugin, winner, 28, 100 + replay);
        plugin
            .update_bank_status(20, Some(18), &SlotStatus::Confirmed, winner)
            .unwrap();
        block(&*plugin, winner, canonical);
        plugin
            .update_bank_status(20, Some(18), &SlotStatus::Rooted, winner)
            .unwrap();
        if replay == 0 {
            assert!(!output.exists());
        }
        let last = transaction(&*plugin, winner);
        if replay == 2 {
            assert!(last.unwrap_err().to_string().contains("conflicting rooted"));
        } else {
            last.unwrap();
        }
        plugin.on_unload();
    }

    let root = output.with_file_name("archive-20.holo");
    let bases = fs::read_dir(output.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("base-18-"))
        .collect::<Vec<_>>();
    assert_eq!(bases.len(), 1);
    let base = bases[0].path();
    if codec.is_some() {
        use holosol_geyser::archive::{manifest, pack_from_manifest};
        for path in [&base, &root] {
            let pack = pack_from_manifest(&manifest(path).unwrap().0).unwrap();
            let legacy = holosol::file::encode(&vec![0; pack.bytes as usize], 256, 16);
            let len = fs::metadata(pack.path(path.parent().unwrap()))
                .unwrap()
                .len();
            assert!(len < legacy.len() as u64);
        }
    }
    let reader = env!("CARGO_BIN_EXE_holosol-geyser-read");
    let key = Site([9; 32]).to_string();
    let extract = |args: &[&str]| {
        let result = Command::new(reader).args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let base = base.to_str().unwrap();
    let root = root.to_str().unwrap();
    let value: Value = serde_json::from_slice(&extract(&["account", &key, base])).unwrap();
    assert_eq!(value["lamports"], 19);
    assert_eq!(value["executable"], true);
    assert_eq!(value["rent_epoch"], 88);
    assert_eq!(value["data_base64"], "AAEC/w==");
    let closed: Value =
        serde_json::from_slice(&extract(&["account", &Site([7; 32]).to_string(), base])).unwrap();
    assert!(closed.is_null());
    let value: Value = serde_json::from_slice(&extract(&["account", &key, base, root])).unwrap();
    assert_eq!(value["lamports"], 29);
    assert_eq!(value["owner"], Site([8; 32]).to_string());
    assert_eq!(value["data_base64"], "Bw==");
    let wire = extract(&["transaction", root, "0"]);
    assert_eq!(wire, wincode::serialize(&transaction_data()).unwrap());
    assert_eq!(
        wincode::deserialize::<VersionedTransaction>(&wire).unwrap(),
        transaction_data()
    );
    assert!(
        !Command::new(reader)
            .args(["account", &key, base, root, root])
            .output()
            .unwrap()
            .status
            .success()
    );
    let (raw, repairs) = holosol::file::decode(&fs::read(&output).unwrap()).unwrap();
    assert!(!repairs.any());
    let summary: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(summary["transactions"], 1);
    assert_eq!(summary["changed_accounts"], 1);
    let key = Site([9; 32]);
    let digest = account_term(&key, 29, &[7], false, &Site([8; 32])).checksum();
    assert_eq!(
        summary["account_writes_checksum"],
        LtHash::of(&[b"holosol:account-write:v1", &key.0, &digest.0])
            .checksum()
            .to_string()
    );
    let id = Site::of(&[3; 64]);
    let edges = [
        (Kind::Parent, canonical, Site([1; 32]), 20),
        (Kind::Pays, Site([3; 32]), id, 5000),
        (Kind::Signs, Site([3; 32]), id, 0),
        (Kind::Writes, id, Site([3; 32]), 0),
        (Kind::Reads, id, Site([4; 32]), 0),
        (Kind::Writes, id, Site([5; 32]), 0),
        (Kind::Reads, id, Site([6; 32]), 0),
        (Kind::Invokes, id, Site([4; 32]), 0),
    ]
    .map(|(kind, from, to, weight)| Relation {
        kind,
        from,
        to,
        weight,
    });
    assert_eq!(summary["relations"], edges.len());
    assert_eq!(
        summary["relations_checksum"],
        relations_term(&edges).checksum().to_string()
    );
    let view = Command::new(env!("CARGO_BIN_EXE_holosol-geyser-read"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(view.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&view.stdout).unwrap(),
        summary
    );
}
