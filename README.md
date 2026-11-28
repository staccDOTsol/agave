# Holosol

This fork builds a Solana validator with a relational E8 archive and cumulative reference fees on outer program calls. The Holosol guide describes how client adoption can carry a consensus change, reproduces a fee calculation and explains what is live on mainnet. [Read the Holosol guide](holosol/README.md)

## Mainnet measurements

**4,190 finalized blocks in 15 minutes** · 2,006,260 signed transactions · one archive writer

| Average validator CPU | Peak validator RSS | Hot archive growth |
| ---: | ---: | ---: |
| **2.08 cores** | **151.89 GiB** | **1.30 TB/day** |

On 28 November 2026 the Frankfurt validator followed slots 475,100,508–475,104,697 with the stock in-memory accounts index and the compact E8 archive enabled. Its largest sampled archive lag was one slot. Disk growth projects the 13.56 GB of compressed file extents written during that window. Startup and leader duties have separate resource demands. [Live measurement method and hardware](holosol/README.md#what-the-archive-costs-on-mainnet)

**Sealed history used 57–59% less disk** in two 64-root comparisons when each account was encoded relative to its previous value. Both sides used the same records, grouping, page codec and filesystem. [Matched storage measurements](holosol/geyser/README.md#sealing-finalized-history)

**Full-bank startup took 72 min 45 s** with the stock index and original E8 archive. The startup pack holds 1.24 billion account records in 400.71 GB on disk. The compact-index sizing run uses mainnet snapshot 475,062,579 and captures its startup accounts. Its first 10,586 rooted successors took 37 min 38 s on mainnet. The minimum RAM and CPU for compact-index replay are still under measurement. [Run data and mainnet timing references](holosol/measurements/mainnet-2026-11-28.json)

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
$ git clone https://github.com/anza-xyz/agave.git
$ cd agave
```

## **3. Build.**

```bash
$ ./cargo build
```

> [!NOTE]
> Note that this builds a debug version that is **not suitable for running a testnet or mainnet validator**. Please read [the install guide](https://docs.anza.xyz/cli/install#build-from-source) for instructions to build a release version for test and production uses.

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
