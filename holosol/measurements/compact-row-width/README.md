# Compact account index row widths

The resident index stores a full public key and its exact native account location in a packed row. A hash-table bucket points to that row. The candidate stores the first 4,294,967,296 row offsets in four bytes each. Inserting the next distinct row promotes that bin’s table to native-width offsets and rehashes its existing entries. A promoted bin stays wide after deletions. The full key comparison, account location and slot visibility are preserved.

## Native results

Both variants used the same 300,000 mainnet account locations, bin offset 178 and native lookup assertions. The ordered workload additionally included 9,101 keys from recent roots. The table reports median times across eight alternating pairs on one logical CPU of a Linux x86-64 host. Each case had one untimed warm-up per variant. Process CPU includes fixture loading, allocation and assertions.

| Measurement | Original | Four-byte offsets | Median paired change |
| --- | ---: | ---: | ---: |
| Heap bytes/key, two dense bins | 63.898 | 56.907 | −10.94% |
| Heap bytes/key, 8,192 bins | 89.383 | 82.474 | −7.73% |
| Lookup ns/key, 8,192 bins | 201.85 | 171.30 | −14.59% |
| First ordered pass, ns/read | 229.35 | 219.80 | −4.75% |
| Second ordered pass, ns/read | 131.00 | 129.35 | −1.38% |
| Mixed read, upsert and flush, ns/op | 836.50 | 775.90 | −7.51% |
| Mixed process CPU, ms | 152.49 | 145.04 | −6.39% |
| Dense process CPU, ms | 100.85 | 98.70 | +0.39% |

The 8,192-bin sample used 26,814,896 and 24,742,128 allocated heap bytes before the trace. The fixed Rust bin structure grew from 88 to 96 bytes. Charging this change to all 8,192 bins leaves **2,007,232 bytes saved, or 6.691 bytes/key**. The paired interquartile range was −9.33% to −5.09% for mixed operation time, and −3.75% to +2.07% for the second ordered pass. Host load and per-process randomized hashing contribute to timing variation. A full-bank replay is needed to measure peak process or cgroup memory.

The native harness verified each startup location, 69,021 ordered reads, and the final locations after 3,165 updates in 64 rooted batches. The overflow test inserts the last narrow and first wide offsets into a real hash table, retaining hundreds of valid packed rows for subsequent lookup, tail movement and reinsertion. The accounts-db library suite passed 794 tests. Two tests were ignored by default, including the separately executed native fixture.

## Repeat the comparison

Build the library test on each commit with the same Rust toolchain and native compiler flags. The original implementation is `d2d650a3af`. The candidate implementation is `e66c690f44`. The measurement used the repository release profile with debug assertions enabled for this package and `-Ctarget-cpu=x86-64-v2`.

```sh
cargo test --locked --release --config profile.release.package.solana-accounts-db.debug-assertions=true \
  -p solana-accounts-db --lib --no-run
```

Use the two resulting test executables and the same five native fixture files. Their SHA-256 digests, the measured executable digests and the 64 individual timing records are in [paired.json](paired.json). The raw locator inputs are external to this checkout. The harness accepts replacement native fixtures with the same record format. Reproducing the recorded timing sequence requires the original fixtures and host conditions.

```sh
taskset -c 20 python3 holosol/measurements/compact-row-width/paired.py \
  --wide /path/to/original-test --narrow /path/to/candidate-test \
  --fixtures /path/to/native-locators --output paired.json
```

The optional native locator diagnostic is `--accounts-db-verify-index`. The initial immutable smoke descriptor transposed the words in this flag name. The measured controls omitted the diagnostic.

Build the separate native ledger tool from commit `cfb8744d49`, which includes the resolved development-binaries lockfile.

```sh
cargo build --locked --release --manifest-path ledger-tool/Cargo.toml --bin agave-ledger-tool
```
