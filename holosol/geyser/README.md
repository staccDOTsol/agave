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

On Linux the plugin releases its objects and file descriptors on unload. Its shared library stays mapped until process exit so existing validator threads can finish their Rust thread-local destructors. Install an updated binary at a new release path before hot-reloading it. A process restart releases the old mappings.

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

The E8 encoder can construct the local and neighbouring codewords for 16 input bytes at a time with NEON on ARM64 or SSSE3 on x86-64. The scalar path covers shorter tails and CPUs without those instructions. On an Apple M3 Pro, the following paired tests encoded the same real pages in memory. Each row gives median thread CPU time over 16 rounds. Both implementations emitted identical bytes on every input.

| Mainnet record stream | Page codec | Scalar | Vector |
| --- | --- | ---: | ---: |
| First 15,661 records of the account base at 475,056,179 | E8-LZ4 | 11.38 ms | 9.83 ms |
| Same startup records | E8 | 12.53 ms | 8.27 ms |
| Four rooted Banks from 475,089,180 through 475,089,183 | E8-LZ4 | 41.39 ms | 37.18 ms |
| Same four Banks | E8 | 42.48 ms | 28.73 ms |

Including file and directory syncs changed the result. Over 12 paired rounds on APFS, median elapsed time to publish the four E8-LZ4 packs went from **192.24 to 191.36 ms**. The startup sample went from **54.38 to 55.34 ms**. The 64 GiB Frankfurt Bank timings used the original encoder. [Input digests, CPU measurements and publication times](../measurements/mainnet-2026-11-28.json)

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

## Measuring Geyser callbacks

The release example loads the plugin through Agave’s Geyser host. Give two library builds the same saved trace to compare how long they spend handling account updates and publishing each root. The trace contains signed mainnet transaction bytes, fees, execution outcomes and loaded addresses. RPC supplies account sizes at the recorded observation slots. The example fills those accounts with deterministic bytes and derives callback counts from transaction write sets. Full Bank replay measurements, including the original account bytes, are in the [hardware trials](../README.md#full-bank-hardware-trials).

From the repository root on Linux, set `RPC_URL` to an RPC that retains the selected finalized blocks and `FIRST_SLOT` to the start of the sample.

```sh
python3 holosol/geyser/tests/sample_archive.py --rpc "$RPC_URL" \
  --first-slot "$FIRST_SLOT" --slots 16 --out callbacks.json
cargo build --manifest-path holosol/geyser/Cargo.toml --release --locked \
  --lib --example archive_callbacks
release=holosol/geyser/target/release
"$release/examples/archive_callbacks" "$release/libholosol_geyser.so" \
  callbacks.json --e8-lz4
```

On macOS the library is `libholosol_geyser.dylib`. Each output line gives the slot, elapsed milliseconds, callback counts, pack size and a BLAKE3 digest of the decoded root manifest. Matching digests across builds also checks the manifest’s commitment to the logical pack bytes. To time transactions alone, append `--tx-only`.

On one logical CPU of the Frankfurt Linux host, combining each record header and body in one vectored write and reading records by offset reduced account callback time by **20.0–20.9%** in a repeat with the Linux release libraries across two 16-root traces. Time from the first callback through root publication fell **9.6–11.0%**. The traces contained **10,002 signed transactions** and **73,712 account callbacks** in total. Each build ran four times on each trace. All 32 corresponding manifest commitments and file lengths matched. Both release libraries also passed native cold and fastboot tests on separate loopback ledgers. Each reproduced 36 original rooted archives and recovered all 215 bytes of a withheld signed transaction. [Per-run timing and input hashes](../measurements/mainnet-2026-11-28.json)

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

The current reader verifies sixteen undamaged codewords and their neighbour relations together on ARM64 NEON and x86-64 SSSE3. Any failed check sends the ring through the original repair path. On an Apple M3 Pro the complete compact-pack reader produced the following warm-cache results. Each arm opened the same APFS files, read every page, verified the complete stream against its expected BLAKE3 and checked end of file.

| Mainnet input | Previous reader | Current reader | Reader-thread CPU saved |
| --- | ---: | ---: | ---: |
| 15,661 startup records, 8.28 MB | 468 MiB/s | 537 MiB/s | 12.4% |
| Four full roots, slots 475,089,180–183, 28.22 MB | 490 MiB/s | 550 MiB/s | 11.6% |

These are medians over 16 paired rounds per input, alternating the two readers. All 16 pairs used less CPU on each workload. Each reader also returned every original account and transaction byte in an untimed comparison. The Frankfurt replay timings above use the earlier decoder. [Input hashes, page timings and complete-pack timings](../measurements/mainnet-2026-11-28.json)

On Frankfurt’s Threadripper PRO 7965WX the same complete verified reads ran at **797 → 1,052 MiB/s** on the startup slice and **808 → 1,085 MiB/s** on the four successor packs. The SSSE3 path reduced median reader CPU by **23.9%** and **25.5%**. Separately, compact-page encoding used **19.8%** and **18.0%** less thread CPU on those inputs. All 16 paired rounds favoured the vector path in each workload. Decoded records and encoded hashes matched the Apple fixtures exactly.

The native Linux fixtures used tmpfs inputs and separate pinned cores while the 64 GiB cold restore ran on cores 0–7. The decoder and complete-pack timed window issued no block I/O. The encoder driver's window read 27.55 MB from the OS mirror and issued no writes. Neither fixture read the archive NVMe during timing. [Linux CPU times and measurement windows](../measurements/mainnet-2026-11-28.json)

The operation writes a separate volume and preserves the source files. Retention cost depends on how many hot packs an operator keeps alongside their sealed history. A volume preserves the banks supplied to it. The original startup base and every intermediate parent are still needed for account reconstruction across longer intervals.

## Recovering archived roots from a retained ledger

Use a separate ledger copy, a stock Agave full snapshot with its matching incremental if needed, and a Geyser config that writes to an empty staging directory. Set `"capture_snapshot_accounts": false` when the original archive already has an account base. The restored slot must precede every missing delta you intend to recover. Recovering the snapshot slot's own delta requires an earlier bank.

`agave-ledger-tool verify --geyser-root-witness` consumes sorted JSON lines. Each row records `slot`, `parent_slot` and `bank_hash`. Include the independently verified hash for the restored base and every subsequent rooted bank through the requested halt. A parent can skip numeric slot heights. Obtain the rooted slot and parent from an original rooted blockstore. Obtain its frozen bank hash from that blockstore or from an unambiguous historical freeze record for the same canonical block. The frozen bank hash, last blockhash and Accounts LtHash checksum are different values.

For the published Frankfurt trials, the repository includes the restored Bank and all **4,096 successors** from **475,074,379 through 475,078,475**. Each row also includes the original last blockhash, AccountsLtHash checksum, signature count and capitalization in lamports. With the corresponding snapshots and retained ledger, one witness file covers both the stock start and the checkpoint at 475,076,427. From the repository root, prepare the file for the two commands below. [Compressed Bank witness](../measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz) · [Snapshot filenames and SHA-256 values](../measurements/mainnet-2026-11-28.json)

```sh
WITNESS_JSONL=$(mktemp)
gzip -dc holosol/measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz > "$WITNESS_JSONL"
printf '%s  %s\n' 88aee394c0b26e11bdc44c55654d5ec89e068c53d2026bcb55e2d42e9cf8b871 "$WITNESS_JSONL" | sha256sum -c -
```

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

For either starting point, save the native `solana_runtime::bank` INFO log from one ledger-tool invocation. The following check compares all five frozen Bank fields against the published original history and prints the same successor SHA-256 used in the trial report. It accepts plain or gzip-compressed files. Set `SNAPSHOT_SLOT` to the Bank this invocation restored.

```sh
python3 holosol/measurements/check_bank_witness.py \
  --witness holosol/measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz \
  --log "$BANK_LOG" --base-slot "$SNAPSHOT_SLOT" --halt-at-slot "$LAST_ROOT"
```

The original live writer also supplied checksums for **all 4,096 successor archive manifests**. Each manifest commits to the digest and length of its decoded account and transaction stream. On Linux the following checks every regenerated manifest and reads every regenerated pack through end of file. Point `CAPTURE` to the archive output of the full 4,096-root run and `READER` to the absolute path of `holosol-geyser-read`. The smaller checkpoint run uses the last 2,048 lines of the same checksum list. [Original manifest checksums](../measurements/mainnet-archive-manifests-475074380-475078475.sha256.gz)

```sh
(
  set -eu
  list=$(mktemp)
  trap 'rm -f "$list"' EXIT
  gzip -dc holosol/measurements/mainnet-archive-manifests-475074380-475078475.sha256.gz > "$list"
  cd "$CAPTURE"
  sha256sum --check --quiet "$list"
  while read -r digest manifest; do
    "$READER" verify "$manifest" > /dev/null
  done < "$list"
)
```

Both the validator and ledger tool accept `--accounts-index-limit compact`. The mainnet restore used that option with `--use-snapshot-archives-at-startup always`, the original full and incremental snapshot directories, and a plugin configured with `"archive_codec": "e8-lz4"` and `"capture_snapshot_accounts": true`. The full-bank trial retained the startup account base and each successor pack. For a successor-only capture on an authenticated fastboot checkpoint, set `"capture_snapshot_accounts": false` and keep the prior base. [Compact index implementation](../../accounts-db/src/accounts_index/compact.rs) · [Measured mainnet run](../measurements/mainnet-2026-11-28.json)

For a repeatable comparison, add `--write-witnessed-checkpoint "$RECOVERY_LEDGER/checkpoint-snapshots/snapshots"` to the first command. At the witnessed halt the ledger tool flushes the frozen bank, writes its native fastboot state and retains its storage files. Make a filesystem snapshot or copy of the entire recovery ledger for each run. Give each copy its own writable accounts and index paths. Agave discovers the snapshot from its original archive directory and opens the retained account files from the copy.

The 64 GiB replay used the following checkpoint configuration. Set `SUCCESSOR_CONFIG` to a Geyser JSON file with `"archive_codec": "e8-lz4"`, `"capture_snapshot_accounts": false` and a fresh output directory. The original account base remains part of the recovery set. Place the private row directory on local NVMe. The run allocated 64 GiB there and observed 436,549 open process descriptors. Its Linux service set `LimitNOFILE=1000000`. [Native disk and descriptor measurements](../measurements/compact-file-rows/README.md#eight-core-mainnet-replay-at-64-gib) The witness must cover this checkpoint through the new halt.

```sh
agave-ledger-tool --ledger "$CLONE" verify \
  --use-snapshot-archives-at-startup never \
  --full-snapshot-archive-path "$FULL_SNAPSHOTS" \
  --snapshots "$CLONE/checkpoint-snapshots" \
  --accounts "$CLONE/ledger_tool/accounts" \
  --accounts-index-limit compact-file --accounts-index-path "$CLONE/native-accounts-index" \
  --geyser-plugin-config "$SUCCESSOR_CONFIG" \
  --halt-at-slot "$NEXT_ROOT" --geyser-root-witness "$WITNESS_JSONL" --print-bank-hash
```

For the archive-off comparison, run the same command on a second private clone and omit `--geyser-plugin-config`. Both runs check every frozen Bank against the same witness. To recover the original plain E8 layout from an E8-LZ4 capture, run `holosol-geyser-read reframe e8 SOURCE NEW_DIRECTORY SLOT ...` with the witnessed parent-linked roots, then give the new directory to `verify_replayed_archive.py`. Reframing validates every source pack's decoded length and BLAKE3 hash, preserves both encoded manifests, and publishes all selected roots together. On mainnet slots 475,099,648–711 it reproduced 1,939,906,144 bytes of original E8 packs across 19,515 signed transactions and 85,258 changed-account records.

Run the end-to-end loopback fixture with the matching checkout's binaries. It captures live rooted transactions and accounts, restores the cluster's stock snapshot into a separate ledger, withholds an original manifest from the comparison set and checks its recovered bytes against the original.

```sh
python3 holosol/geyser/tests/witnessed_replay.py \
  --validator "$TEST_VALIDATOR" --plugin "$PLUGIN" --reader "$READER" \
  --ledger-tool "$LEDGER_TOOL"
```
