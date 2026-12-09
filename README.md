# Holosol

Read the artifacts before you decide who wrote them, or whether a model helped. The measurements, the flags, and the tests are in the tree.

This change is on current Agave master. It makes a validator holographic: a compact account index in RAM, account rows on disk, a local E8-LZ4 relational archive, and less redundant gossip. Same Solana mainnet rules. The Agave client id is not renamed. Defaults stay where they are: the accounts index stays unlimited unless you ask for `compact` or `compact-file`, and gossip stays as it is unless you pass `--gossip-low-bandwidth`.

The published runs below were taken with those paths on. Stake-gated reference fees and program blocking were not active in those runs, and they are not in this change. [Current mainnet status](STATUS.md) · [Read the Holosol guide](holosol/README.md)

## Mainnet voting

**Holosol earned 8,246,751 vote credits in Solana mainnet epoch 1101.** Two independent finalized RPC reads reported the same epoch-credit delta and last vote/root at slot **475,793,801** (30 November 2026, 14:21:49 UTC). This confirms counted consensus participation, not just admission, healthy RPC, or shadow voting. Holosol had no leader assignments in epoch 1101. At the 3 December follow-up (epoch 1104), the account was delinquent, out of the epoch voting set, and at rent reserve. [Voting receipt and limits](STATUS.md#counted-mainnet-voting) · [Raw RPC evidence](holosol/measurements/mainnet-voting-epoch-1101.json)

## Mainnet measurements

**Eight physical cores and 64 GiB ran a full mainnet snapshot restore with the compact index and archive enabled.** Startup took **2 h 02 min 55 s**. Replay then processed **1,805,198 signed transactions across 4,096 Banks in 971.42 s**, against **880 s on chain (0.91×)**. All 4,096 Bank witnesses and successor archive manifests matched. Starting from the retained checkpoint, the same hardware limits replayed the last 2,048 Banks at **1.35×** mainnet pace through shutdown.

![Elapsed replay time for all 4,096 Banks at 64 GiB, with an early stall and a faster second half](holosol/measurements/compact-file-rows/mainnet-cold64-replay.png)

| Mainnet starting state | Hard CPU / RAM limit | Startup | Replay through native process exit | Whole-run peak process RSS |
| --- | --- | ---: | ---: | ---: |
| Stock snapshots, full archive | 8 cores / 192 GiB | 59 min 22 s | 291.92 s / 439 s on chain (2,048 Banks) | 87.95 GiB |
| Stock snapshots, full archive | **8 cores / 64 GiB** | **2 h 02 min 55 s** | **1,095.57 s / 880 s on chain (4,096 Banks)** | **43.09 GiB** |
| Native checkpoint, resident compact index | 8 cores / 96 GiB | 8 min 07 s | 347.29 s / 441 s on chain (2,048 Banks) | 87.17 GiB |
| Native checkpoint, file-backed compact index | **8 cores / 64 GiB** | **9 min 29 s** | **326.44 s / 441 s on chain (2,048 Banks; `1.35×`)** | **51.32 GiB** |
| Native checkpoint, stock `--accounts-index-limit 25GB` | 8 cores / 64 GiB | 15 min 28 s | 390.44 s / 441 s on chain (2,048 Banks; `1.13×`) | 56.00 GiB cgroup peak (91.2 GB disk index) |
| Native checkpoint, stock `unlimited` RAM index | 8 cores / 64 GiB | stalled (0.24% / 75 min) | did not reach replay (`0` Banks frozen) | 60.68 GiB cgroup peak (`1.995M` high stalls) |
| Native checkpoint, file-backed compact index | **8 cores / 48 GiB** | **13 min 11 s** | **395.51 s / 441 s on chain (2,048 Banks; `1.12×`)** | **40.00 GiB cgroup peak** |
| Native checkpoint, file-backed compact index | **8 cores / 32 GiB (hard cap, baseline)** | **23 min 39 s** | **395.24 s / 441 s on chain (2,048 Banks; `1.12×`, `368.22 s` archive)** | **32.00 GiB cgroup peak (`21.75 GiB` anon)** |
| Native checkpoint, `compact-file` (`DenseU32Table` + in-RAM Geyser spool) | **8 cores / 24 GiB (hard cap)** | **16 min 37 s** | **292.56 s / 441 s on chain (2,048 Banks; `1.51×`, `264.86 s` archive `1.67×`)** | **24.00 GiB cgroup peak (`19.15 GiB` anon)** |
| Native checkpoint, `compact-file` (`DenseU32Table` + bounded caches + in-RAM spool) | **8 cores / 20 GiB (hard cap, `25.6×`)** | **18 min 46 s** | **315.10 s / 441 s on chain (2,048 Banks; `1.40×`, `285.59 s` archive `1.54×`)** | **20.00 GiB cgroup peak (`14.11 GiB` anon)** |
| Native checkpoint, `compact-file` (`DenseU32Table` + bounded caches + in-RAM spool) | **4 physical cores / 24 GiB (hard cap)** | **20 min 45 s** | **363.04 s / 441 s on chain (2,048 Banks; `1.22×`, `333.34 s` archive `1.32×`)** | **24.00 GiB cgroup peak (`13.82 GiB` anon)** |
| Native checkpoint, `compact-file` (`DenseU32Table` + bounded caches + in-RAM spool) | **2 physical cores / 24 GiB (hard cap)** | **28 min 58 s** | **388.48 s / 441 s on chain (2,048 Banks; `1.14×`, `351.83 s` archive `1.25×`)** | **24.00 GiB cgroup peak (`13.51 GiB` anon)** |
| Native checkpoint, `compact-file` (`DenseU32Table` + bounded caches + in-RAM spool) | 8 cores / 16 GiB (hard cap) | 19 min 04 s | replayed `312` Banks (`42 s`, `1.61×`) → cgroup OOM | `16.00 GiB` (`13.65 GiB` anon + `1.21 GiB` shmem) |
| Native checkpoint, file-backed compact index | **8 cores / 32 GiB (`24 GiB` soft)** | **26 min 59 s** | **457.06 s / 441 s (`424.25 s` archive `1.04×`, `0.96×` exit)** | **24.18 GiB cgroup peak** |
| Native checkpoint, file-backed compact index | 6 cores / 48 GiB | 22 min 18 s | 481.11 s / 441 s (`450.71 s` archive `0.98×`) | 40.00 GiB cgroup peak |
| Native checkpoint, file-backed compact index | 6 cores / 32 GiB (hard cap) | 24 min 58 s | 513.71 s / 441 s (`480.91 s` archive `0.92×`) | 32.00 GiB cgroup peak |
| Native checkpoint, file-backed compact index | **4 cores / 48 GiB** | **32 min 49 s** | **605.68 s / 441 s on chain (2,048 Banks; `0.73×`)** | **40.00 GiB cgroup peak** |

**Low-bandwidth gossip and physical NIC throughput.** Direct physical `bond0` wire measurements on the live Frankfurt node averaged **69.92 Mb/s RX (max 95.08 Mb/s)** and **21.65 Mb/s TX (max 32.98 Mb/s)** — over 10× below 1 Gbps (upstream `net-stats-validator` previously double-counted bonded slave NICs; fixed in [system_monitor_service.rs](core/src/system_monitor_service.rs)). In a paired 4-arm ABBA benchmark on live Solana mainnet gossip, `--gossip-low-bandwidth` cut steady-state upload from **15.73 → 1.67 Mb/s (-89.4%)**, outbound packet rate from **5,405 → 777 pkt/s (-85.6%)**, download from **14.45 → 10.47 Mb/s (-27.6%)**, and gossip CPU by **23.5%** while discovering **3,172.5 vs 3,171.5** mainnet nodes.

**Live + historical HTTP RPC PASSED on eight cores / 32 GiB hard RAM cap (`attempt-06`, zero swap, `--gossip-low-bandwidth`, archive ON) — `16×` RAM reduction live.** Running `compact-file` (`DenseU32Table`, bounded cache defaults, chunked `clean_accounts` / preemptible shrink), `--gossip-low-bandwidth`, `--full-rpc-api`, `--enable-rpc-transaction-history`, one compact E8-LZ4 archive writer (with in-RAM spooling), and zero secondary indexes, the follower cold-booted snapshot **475,532,917** (`1,247,416,463` startup rows), caught up **+32,269 live slots** to tip (`0` swap, `0` OOM), held **15 steady minutes at tip** (`+4,217` slots, `180/180` `health="ok"`, max lag **4 slots**, **`1.72` avg cores**, **`35.20 Mb/s` RX / `4.19 Mb/s` TX (`-81.4%` upload vs `attempt-04`!)**, **`18.75 GiB` steady peak anon**, `32.00 GiB` hard cap), and served **2,759 / 2,759 (`100.0%`) live & historical HTTP RPC requests across 2, 8, and 16 QPS** (`0` errors, **1.65 GB** served, max lag **5 slots**, **`1.99` avg cores** at 16 QPS, **`18.91 GiB` peak anon**): at 16 QPS (`1,920` requests), `getSlot` **0.26 ms p50 / 0.52 ms p95**, `getAccountInfo` **0.31 ms / 0.64 ms**, `getTransaction` **1.63 ms / 10.10 ms**, and full `getBlock` **53.43 ms / 152.85 ms**. Canonical coverage verified **37,864 / 37,864** rooted archive packs (`0` missing, `0` unexpected) plus **3-way SHA-256 signed-wire equality** (`local HTTP RPC == public mainnet RPC == E8 disk archive`). Prior baseline on **8 cores / 64 GiB** (`attempt-04`, stock gossip) likewise passed **2,760 / 2,760 (`100.0%`)** at **2.40** steady cores, **53.64 / 22.58 Mb/s** RX/TX, and **48,385 / 48,385** canonical roots. [RPC trial configuration & latency tables](holosol/README.md#archive-capture-and-historical-rpc)

**Archive reader.** On 32 matched pairs, a single core returned verified signed transactions at **169 ms median / 181 ms p95** from cold Btrfs files under a 24 MB/s read cap and **19 ms / 24 ms** immediately warm. A larger cache-resident sample of **2,944 lookups** measured **21 ms / 24 ms**. [Native file lookup measurements](holosol/measurements/native-wire-lookup/README.md)

**Optional RPC indexes.** Sharing keys reduced the measured heap across all three indexes by **18.0%** on 15,661 real accounts. Full-state scanning of all **1,238,132,109** live accounts at slot **475,074,379** counted **618,719,376** legacy SPL Token and **142,836,558** Token-2022 accounts (**761,555,934** combined), setting an occupied-field lower bound of **226.30 GiB** across all three unfiltered secondary indexes with shared keys (down from **349.74 GiB** stock) before hash-table slack, Bank memory or cache. Anza recommends 16 cores / 32 threads and 512 GB RAM with all account indexes. [Index measurements and hardware guidance](holosol/README.md#ram-for-an-all-index-rpc)

All offline runs used zero swap on a shared 24-core, 512 GiB machine in Frankfurt. Both stock restores captured **1,243,902,790 startup account records**. The 64 GiB cold run reached **56.00 GiB** of cgroup memory including file cache and allocated **64 GiB of temporary NVMe index files**. Independent reconstruction of the original 491.82 GB startup archive verified all **1,243,902,790** records against Bank **475,074,379**’s exact capitalization (**638,346,287.289073014 SOL**) and `AccountsLtHash` checksum (`GhXrKomRZuar7oYSS9rEDbmPLBGkwRyayhWJLoBTjMi6`). [Cold-run time and memory counters](holosol/measurements/compact-file-rows/mainnet-cold64-4096-timeline.json)

The original snapshots, checkpoint AccountsDB, startup archive and first 2,048 archived successors together used **1.017 TB** before the native ledger, operating system and free space. The original Frankfurt live-validator measurement used a 512 GiB host. [Hardware trials](holosol/README.md#full-bank-hardware-trials) · [Measured counters](holosol/measurements/mainnet-2026-11-28.json) · [Replay commands](holosol/geyser/README.md#recovering-archived-roots-from-a-retained-ledger) · [4,097 original Bank witnesses](holosol/measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz)

**Checkpoint disk demand at 64 GiB.** Rebuilding the file-backed index averaged **934 MiB/s of reads** and **102 MiB/s of writes** on the primary NVMe, including **20,842 read operations/s**. Once replay began, the same device averaged **22 MiB/s of reads** and **49 MiB/s of writes** through shutdown. Across roughly two-second samples, the 95th percentile for simultaneous reads and writes was **58,499 IOPS during startup** and **40,004 IOPS during replay and shutdown**. [Disk measurements by phase](holosol/README.md#full-bank-hardware-trials)

**Live mainnet with the stock index and one compact archive writer · 2,229 signed transactions/s · 4.66 finalized blocks/s**

| Average CPU | Peak process RSS | Archive NVMe writes | Hot archive growth |
| ---: | ---: | ---: | ---: |
| **2.08 cores** | **151.89 GiB RSS** | **17.40 MB/s** | **1.30 TB/day** |

The Frankfurt validator archived all 4,190 blocks in a 15-minute window on 28 November 2026. Sampled lag peaked at one slot. CPU peaked at 3.11 cores over a 20-second interval. Validator UDP traffic averaged 84.24 Mb/s in and 18.69 Mb/s out. The stock-index process ran at the live tip. Its cgroup charged a median **350.36 GiB**, including **198.63 GiB of file cache** that Linux can reclaim under pressure. A longer capture of **16,384 finalized blocks** occupied **52.44 GB in 58 min 37 s**, equivalent to **1.29 TB/day** of hot history. [Workload, disk layout and measurement method](holosol/README.md#what-the-archive-costs-on-mainnet)

**What the archive adds.** The same 959,969 transactions took **130.83 s with capture off** and **263.55 s with capture on**. Capture added **132.73 s of elapsed time**, **185.97 CPU-seconds** (+78.2%) and **6.45 GB** of retained data. Both runs verified every Bank. The archive-on run sustained **1.67× mainnet pace**. [Matched CPU, RAM and disk results](holosol/README.md#full-bank-hardware-trials)

**Sealed history uses less disk.** On two matched 64-block samples, the sealed volumes took **18.95% and 24.31% less physical space** than ordinary per-block files with the same records and manifests on zstd-compressed Btrfs. Against Holosol’s own hot format, sealing **4,096 live blocks** saved **55.1%** (**13.31 GB → 5.97 GB**). Hot capture itself used **1.98×** the disk of ordinary per-block records on the first sample. One logical CPU kept up at **2.31× mainnet pace**. Expansion reproduced **all 12,288 original files** byte for byte. The reader verified compact pages at **767 MiB/s on one logical CPU** with a warm file cache. [Storage comparisons](holosol/README.md#what-the-archive-costs-on-mainnet) · [One-day and seven-day disk estimates](holosol/README.md#disk-capacity-for-retained-history) · [Read benchmark](holosol/geyser/README.md#sealing-finalized-history)

On the Frankfurt CPU, the complete archive reader verified four mainnet root packs (**28.22 MB**) from memory at **1,085 MiB/s**, up from **808 MiB/s**, with **25.5% less reader CPU**. The new encoder used **18.0% less CPU** for compact pages on those roots. These 16 paired rounds measure archive processing with the full Bank replay running on separate cores. [Native Linux and Apple measurements](holosol/geyser/README.md#sealing-finalized-history)

The mainnet-beta validator identity is `EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv`. Its vote account is `MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9`. The vote account has a registered BLS key and was created with 0% staking-reward commission. [Validator identity](https://explorer.solana.com/address/EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv) · [Vote account and delegation target](https://explorer.solana.com/address/MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9)

<p align="center">
  <a href="https://anza.xyz">
    <img alt="Anza" src="https://i.postimg.cc/VkKTnMM9/agave-logo-talc-1.png" width="250" />
  </a>
</p>

[![Agave validator](https://img.shields.io/crates/v/agave-validator.svg)](https://crates.io/crates/agave-validator)
[![Agave documentation](https://docs.rs/agave-validator/badge.svg)](https://docs.rs/agave-validator)
[![Build status](https://badge.buildkite.com/b2b925facfdbb575573084bb4b7e1f1ce7f395239672941bf7.svg?branch=master)](https://buildkite.com/anza/agave-secondary)
[![Release status](https://github.com/anza-xyz/agave/actions/workflows/release.yml/badge.svg)](https://github.com/anza-xyz/agave/actions/workflows/release.yml)
[![codecov](https://codecov.io/gh/anza-xyz/agave/branch/master/graph/badge.svg)](https://codecov.io/gh/anza-xyz/agave)

# Building

## **1. Install rustc, cargo and rustfmt.**

```bash
$ curl https://sh.rustup.rs -sSf | sh
$ source $HOME/.cargo/env
$ rustup component add rustfmt
```

The `rust-toolchain.toml` file pins a specific rust version and ensures that
cargo commands run with that version. Note that cargo will automatically install
the correct version if it is not already installed.

On Linux systems you may need to install libssl-dev, pkg-config, zlib1g-dev, protobuf etc.

On Ubuntu:
```bash
$ sudo apt-get update
$ sudo apt-get install libssl-dev libudev-dev pkg-config zlib1g-dev llvm clang cmake make libprotobuf-dev protobuf-compiler libclang-dev
```

On Fedora:
```bash
$ sudo dnf install openssl-devel systemd-devel pkg-config zlib-devel llvm clang cmake make protobuf-devel protobuf-compiler perl-core clang-devel
```

## **2. Download the source code.**

```bash
git clone --branch main https://github.com/staccDOTsol/agave.git
cd agave
```

## **3. Build the Holosol client and archive plugin.**

```bash
cargo build --locked --release --bin agave-validator
cargo build --locked --release --manifest-path holosol/Cargo.toml
cargo build --locked --release --manifest-path holosol/geyser/Cargo.toml
```

The validator, launcher and Geyser plugin build in their respective release directories. The Holosol guide shows how to start the validator with archive capture. [Launch instructions](holosol/README.md#run-it-from-the-repository-root)

## **4. Grant capabilities for XDP (Linux-only).**

XDP transmit is enabled on Linux by default and requires extra capabilities. After building, grant them to the validator binary:

```bash
$ sudo setcap 'cap_net_admin,cap_net_raw+eip' <path-to-agave-validator-binary>
```

For XDP zero-copy mode (`--xdp-zero-copy`), additional capabilities are needed:

```bash
$ sudo setcap 'cap_net_admin,cap_net_raw,cap_bpf,cap_perfmon+eip' <path-to-agave-validator-binary>
```

# Testing

**Run the test suite:**

```bash
$ ./cargo nextest run --profile ci  --cargo-profile ci --config-file .config/nextest.toml
```

### Starting a local testnet

Start your own testnet locally, instructions are in the [online docs](https://docs.anza.xyz/clusters/benchmark).

### Accessing the remote development cluster

* `devnet` - stable public cluster for development accessible via
devnet.solana.com. Runs 24/7. Learn more about the [public clusters](https://docs.anza.xyz/clusters)

# Benchmarking

First, install the nightly build of rustc. `cargo bench` requires the use of the
unstable features only available in the nightly build.

```bash
$ rustup install nightly
```

Run the benchmarks:

```bash
$ cargo +nightly bench
```

# Release Process

The release process for this project is described [here](RELEASE.md).

# Code coverage

To generate code coverage statistics:

```bash
$ scripts/coverage.sh
$ open target/cov/lcov-local/index.html
```

Why coverage? While most see coverage as a code quality metric, we see it primarily as a developer
productivity metric. When a developer makes a change to the codebase, presumably it's a *solution* to
some problem.  Our unit-test suite is how we encode the set of *problems* the codebase solves. Running
the test suite should indicate that your change didn't *infringe* on anyone else's solutions. Adding a
test *protects* your solution from future changes. Say you don't understand why a line of code exists,
try deleting it and running the unit-tests. The nearest test failure should tell you what problem
was solved by that code. If no test fails, go ahead and submit a Pull Request that asks, "what
problem is solved by this code?" On the other hand, if a test does fail and you can think of a
better way to solve the same problem, a Pull Request with your solution would most certainly be
welcome! Likewise, if rewriting a test can better communicate what code it's protecting, please
send us that patch!
