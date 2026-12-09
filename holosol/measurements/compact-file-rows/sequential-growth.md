# File-backed compact index growth

When a compact-file hash table runs out of buckets, each existing pubkey must be hashed again. Its table stores row offsets. Iterating its old buckets therefore visits the row file in hash order. The file contains the same live rows at positions `0..len`, including after a tail row moves into a deleted row’s place. Visiting this interval in order lets the OS serve several pubkeys from each resident page before reclaim. The four-byte offset and full pubkey comparison are the same in both implementations.

The implementation applies the row-order walk to a full file-backed table and to promotion beyond the largest four-byte row offset. It leaves hashbrown’s tombstone handling to hashbrown. A future hashbrown load-factor change would require rechecking the growth trigger. Both tables exist during a resize. The resident index continues through its original insertion path.

## Single-bin measurement

The fixture used a 300,000-key sample from 237 genuine mainnet AccountsDB files. It selected the first 114,689 records from bin zero of the same two-bin partition, offset 178, in both cases. The measured insertion grew an exactly full table containing 114,688 keys. Each run looked up all 114,689 full pubkeys and verified their original slot, store ID, offset and balance flag after that single insertion. Both walks use the same hash seed and stored bytes.

The cold fixture flushed the private row file and released its cached pages before timing. The constrained runs used one pinned physical core, anonymous ext4 row files on a separate mirrored NVMe system volume, no swap, and hard cgroup memory ceilings. The parent cgroup capped aggregate mirror traffic at 24,000,000 bytes/s read and 12,000,000 bytes/s write. CPU time is measured on the insertion thread. File faults and reads are Linux process-counter deltas. Both variants shared the same bandwidth limit. The comparison below reports medians of three runs, with order alternated.

| Limit | Walk | Wall time | Thread CPU | Major faults | Bytes read |
|---:|---|---:|---:|---:|---:|
| 7 MiB | Bucket order | 2.897 s | 166.9 ms | 16,962 | 66.25 MiB |
| 7 MiB | Row order | 0.212 s | 13.8 ms | 1,345 | 5.25 MiB |
| 6 MiB | Bucket order | 6.620 s | 358.3 ms | 38,767 | 151.43 MiB |
| 6 MiB | Row order | 0.186 s | 13.3 ms | 1,345 | 5.25 MiB |
| 5 MiB | Bucket order | 10.295 s | 546.3 ms | 60,337 | 235.69 MiB |
| 5 MiB | Row order | 0.213 s | 13.6 ms | 1,345 | 5.25 MiB |

The 9–24 MiB cold controls fit the row set in memory after its first pass. Each variant read 5.25 MiB and incurred 1,345 major faults. At 24 MiB the warm row-order walk took 1.46 ms and the existing walk took 3.60 ms. At 9 MiB cold, median elapsed time was 126.11 ms in row order and 124.09 ms in bucket order. These earlier controls used the same fixture without the later system-volume bandwidth cap.

All 18 final release runs recorded kernel memory-limit reclaim, zero OOM events and zero swap. Every native test exited successfully after its lookup pass.

The table describes one synchronous growth in one bin. A full Bank also reads the stock archive, constructs AccountsDB, executes shreds and writes archives. The separate Bank fixture verifies replay output. Candidate mainnet startup and replay times require their own fixed-resource comparison.

## Bank and fork checks

The isolated native release passed 799 AccountsDB tests, with four fixture-dependent tests skipped by the default suite. The private Bank fixture verified 350 account rows in the native slot-100 base, reproduced 36 original rooted archives byte for byte, and recovered a withheld 215-byte signed transaction at slot 133. Replaying slots 136 and 137 with and without capture reached the same frozen Bank hash. The measurement executable is commit `62d770861a` with the original `74f4860f` control as its sole parent. [Exact Bank receipt](sequential-growth-bank.json)

The integration exercises the existing saved-count route with file-mode estimates of 64 and 16,000 for 9,000 actual pubkeys. It compares fork duplicates, reclaims, removals, reinsertion and complete account locations with the unlimited native index. All eight default compact-module tests passed. The separate full-Bank warm and stock-cold mainnet comparisons have been queued.

## Reproducing the threshold

Build the `solana-accounts-db` library tests with release assertions enabled. Run the ignored `accounts_index::compact::tests::native_file_growth_at_114688_rows` test with `HOLOSOL_NATIVE_INDEX_FIXTURE` pointing to the 49-byte locator records and `HOLOSOL_NATIVE_INDEX_DIRECTORY` pointing to an empty real filesystem directory. Use `HOLOSOL_GROWTH_MODE=bucket` and `HOLOSOL_GROWTH_MODE=dense` in separate processes, both with `HOLOSOL_GROWTH_CACHE=cold`. The data SHA-256 and the individual receipts are in `sequential-growth.json`.
