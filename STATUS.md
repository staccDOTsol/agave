# Holosol mainnet status

**29 November 2026 · 04:06 UTC**

Holosol is following and archiving Solana mainnet in Frankfurt. **Sealing saved 55% of archive disk on 4,096 blocks.** The smallest completed full restore used **8 physical cores and 64 GiB**. A cheaper production validator or historical RPC server is still unproven. The rental is still the 24-core, 512 GiB host.

## What got cheaper

| Measured workload | Result |
| --- | --- |
| Seal Holosol’s hot archive | **13.31 GB → 5.97 GB** on the same 4,096 blocks. Expansion reproduced all 12,288 original files byte for byte. |
| Store the same history as ordinary per-block records and manifests | On two 64-block samples, sealed Holosol volumes used **18.95% and 24.31% less disk** than ordinary files on zstd-compressed Btrfs. Before sealing, the repairable hot format used **1.98×** the ordinary record space on the first sample. |
| Keep seven days of history | **5.24 TB sealed** or **10.16 TB hot**, including a measured 1.138 TB starting set. These are traffic-based projections. Allow additional space for the OS, metadata, overlapping copies and free space. |

These savings come from storing repeated account values as deltas and compressing the sealed volumes. An operator realizes the retention saving when verified sealed volumes replace the hot copies. Capturing the archive also consumes CPU. On the same checkpoint and 959,969 transactions, capture increased replay through shutdown from **130.83 to 263.55 seconds** at 192 GiB. [Storage comparisons](holosol/README.md#what-the-archive-costs-on-mainnet) · [Disk estimates](holosol/README.md#disk-capacity-for-retained-history)

## How small a machine ran it?

| Archive-enabled workload | Measured result |
| --- | --- |
| 8 cores / 64 GiB, cold stock snapshots | Restored in **2 h 02 min 55 s**. Replayed **4,096 Banks / 1.805 million signed transactions** in **971.42 s**, against **880 s** on chain (**0.91×**). Through process exit it took **1,095.57 s**. All Bank witnesses and successor archive manifests matched. |
| 8 cores / 64 GiB, existing checkpoint | Replayed and archived the last **2,048 Banks in 326.44 s** through exit, against **441 s** on chain (**1.35×**). |
| 8 cores / 192 GiB, cold stock snapshots | Restored in **59 min 22 s** and replayed the first **2,048 Banks in 291.92 s** through exit, against **439 s** on chain (**1.50×**). |

These were CPU and RAM limits on the shared Frankfurt host, with zero swap. The 64 GiB cold run used **64 GiB of temporary NVMe index files**. Its startup archive occupied **356.68 GB of physical disk** for 491.82 GB of canonical records. The production node used a stock index and one archive writer. Its measured 15-minute window averaged **2.08 CPU cores** and **2,229 signed transactions/s**, with **151.89 GiB peak process RSS**. [Hardware trials](holosol/README.md#full-bank-hardware-trials) · [4,096-Bank timing](holosol/measurements/compact-file-rows/mainnet-cold64-4096-timeline.json)

## Mainnet and RPC

- **Stake and leadership.** Frankfurt reported healthy at finalized slot **475,216,763**. Local and public RPC reported **303.724481926 SOL effective**, zero vote credits and zero assigned leader slots in epochs **1100 and 1101**. The scan of 115 inventoried pools traced that stake to eight accounts in four pools. The vote account paid the **0.8 SOL** admission ticket for epoch 1101. The repetition-fee feature account was still absent on mainnet. [Validator identity](https://explorer.solana.com/address/EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv) · [Vote and delegation address](https://explorer.solana.com/address/MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9) · [Admission block](https://explorer.solana.com/block/475200000)
- **Historical reads.** On 32 matched transaction pairs, the native file reader took **169 ms median / 181 ms p95** with cold filesystem pages and **19 ms / 24 ms** immediately warm. The test used one core and a 24 MB/s archive-read limit. Sustained historical HTTP RPC throughput on a 64 GiB box remains unmeasured. [Reader measurements](holosol/measurements/native-wire-lookup/README.md#physical-lookup-on-private-btrfs-clones)
- **Running now.** The separate 8-core / 64 GiB historical RPC node restarted from trusted mainnet snapshots at **04:02 UTC**, with transaction history and one archive writer. A **4-core / 48 GiB** checkpoint replay has also started. Independent verification of the full startup archive’s latest account state is in progress. [RPC setup and results](holosol/README.md#archive-capture-and-historical-rpc) · [Measurement data and mainnet readbacks](holosol/measurements/mainnet-2026-11-28.json)
