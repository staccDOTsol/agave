# Holosol archives from Agave

The plugin archives the full account values and signed transactions that a local Agave validator observes. Agave executes transactions and selects rooted banks. Each rooted bank gets a compact observation, a byte archive and a parent link. A cold start from genesis or an Agave snapshot can also establish an account base.

## Build and load

Build with the validator's Rust toolchain, target and matching Geyser interface. This checkout uses interface 8.0.0 and Rust 1.99.1.

```sh
cargo build --locked --release --manifest-path holosol/geyser/Cargo.toml
cargo test --locked --release --manifest-path holosol/geyser/Cargo.toml
```

Save this JSON as `holosol/geyser/plugin.json` on Linux. On macOS use the `.dylib` suffix. Both paths are relative to the configuration file. Give each cluster a separate output directory.

```json
{
  "libpath": "target/release/libholosol_geyser.so",
  "output_dir": "observations"
}
```

Pass `--geyser-plugin-config holosol/geyser/plugin.json` to the matching validator with its usual startup arguments.

## Reading accounts and signed transactions

The examples use shell variables for existing files. `BASE` names a base manifest, `CHILD` its immediate rooted child, and `NEXT` the next rooted child in the same archive. Skipped slots are valid. The links must agree on parent slot and blockhash.

```sh
reader=holosol/geyser/target/release/holosol-geyser-read
"$reader" "$CHILD"
"$reader" records "$CHILD"
"$reader" transaction "$CHILD" 0 > signed-transaction.bin
"$reader" account "$PUBKEY" "$BASE" "$CHILD" "$NEXT"
```

`records` streams JSON lines with base64 data. `transaction` returns the canonical signed wire bytes at a zero-based index, including signatures, lookup descriptors, instruction data and message-version encoding. `account` returns the latest account as JSON, or `null` for an absent or closed account. It reads every specified pack, checks its stream digest and refuses a gap or fork. A single-account lookup uses memory proportional to one account and a page. Applications rebuilding the whole account database can feed `records` into a disk-backed index keyed by pubkey, retain the greatest (source slot, write version), and delete zero-lamport entries. Check the reader's exit status before committing an import.

## Files

| Name | Contents |
| --- | --- |
| `base-SLOT-HASH.holo` | Rooted account base, pack hash, record count and blockhash. Snapshot startup scans may contain multiple historical writes per account. |
| `archive-SLOT.holo` | Rooted slot and parent, account and transaction counts, relation checksums, pack hash and unencoded byte length. |
| `data-HASH.hpack` | Content-addressed stream of independently repairable E8 pages. Each account stores its address, owner, lamports, executable flag, rent epoch and every data byte. Each transaction stores its index and entire signed wire record. |
| `rooted-SLOT.holo` | Compact observation retained for existing readers. The account-write checksum covers each final changed address and its native account lattice-hash term. |

Set `"capture_snapshot_accounts": false` in a separate offline recovery configuration when an existing archive already has its account base. Agave still restores the full bank, and the plugin captures each replayed bank’s updates and transactions. The default is `true`.

At cold startup the plugin streams snapshot notifications to disk with their source slot and write version. Agave's end-of-startup callback seals the stream and the restored bank's creation callback supplies its slot. A genesis start streams slot-zero writes through creation of the first child. A complete rooted direct child supplies the base blockhash. When offline replay omits that child's notifications, the plugin reads the restored slot's own RecentBlockhashes sysvar and waits for a later complete root before publishing. In this checkout the sysvar's first entry is the Bank's final blockhash. The reader checks parent links across every supplied delta, including near a startup-replay gap. A hot reload can archive subsequently created banks. Resuming a chain of account lookups across a reload requires every intermediate rooted archive, or another complete cold-start base.

Live accounts are selected by greatest write version in each bank. The archive stores the resulting value once with a normalized version of zero, so a replay can produce identical bytes. Account payloads and transaction wires stay in a temporary file while a bank is pending. The collector holds addresses, write versions, locations and receipt digests in memory. It emits retained account values in pubkey order and transactions in block order. Startup records keep their callback order, so independent valid scans of a snapshot can produce different pack hashes. All packs are encoded in pages of up to 16 KiB, each with 256-byte rings, one sum ring per sixteen and E8-protected headers. The manifest's BLAKE3 digest binds the concatenated decoded pages.

The writer updates BLAKE3 once per completed or final partial page. An A/B test replayed the same 28,219,407 canonical bytes from mainnet slots 475,089,180 through 475,089,183. It submitted the header and payload separately for each of 5,628 account records and 1,472 signed transactions, matching the startup writer’s fragmented calls. Each timed pass encoded, wrote, synced and published four E8-LZ4 packs after loading the source bytes into memory. The old and new writers alternated first position by slot and round. Both produced identical encoded files and canonical hashes.

| Host and output filesystem | Measured rounds | Mean thread CPU per four slots, before | After | CPU reduction |
| --- | ---: | ---: | ---: | ---: |
| Ryzen Threadripper PRO 7965WX, Linux tmpfs, one pinned logical CPU | 20 | 52.08 ms | 44.34 ms | 14.86% |
| Apple M3 Pro, local APFS | 12 | 109.64 ms | 102.96 ms | 6.09% |

These timings cover the archive writer. Full-bank replay also takes time to restore AccountsDB, execute transactions and publish callback data.

The relation checksum covers the parent edge, payer, signers, requested read/write keys and declared outer programs. Agave supplies lookup resolution and fee metadata. A failed transaction can stop before reaching every declared program. The ordered receipt checksum covers signature-derived identity, relation checksum and status. The byte archive retains failed signed transactions.

Only banks witnessed from creation qualify. The collector separates competing bank instances, discards dead forks, and waits for root, block metadata and every expected transaction index. A reload, missed notification, storage failure or shutdown can leave gaps. The collector keeps full account and transaction indexes for up to 512 pending banks in memory. If replay gets ahead of root callbacks, older indexes spill into their existing anonymous bank spools and reload when needed. Each pending nonempty bank uses a spool file descriptor. A rooted bank remains pending while it awaits missing metadata or transaction callbacks. It reports failures through Geyser callback errors. Data files are synced before publishing the archive manifest. A crash may leave an unreferenced pack. Publication preserves an existing rooted record when replay disagrees.

The host integration test loads the compiled dynamic library and exercises startup recovery, competing banks, reordered writes, delayed transactions, ancestry checks, byte-for-byte transaction extraction and conflicting replay. The pack tests flip stored bits and truncate frames to check recovery and detection.

To exercise a cold restore against a matching validator binary, run the following from the repository root. This starts a temporary loopback ledger, captures a real full snapshot at or after slot 100, restarts from it and compares all account fields and 1,024 bytes with finalized RPC.

```sh
python3 holosol/geyser/tests/snapshot.py \
  --validator target/debug/solana-test-validator \
  --plugin holosol/geyser/target/release/libholosol_geyser.dylib \
  --reader holosol/geyser/target/release/holosol-geyser-read
```

## Parallel snapshot encoding

Set `"parallel_snapshot_encoding": true` in the Geyser JSON configuration to use two encoder threads while capturing startup accounts. The default is `false`. One writer receives the callback stream, collects sixteen 16 KiB pages per batch, and emits encoded batches in submission order. At most four batches can be outstanding. The writer waits for the earliest result before accepting another batch at that limit. It drains every result before syncing and publishing the pack. A worker or file error aborts publication, and unloading the plugin joins the workers. Rooted-bank capture continues to use its ordinary pack writer.

The following test used the first 15,661 complete records of the original slot 475,056,179 account base. The 8,281,339-byte slice has BLAKE3 `d1b5a36ff2b936a9576cb64f7b02f8e6e71436b277b27c10595639045348c860`. The writer received each account header and payload separately, replaying the slice six times per pack. Both writers produced identical E8-LZ4 files. Each row reports medians over eight alternating pairs on the same Ryzen Threadripper PRO 7965WX, with inputs in memory and output on tmpfs. CPU includes all threads. Extra RSS measures process high-water growth after loading the fixture.

| Allowed Linux CPUs | Inline wall | Parallel wall | Inline CPU | Parallel CPU | Parallel extra RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 12–13 | 86.92 ms | 57.86 ms | 86.92 ms | 90.73 ms | 4.12 MiB |
| 12–15 | 85.68 ms | 32.07 ms | 85.66 ms | 89.06 ms | 3.94 MiB |
| 12–19 | 85.52 ms | 33.98 ms | 85.44 ms | 90.58 ms | 3.75 MiB |
| 16–19 | 86.24 ms | 51.30 ms | 86.23 ms | 116.64 ms | 3.94 MiB |

CPUs 12–15 share one L3 cache. CPUs 16–19 span two L3 caches. On that second four-CPU placement, elapsed time fell by 40.5% and total CPU rose by 35.3%. These measurements cover encoding and publishing a bounded pack after account loading. A private validator separately restored a full snapshot and a warm checkpoint using the parallel encoder, verified the base account state, and recovered a withheld 215-byte signed transaction.

## Sealing finalized history

`holosol-geyser-read compact SOURCE VOLUME_DIRECTORY SLOT ...` writes a self-contained volume of one to 64 rooted banks. Supply their slots in parent order. Skipped Solana slots are valid when the recorded parent slot and blockhash agree. Each volume starts with an empty account dictionary, so recovery needs only its descriptor and data pack. [Volume codec and tests](src/archive/delta.rs)

For each final account write, the encoder uses the previous value of the same public key in the volume. It XORs the bytes over their shared length and copies the remainder of the new value. The decoder reconstructs the new value before recording it as the next reference. A deterministic 64 MiB accounting budget charges value bytes and per-key overhead. Least-recently-used entries are evicted. Signed transaction wires and account metadata keep their original bytes and order. The resulting stream goes through the independent repairable E8-LZ4 page writer.

Sealing reads and verifies each source pack and rereads the volume before publishing its descriptor. Verification recomputes the logical pack hash for every root. Expansion reconstructs the original encoding and original manifest bytes in a separate directory, then publishes that directory after verification. The transaction command can return one signed wire directly from a volume. It retains the selected wire in memory while verifying every root and the enclosing stream, so a historical lookup needs no expanded copy on disk. The numeric endpoints in the filename identify the range.

The account command accepts a startup base followed by any parent-linked combination of individual roots and whole volumes. It checks the first embedded parent against the preceding slot and blockhash, reconstructs the requested account’s last write, and verifies every root in each volume. A volume with no write to that key preserves its previous state. A zero-lamport write removes it. The reported state is at the end of the last supplied input. Across the two mainnet ranges below, ten account queries matched independent scans of the original per-root packs, including a 4,236,440-byte value, accounts written in all 64 roots, deletions and absent writes. A loopback validator also reproduced the clock and an unchanged 1,024-byte account using a startup base, a hot root, a volume and another hot root in sequence.

```sh
reader=holosol-geyser-read
volume=$("$reader" compact "$ARCHIVE" "$COLD" {475089180..475089243})
"$reader" verify-volume "$volume"
"$reader" transaction "$volume" 475089243 0 > transaction.bin
"$reader" expand "$volume" "$RESTORED"
"$reader" verify "$RESTORED/archive-475089243.holo"
```

Two trials used disjoint 64-root intervals on the Frankfurt Btrfs archive. The comparison includes data extents for the source slot packs and both sets of source manifests. It also includes the sealed descriptor and pack. Expansion into an empty directory reproduced all 192 files byte for byte in each trial.

| Finalized slots | Original E8 archive bytes on disk | Sealed volume bytes on disk | Space saved |
| --- | ---: | ---: | ---: |
| 475,089,180–475,089,243 | 207,236,690 | 63,648,317 | 69.3% |
| 475,099,648–475,099,711 | 225,349,349 | 74,207,803 | 67.1% |

To isolate the effect of representing an account relative to its earlier value, a second comparison kept the root grouping, embedded manifests, page codec and Btrfs mount identical. For slots 475,089,180–243, a single E8-LZ4 pack containing complete account values occupied **155,967,488** physical bytes. Using the previous value of each key brought the data pack to **63,647,744 bytes**, a **59.2% reduction**. The second interval went from **171,577,344** to **74,207,232 bytes**, a **56.8% reduction**. These four counts exclude the small volume descriptor. With only filesystem compression on the same two framed streams, the corresponding savings were 18.1% and 32.8%. The page codec and the filesystem therefore affect how much of the repeated data turns into disk savings.

The reader decodes interleaved E8 data directly to logical offsets and uses one scratch buffer for repair. Six warm-cache rounds over the 449,610,481 native bytes from slots 475,099,648–711 alternated the old and new readers on one logical CPU. Median verification throughput rose from **225 to 374 MiB/s** for the legacy pages and **587 to 767 MiB/s** for compact pages. All timed rounds had zero block reads and zero major faults. Across 2,000 deterministic damage cases, the two decoders agreed on recovered bytes, repair counters and unrecoverable errors. These timings measure historical reads from cache. Disk-bound queries and live block replay have different costs.

The operation writes a separate volume and preserves the source files. Retention cost depends on how many hot packs an operator keeps alongside their sealed history. A volume preserves the banks supplied to it. The original startup base and every intermediate parent are still needed for account reconstruction across longer intervals.

## Recovering archived roots from a retained ledger

Use a separate ledger copy, a stock Agave full snapshot with its matching incremental if needed, and a Geyser config that writes to an empty staging directory. Set `"capture_snapshot_accounts": false` when the original archive already has an account base. The restored slot must precede every missing delta you intend to recover. Recovering the snapshot slot's own delta requires an earlier bank.

`agave-ledger-tool verify --geyser-root-witness` consumes sorted JSON lines. Each row records `slot`, `parent_slot` and `bank_hash`. Include the independently verified hash for the restored base and every subsequent rooted bank through the requested halt. A parent can skip numeric slot heights. Obtain the rooted slot and parent from an original rooted blockstore. Obtain its frozen bank hash from that blockstore or from an unambiguous historical freeze record for the same canonical block. The frozen bank hash, last blockhash and Accounts LtHash checksum are different values.

```sh
agave-ledger-tool --ledger "$RECOVERY_LEDGER" verify \
  --full-snapshot-archive-path "$FULL_SNAPSHOTS" \
  --incremental-snapshot-archive-path "$INCREMENTALS" \
  --use-snapshot-archives-at-startup always --halt-at-slot "$LAST_ROOT" \
  --geyser-plugin-config "$RECOVERY_PLUGIN_CONFIG" \
  --geyser-root-witness "$WITNESS_JSONL"

python3 holosol/geyser/verify_replayed_archive.py \
  --reader "$READER" --witness "$WITNESS_JSONL" --original "$ORIGINAL_ARCHIVE" \
  --staged "$STAGED_ARCHIVE" --base-slot "$SNAPSHOT_SLOT" --halt-at-slot "$LAST_ROOT"
```

For the second command include the independently observed canonical `blockhash` in every witness row, including the base. The first command uses the native bank replay, verifies each frozen bank hash and delivers the normal Geyser transaction, account, block metadata and root notifications. The second checks each staged archive's blockhash and parent, reads all account and transaction records, checks the pack digest, and compares encoded bytes against each surviving original manifest and pack. Its JSON report lists missing originals with validated staged replacements. Both commands leave publication to the archive operator.

For a repeatable comparison, add `--write-witnessed-checkpoint "$RECOVERY_LEDGER/checkpoint-snapshots/snapshots"` to the first command. At the witnessed halt the ledger tool flushes the frozen bank, writes its native fastboot state and retains its storage files. Make a filesystem snapshot or copy of the entire recovery ledger for each run. Give each copy its own writable accounts and index paths. Agave discovers the snapshot from its original archive directory and opens the retained account files from the copy. The witness must cover this checkpoint through the new halt.

```sh
agave-ledger-tool --ledger "$CLONE" verify \
  --use-snapshot-archives-at-startup never \
  --full-snapshot-archive-path "$FULL_SNAPSHOTS" \
  --snapshots "$CLONE/checkpoint-snapshots" \
  --accounts "$CLONE/ledger_tool/accounts" \
  --halt-at-slot "$NEXT_ROOT" --geyser-root-witness "$WITNESS_JSONL" --print-bank-hash
```

Add `--geyser-plugin-config` to capture the same successor banks during a second run. Both runs check every frozen bank against the same witness. To recover the original plain E8 layout from an E8-LZ4 capture, run `holosol-geyser-read reframe e8 SOURCE NEW_DIRECTORY SLOT ...` with the witnessed parent-linked roots, then give the new directory to `verify_replayed_archive.py`. Reframing validates every source pack's decoded length and BLAKE3 hash, preserves both encoded manifests, and publishes all selected roots together. On mainnet slots 475,099,648–711 it reproduced 1,939,906,144 bytes of original E8 packs across 19,515 signed transactions and 85,258 changed-account records.

Run the end-to-end loopback fixture with the matching checkout's binaries. It captures live rooted transactions and accounts, restores the cluster's stock snapshot into a separate ledger, withholds an original manifest from the comparison set and checks its recovered bytes against the original.

```sh
python3 holosol/geyser/tests/witnessed_replay.py \
  --validator "$TEST_VALIDATOR" --plugin "$PLUGIN" --reader "$READER" \
  --ledger-tool "$LEDGER_TOOL"
```
