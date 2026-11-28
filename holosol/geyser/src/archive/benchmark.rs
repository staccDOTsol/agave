//! Local, bounded benchmark of the same pack and record codec used by rooted Geyser banks.
use {
    super::*,
    ed25519_dalek::{Signer, SigningKey},
    serde_json::json,
    solana_message::{
        Message, MessageHeader, VersionedMessage, compiled_instruction::CompiledInstruction,
    },
    solana_transaction::versioned::VersionedTransaction,
    std::time::{Duration, Instant},
};

const SLOTS: u64 = 16;
const TRANSACTIONS: usize = 512;
const DATA_LENGTHS: [usize; 8] = [0, 165, 256, 1_024, 4_096, 165, 0, 165];

struct SlotFixture {
    slot: u64,
    accounts: Vec<([u8; 106], Vec<u8>)>,
    transactions: Vec<([u8; 17], Vec<u8>)>,
}

impl SlotFixture {
    fn new(slot: u64, signer: &SigningKey) -> Self {
        let hash = Site::of(&slot.to_le_bytes());
        let accounts: Vec<_> = (0..2 * TRANSACTIONS)
            .map(|i| {
                let key = Site::of(&(i as u64).to_le_bytes());
                let mut data = vec![0; DATA_LENGTHS[i % DATA_LENGTHS.len()]];
                let mut source = blake3::Hasher::new();
                source
                    .update(&key.0)
                    .update(&hash.0)
                    .finalize_xof()
                    .fill(&mut data);
                let header = Account {
                    key,
                    owner: Site([19; 32]),
                    balance: i as u64 + 1,
                    executable: false,
                    rent_epoch: u64::MAX,
                    version: 0,
                    data: &data,
                }
                .header(slot, 0)
                .unwrap();
                (header, data)
            })
            .collect();
        let transactions = (0..TRANSACTIONS)
            .map(|i| {
                // A legacy System transfer of one lamport to a distinct recipient.
                let recipient = Site::of(&(i as u64).to_le_bytes());
                let mut data = 2u32.to_le_bytes().to_vec();
                data.extend(1u64.to_le_bytes());
                let message = VersionedMessage::Legacy(Message {
                    header: MessageHeader {
                        num_required_signatures: 1,
                        num_readonly_signed_accounts: 0,
                        num_readonly_unsigned_accounts: 1,
                    },
                    account_keys: vec![
                        signer.verifying_key().to_bytes().into(),
                        recipient.0.into(),
                        [0; 32].into(),
                    ],
                    recent_blockhash: hash.0.into(),
                    instructions: vec![CompiledInstruction {
                        program_id_index: 2,
                        accounts: vec![0, 1],
                        data,
                    }],
                });
                let signature = signer.sign(&wincode::serialize(&message).unwrap());
                let wire = wincode::serialize(&VersionedTransaction {
                    message,
                    signatures: vec![signature.to_bytes().into()],
                })
                .unwrap();
                assert!(holosol::tx::Transaction::parse(&wire).unwrap().verify());
                (transaction_header(i, wire.len()).unwrap(), wire)
            })
            .collect();
        Self {
            slot,
            accounts,
            transactions,
        }
    }

    fn write(&self, dir: &Path) -> io::Result<Pack> {
        let mut writer = PackWriter::new(dir)?;
        for (header, data) in &self.accounts {
            writer.write_all(header)?;
            writer.write_all(data)?;
        }
        for (header, wire) in &self.transactions {
            writer.write_all(header)?;
            writer.write_all(wire)?;
        }
        writer.finish(dir)
    }

    fn check(&self, dir: &Path, pack: &Pack) -> io::Result<()> {
        let mut reader = PackReader::open(dir, pack)?;
        for (header, expected_data) in &self.accounts {
            let Some(Record::Account {
                slot,
                version,
                key,
                owner,
                balance,
                executable,
                rent_epoch,
                data,
            }) = next_record(&mut reader)?
            else {
                panic!("missing account")
            };
            let header_read = Account {
                key,
                owner,
                balance,
                executable,
                rent_epoch,
                version,
                data: &data,
            };
            assert_eq!(slot, self.slot);
            assert_eq!(header_read.header(slot, version)?, *header);
            assert_eq!(&data, expected_data);
        }
        for (i, (_, expected_wire)) in self.transactions.iter().enumerate() {
            let Some(Record::Transaction { index, wire }) = next_record(&mut reader)? else {
                panic!("missing transaction")
            };
            assert_eq!(index, i as u64);
            assert_eq!(&wire, expected_wire);
        }
        assert!(next_record(&mut reader)?.is_none()); // verifies pack digest and physical EOF
        assert!(!reader.healed.any());
        Ok(())
    }
}

fn measure(bytes: u64, elapsed: Duration) -> serde_json::Value {
    json!({"seconds": elapsed.as_secs_f64(), "MiB_per_second": bytes as f64 / (1 << 20) as f64 / elapsed.as_secs_f64()})
}

#[test]
#[ignore = "writes approximately 65 MiB in a temporary directory and reports local release timings"]
fn rooted_archive_pack_benchmark() -> io::Result<()> {
    // Fixture construction and signing occur outside each measured section.
    let signer = SigningKey::from_bytes(&[7; 32]);
    let fixtures: Vec<_> = (1..=SLOTS)
        .map(|slot| SlotFixture::new(slot, &signer))
        .collect();
    let account_bytes: usize = fixtures
        .iter()
        .flat_map(|f| &f.accounts)
        .map(|(_, data)| data.len())
        .sum();
    let wire_bytes: usize = fixtures
        .iter()
        .flat_map(|f| &f.transactions)
        .map(|(_, wire)| wire.len())
        .sum();
    let dir = tempfile::tempdir()?;
    let started = Instant::now();
    let packs: Vec<_> = fixtures
        .iter()
        .map(|fixture| fixture.write(dir.path()))
        .collect::<io::Result<_>>()?;
    let write_time = started.elapsed();
    let raw: u64 = packs.iter().map(|p| p.bytes).sum();
    let physical: u64 = packs
        .iter()
        .map(|p| fs::metadata(p.path(dir.path())).map(|m| m.len()))
        .collect::<io::Result<Vec<_>>>()?
        .iter()
        .sum();
    let read = || -> io::Result<Duration> {
        let now = Instant::now();
        for (fixture, pack) in fixtures.iter().zip(&packs) {
            fixture.check(dir.path(), pack)?;
        }
        Ok(now.elapsed())
    };
    let first = read()?;
    let repeat = read()?;
    let mut encoded_digest = blake3::Hasher::new();
    for pack in &packs {
        io::copy(&mut File::open(pack.path(dir.path()))?, &mut encoded_digest)?;
    }
    let encoded_digest = encoded_digest.finalize().to_hex();
    // Recorded from the v1 codec before introducing the undamaged-ring fast path.
    assert_eq!(
        encoded_digest.as_str(),
        "73e4739b5796f16a991031a43971933ff30a665bbbf77d9b91e7c1d1d3b25ada"
    );
    println!(
        "{}",
        json!({
            "format": "v1", "encoded_blake3": encoded_digest.as_str(), "slots": SLOTS, "signed_transactions": SLOTS as usize * TRANSACTIONS,
            "account_records": SLOTS as usize * 2 * TRANSACTIONS,
            "account_data_bytes": account_bytes, "signed_wire_bytes": wire_bytes,
            "framed_record_bytes": raw, "pack_file_bytes": physical, "file_to_framed_ratio": physical as f64 / raw as f64,
            "file_to_payload_ratio": physical as f64 / (account_bytes + wire_bytes) as f64,
            "write_and_sync": measure(raw, write_time), "reopen_and_verify": measure(raw, first),
            "repeat_and_verify": measure(raw, repeat), "os_page_cache": "uncontrolled; both reads follow writes"
        })
    );
    Ok(())
}
