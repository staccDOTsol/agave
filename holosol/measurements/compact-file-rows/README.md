# Compact index rows backed by private files

`--accounts-index-limit compact-file` keeps the compact hash table and the native mutable account map in memory. It puts single-version rows on the configured accounts-index drives. A row stores the full 32-byte public key, eight-byte little-endian slot, four-byte store ID and four offset/flag bytes. Every lookup compares the full key. The Bank still resolves forks, reclaims, duplicate snapshot slots and multi-version entries through its regular index.

The file representation lets Linux reclaim clean row pages. A later lookup may have to wait for storage. Which cost dominates depends on bin density, cache space and access order.

On the full mainnet checkpoint, this layout replayed **2,048 Banks and 959,969 signed transactions in 326.44 seconds** under eight cores, 64 GiB hard RAM and zero swap. Each Bank and archive verified against the original history. The index used 64 GiB of private row-file storage. [Full-size hardware trials](../../README.md#full-bank-hardware-trials)

## Measured working sets

The paired measurements below used implementation `e05796edf7`. These native tests replayed 300,000 actual account locators, using the same bin offset (178). The ordered workload added 9,101 keys and checked 69,021 accesses. The mixed workload checked 3,165 read/update/flush operations over 64 rooted batches. Measurements ran on Linux ext4 on local NVMe, pinned to one logical CPU. Warm compact comparisons are medians of four alternating pairs. Each stock control and hard cgroup scenario ran once.

| 8,192 bins, warm | Resident compact | File-backed compact | Stock 25GB |
| --- | ---: | ---: | ---: |
| Modeled heap, B/key | 82.474 | 10.821 | 119.256 |
| Process anonymous RSS after index build, KiB | 45,226 | 20,746 | 85,628 |
| Process high-water RSS at the same point, KiB | 50,982 | 59,466 | 126,920 |
| Startup, ms | 64 | 406.5 | 1,299 |
| Positive lookup, ns/key | 179.2 | 156.8 | 249.3 |
| Mixed read, update and flush, ns/op | 780.2 | 744.4 | 4,236.2 |

The file-backed sample mapped 33,722,368 bytes and occupied 33,722,368 bytes of filesystem blocks. No name remained in the index directory. Stock allocated 36,028,416 bytes of blocks in 8,193 named files totaling 27,013,728 apparent bytes. The 25GB target did not constrain its hot entries at this cardinality. Stock already provides an exact disk-backed index, with different bucket layout, cache admission and maintenance costs. Its configured target describes the hot index, while Bank memory, filesystem cache and other native allocations also count toward a host limit.

The per-bin native container occupied 376 bytes in this x86-64 build, including the 96-byte compact bin. The bin array uses an additional eight-byte pointer per bin, and each shared bin allocation carries two native-sized reference counts. These common fixed costs total 3,276,800 bytes for 8,192 bins. File mode’s extra 64-byte file descriptor structure per bin is already included in the modeled file-mode heap. OS inode and page-table allocations are charged separately by Linux.

For a cold-read control, the test flushed only its private row files, unmapped them, requested eviction of their clean cached pages, and remapped them. The rest of the host continued normally. Sparse file PSS dropped from 37,111 to 4,242 KiB before lookup. Reading every key then brought 33,722,368 bytes from storage at 2,185.5 ns/key. In two dense bins, file PSS fell from 18,235.5 to 4,235.5 KiB. The same lookups read 14,401,536 bytes at 1,059.3 ns/key. The warmed two-bin file control took 126.7 ns/key.

## Under a hard memory cap

These independent Linux cgroups ran with zero swap. Two bins put roughly 150,000 keys in each bin. The 8,192-bin sample averaged about 37 keys per bin.

| Partition and cap | Resident compact | File-backed compact |
| --- | --- | --- |
| 2 bins, 28 MiB | Kernel killed the process at 28 MiB | Passed every lookup in 2.519 s, 7,209 major faults |
| 2 bins, 32 MiB | Passed in 0.142 s | Passed in 3.367 s, 3,516 major faults |
| 8,192 bins, 48 MiB | Passed in 0.170 s | Passed in 28.460 s, 335,331 major faults |
| 8,192 bins, 64 MiB | Passed in 0.173 s | Passed in 12.819 s, 67,758 major faults |

The two-bin result demonstrates a lower feasible memory limit for this workload. The sparse run shows what it costs when thousands of small files repeatedly fault under memory pressure. A mainnet Bank has a larger active set and different locality. The full-size checkpoint run above measures that workload at 64 GiB. Smaller RAM caps and cold startup have separate costs.

## Growth, cleanup and failure

On Unix the file opener verifies that the newly opened descriptor has zero directory links before the first writable mapping. This covers filesystems where the temporary-file library creates a mode-0600 name and then unlinks it. Each touched bin owns one unlinked temporary file and one live mapping, selected round-robin from the configured index directories. The mapping starts at 4 KiB, doubles initially, and grows by at most 4 MiB per step. With 8,192 touched bins, budget up to 8,192 additional file descriptors and steady-state mappings. A resize briefly needs a replacement mapping. A disk-backed filesystem allows clean pages to leave memory. A RAM-backed index directory charges those pages as memory.

On Linux the writer reserves filesystem blocks before publishing a larger mapping or hash-table entry. An allocation error preserves existing rows and stops the requested insertion. The native index write interface surfaces this as a fatal error. A failed optional shrink leaves the larger mapping intact. Removing the last row releases its mapping and file. Normal exit or process death closes the private files. On restart, native startup rebuilds the row files from the account state.

The native accounts-db suite passed 795 tests. The separately executed storage-full regression used a private 1 MiB filesystem and checked the prior row after an actual ENOSPC result. Growth, partial shrink, emptying and reuse preserved extreme offsets, store IDs and zero-lamport flags. The native fork regression compared duplicate restoration, multi-version lookup, reclaim and deletion against both resident compact and unlimited modes.

Per-run heap, process RSS/PSS, physical reads and cgroup memory events are in [measurements.json](measurements.json). The same fixture file digests are included in that report.

## Running the same native paths

The validator and ledger tool both accept the new selector. Existing selectors retain their behavior. A ledger-tool invocation can place these transient index files on a separate volume with `--accounts-index-path /path/to/index`.

```sh
cargo test --locked --release --config profile.release.package.solana-accounts-db.debug-assertions=true \
  -p solana-accounts-db --lib accounts_index::compact::
cargo build --locked --release --manifest-path ledger-tool/Cargo.toml --bin agave-ledger-tool
python3 holosol/geyser/tests/witnessed_replay.py --compact-archive --compact-index compact-file \
  --validator /path/to/solana-test-validator --ledger-tool /path/to/agave-ledger-tool \
  --plugin /path/to/libholosol_geyser.so --reader /path/to/holosol-geyser-read
```

The ignored locator fixture accepts `compact`, `compact-file`, and `25GB`. For example, run the test executable printed by Cargo against the same native sample and a dedicated index directory. `HOLOSOL_NATIVE_INDEX_MEMORY_PROBE` records Linux process RSS/PSS and I/O. Adding `HOLOSOL_NATIVE_INDEX_COLD_READ=1` flushes and evicts the private row mappings before reads. Its input digests and format match the [narrow row benchmark](../compact-row-width/).

```sh
mkdir -p "$index_directory"
env HOLOSOL_NATIVE_INDEX_MODE=compact-file HOLOSOL_NATIVE_INDEX_BINS=8192 \
  HOLOSOL_NATIVE_INDEX_BIN_OFFSET=178 HOLOSOL_NATIVE_INDEX_DIRECTORY="$index_directory" \
  HOLOSOL_NATIVE_INDEX_FIXTURE="$fixture_directory/native-sample.bin" \
  HOLOSOL_NATIVE_INDEX_MEMORY_PROBE=1 taskset -c 20 "$accounts_db_test" \
  accounts_index::compact::tests::native_locator_sample --exact --ignored --nocapture
```

The isolated native Bank fixture emitted 350 exact startup rows at slot 100, compared 36 original rooted archives byte for byte and recovered the withheld 215-byte signed transaction at slot 133. Capture enabled and disabled reached the same slot-137 Bank hash from checkpoint 135. The test uses loopback genesis and genuine signed transactions on that private chain. The mainnet fixture above uses real native account locations. [Native binary and witness report](native-smoke.json)

## Sampling a running Linux process

Use a dedicated index directory and pass its path with the native PID. The sampler reports total open descriptors, row mapping count, unique row inodes, mapped capacity, VmPTE, RssFile, RssAnon, and cgroup anonymous/file/kernel accounting. Routine samples only inspect process metadata. For an occasional physical cross-check, add `--physical --verify-fds` to stat one mapping per inode and compare its identity against each matching open descriptor. A resize or exit during sampling can produce a transient mismatch. Report peaks as observed over the sampling interval.

```sh
python3 holosol/measurements/compact-file-rows/proc_rows.py "$native_pid" "$case_index_directory"
```


## Verified file permissions

Commit `74f4860f8c` checks the link count on opening the row file. Its native library suite passed 796 tests, with three default ignores. The native fixture and ENOSPC case passed separately. On the Btrfs recovery subvolume the native row test passed growth, trimming and reuse. A 16 KiB test inode had mode 0600, link count zero, 16,384 allocated bytes and no directory entry.

The same real locator experiments then measured 10.821 heap B/key and 20,758 KiB of process anonymous RSS for the guarded 8,192-bin file mode. Process high-water RSS was 59,438 KiB. Warm median startup took 414.5 ms, and positive lookups took 159.65 ns/key. Cold lookups took 2,163.05 ns/key. The earlier hard-limit tests retain their original revision in the results. [Guarded measurements](guarded-measurements.json)

The guarded release also replayed its own native Bank fixture. Slot 100 emitted 350 startup records. It reproduced 36 original archive roots byte for byte, recovered the 215-byte signed wire at slot 133, and matched the final bank hash at slot 137 with capture enabled and disabled. The release's binary SHA-256 is `285e23e0a96d7081db54601dc37892c9ccb806416e874cbb4743ba557d3eeac7`. [Guarded native Bank and build receipt](guarded-native-smoke.json)

## Eight-core mainnet replay at 64 GiB

The file-backed index rebuilt the authenticated Bank at slot `475076427` and replayed its 2,048 mainnet successors through `475078475`. Independent decoding matched the original rooted archives across 959,969 signed transactions, 3,019,509 changed accounts and 15,634,875,397 logical bytes. The final Bank hash was `7LsQBfZxw8rwjsuXEewiVPMjRwfy3pjSy3crQw46hKHY`. The replay ran under a 64 GiB hard cgroup limit with eight cores and zero swap. It generated the descendant archives using E8-LZ4. The initial account base came from the verified checkpoint. [Phase counters and verification digests](mainnet-fastboot-64g.json)

| Measurement | File-backed narrow offsets, 64 GiB limit | Original resident compact, 96 GiB limit |
|---|---:|---:|
| Soft memory threshold | 56 GiB | 88 GiB |
| Native fastboot to start of replay | 569.08 s | 487.04 s |
| 2,048 successors plus archive drain and shutdown | 326.44 s | 347.29 s |
| Original elapsed time for the successors | 441 s | 441 s |
| Kernel cgroup peak | 56.001 GiB | 88.386 GiB |
| Highest sampled anonymous cgroup memory | 21.68 GiB | 85.75 GiB |
| Highest sampled cgroup file memory | 48.61 GiB | 11.06 GiB |
| Primary archive NVMe reads over the observed run | 525.69 GiB | 514.90 GiB |
| Primary archive NVMe writes over the observed run | 72.45 GiB | 9.73 GiB |

The two builds used the same checkpoint, original blocks, archive verification and device policy. Their memory limits and row-offset widths also differed. Both raised the primary read cap to 1,536 MiB/s for most of index construction and returned to 384 MiB/s after processing 85% of storage slots. The file-backed clone had zero resident pages in a preflight sample of 3,072 pages across three account-storage formats.

The 419,522 storage slots supplied 1,238,578,391 account entries including duplicates. Index construction took 550.53 s. The 8,192 unlinked private row files reached 64.00 GiB of apparent and allocated space. The compact table and heap row-management structures reached 10,738,073,600 bytes for 1,238,577,842 entries. At the end of the observed table growth the client was inserting roughly 3 million entries/s. At about 940 million entries, the aggregate table allocation grew from 5 to 10 GiB and file working-set refaults rose to roughly 65,000/s. The lowest 10-second sample during that resize advanced about 220,000 entries/s. These rates include concurrent index work.

The native process reached an observed 436,549 open descriptors, including the 8,192 row files. Sampled process page tables peaked at 0.184 GiB, file RSS at 39.70 GiB, anonymous RSS at 21.25 GiB and RSS high-water at 51.32 GiB. Cgroup dirty file data peaked at 1.985 GiB and writeback at 0.045 GiB. These maxima occurred at different times. The dirty and writeback counters cover all files in the cgroup. The physical row measurements used the private mapping's filesystem device and inode, joining `/proc/<pid>/map_files` to descriptors by `stat` identity across the Btrfs subvolume.

This run exercised native fastboot, transaction execution, full Bank verification and descendant archive emission in an isolated cgroup on a larger host. Sizing for a dedicated machine also requires memory for the OS, validator networking and vote service, and a separate full-snapshot startup measurement.

## Preallocating from a known account count

Both compact modes accept `--accounts-index-initial-accounts-count N` when the operator knows the expected account cardinality. For fastboot, Agave already reads the count recorded alongside a local snapshot, and an explicit CLI value takes precedence. For initial startup from a stock snapshot archive, the operator can supply the estimate. Each compact bin now reserves offsets for its share of that estimate, leaving mutable entries and row storage to grow as accounts arrive. A bin can grow past its estimate and promote its row offsets to full width when required.

The mainnet checkpoint in the preceding trial already declared 1,238,125,660 accounts. Its tested binary routed that hint to the optional mutable map, capped at 1,792 entries per bin, while the primary offset table grew from empty. Release `e140acfaa2` applies the count to the primary table. A matched test used 300,000 genuine mainnet account locations across two bins, verified every key after loading, and ran each configuration three times on a pinned core. [Native fixture timings and release receipts](initial-count.json)

| Mode | Median startup, no hint | Median startup, 300,000 hint | Median lookup, no hint | Median lookup, 300,000 hint |
|---|---:|---:|---:|---:|
| Compact | 41 ms | 34 ms | 123.3 ns/key | 142.9 ns/key |
| Compact-file | 49 ms | 42 ms | 126.9 ns/key | 136.6 ns/key |

The 796-test native suite passed. A 9,000-key fork fixture exercised undersized and oversized hints, verified that the mutable map and row files start empty, and compared duplicate handling, reclamation and deletion with unlimited mode. The public native Bank fixture also passed an explicit count of 512 through the ledger-tool CLI in both modes. It reproduced 37 original root archives in resident mode and 36 in file mode. Each run recovered its withheld 215-byte signed transaction and reached the same Bank hash from its own warm checkpoint with capture enabled and disabled. The 64 GiB mainnet timings above retain their original binary designation.


To replay the explicit-count regression, run the fixture with `--compact-archive --compact-index compact-file --initial-accounts-count 512` and the validator, ledger-tool, Geyser plugin and reader paths required by `holosol/geyser/tests/witnessed_replay.py`. Repeat with `--compact-index compact` for the resident table. The fixture forwards the requested hint on each cold and warm replay and prints it alongside the Bank and archive results.

## Growing a reclaimed row file

The file-backed index rehashes full bins by visiting the existing dense rows in order. A native threshold fixture compares both walks under the same hard memory ceiling. It records elapsed time, thread CPU time, major faults, bytes read and every post-resize lookup. [Measurements and fixture](sequential-growth.md)
