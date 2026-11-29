# Holosol

This fork builds a Solana validator with a relational E8 archive and cumulative reference fees on outer program calls. The Holosol guide describes how client adoption can carry a consensus change, reproduces a fee calculation and explains what is live on mainnet. [Read the Holosol guide](holosol/README.md)

## Mainnet measurements

**Eight cores and 64 GiB replayed 2,048 mainnet Banks with the file-backed compact index and archive on.** The run processed **959,969 signed transactions in 326.44 s** through shutdown against **441 s** on chain, or **2,941 transactions/s** at **1.35× mainnet pace**. Archive publication kept pace in **all 16 consecutive 128-Bank intervals**. The tightest took **23.47 s** against **28 s** on chain.

| Mainnet starting state | Hard CPU / RAM limit | Startup | 2,048 successor Banks | Whole-run peak process RSS |
| --- | --- | ---: | ---: | ---: |
| Stock snapshots, capture all startup accounts | 8 cores / 192 GiB | 59 min 22 s to restored Bank | 291.92 s / 439 s on chain | 87.95 GiB |
| Native checkpoint, retain existing account base | **8 cores / 96 GiB** | **8 min 07 s** | **347.29 s / 441 s on chain** | **87.17 GiB** |
| Native checkpoint, file-backed compact rows and successor archive | **8 cores / 64 GiB** | **9 min 29 s** | **326.44 s / 441 s on chain** | **51.32 GiB** |

**Historical RPC on eight cores / 64 GiB is under test.** A separate nonvoting mainnet node began restoring slot **475,197,425** at **02:57 UTC on 29 November**, with transaction-history recording and one archive writer. A shared-host guard stopped this first attempt during extraction when the production validator lagged by 187 finalized slots. The live historical query rate remains unmeasured. It runs without secondary account indexes. [RPC trial configuration](holosol/README.md#archive-capture-and-historical-rpc)

**Archive reader.** With four original mainnet root packs cached, **2,944 signed-transaction lookups** took **21.11 ms median / 24.40 ms p95** on one core. Each new reader process verified the entire pack and peaked at **4.125 MiB RSS**. [Native file lookup measurements](holosol/measurements/native-wire-lookup/README.md)

**Optional RPC indexes.** Sharing keys reduced the measured heap across all three indexes by **18.0%** on 15,661 real accounts. The full-snapshot program-ID index alone now has a **101.44 GiB** lower bound before Bank memory or either token index. Anza recommends 16 cores / 32 threads and 512 GB RAM with all account indexes. [Index measurements and hardware guidance](holosol/README.md#ram-for-an-all-index-rpc)

**Eight cores / 64 GiB restored a full mainnet Bank from stock snapshots and captured all 1,243,902,790 startup account records.** The original Bank hash, last blockhash, capitalization, accounts lattice hash checksum and signature count all matched at slot **475,074,379**. Startup through the frozen Bank took **2 h 02 min 55 s**. During early replay, one Bank took **95.43 s** to follow its parent, compared with **0.103 s** on the 192 GiB run. The complete 4,096-successor replay is in progress. The archive’s independent state audit is pending. [Cold-start phase measurements](holosol/README.md#full-bank-hardware-trials)

All three offline runs used zero swap on the Frankfurt host. The stock restore archived **1.244 billion records**. The 96 GiB run rebuilt a resident index. At 64 GiB, Linux could reclaim file-backed rows from memory. Those rows used **64 GiB of additional temporary NVMe space** across 8,192 files. Both checkpoint runs reused the retained account base and archived every successor. Independent checks matched every Bank and archive manifest to the original history. Peak memory charged to the 64 GiB cgroup, including file cache, was **56.00 GiB**. The original snapshots, checkpoint AccountsDB, startup archive and first 2,048 archived successors together used **1.017 TB** before the native ledger, operating system and free space. The live validator runs on a 512 GiB host. [Hardware trials](holosol/README.md#full-bank-hardware-trials) · [Measured counters](holosol/measurements/mainnet-2026-11-28.json) · [Replay commands](holosol/geyser/README.md#recovering-archived-roots-from-a-retained-ledger) · [4,097 original Bank witnesses](holosol/measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz)

**Disk demand at 64 GiB.** Rebuilding the file-backed index averaged **934 MiB/s of reads** and **102 MiB/s of writes** on the primary NVMe, including **20,842 read operations/s**. Once replay began, the same device averaged **22 MiB/s of reads** and **49 MiB/s of writes** through shutdown. Across roughly two-second samples, the 95th percentile for simultaneous reads and writes was **58,499 IOPS during startup** and **40,004 IOPS during replay and shutdown**. [Disk measurements by phase](holosol/README.md#full-bank-hardware-trials)

**Live mainnet with the stock index and one compact archive writer · 2,229 signed transactions/s · 4.66 finalized blocks/s**

| Average CPU | Peak process RSS | Archive NVMe writes | Hot archive growth |
| ---: | ---: | ---: | ---: |
| **2.08 cores** | **151.89 GiB RSS** | **17.40 MB/s** | **1.30 TB/day** |

The Frankfurt validator archived all 4,190 blocks in a 15-minute window on 28 November 2026. Sampled lag peaked at one slot. CPU peaked at 3.11 cores over a 20-second interval. Validator UDP traffic averaged 84.24 Mb/s in and 18.69 Mb/s out. The stock-index process ran at the live tip. Its cgroup charged a median **350.36 GiB**, including **198.63 GiB of file cache** that Linux can reclaim under pressure. A longer capture of **16,384 finalized blocks** occupied **52.44 GB in 58 min 37 s**, equivalent to **1.29 TB/day** of hot history. [Workload, disk layout and measurement method](holosol/README.md#what-the-archive-costs-on-mainnet)

**What the archive adds.** The same 959,969 transactions took **130.83 s with capture off** and **263.55 s with capture on**. Capture added **132.73 s of elapsed time**, **185.97 CPU-seconds** (+78.2%) and **6.45 GB** of retained data. Both runs verified every Bank. The archive-on run sustained **1.67× mainnet pace**. [Matched CPU, RAM and disk results](holosol/README.md#full-bank-hardware-trials)

**Archive storage and read performance.** Against ordinary hashed files, writing compact repairable pages cost **1.19 extra writer-thread CPU-seconds per GiB** and **1.98× the physical disk space** on the same 64 blocks. Sealing **4,096 live blocks** reduced their physical storage by **55.1%** (**13.31 GB → 5.97 GB**). One logical CPU kept up at **2.31× mainnet pace**. Expansion reproduced **all 12,288 original files** byte for byte. The reader verified compact pages at **767 MiB/s on one logical CPU** with a warm file cache. [Storage comparisons](holosol/README.md#what-the-archive-costs-on-mainnet) · [One-day and seven-day disk estimates](holosol/README.md#disk-capacity-for-retained-history) · [Read benchmark](holosol/geyser/README.md#sealing-finalized-history)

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
