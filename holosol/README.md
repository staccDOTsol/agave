# Holosol

Give a byte two coordinates. One says what it contains. The other says how it differs from its neighbour. Lose the first and the neighbour can help recover it. Holosol uses that idea to store observations from a Solana validator. It uses another kind of relation to price execution. Two different payers who call the same program in one slot share a place in that program’s call sequence.

This repository contains an Agave validator fork, a Geyser plugin, a standalone RPC reader and an sBPF beneficiary registry. Agave supplies networking, signature verification, execution, block production and consensus. The fork adds a reloadable leader filter and a feature-gated Bank accounting rule. The plugin and reader expose the relational representation. Validators can preserve Solana's signed transaction format throughout. The public feature, registry and network stake addresses were all absent from mainnet-beta at finalized slot **475,042,503** on 28 November 2026. This fork’s native Solana CLI also reported an inactive feature and `featureActivationAllowed: false` in a read-only mainnet check that day.

## Mainnet operator identity

| Role | Mainnet public address |
| --- | --- |
| Validator node and authorized voter | [`EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv`](https://explorer.solana.com/address/EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv) |
| Vote account and stake delegation target | [`MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9`](https://explorer.solana.com/address/MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9) |

The vote account was created on mainnet in slot 475,057,564 with 0% staking-reward commission. Its BLS registration finalized in slot 475,057,668. Stake accounts delegate through the Stake Program to the vote address. Mainnet admission and stake-weighted leader scheduling determine when the validator can produce a block. [Anza vote account guide](https://docs.anza.xyz/operations/guides/vote-accounts) · [Fork and source](https://github.com/staccDOTsol/agave/tree/main)

**Epoch 1100, 29 November at 03:07 UTC.** Mainnet reported **303.724481926 SOL effective** on Holosol. A fresh scan of the 115 inventoried pools found the matching delegation across eight stake accounts from four pools. Finalized block **475,200,000** charged the vote account a **0.800000000 SOL validator admission ticket** for epoch **1101**. The post-debit balance was **0.019761200 SOL**, exactly the rent reserve. The public RPC and the Frankfurt validator both reported no leader slots for this identity in epochs **1100 and 1101**. At finalized slot **475,200,262**, the vote account had zero vote credits. [Finalized boundary block](https://explorer.solana.com/block/475200000) · [Vote, schedule and pool receipts](measurements/mainnet-2026-11-28.json)

**Epoch 1101, 30 November: Holosol earned 8,246,751 mainnet vote credits.** Two finalized public RPCs independently returned the same credit delta and the same last vote/root, slot **475,793,801** (14:21:49 UTC). Holosol had zero scheduled leader slots. In the 3 December epoch-1104 check, the account was delinquent, no longer in the epoch voting set, and at rent reserve. The historical credit record establishes real voting, not the host or network path, continuous uptime, or concurrent RPC/archive. [Status and evidence](../STATUS.md#counted-mainnet-voting) · [Raw RPC evidence](measurements/mainnet-voting-epoch-1101.json)

Under mainnet's Alpenglow rules, operators can distinguish catch-up, admission, counted voting and leadership. Matching an independent finalized slot with healthy RPC shows that the node has caught up. At an epoch boundary the Bank selects vote accounts with a registered BLS key, positive effective stake and enough available lamports to cover the ticket above rent. It burns the ticket from the selected vote account for the following epoch. A leader slot then depends on the stake-weighted schedule. For example, stake first becoming effective at the start of epoch 1101 can enter the snapshot for epoch 1102. Even a funded, admitted validator can receive zero slots in a given schedule. [Admission filter](../vote/src/vote_account.rs) · [Epoch transition](../runtime/src/bank.rs) · [Validator Admission Ticket](https://solana.com/upgrades/bls-pubkey-vat)

At **00:53 UTC on 29 November**, the live Holosol node reported healthy RPC at finalized slot **475,162,537**. Mainnet reported **0 activated SOL** on its vote account in epoch **1099**, zero vote credits and no leader assignment for that epoch. The live measurements below cover following and archiving the chain. [Dated RPC readings](measurements/mainnet-2026-11-28.json)

At **02:03 UTC**, eight native stake accounts from four pools held **303.724481926 SOL delegated to Holosol**. All eight recorded activation epoch **1099**. Public mainnet RPC confirmed their balances at finalized slot **475,182,168** and still reported **0 effective SOL** and no leader assignment for the vote account in that epoch. The scan checked the current validator lists of 115 previously inventoried SPL, Sanctum single-validator and Sanctum multi-validator pools. [Stake addresses and finalized readings](measurements/mainnet-2026-11-28.json) · [Mainnet vote account](https://explorer.solana.com/address/MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9)

### First mainnet archive

On 28 November 2026, Holosol restored the mainnet bank at slot **475,056,179** on a 24-core Threadripper PRO 7965WX with 512 GB ECC memory and local NVMe storage. Geyser wrote **1,243,311,224 startup account records**. The raw record stream was 491,681,315,744 bytes. The resulting E8 file had a logical length of 2,121,335,989,920 bytes before filesystem compression. The base manifest records the bank’s blockhash, which matched finalized public RPC. [Snapshot block](https://explorer.solana.com/block/475056179)

The next slot, **475,056,180**, was produced by `HEL1USMZKAL2odpNBj2oCjffnFGaYwmbGmyewGv1e2TU`. Holosol replayed it and archived 1,410 changed accounts and 383 signed transactions. The archive reader recovered all 383 wires in ledger order. Every byte matched the independently fetched finalized block, including the signatures. The wires totaled 506,219 bytes. [Finalized block](https://explorer.solana.com/block/475056180) · [Archive reader](geyser/src/bin/holosol-geyser-read.rs)

To reproduce the wire check, request `getBlock(475056180)` at finalized commitment with base64 encoding, full transaction details and `maxSupportedTransactionVersion: 1`. Decode each transaction in array order, prefix its bytes with its four-byte little-endian length, and feed the resulting stream to SHA-256. Both the public block and the retained pack yielded `edbe6c3d186abf725f3783caaf56e99577e459764c39645244e4ce00e7729b43`. [Solana getBlock reference](https://solana.com/docs/rpc/http/getblock)

During catch-up, replay outran the original collector's 512-bank memory limit. A comparison against the ledger's canonical roots found 6,041 missing archive packs in the first collector's 21,757-root audit. The first missing root was 475,059,134 and the last was 475,073,164. Queries that reconstruct an account across this interval can miss a write or deletion. The validator continued replaying mainnet throughout.

The replacement collector spills pending indexes to disk and retains rooted banks until their transaction and block callbacks arrive. It took over on the running validator at slot 475,077,937. At 20:34 UTC the highest archive manifest matched the public finalized tip at slot 475,089,690. A separate range check found a pack for all 11,742 canonical roots through 475,089,682. A historical repair needs an earlier bank, the original ledger data and a replay whose resulting banks match the original finalized hashes. A transaction list alone cannot establish all changed account bytes. [Geyser format and durability](geyser/README.md)

Frankfurt switched to a single compact archive writer at **21:12 UTC**. The old and new writers observed the same validator during the handover. Both covered all 664 canonical roots from 475,099,648 through 475,100,311. The first 64 produced byte-identical root manifests and decoded to the same 85,258 changed accounts and 19,515 signed transactions. The previous writer was then unloaded. At that point the validator, compact archive and independent finalized tip all reported slot 475,100,320. Transaction 146 of slot 475,099,711 also matched the public transaction when read directly from a sealed volume. [Sample mainnet transaction](https://explorer.solana.com/tx/2DRp5orPgxUVkjogv5eDopjqrH65SVhF1pZiRp3mdfHNkg7XRPrn8mfbVfoDrga14RruJxgGnLzytTT7WnSJiyZB)

An earlier native restart left one additional missing root, **475,095,603**, before the compact writer was introduced. The original collector had published through 475,095,602 and the restarted one first published 475,095,604 with 475,095,603 as its parent. The node retained the native ledger segment and bank hash witnesses needed to check a replay of that slot. The historical gap remains open until its recovered records pass verification.

### What the archive costs on mainnet

The Frankfurt host has a 24-core AMD Threadripper PRO 7965WX and 512 GiB of installed RAM. With the stock in-memory index and original E8 archive enabled, its first successful restore loaded the full snapshot at slot 474,987,563 and the incremental at 475,056,179. The frozen bank appeared **72 min 45 s** after the snapshot load started. Native metrics attributed 98.69 s to unpacking the full snapshot, 2.46 s to unpacking the incremental and 4,262.69 s to rebuilding the bank. The startup archive contains 1,243,311,224 callbacks, including older versions. Its 491.68 GB of records became a 2.12 TB E8 file occupying **400.71 GB of physical Btrfs extents**. The hot archive rate below measures subsequent finalized history. [Node measurements and timing endpoints](measurements/mainnet-2026-11-28.json)

On 28 November 2026 the Frankfurt validator archived **4,190 finalized mainnet blocks in 15 minutes** with compact E8, including 2,006,260 signed transactions and 6,437,147 changed-account records. Both windows cover replay at the live tip and include Geyser in the validator’s CPU usage. The independent historical replay was idle. Cold restore, catch-up and local leader duties require separate measurements.

| Live measurement | Original E8 | Compact E8 |
| --- | ---: | ---: |
| UTC window | 20:40:28–20:55:28 | 21:12:58–21:27:58 |
| First and last sampled block | 475,091,400–475,095,593 | 475,100,508–475,104,697 |
| Finalized blocks archived | 4,190 | 4,190 |
| Average CPU cores | 1.90 | 2.08 |
| Median validator RSS | 152.32 GiB | 151.09 GiB |
| Largest sampled archive lag behind the local finalized slot | 2 slots | 1 slot |
| Physical archive file extents | 16,309,199,771 bytes | 13,563,462,673 bytes |
| Daily archive growth at the observed rate | 1.566 TB | 1.302 TB |

Each window passed all 46 health checks. The compact interval peaked at **151.89 GiB RSS** and **3.11 CPU cores** averaged over its busiest 20-second sample. Native validator UDP traffic averaged 84.24 Mb/s inbound and 18.69 Mb/s outbound. During the handover both writers captured the **same 664 roots** with 920,135 changed-account records and 213,816 signed transactions. Those files occupied 2,462,586,879 bytes with original E8 and 1,895,679,999 bytes with compact E8, a **23.02% reduction** on identical records.

For each interval, `getBlocks` at finalized commitment identified the produced slots. `compsize -b` measured each slot’s observation manifest, archive manifest and referenced pack on Btrfs. The compact window added 12,570 such files. The whole mount grew by 15.69 GB while those files occupied 13.56 GB. With **4.87 TB free**, the compact file rate projects **3.74 days** of additional history at that traffic level. Filesystem metadata, other data sharing the mount and changes in transaction and account traffic affect the available retention time.

A longer mainnet sample covered **16,384 consecutive finalized blocks** from slot 475,100,508 through 475,116,903. It contained **6,883,332 signed transactions** and **24,861,808 changed-account records**. The hot packs and manifests occupied **52.44 GB** in 3,517 seconds of chain time, equivalent to **1.29 TB/day** or **9.02 TB/week** at that traffic level. Each quarter comprised 4,096 blocks. Their projected daily rates ranged from **1.21 to 1.37 TB**. The measurements use the public chain timestamps at each boundary and a single Btrfs extent count across all 49,152 files. [Block ranges and measured bytes](measurements/mainnet-2026-11-28.json)

The first 4,096 blocks of that longer sample provide a matched hot-versus-sealed storage test. They carried **1,975,295 signed transactions** and **6,302,409 changed-account records** over 880 seconds of mainnet time. On the same Btrfs filesystem, the compact hot archive occupied **13.31 GB**. The 64 sealed volumes occupied **5.97 GB**, a **55.13% reduction**. Keeping only their sealed representation would add **0.586 TB/day** at this sample’s traffic level. The test retained the live files.

Two independent **64-block** samples also compare the sealed format with ordinary per-block account and signed transaction files on the same Btrfs filesystem using zstd level 1. Both representations include their manifests. At slots **475,089,180–243**, sealing used **63.65 MB** against **78.53 MB** for ordinary files (**18.95% less**). At **475,099,648–711**, it used **74.21 MB** against **98.04 MB** (**24.31% less**). The sealed volumes store deltas against earlier account values, then encode the result in repairable pages. Each expanded to every original file byte for byte. [Matched layout controls](measurements/mainnet-2026-11-28.json) · [Effect of account deltas](geyser/README.md#sealing-finalized-history)

Restricted to one logical CPU, the compactor read and verified the hot packs, wrote and synced all 64 volumes, and validated them in **381.69 seconds**. It used **152.51 CPU-seconds**, equivalent to **0.17 core** averaged over the original 880 seconds of chain time. This run used the existing Linux file cache, a 2 GiB memory cap and zero swap. A separate expansion and SHA-256 comparison took **598.69 seconds** and matched all **12,288 original files** byte for byte. [Per-volume timing and extent counts](measurements/mainnet-2026-11-28.json) · [Sealing and expansion commands](geyser/README.md#sealing-finalized-history)

At 21:41 UTC the dedicated live AccountsDB filesystem used **532.70 GB**, the native ledger occupied **58.59 GB**, and one retained stock full snapshot plus two incrementals occupied **127.74 GB**. These figures total **719.04 GB** before the separate Holosol startup pack, subsequent history, operating system and free space for maintenance. [On-disk measurements](measurements/mainnet-2026-11-28.json)

The live Agave accounts index held **1,238,257,603 entries** entirely in memory. Its internal estimator reported **125.35 GiB**. This is part of the running validator’s memory footprint. Changing the archive encoding can reduce NVMe traffic and archive retention cost while the index still sets much of the machine’s RAM requirement. A lower hardware tier needs a successful full restore, sustained catch-up, timely voting and block production on that tier. [Agave accounts index](../accounts-db/src/accounts_index) · [Operator hardware baseline](https://docs.anza.xyz/operations/requirements)

The compact client restored the full snapshot at 474,987,563 and incremental at **475,074,379** under an eight-core, 192 GiB cgroup on the same host. From native launch to the frozen Bank took **59 min 22 s**. Its Bank hash, last blockhash, signature count, capitalization and AccountsLtHash checksum matched the original frozen Bank. The full snapshot unpacked in 20 min 57 s and the incremental in 4.7 s. During extraction, raising the isolated job’s NVMe limits increased observed write throughput from 268 MB/s to 1.35 GB/s. Building the index and delivering startup notifications took **38 min 4 s**. A separate reader then decoded every one of the **1,243,902,790 records** from the **795.74 GB** startup file, verified the pack hash, and matched the native storage scan’s count.

After storage scanning, the compact index reported **1,241,500,992 occupied rows** and **79,137,535,232 allocated bytes** (**73.70 GiB**, **63.74 bytes per entry**). Each row and its table offset contain at least 56 populated bytes on this 64-bit build. At that entry count those fields alone require **64.75 GiB** before hash-table capacity, other Bank state and the operating system. Peak sampled anonymous memory through Bank freeze was **79.92 GiB**. The cgroup included reclaimable file cache, reached the 160 GiB soft limit and used zero swap. The smaller hardware trials test complete replay and archive throughput. [Native locator layout](../accounts-db/src/account_info.rs) · [Index growth, NVMe calibration and original Bank witness](measurements/mainnet-2026-11-28.json)

The restored Bank replayed **2,048 successors**, including **845,229 signed transactions**, through slot **475,076,427**. All native Bank hashes, last blockhashes, signature counts, capitalization and AccountsLtHash checksums matched the original freeze records. Every successor pack passed complete decoding and digest verification. Each manifest matched the corresponding original byte for byte and linked to its independently witnessed parent. The original chain advanced through those blocks in **439 seconds**. Holosol took **291.92 seconds** from replay start through Geyser writes, fastboot checkpoint creation, shutdown and the post-return timing stamp. This is **7.02 blocks/s** and **2,895 signed transactions/s**. The replay and shutdown phase averaged **1.52 CPU cores**. The full run peaked at **87.95 GiB process RSS**, with zero swap and zero OOMs. The cgroup reached **160.00 GiB** including file cache. These counters come from one offline job sharing a 24-core host with the live validator.

A kernel file-notification observer saw all 2,048 archive manifests. From Bank freeze to manifest visibility, the median was **27.7 ms**, the 95th percentile **40.0 ms** and the 99th percentile **57.2 ms**. Ten blocks exceeded one second. The maximum was **10.55 s**. Each of the four longest waits included a two-second sample at the benchmark’s **48 MiB/s** write ceiling on the secondary NVMe. The 292-second replay includes these waits. [Per-root latency and device counters](measurements/mainnet-2026-11-28.json)

Storage from the completed replay breaks down as follows. The host used eight 64 GiB DDR5 ECC DIMMs configured at 5,200 MT/s. The eight benchmark cores spanned two 32 MiB L3 cache domains.

| Files retained | Filesystem space |
| --- | ---: |
| Native checkpoint AccountsDB | 522.94 GB |
| Full startup archive pack with 491.82 GB of decoded account records | 360.66 GB |
| Hot archives for all 2,048 successors, including both manifests per block | 6.09 GB |
| Compressed stock full and incremental inputs | 127.12 GB |
| **Subtotal** | **1.017 TB** |

The startup pack’s application-visible file length was 795.74 GB. Btrfs extent accounting measured the three output rows. The stock inputs use allocated file blocks on the OS mirror. The subtotal counts space at the filesystem level, before mirror replication, and excludes the ledger, OS, filesystem metadata and free working space. Longer hot and sealed retention adds storage at the rates measured above. [Replay disk and machine measurements](measurements/mainnet-2026-11-28.json)

#### Disk capacity for retained history

One stock snapshot pair, the checkpoint AccountsDB, the startup pack, 64 GiB of file-backed index rows and the observed 58.59 GB native ledger add up to **1.138 TB**. This combines measurements from separate runs. At the observed traffic rates, the retained data would occupy the following amounts.

| Archive history retained | All roots kept as hot packs | Roots kept as sealed volumes |
| --- | ---: | ---: |
| One day plus the 1.138 TB starting set | **2.43 TB** | **1.72 TB** |
| Seven days plus the same starting set | **10.16 TB** | **5.24 TB** |

The hot projection uses 16,384 observed blocks. The sealed projection uses 4,096 observed blocks and assumes each sealed volume replaces its hot inputs after verification. A machine also needs room for the OS, filesystem metadata, rotating snapshots, the hot and sealed files that coexist during sealing, and free space. Disk mirroring consumes additional physical capacity. [Measured extents and retention rates](measurements/mainnet-2026-11-28.json)

### Archive capture and historical RPC

**The smallest completed stock-snapshot restore used eight cores and 64 GiB.** It captured the complete startup stream and replayed 4,096 Banks at 0.91× the recorded mainnet pace. A separate checkpoint run on the same limits replayed 2,048 Banks at 1.35× through shutdown. Both captured the final value of each changed account and every signed transaction in their successor Banks. The initial snapshot supplies account state at its slot. Answering earlier historical queries requires an earlier source.

The Frankfurt node served basic private RPC on 29 November at 02:22 UTC. `getHealth` returned `ok` and `getSlot` returned finalized slot 475,187,648. `getBlock`, `getFirstAvailableBlock` and `minimumLedgerSlot` returned method-not-found. The full API, transaction-history recording and optional account secondary indexes were disabled. The measured replay and archive throughput therefore establishes no minimum for an RPC node under client query load. [Running flags and RPC responses](measurements/mainnet-2026-11-28.json)

A separate nonvoting mainnet node started at **02:38 UTC on 29 November** with **eight physical cores, 64 GiB RAM and zero swap**. It has its own ledger and archive, the file-backed primary index, and a loopback full RPC API with transaction-history recording enabled. It has no optional secondary indexes or external history backend. At **02:57:44 UTC**, the native validator began restoring full snapshot 475,187,621 and incremental 475,197,425. The **126.71 GB** compressed local full matched the slot and snapshot hash advertised by a known peer. Copying it to the private node took **643.68 s**. A known peer supplied the **159.16 MB** incremental. At **03:40 UTC**, the shared-host guard stopped the follower after production lagged an independent finalized reference by **49, 114 and 187 slots** in consecutive samples. The follower had rebuilt snapshot storage for **381,554 slots**. It had served zero measured historical queries. Production subsequently caught up. Sustained live RPC capacity at this limit remains open. [Launch and sampled counters](measurements/mainnet-2026-11-28.json)

On the second attempt, native extraction began at **04:02:26 UTC**. The validator reused the verified local full snapshot at 475,187,621, fetched a **336.93 MB** incremental at **475,215,633** from a trusted peer, opened loopback RPC at **05:34 UTC** (`0.12–0.43 ms` basic responses), published its **1,244,719,145**-record startup archive base pack (`491.74 GB` raw) at **05:37 UTC**, and replayed through slot **475,238,072** before an Ubuntu `unattended-upgrades` / `needrestart` `libc6` update restarted host services at **06:36 UTC** (`needrestart` auto-restarts are now disabled on the host).

An uncontested third attempt (`attempt-03`, `09:42–14:23 UTC`) downloaded and restored full snapshot **475,315,661** (`1,241,291,342` startup rows), opened loopback RPC (`127.0.0.1:8999`) at **12:04 UTC**, and replayed **50,170 live mainnet slots** (`475,315,661 → 475,365,831`) in **2 h 19 min** (**`6.00 slots/s`**, closing lag from `35,805 → 24,778` slots) at **56.00 GiB** peak cgroup RAM, `0` swap, `0` OOMs, `0` CPU throttling, **3.13** avg CPU cores, **45.73 Mb/s** median RX and **21.88 Mb/s** median TX. Production’s 119 GiB full-snapshot rotation at **14:23 UTC** briefly dipped `/dev/md0` free space to `28.2 GiB` (`< 30 GiB` OS-mirror guard), cleanly stopping the follower before tip. Independent verification confirmed **8,824 / 8,824** canonical rooted packs (`475,315,662 → 475,324,489`, **2,345,940** signed transactions, **11,543,528** changed accounts, `0` missing, `0` unexpected, 3 SHA-256 public signed-wire witnesses), and `holosol-geyser-read verify` passed byte-for-byte across both the **728 GiB (`352.27 GB` Btrfs)** startup base pack and all **8,824** rooted successor packs (`24.09 GB` Btrfs; digest `e045efc1c3326e8e967280af7ea01902540b36a31c1012363f61291c3b61fc24`). [Attempt-03 evidence and full archive verification](measurements/mainnet-2026-11-28.json)

**Fourth attempt (`attempt-04`, `15:38–18:27 UTC`) — FULL LIVE + HISTORICAL HTTP RPC QUALIFICATION PASSED.** Using fresh local snapshots (`475,387,677` full + `475,410,477` incremental) and a `768 MiB/s` NVMe bandwidth cap on `/dev/nvme2n1`, the same **8-core / 64 GiB** (`56 GiB` soft, `0` swap, `compact-file`, `--full-rpc-api`, `--enable-rpc-transaction-history`, compact E8-LZ4 archive ON, zero secondary indexes) node opened loopback RPC in **60 min**, caught up to mainnet tip, held **30 steady minutes at tip** (`17:52:20–18:22:24 UTC`, **+8,400 slots**, `117/117` `health="ok"`, max lag **3 slots**, **2.40** avg cores, **53.64 Mb/s** RX / **22.58 Mb/s** TX, **56.00 GiB** peak, `0` swap, `0` OOM, `0` CPU throttling), and then served **2,760 / 2,760 (`100.0%`) live and historical HTTP RPC requests** across three stepped load phases while advancing **1,338 live mainnet slots** at **max 4 slots lag** (`median 2 slots`, `19/19` `health="ok"`):

| Load phase (all `100.0%` success, `0` errors, `0` unissued) | Achieved QPS | HTTP payload served | Overall p50 / p95 / p99 | Avg CPU cores | Peak cgroup / anon RAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| `2 QPS` (`1` worker, `60 s`, `120` reqs) | `2.00` | `102.3 MB` | `1.88 / 93.71 / 114.81 ms` | `2.43` | `56.00 / 25.14 GiB` |
| `8 QPS` (`4` workers, `90 s`, `720` reqs) | `8.00` | `618.7 MB` | `1.82 / 102.76 / 157.96 ms` | `2.26` | `56.00 / 25.08 GiB` |
| **`16 QPS` (`8` workers, `120 s`, `1,920` reqs)** | **`16.00`** | **`1,640.1 MB`** | **`1.75 / 94.96 / 157.95 ms`** | **`2.25`** | **`56.00 / 24.92 GiB`** |

Per-method latencies during the **`16 QPS`** phase (`1,920` requests, `100.0%` success, `384` explicit v1 wire reads):
- `getSlot` (`288/288`): **0.24 ms p50** / **0.54 ms p95** / **2.69 ms p99**
- `getAccountInfo` (`480/480`): **0.31 ms p50** / **1.06 ms p95** / **3.57 ms p99**
- `getTransaction` (`576/576`, `192` v1): **1.97 ms p50** / **5.45 ms p95** / **16.13 ms p99**
- `getBlock` (`576/576`, `192` v1, `1,636.3 MB` full blocks): **64.01 ms p50** / **144.16 ms p95** / **194.85 ms p99**

Canonical coverage confirmed **48,385 / 48,385** rooted archive packs (`475,410,477 → 475,458,882`, **0 missing, 0 unexpected**), 3 public signed-wire witnesses (`475,410,478`, `475,434,678`, `475,458,882`) matched SHA-256 bit-for-bit, and post-timing verification (`state: "verified"`) proved **3-way byte-exact signed wire equality** across local HTTP `getBlock`/`getTransaction`, independent public mainnet RPC, and the canonical E8 archive on disk. [Attempt-04 live HTTP RPC qualification receipts](measurements/mainnet-2026-11-28.json)

**Sixth attempt (`attempt-06`, `22:52 UTC Nov 29 – 01:06 UTC Nov 30`) — FULL LIVE MAINNET + 16 QPS HTTP RPC + `--gossip-low-bandwidth` PASSED ON 8 CORES / 32 GiB HARD RAM CAP (`0` SWAP).** An initial `32 GiB` live trial (`attempt-05`) hit cgroup OOM during catch-up (`28.40 GiB` anon at `1,536` catch-up roots) because single-threaded `AccountsBackgroundService` blocked `3m 54s` inside post-startup `clean_accounts()` and `68.4 s` inside `shrink_candidate_slots()`, starving `flush_accounts_cache()` while `11.05 GiB` piled up in `accounts_cache`. Chunking compact-file `clean_accounts()` (`COMPACT_FILE_CLEAN_MAX_KEYS = 200_000` per pass) and yielding `shrink_candidate_slots()` whenever `should_aggressively_flush_cache()` triggers eliminated the OOM completely (`opt4`, commit `f9364c2c09`).

With `opt4`, `DenseU32Table`, bounded `compact-file` caches, in-RAM Geyser spooling, and `--gossip-low-bandwidth`, `attempt-06` cold-booted full snapshot **475,387,677** (`119 GiB`) + incremental **475,532,917** (`549 MiB`), published its **1,247,416,463**-record startup base pack (`492.49 GB` raw), caught up **+32,269 live mainnet slots** to tip in **113.7 min** (`27.42 GiB` peak catch-up anon, `32.00 GiB` hard cap, `0` swap, `0` OOM), held **15 steady minutes at tip** (`901.8 s`, `475,565,186 → 475,569,403`, **+4,217 slots**, `180/180` `health="ok"`, median lag **2** / max lag **4 slots**, **`1.72` avg cores** [`-28.3%` vs `attempt-04`], **`18.75 GiB` steady peak anon** [`-6.17 GiB` vs `attempt-04`], **`35.20 Mb/s` RX** [`-34.4%`] / **`4.19 Mb/s` TX** [`-81.4%` vs `attempt-04`!]), and served **2,759 / 2,759 (`100.0%`) live and historical HTTP RPC requests** across 2, 8, and 16 QPS (`59/59` `health="ok"`, median lag **2** / max lag **5 slots**, `0` errors, `0` swap, `0` OOM):

| `32 GiB` hard-cap load phase (`100.0%` success, `0` errors) | Achieved QPS | HTTP payload served | Overall p50 / p95 / p99 | Avg CPU cores | Peak cgroup / anon RAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| `2 QPS` (`1` worker, `60 s`, `119/119` reqs) | `1.98` | `65.6 MB` | `2.65 / 213.26 / 341.77 ms` | `2.23` | `32.00 / 18.56 GiB` |
| `8 QPS` (`4` workers, `90 s`, `720/720` reqs) | `8.00` | `432.9 MB` | `1.76 / 135.23 / 233.00 ms` | `2.15` | `32.00 / 18.86 GiB` |
| **`16 QPS` (`8` workers, `120 s`, `1,920/1,920` reqs)** | **`16.00`** | **`1,147.4 MB`** | **`1.43 / 103.24 / 167.57 ms`** | **`1.99`** | **`32.00 / 18.91 GiB`** |

Per-method latencies during the **`32 GiB / 16 QPS`** phase (`1,920` requests, `100.0%` success, `384` explicit v1 wire reads):
- `getSlot` (`288/288`): **0.26 ms p50** / **0.52 ms p95** / **1.12 ms p99**
- `getAccountInfo` (`480/480`): **0.31 ms p50** / **0.64 ms p95** / **1.27 ms p99**
- `getTransaction` (`576/576`, `192` v1): **1.63 ms p50** / **10.10 ms p95** / **14.67 ms p99**
- `getBlock` (`576/576`, `192` v1, `1,144.6 MB` full blocks): **53.43 ms p50** / **152.85 ms p95** / **208.84 ms p99**

Canonical coverage confirmed **37,864 / 37,864** rooted archive packs (`475,532,918 → 475,570,785`, **0 missing, 0 unexpected**), 3 public archive signed-wire witnesses (`475,542,388`, `475,551,854`, `475,561,320`) matched SHA-256 bit-for-bit, and post-timing verification proved **3-way byte-exact signed wire equality** (`local HTTP RPC == public mainnet RPC == canonical E8 disk archive` via `holosol-geyser-read`) across all `770` transactions in slot **475,563,089** (`be_u64` SHA-256 `8446cedd9b8ae24dc24fb153c7543e8270b13c7f62515f11b28168e16c975fe1`) and all `308` transactions in slot **475,568,955** (`a4eda0b1bd7c6cc3953f19f836a842e46127f860511f468b5b7b040da0ff33c1`), including explicit version-1 `getTransaction` witnesses. [Attempt-06 32 GiB live RPC & low-bandwidth receipts](measurements/mainnet-2026-11-28.json)

During this RPC node’s snapshot extraction, the NVMe write limit materially affected startup. Across 32 roughly eight-second samples, increasing the limit from **128 to 768 MiB/s** raised median actual writes from **127.98 to 767.82 MiB/s** and median storage slots rebuilt per second from **65.5 to 511.5**. The test applied successively higher limits as extraction advanced. Slot contents varied, and the offline job shared the devices. At **03:13 UTC** the controller restored the **128 MiB/s** limit when indexing on the concurrent cold restore slowed during a table resize. The two overlapping events prevent attribution of the slowdown. [All five limits and individual samples](measurements/mainnet-2026-11-28.json)

Holosol’s reader can verify a pack, retrieve its signed transaction at a given slot and index, or reconstruct an account from its base and successive deltas. Agave’s historical JSON-RPC methods read the native ledger and can fetch older blocks from a configured Bigtable backend. An operator sizing historical RPC needs to specify its earliest required slot, enabled indexes and query rate. For an ordinary RPC node Anza recommends at least **16 cores / 32 threads**, **512 GB RAM with all account indexes**, separate high-endurance NVMe drives of **at least 1 TB each** for accounts and ledger, and **500 GB or more** for snapshots. Retained history is additional. [Archive reader](geyser/README.md) · [Agave RPC hardware](https://docs.anza.xyz/operations/requirements) · [Agave historical storage](https://docs.anza.xyz/operations/setup-an-rpc-node#solana-bigtable)

Four original mainnet packs from slots **475,089,180–183** reproduced every signed byte of all **1,472 transactions**, in the order returned by finalized public `getBlock`. This included **607 version-1 transactions** and **232 failed transactions** across the four blocks. Their signed wires totaled **1.45 MB**. The four full base64 JSON responses totaled **8.33 MB** with rewards omitted. Those responses included nonempty execution logs for 1,459 transactions, inner instructions for 327 and return data for 141. The Holosol transaction record stores its index and signed wire. The historical RPC server also needs execution metadata from its ledger or backend. [Field counts and per-block digests](measurements/mainnet-2026-11-28.json) · [Archive transaction record](geyser/src/archive.rs)

Looking up a signed transaction in those four cache-resident E8 root packs took **21.11 ms median and 24.40 ms p95** over 2,944 independent native CLI calls. The reader verified the complete root pack on every call, used **4.125 MiB** peak process RSS and returned the exact original signed bytes each time. The in-memory input files were staged before timing. A complete historical RPC node also runs the Bank, records metadata and serves HTTP. [Reader latency, workload and individual measurements](measurements/native-wire-lookup/README.md)

The Agave version in this fork removed six HTTP scan methods on 25 November 2026. With all three secondary indexes enabled, a private full-RPC validator returned JSON-RPC error `-32601` for `getProgramAccounts`, `getLargestAccounts`, `getSupply`, `getTokenLargestAccounts`, `getTokenAccountsByOwner` and `getTokenAccountsByDelegate`. On the same fixture, all 12 expected account, token balance and token supply reads succeeded, including legacy SPL Token and Token-2022. The four methods in the historical load test work without secondary account indexes. [Agave upstream change](https://github.com/anza-xyz/agave/pull/17068) · [Native RPC method results](measurements/mainnet-2026-11-28.json)

An independent sort of all **1,243,902,790 startup records** found **1,241,500,992 distinct account keys** at slot 475,074,379. **2,079,668 keys** had more than one version. There were **2,401,798 superseded records**, matching the native index generator. The ordinal bitmap identifies the latest record for each key, including zero-lamport records. Its 1,241,500,992 set bits were counted again after decompression. [Compressed ordinal bitmap](measurements/mainnet-latest-account-ordinals-475074379.bitmap.zst) · [Ordering, pack identity and digests](measurements/mainnet-2026-11-28.json)

#### RAM for an all-index RPC

The original Linux release used in the mainnet trials has a **156.77 GiB lower bound** for the unfiltered `program-id` secondary index on the measured snapshot. Each account occupies a 72-byte reverse-map entry containing its key, lock and vector header, a 32-byte owner in that vector, and its own 32-byte key in the forward membership set. The snapshot had 1,241,500,992 distinct keys. Subtracting all 3,754,418 zero-lamport records leaves at least **1,237,746,574** positive-balance accounts. Multiplying by **136 bytes** gives **168,333,534,064 bytes** before spare buckets, allocator overhead, Bank state, the primary index or either token secondary index.

The native program index inserted 15,661 real startup accounts owned by 406 programs in a separate component test. Across five fresh maps, the median increase in requested heap was **3,933,176 bytes**. That small slice validates the storage layout and illustrates hash-table overhead. The full-state bound above uses the occupied fields directly. Under the tested zero-swap policy, **64 GiB and 128 GiB cannot hold the original unfiltered all-index configuration** on this snapshot. The historical RPC trial runs with secondary indexes disabled. [Native index implementation](../accounts-db/src/accounts_index/secondary.rs) · [Counts, allocator measurements and calculation](measurements/mainnet-2026-11-28.json)

Using the native SPL Token and Token-2022 parsers on those same 15,661 records, 8,210 accounts entered the mint and owner indexes. The fixture measured the following live heap increases above empty maps. It included every account in the program-ID index.

| Enabled secondary indexes | Distinct index keys in sample | Median added heap |
| --- | ---: | ---: |
| Program ID | 406 | 3,920,760 bytes |
| Token mint | 5,239 | 3,143,188 bytes |
| Token owner | 7,790 | 4,210,684 bytes |
| All three together | 13,435 | 11,274,632 bytes |

Holosol now shares each forward index key across its reverse memberships. The measured reverse entry occupies **56 bytes**, including its account key. The forward set stores another **32 bytes** per indexed account. At 1,237,746,574 accounts, those fields alone occupy **101.44 GiB**, a lower bound before spare capacity, shared key objects, the Bank, the primary index and either token index.

Across **18 single-worker rounds** on the same 15,661 accounts, median requested heap for all three indexes fell from **11,274,632 to 9,242,232 bytes**. Construction consumed **12.85 ms → 11.08 ms** of CPU. In **24 four-worker rounds**, median wall times for construction, four repeated updates and removal went from **13.43 / 18.33 / 10.10 ms** to **13.13 / 14.78 / 9.51 ms**. The owner-only configuration took longer to build with four workers, **4.92 ms → 5.26 ms**. These timings cover in-process updates. The native AccountsDB suite passed 797 tests. A separately built validator with all three revised indexes returned the same 12 account, balance and supply results as the original executable in an isolated local genesis. [All rounds and variants](measurements/mainnet-rpc-index-comparison-15661.csv.gz) · [Implementation](../accounts-db/src/accounts_index/secondary.rs) · [Method and allocation bounds](measurements/mainnet-2026-11-28.json)

The sample came from the start of a real snapshot pack. A subsequent full-state scan over all **1,243,902,790** startup records at slot **475,074,379** (using `spl-generic-token 2.0.1` over the **1,238,132,109** live accounts verified by the independent latest-state audit) counted **618,719,376** legacy SPL Token accounts and **142,836,558** Token-2022 accounts (**761,555,934** combined, **61.51%** of live accounts) entering both `spl-token-mint` and `spl-token-owner`. Combining `program-id`, `spl-token-mint` and `spl-token-owner` gives a raw occupied-field lower bound of **226.30 GiB** with Holosol’s 88-byte shared-key layout, down from **349.74 GiB** stock (**123.44 GiB** saved before hash-table slack, Bank state or cache). Independently reconstructing the same 491.82 GB startup pack also reproduced slot **475,074,379**’s exact capitalization (**638,346,287.289073014 SOL**) and `AccountsLtHash` checksum (`GhXrKomRZuar7oYSS9rEDbmPLBGkwRyayhWJLoBTjMi6`). [Full-state audit and token membership census](measurements/mainnet-2026-11-28.json)


### Full-bank hardware trials

| Starting state | Index and archive | CPU / hard RAM cap | Result |
| --- | --- | --- | --- |
| Stock full and incremental snapshots at 475,074,379 | Resident compact index, full account base and successor archive | 8 cores / 192 GiB | **Verified.** Restored in 59 min 22 s. Replayed 2,048 successors in 292 s against 439 s on chain. |
| Same stock snapshots at 475,074,379 | File-backed compact index, full account base and successor archive | **8 cores / 64 GiB** | **Verified (0.91×).** Restored in **2 h 02 min 55 s**. Replayed 4,096 successors in **971.42 s** against **880 s** on chain. Total through process exit was **1,095.57 s**. |
| Native checkpoint at 475,076,427 | Resident compact index, successor archive | 8 cores / 192 GiB | **Verified.** Index rebuild and startup took 21 min 53 s. Replayed 959,969 signed transactions in **263.55 s** against 441 s on chain. |
| Same native checkpoint | Resident compact index, archive off | 8 cores / 192 GiB | **Verified.** Index rebuild and startup took 21 min 52 s. The same 959,969 signed transactions took **130.83 s** through shutdown. |
| Native checkpoint at 475,076,427 | Resident compact index, successor archive | **8 cores / 96 GiB** | **Verified.** Rebuilt in 8 min 07 s. Replayed and archived the same 959,969 signed transactions in **347.29 s**, against 441 s on chain. |
| Same native checkpoint | File-backed compact rows, successor archive | **8 cores / 64 GiB** | **Verified (`1.35×`).** Started in 9 min 29 s. Archived the same 959,969 signed transactions in **326.44 s**, against 441 s on chain. |
| Same native checkpoint | Stock Agave `--accounts-index-limit 25GB`, successor archive | 8 cores / 64 GiB | **Verified (`1.13×`).** Started in 15 min 28 s. Published in **384.80 s** and exited in **390.44 s** (`64 s` slower than `compact-file` at 64 GiB; **91.23 GB** logical / **58.32 GB** compressed index across 8,194 files, **717 GB** NVMe reads, **66.38M** major faults). |
| Same native checkpoint | Stock Agave `unlimited` RAM index, successor archive | 8 cores / 64 GiB | **Stalled in index build.** Pinned 75 min at **60.68 GiB** (`60.48 GiB` anon, **1.995M** `memory.high` stalls, **97.7%** full memory PSI, **99.4%** kernel CPU), completing only **1,002 / 419,522 slots (0.24%)** with **0** Banks frozen. |
| Same native checkpoint | File-backed compact rows, successor archive | **8 cores / 48 GiB** | **Verified (`1.12×`).** Started in 13 min 11 s. Published all 2,048 archive roots in **367.41 s** and exited in **395.51 s**, against 441 s on chain (**40.00 GiB** peak cgroup RAM, zero swap, 1.36 avg replay cores). |
| Same native checkpoint | File-backed compact rows (baseline), successor archive | **8 cores / 32 GiB (hard cap)** | **Verified (`1.12×`).** Started in 23 min 39 s. Published all 2,048 archive roots in **368.22 s** (`1.20×`) and exited in **395.24 s**, against 441 s on chain (**32.00 GiB** peak cgroup RAM, **21.75 GiB** peak anon, zero swap, zero OOMs, zero CPU throttling). |
| Same native checkpoint | `compact-file` + `DenseU32Table` + in-RAM Geyser spool + batched dir sync | **8 cores / 24 GiB (hard cap)** | **Verified (`1.51×` exit / `1.67×` archive).** Started in **16 min 37 s**. Published all 2,048 archive roots in **264.86 s** and exited in **292.56 s**, against 441 s on chain (**24.00 GiB** peak, **19.15 GiB** peak anon, **7.000 GiB** exact index tables, `1.42` avg replay cores, zero swap, zero OOMs, zero CPU throttling). |
| Same native checkpoint | `compact-file` + `DenseU32Table` + bounded caches + in-RAM spool | **8 cores / 20 GiB (hard cap, `25.6×`)** | **Verified (`1.40×` exit / `1.54×` archive).** Started in **18 min 46 s**. Published all 2,048 archive roots in **285.59 s** and exited in **315.10 s**, against 441 s on chain (**20.00 GiB** peak, **14.11 GiB** peak anon, `1.37` avg replay cores, zero swap, zero OOMs, zero CPU throttling). |
| Same native checkpoint | `compact-file` + `DenseU32Table` + bounded caches + in-RAM spool | **4 physical cores / 24 GiB (hard cap)** | **Verified (`1.22×` exit / `1.32×` archive).** Started in **20 min 45 s**. Published all 2,048 archive roots in **333.34 s** and exited in **363.04 s**, against 441 s on chain (**24.00 GiB** peak, **13.82 GiB** peak anon, `1.11` avg replay cores, zero swap, zero OOMs, zero CPU throttling). |
| Same native checkpoint | `compact-file` + `DenseU32Table` + bounded caches + in-RAM spool | **2 physical cores / 24 GiB (hard cap)** | **Verified (`1.14×` exit / `1.25×` archive).** Started in **28 min 58 s**. Published all 2,048 archive roots in **351.83 s** and exited in **388.48 s**, against 441 s on chain (**24.00 GiB** peak, **13.51 GiB** peak anon, **`1.03` avg replay cores**, zero swap, zero OOMs). |
| Same native checkpoint | `compact-file` + `DenseU32Table` + bounded caches + in-RAM spool | 8 cores / 16 GiB (hard cap) | **Bracketed (cgroup OOM in replay).** Bootstrapped all **1.239B** accounts (`7.77 GiB` anon) and replayed **312** mainnet blocks (`42 s`, `1.61×`) before OOM at **13.65 GiB** anon + **1.21 GiB** `shmem-rss` + **0.85 GiB** slab (`0` swap). |
| Same native checkpoint | File-backed compact rows, successor archive | **8 cores / 32 GiB (`24 GiB` soft)** | **Verified (`1.04×` archive / `0.96×` exit).** Started in 26 min 59 s. Published all 2,048 archive roots in **424.25 s** and exited in **457.06 s** at **24.18 GiB** peak total cgroup RAM (**200,151** `memory.high` stalls, zero swap, zero OOMs). |
| Same native checkpoint | File-backed compact rows, successor archive | 6 cores / 48 GiB | **Verified (`0.98×` archive / `0.92×` exit).** Started in 22 min 18 s. Published in **450.71 s** and exited in **481.11 s** (**40.00 GiB** peak cgroup RAM, zero swap, zero CPU throttling). |
| Same native checkpoint | File-backed compact rows, successor archive | 6 cores / 32 GiB (hard cap) | **Verified (`0.92×` archive / `0.86×` exit).** Started in 24 min 58 s. Published in **480.91 s** and exited in **513.71 s** (**32.00 GiB** peak cgroup RAM, zero swap, zero CPU throttling). |
| Same native checkpoint | File-backed compact rows, successor archive | **4 cores / 48 GiB** | **Verified (`0.73×`).** Started in 32 min 49 s. Published all 2,048 archive roots in **578.40 s** and exited in **605.68 s**, against 441 s on chain (**40.00 GiB** peak cgroup RAM, zero swap, 0.96 avg replay cores, zero CPU throttling, **1.58M** replay major faults under the 40 GiB soft cap). |

### Live network bandwidth and low-bandwidth gossip

Direct physical NIC measurements on `bond0` (10-minute 2-second window, 273 samples, low-stake Turbine leaf with **0** retransmitted shreds) averaged **69.92 Mb/s RX** (p95 **86.02 Mb/s**, max **95.08 Mb/s**) and **21.65 Mb/s TX** (p95 **27.28 Mb/s**, max **32.98 Mb/s**) — over 10× below 1 Gbps. Upstream `net-stats-validator` previously summed both `bond0` and its two physical slave interfaces (`enp70s0f0`, `enp70s0f1`), reporting 2× wire bytes; [system_monitor_service.rs](../core/src/system_monitor_service.rs) now excludes interfaces with `/sys/class/net/<iface>/master`.

On the same 10-minute mainnet window, gossip accounted for **4.73M outbound packets** (~88% of all TX packets) and **4.06M inbound packets** (**3.22M** duplicate push messages) because unstaked and low-stake nodes relay all cluster `ContactInfo` and `SnapshotHashes` updates at `CRDS_GOSSIP_PUSH_FANOUT = 9`. Passing `--gossip-low-bandwidth` to `agave-validator` (or `solana-gossip spy`) restricts push and pull responses to the node’s own CRDS entries while keeping ping/pong, pull discovery and self-announcement intact, and tightens duplicate push pruning to **4 upserts / 1 ingress peer**. In a paired 4-arm ABBA benchmark on live Solana mainnet gossip (`120 s` per arm, `IPAccounting=yes`, `stock` → `lowbw` → `lowbw` → `stock`), steady-state (60–120 s) means moved as follows:

| Mainnet gossip metric (paired ABBA means, 60–120 s steady state) | Stock gossip | `--gossip-low-bandwidth` | Change |
| --- | ---: | ---: | ---: |
| Visible mainnet nodes discovered | 3,171.5 | 3,172.5 | +0.03% |
| Outbound upload bandwidth (TX) | 15.73 Mb/s | **1.67 Mb/s** | **-89.4%** |
| Full 125 s upload volume | 216.16 MB | **18.44 MB** | **-91.5%** |
| Outbound packet rate (TX pps) | 5,405/s | **777/s** | **-85.6%** |
| Inbound download bandwidth (RX) | 14.45 Mb/s | **10.47 Mb/s** | **-27.6%** |
| Inbound packet rate (RX pps) | 3,835/s | **2,966/s** | **-22.7%** |
| Steady-state CPU | 20.87% | **15.97%** | **-23.5%** |

[ABBA arm receipts and physical NIC counters](measurements/mainnet-2026-11-28.json) · [Low-bandwidth gossip implementation](../gossip/src/cluster_info.rs)

The native 64 GiB run restored Bank **475,074,379 at 03:40:52 UTC**, **2 h 02 min 55 s** after the process start sample. Index construction took **6,094.61 s**. Its Bank hash, last blockhash, signature count, capitalization and accounts lattice hash checksum all matched the original witness. Its base manifest contains all **1,243,902,790 records** and **491,822,859,019 canonical bytes**. The pack hash differs from the 192 GiB run. Concurrent startup callbacks can arrive in a different order. The two packs require independent latest-state comparisons. [Original Bank witnesses](measurements/mainnet-bank-witness-475074379-475078475.jsonl.gz) · [Restored Bank and manifest](measurements/mainnet-2026-11-28.json)

Over the next **4,096 Banks**, all five freeze fields and all 4,096 successor archive manifests matched the original history through slot **475,078,475**. The first 2,048 Banks froze in **626.76 s** against 439 s on chain. The second 2,048 froze in **344.61 s** against 441 s. All successor manifests were published after **971.40 s**, native ledger processing finished after **971.42 s**, and process exit occurred after **1,095.57 s**. The job peaked at **43.09 GiB process RSS** and **56.00 GiB cgroup memory**, with zero swap, hard-limit hits or OOMs. The monitor counted up to **514,918 open file descriptors**. Independent full archive decoding and latest-account-state reconstruction have separate verification results. [4,097 native freeze timestamps](measurements/compact-file-rows/mainnet-cold64-frozen-banks.csv.gz) · [Public chain times, native timing and memory](measurements/compact-file-rows/mainnet-cold64-4096-timeline.json)

Early successor replay exposed an I/O stall. Bank **475,074,625** froze **95.43 s** after its parent at 64 GiB. The same two Bank hashes were **0.103 s** apart in the 192 GiB cold run. In the **98.18 s** of kernel samples surrounding the 64 GiB interval, the job incurred **1,498,871 major page faults** and spent **50.66 CPU-seconds** across its threads. A concurrent AccountsDB cleanup scanned **3,463,309 keys** in **116.90 s**. The operating system reported no hard-memory-limit hits or CPU throttling in the sampled interval. [Matched Bank timings and resource counters](measurements/mainnet-2026-11-28.json)

The 64 GiB cold restore scanned all **506,103 storage slots** and indexed **1,241,500,992 distinct accounts**. At **03:38:57 UTC** it published a **788.54 GB** encoded startup pack. At publication, approximately **27.97 GiB** of that file remained resident, and all 256 pages sampled in its newest 16 GiB were resident. Ten probes each sampled 2,048 pages across the file without reading data. The encoded length precedes filesystem compression. [Full cache samples](measurements/compact-file-rows/cold64-full-base-cache.json) · [Native counters](measurements/mainnet-2026-11-28.json)

| Startup archive written | Estimated archive in cache | All file cache charged to the job | Process file RSS |
| ---: | ---: | ---: | ---: |
| 41.99 GiB | 41.99 GiB | 52.73 GiB | — |
| 67.06 GiB | 46.86 GiB | 52.65 GiB | 4.69 GiB |
| 99.02 GiB | 44.53 GiB | 51.91 GiB | 6.28 GiB |
| 193.25 GiB | 40.20 GiB | 50.32 GiB | 9.09 GiB |
| 323.01 GiB | 37.06 GiB | 47.54 GiB | 9.18 GiB |
| 404.60 GiB | 33.19 GiB | 47.46 GiB | 12.21 GiB |
| 512.74 GiB | 30.29 GiB | 47.30 GiB | 15.90 GiB |
| 640.32 GiB | 31.27 GiB | 42.08 GiB | 10.41 GiB |
| 720.06 GiB | 29.53 GiB | 41.83 GiB | 11.26 GiB |
| 734.39 GiB | 27.97 GiB | 41.96 GiB | 12.00 GiB |

The **eight-core, 64 GiB cold trial** started with an empty AccountsDB on local NVMe. The full and incremental stock inputs passed SHA-256 verification. Linux found zero resident pages across all **31,034,978** checked pages of those two files immediately before launch. With complete startup capture enabled, the native process unpacked the full snapshot in **1,242.2 s** and the incremental in **13.5 s**. During 1,240.1 measured seconds of full extraction, secondary-device writes reached at least 95% of their 48 MiB/s limit for **894.2 s**. Reads from the snapshot mirror reached 95% of their 320 MiB/s limit for **309.9 s**. At **01:58:56 UTC on 29 November**, extraction had finished and Agave moved on to constructing the index and archiving the startup accounts. [Cold extraction timings and I/O counters](measurements/mainnet-2026-11-28.json)

Each checkpoint trial opens its own writable copy of the same retained state. For the first run, Linux reported **zero resident pages among 3,072 sampled**, spread evenly across the three account file formats. A checkpoint avoids unpacking the network snapshots. Agave still rebuilds its account index from the retained files. The archive-on/off pair uses the same 959,969 signed transactions, CPU placement, storage limits and RAM cap. A hardware tier passes when the native Banks and archives verify and replay through shutdown fits within the observed chain time. [Per-trial limits and counters](measurements/mainnet-2026-11-28.json)

The 192 GiB archive-on checkpoint run averaged **3,642 signed transactions/s**, **7.77 finalized blocks/s** and **1.60 CPU cores** during replay through native shutdown. Peak process RSS was **88.35 GiB** over the complete run. The cgroup peaked at **126.09 GiB**, including file cache, with zero swap. The 2,048 archived roots occupied **6.45 GB** of Btrfs data extents. All archive manifests and decoded packs matched the original workload through Bank 475,078,475. The longest observed freeze-to-manifest delay was **416 ms**. [Verified run, limits and independent witness](measurements/mainnet-2026-11-28.json)

| Same 2,048 checkpoint successors | Archive off | Archive on |
| --- | ---: | ---: |
| Replay through process exit | 130.83 s | 263.55 s |
| Signed transactions/s | 7,338 | 3,642 |
| CPU used during replay and shutdown | 237.82 CPU-s | 423.78 CPU-s |
| Whole-run peak process RSS | 92.20 GiB | 88.35 GiB |
| Whole-run peak cgroup, including file cache | 111.59 GiB | 126.09 GiB |
| New archive file extents | 0 GB | 6.45 GB |

Archive capture added **132.73 seconds** of wall time and **185.97 CPU-seconds** for the same rooted history. The primary NVMe received an additional **7.95 GB** of writes during replay. The archive-on run still finished **177.45 seconds** inside the chain’s 441-second window. Hardware counters recorded **2.84 trillion retired instructions** over 261.23 seconds with capture on and **1.77 trillion** over 128.60 seconds with it off. The counters cover complete two-second samples within each replay. These are single observations for each condition. The peak RSS and total memory charged to the cgroup moved in opposite directions. [Matched trial evidence](measurements/mainnet-2026-11-28.json)

During a **301.70-second** interval of checkpoint index reconstruction, the job read **121.48 GB** from the primary NVMe at **383.99 MiB/s** under a **384 MiB/s** read cap. It added **956,000 compact entries/s** on average while using **0.77 CPU core**. The physical drive reported **8.38% busy time**. The original matched archive pair used that read cap throughout. [Cgroup, device and hardware-counter samples](measurements/mainnet-2026-11-28.json)

A separate eight-core checkpoint rebuild sampled three primary NVMe read caps. Raising the cap let the native index scan reach **952 storage slots/s** and **2.86 million index entries/s**. At that rate the replay job used **4.30 cores** and the live validator advanced 85 finalized slots in 18 seconds. Each window covered a different part of the index. Full startup time also includes work outside these windows.

| Primary read cap | Timed window | Measured primary reads | Storage slots scanned/s | Average CPU cores | Physical NVMe busy |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 384 MiB/s | 36 s | 384 MiB/s | 330 | 0.71 | 8.4% |
| 768 MiB/s | 18 s | 770 MiB/s | 649 | 1.55 | 16.0% |
| 1,536 MiB/s | 18 s | 1,141 MiB/s | 952 | 4.30 | 24.7% |

The offline job returned to its original 384 MiB/s read cap at 358,320 of 419,522 storage slots. From native launch to replay it took **19 min 35 s**, compared with **21 min 53 s** for the fixed-cap archive-on run. Only part of the scan ran under the higher caps. The diagnostic run replayed the **2,048 successor Banks in 266.04 s** through shutdown. Independent checks verified every Bank and archive. It kept the original write limits throughout. The live validator stayed within two slots of its sampled tip across all three windows. [Per-window CPU, I/O, live RPC and restoration measurements](measurements/mainnet-2026-11-28.json)

On the **96 GiB** trial, Linux enforced an **88 GiB soft memory limit**, a **96 GiB hard limit** and zero swap. Startup scanned the full checkpoint index in a fresh clone. The read limit returned to 384 MiB/s before replay. The 2,048 successors used **1.40 cores on average** through shutdown and finished **93.71 s** ahead of their recorded chain time. Process RSS peaked at **87.17 GiB**, and the cgroup peaked at **88.39 GiB** including file cache. Native cgroup CPU demand reached **1.70 cores at p95** across approximately two-second replay samples. Independent checks verified all Bank witnesses and decoded successor packs. The original startup archive was already present for this run. A full stock-snapshot startup with complete base capture has been verified at 192 GiB. [96 GiB results and pressure counters](measurements/mainnet-2026-11-28.json)

Halving the hard RAM cap from **192 to 96 GiB** added **83.73 s** to archive-on replay of the same blocks. The smaller run read **70.53 MiB/s** from the primary NVMe during replay and shutdown, compared with **13.87 MiB/s** at 192 GiB. Linux reported full memory stalls for **2.94%** of sampled replay time at 96 GiB and **0.00%** at 192 GiB. Both jobs used the same steady-state I/O limits, with different read limits during checkpoint startup. [Matched workload and cgroup resource intervals](measurements/mainnet-2026-11-28.json)

At **64 GiB with eight cores**, `--accounts-index-limit compact-file` rebuilt the native checkpoint index and archived the next **2,048 Banks**. Replay through shutdown took **326.44 seconds** with a **56 GiB soft memory limit** and zero swap. It averaged **1.47 cores**. Process RSS peaked at **51.32 GiB** and the cgroup peaked at **56.00 GiB**. Peak sampled anonymous memory fell from **85.75 GiB** in the 96 GiB resident trial to **21.68 GiB** in this run. The per-bin hash tables stayed in memory. The dense rows used **64 GiB of allocated NVMe space** in 8,192 unlinked files, shared with the Linux page cache. Each Bank matched the original execution witness, and the reader verified the complete successor packs and manifest sequence. The 64 GiB run started with an already archived account base. Its index used four-byte offsets per bin with a wide-offset fallback. The earlier 96 and 192 GiB resident trials used eight-byte offsets. [Trial evidence](measurements/mainnet-2026-11-28.json) · [Index layout and allocation measurements](measurements/compact-file-rows/README.md)

The file-backed index changed the demand on the primary NVMe. During startup it wrote **61.07 GB** to that device and averaged **20,842 read operations/s**. The resident index wrote **0.33 GB** during startup. During replay the file-backed run read **7.68 GB** and wrote **16.72 GB**. The two runs used different memory caps and offset widths.

| Primary NVMe demand, averaged over each phase | Read MiB/s | Write MiB/s | Read operations/s | Write operations/s |
| --- | ---: | ---: | ---: | ---: |
| 96 GiB resident, checkpoint startup | 1,033 | 0.6 | 9,467 | 6 |
| 64 GiB file-backed, checkpoint startup | 934 | 102 | 20,842 | 1,774 |
| 96 GiB resident, replay and shutdown | 71 | 28 | 4,495 | 932 |
| 64 GiB file-backed, replay and shutdown | 22 | 49 | 3,874 | 5,547 |

Linux cgroup device counters attribute these operations to the offline job. The sample nearest the start of descendant replay splits the phases, within 0.62 s for each run. Each throughput figure divides the full phase's byte count by its sampled duration. [Device counters, operation counts and elapsed times](measurements/mainnet-2026-11-28.json)

The 64 GiB file-backed run issued smaller operations than the 96 GiB resident run during replay. At 64 GiB the average read was **5.7 KiB** and the average write **9.0 KiB**, versus **16.0 KiB** and **30.5 KiB** at 96 GiB. The following rates count reads and writes together in each complete, roughly two-second sample on the primary NVMe.

| Configuration | Startup p95 IOPS | Startup peak IOPS | Replay and shutdown p95 IOPS | Replay and shutdown peak IOPS |
| --- | ---: | ---: | ---: | ---: |
| 96 GiB resident | 13,372 | 47,093 | 14,071 | 16,620 |
| 64 GiB file-backed | 58,499 | 74,718 | 40,004 | 78,183 |

These are demands the device served on the measured runs. A drive's advertised IOPS alone cannot predict replay speed for this mixture of read sizes, write sizes and filesystem syncs. [Interval counts, request sizes and separate read and write rates](measurements/mainnet-2026-11-28.json)

Average throughput hides short periods of slower replay. For each group of 128 Banks, an observer recorded when **every archive manifest through the end of that group** had appeared. The 64 GiB file-backed run finished its slowest group in **23.47 s** against **28 s** on chain. The 96 GiB resident run took **36.57 s** for its slowest group against **28 s** on chain, then recovered over the full workload.

| Eight-core checkpoint trial | Groups within their 128-Bank chain time | Time until all 2,048 manifests appeared | Time from there to native exit |
| --- | ---: | ---: | ---: |
| 192 GiB resident | 16 of 16 | 246.98 s | 16.57 s |
| 96 GiB resident | 12 of 16 | 331.55 s | 15.74 s |
| 64 GiB file-backed | 16 of 16 | 301.59 s | 24.85 s |

The local observer received all 2,048 file events in each trial. The public block timestamps have one-second precision. Native exit includes the remaining syncs, checkpoint and shutdown work. [All 16 intervals and timing endpoints](measurements/mainnet-2026-11-28.json)

### Archive encoding comparisons

The following comparison used the same 64 consecutive finalized roots, **475,089,180 through 475,089,243**, including 87,645 final account writes and 19,864 signed transactions. Each output was read back and compared with the source. All three directories used the production Btrfs mount with `compress=zstd:1`. Disk usage counts physical data extents measured with `compsize -b` after file sync. It excludes directory metadata, the Agave ledger and AccountsDB.

| Form written to NVMe | Application file bytes | Physical data bytes |
| --- | ---: | ---: |
| Ordinary account and transaction records | 431,859,223 | 78,458,880 |
| Repairable E8 pages | 1,863,324,712 | 207,069,184 |
| Repairable E8 pages with adaptive LZ4 | 430,643,488 | 155,512,832 |

Compact E8 saved **24.9% of physical archive space** compared with the original E8 format in this run and used **1.98 times** the space of ordinary records. Its combined write and sync time over these roots was 1.22 seconds versus 2.25 seconds for the original layout, with the layout tested first alternating each slot. The writes ran on a live host. On the unchanged E8 format, a separate alternating-order test measured only the encoder thread. Its median across three passes fell from **1.707 to 0.634 CPU-seconds** for 26,393 pages. Every one of the 1,863,324,712 output bytes matched the previous encoder.

To measure the cost of repairability against ordinary files, the writer encoded those 431,859,223 bytes three ways. Each run included BLAKE3, file sync, atomic publication and directory sync. Across three passes each layout ran first, second and third on each root. The writer ran on a single logical CPU with cached input. All 576 outputs were reread and compared byte for byte.

| Durable output for the same 64 roots | Median writer-thread CPU | Median elapsed for writes and syncs |
| --- | ---: | ---: |
| Ordinary per-root files | 0.433 s | 0.582 s |
| Original repairable E8 | 1.838 s | 2.237 s |
| Compact repairable E8 | 0.912 s | 1.159 s |

Compact E8 added **0.478 CPU-seconds** and **0.578 elapsed seconds** compared with ordinary files for this workload. The additional CPU cost was **1.19 seconds per GiB of native records**. Geyser callbacks, account selection, readback verification and asynchronous filesystem-worker CPU fall outside the timed writer. To reproduce the three orderings, invoke the example with `--layout-offset 0`, `1` and `2` before the destination, using a new destination each time. [Per-pass measurements](measurements/mainnet-2026-11-28.json) · [Comparison executable](geyser/examples/compare_archive_pages.rs)

An additional experiment started with an empty 64 MiB account-history budget and expressed each repeated account value as an XOR against its previous value of equal length. On the same 64 roots, zstd level 1 per root used 18,484,494 bytes for these records and 54,725,617 bytes when the transformed stream was encoded as E8 before zstd. The direct plain-record zstd reference used 55,672,402 bytes. These counts describe compressed streams in memory. Filesystem allocation, the space for independently recoverable checkpoints and the validator’s accounts index must each be measured separately.

The sealed-history implementation uses previous values of the same public key across up to 64 parent-linked roots. On two disjoint mainnet intervals, sealed volumes used **63.65 MB and 74.21 MB on disk**, down from **207.24 MB and 225.35 MB** for the corresponding original E8 packs and manifests. Expansion reproduced all 384 original files byte for byte. On the first interval the new volume also fit below the 78.46 MB consumed by ordinary per-slot record files. Keeping several roots together changes the cost of reading one historical record. The live writer continues to publish each finalized root independently. [Cold volume format, commands and measurements](geyser/README.md#sealing-finalized-history)

To reproduce the filesystem comparison, give the example a new directory on the archive filesystem and the original manifests in parent order. It creates physical files for every representation, verifies every decoded stream and prints per-root sizes and write times.

```sh
cargo run --locked --release --manifest-path holosol/geyser/Cargo.toml \
  --example compare_archive_pages -- "$NEW_OUTPUT" "$ARCHIVE"/archive-{475089180..475089243}.holo
for layout in plain e8 e8-lz4; do compsize -b "$NEW_OUTPUT/$layout"; done
```

Select `holosol validator --archive DIR --archive-codec e8-lz4 -- AGAVE_ARGUMENTS` to write compact pages. A service loading Geyser directly sets `"archive_codec":"e8-lz4"` in its plugin configuration. Each 16 KiB logical page tries one independent LZ4 block. It uses that result only when a whole E8 data ring can be saved. Both representations retain the local and neighbour E8 codewords, parity rings and duplicate headers. A shorter frame has fewer interleaved groups, which reduces the contiguous erasure it can repair. Existing readers need the compact-aware release to read the new pages. The updated reader accepts both formats. [Pack writer and reader](geyser/src/archive.rs) · [Page framing and damage tests](src/file/pack.rs)


## Who gets to change a balance?

Consider two leaders in consecutive slots. The first declines a transaction. Other validators can verify its block without knowing what was in its inbox. The second includes a transaction and debits its payer another 45 lamports. Now every validator replaying that block must know why the debit is 45, who ultimately receives it, and which accounts and private counters to commit. A scheduler preference can explain the first block. The second requires agreement on the state transition.

A SIMD provides a public record for specifying, debating and coordinating changes. Upstream's process calls for a SIMD for substantial protocol changes. A validator does not fetch a proposal, check an editorial approval or inspect a separate governance ballot before executing an instruction. This build announces Holosol under fork-local gossip client ID 0x484f. Upstream clients can carry that numeric ID as unknown. Readiness uses the separate feature-set identifier. Operators can distribute a fork independently, and other client teams can implement the same rule. That is the route around the formal proposal process. It puts the specification, cross-client testing, release coordination and consequences of a split directly in the hands of those operators. [SIMD-0001](https://github.com/solana-foundation/solana-improvement-documents/blob/main/proposals/0001-simd-process.md)

```mermaid
flowchart LR
    message[Signed transaction] --> leader[Scheduled leader]
    leader -->|Local filter| omit[Omit from this block]
    leader -->|Include in chosen order| entries[Ledger entries]
    gate[Feature state at this epoch] --> bank
    entries --> bank[Each validator replays its Bank]
    bank -->|Same counts, debits and credits| hash[Same bank hash]
    hash --> votes[Stake-backed votes and finality]
    bank -->|Different state transition| fork[Divergent fork]
```

| Stage | What the client actually does |
| --- | --- |
| An operator installs Holosol | The validator can observe immediately. The local ingress filter applies in its own leader slots. The compiled fee gate stays dormant on the current public ledger. |
| Operators prepare a release | They agree on the gate ID, exact arithmetic, snapshot format and recipient invariants. They fund and delegate the published network stake account, remove its spend authorities and publish the registry program. Each client needs an implementation that reproduces the same Bank hash. |
| Operators measure adoption | This checkout’s standard Solana feature CLI compares its feature-set identifier with identifiers reported by visible nodes. Its ordinary readiness check requires **at least 95% of active stake and at least 95% of visible RPC nodes** on the matching set. Advertising an identifier is evidence of readiness. It is neither a proof of executable contents nor a stake ballot recorded in each block. The CLI also has a force path, so this check is operational. [Agave feature CLI](../cli/src/feature.rs) |
| The feature authority acts | The holder of the gate key signs a Solana feature activation. A pending feature account is ledger state. At an epoch transition the Bank processes pending features and records the activation slot. This fork also checks that the designated network stake has been provisioned. Downloads, contact-info counts or a run of winning leader slots do not themselves sign that transaction. [Bank feature transitions](../runtime/src/bank.rs) |
| A scheduled leader builds the first affected block | Ordering chooses the ordinals. Replay executes the attempted calls and independently reproduces payer debits, stake credits, counters and bank hash. Validators running a different state transition can compute another hash and decline to vote for the block. Stake-weighted consensus determines which fork can make progress and finalize. |

Readiness and leader scheduling answer different questions. The first estimates how much of the network can replay a change. The second tells a validator when it gets to publish an ordering. Skipping the standards meeting still leaves a release with the job of producing a block that a stake-backed network will finalize.

To inspect both the gate and network readiness, build the Solana CLI from this checkout. Its feature table includes the release ID. The following command only reads cluster state.

```sh
cargo build --release --locked -p solana-cli --bin solana
target/release/solana --url https://api.mainnet-beta.solana.com --output json feature status At8NA9X8k6bGp3PtHdhp1kMJKzia5wwK2DiCQKo1XdFr
```

### BANPUMPFUN and this validator’s leader slots

BANPUMPFUN asks the Holosol operator to exclude transactions touching either the Pump bonding-curve program or the PumpSwap AMM when this validator builds a block. Delegation can change the operator’s future share of scheduled slots. Every other leader chooses its own transactions. Holosol continues to execute, verify and archive their finalized blocks, including their Pump and PumpSwap transactions. The repetition-fee feature has its own consensus activation path. [Pump program](https://github.com/pump-fun/pump-public-docs/blob/main/docs/PUMP_PROGRAM_README.md) · [PumpSwap program](https://github.com/pump-fun/pump-public-docs/blob/main/docs/PUMP_SWAP_README.md)

| Program | Mainnet program address |
| --- | --- |
| Pump bonding curve | `6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P` |
| PumpSwap AMM | `pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA` |

The internal Agave scheduler checks every account key in the resolved transaction. An outer invocation, a program passed to a router for CPI, or a program supplied by an address lookup table all match. A plain SPL transfer of a token originally issued on Pump remains eligible when neither program occurs among the keys. External block builders need equivalent filtering in their own admission path. [Native ingress check](../core/src/banking_stage/transaction_scheduler/receive_and_buffer.rs) · [BankingStage reload loop](../core/src/banking_stage.rs)

On the Frankfurt validator the systemd service sets `AGAVE_BLOCKED_PROGRAM_IDS_FILE=/etc/holosol/leader-filter.env` **before the process starts**. BankingStage reads that file at startup and every five seconds.

```dotenv
AGAVE_BLOCKED_PROGRAM_IDS=6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P,pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA
```

For a live update, write the complete replacement to a temporary file in the same directory and rename it over the existing file. Check the running validator’s log for `Dropping transactions that reference any of` followed by the intended public keys. An unreadable file or invalid key preserves the previous valid set. An empty assignment clears the dynamic set. A process that started without the path needs one coordinated restart to enable the watcher. [Native loader and reload tests](../core/src/banking_stage/blocked_programs.rs)

## What is a reference?

One reference is **one attempted outer instruction**, attributed to its signed message’s program ID. The same ID can appear several times in one transaction. Every outer program participates once the gate activates, including native programs, vote instructions and compute-budget instructions when execution reaches them. PDA registration affects only the allocation of proceeds.

A router that invokes three programs by CPI contributes one outer call to the router. A transaction that directly invokes those three programs contributes three references. A failed outer instruction contributes one and stops the prefix. Instructions after it contribute zero. A transaction admitted as fees-only before entering the SVM contributes zero. An instruction failure normally keeps its ordinary fee and pays for the prefix it attempted using the rollback payer. If the actual post-execution surcharge is unaffordable the whole transaction is ineligible for inclusion. A rejected candidate advances neither counter. Simulating has no effect on the next transaction’s actual price.

For each attempt, let **n** be the one-based ordinal for the program across the entire slot and **m** the one-based ordinal for this payer and program in the window. Window number is integer division of the slot number by 1,512,000. The slot count starts over on every new slot. The slow count starts over at the next window boundary, including across skipped slots. A fresh wallet calling a popular program inherits its global ordinal.

| Release rule | Free region | Rate after the free region |
| --- | --- | --- |
| Global program in this slot | n ≤ 2 | min(10 × n², 10,000) basis points |
| Payer and program in this window | m ≤ 16 | min(2 × m², 1,000) basis points |
| Surcharge for this instruction | Take the larger rate | Round up (base signature fee × rate / 10,000) to whole lamports |

The free regions apply independently. A payer’s seventeenth call in the window can cost money even if it is the first call in a fresh slot. The basis is the Bank’s signature fee, which includes chargeable precompile signatures. Priority bids and previously assessed surcharges stay outside the basis. A static fee quote for a signed message cannot know its final ordinal. Simulation reports a quote against the bank it ran on, and another transaction may land first. The fast coefficient of 10 is a release design choice. The fitting tool can explore other coefficients. Its output cannot change a running validator’s rule.

**A worked slot.** Suppose the signature fee is 5,000 lamports and the slow rate is zero. Alice calls program A twice. Those attempts advance A to two at zero surcharge. Bob’s first transaction invokes A, B, A. Its three ordinals are A₃, B₁, A₄. The charges are 45, 0 and 80 lamports. Bob owes 125 in addition to his ordinary transaction fee. If A has an eligible stake beneficiary it receives 63 and network stake receives 62. If A has no eligible beneficiary, network stake receives all 125. Bob sends the same signed message in either case.

**Two beneficiaries.** Suppose the actual instruction charges attributed to A and B total 45 and 80 respectively. The application pool is 63. A’s share is floor(63 × 45 / 125) = 22. B’s share is floor(63 × 80 / 125) = 40. Network stake gets 63, including the one-lamport division residue. If B has no eligible beneficiary, 103 goes to network stake and 22 to A. Splitting happens per transaction before slot totals are accumulated. There is no additional leader payment from this surcharge.

## Making the order replayable

A Solana instruction ordinarily declares a program read-only. Once an ordinal affects price, two transactions invoking that program have a shared write dependency even when their payers and data accounts are disjoint. The active Bank therefore treats the outer program as a writer **for scheduling**. It uses IDs already present in the sanitized message. Program execution still sees the original account permissions. In a worker batch, later transactions see the accepted prefix of the batch. Across batches the scheduler holds conflicting locks through record and commit. Disjoint sets of programs can still execute in parallel. Widely used outer programs now serialize far more traffic, which directly affects throughput. [Runtime transaction lock view](../runtime-transaction/src/transaction_with_meta.rs) · [SVM accounting](../svm/src/reference_fees.rs)

The payer is debited against the execution result. The Bank holds routing credits in memory until the slot freezes, where destinations can be written safely without adding them to any signed instruction. It reads the canonical registration and checks the actual stake owner, withdraw authority and recorded minimum lockup before crediting it. A missing or invalid beneficiary sends its share to network stake. A delegated recipient’s delegated principal grows with the credit. An initialized recipient holds the new balance until its authority delegates. The fixed network stake becomes a protocol-reserved account when the feature activates. Freeze applies these credits once before finishing the accounts hash. [Bank settlement](../runtime/src/bank/reference_settlement.rs) · [Reserved accounts](../reserved-account-keys/src/lib.rs)

Each fork owns its counts. A child Bank starts with fresh slot ordinals and inherits the parent’s weekly map while it is in the same window. Only admitted transactions advance those maps. During partitioned epoch rewards, accounts that receive a top-up retain their original reward-calculation balances until distribution completes. A restart can therefore reproduce the prior reward calculation while retaining the newly delegated principal. Active full and incremental snapshots carry ordered counts so a restart partway through the window has the same next ordinal. Domain-separated commitments bind the counts into both the Bank hash and the active snapshot identity. Dormant banks use the upstream hash path. The size of the weekly map grows with the distinct payer/program pairs in that window. Production limits for the weekly map and the full-byte archive still need measurements across a complete window at mainnet load. [Fork and snapshot state](../runtime/src/bank/reference_counts.rs)

## Who receives the stake?

| Release identity | Public key |
| --- | --- |
| Agave feature account | `At8NA9X8k6bGp3PtHdhp1kMJKzia5wwK2DiCQKo1XdFr` |
| Beneficiary registry program | `48VmcJqcBoZFoiFw4CpgPzND2eMYtPHb67L69ptwcUW2` |
| Network stake | `9t5JYz4VbCC4wFiWaTiBoSdkjbVRoaHHBX7veeBw3Bnp` |

A keypair fixes an address. It supplies neither its account balance nor a vote delegation. Before public activation, an operator must fund the designated account to cover rent and delegated principal, delegate to the published vote account, and assign both its stake and withdrawal authorities to Solana’s incinerator. A zero or incinerator lockup custodian satisfies the release check. These details matter because stake credited to an ordinary wallet remains spendable. The registry deployment should be immutable so operators and applicants can verify its authority rules against the published program. [Release constants](../feature-set/src/lib.rs) · [Beneficiary program and client](registry/README.md)

An existing upgradeable program’s authority can enroll it in a separate setup transaction. The registry verifies loader authority and creates a head PDA and an interval PDA. Knowing their seeds alone grants no right to someone else’s proceeds. Programs that support signing for the enrollment PDA can authorize the call via CPI. An immutable program with neither path can continue operating and paying the universal fee. Initial enrollment takes effect next slot. An exit requested in window j takes effect at the start of j + 2. The registry admits a new registration after one further full window and retains the old interval for historical checks. No trader or integrator has to add these PDAs to an existing transaction. [Registry instructions, seeds and worked commands](registry/README.md)

**Why lamports?** Every priced transaction already identifies its fee payer, and native stake accepts SOL. An in-kind fee makes sense for a token transfer with a known mint, amount and source account. An arbitrary outer instruction might involve several mints or no tokens at all. Selecting a mint or converting inventory into native stake would require extra authority, a valuation rule and extra writable accounts. Charging both can charge the same action twice if a mint already applies its own transfer fee. This validator uses lamports for the universal rule. A wrapped SOL ATA holds tokens and plays a different role from a native stake account.

## Jarett Dunn’s three proposals at the validator layer

| Source | Detail carried into the validator |
| --- | --- |
| [Agave #16377](https://github.com/anza-xyz/agave/pull/16377) | The internal leader ingress workers merge a reloadable set with static filter keys. `AGAVE_BLOCKED_PROGRAM_IDS_FILE` names the env file whose `AGAVE_BLOCKED_PROGRAM_IDS` value contains comma- or whitespace-separated base58 keys. A bad key or unreadable file preserves the previous valid list. The native loader polls at five seconds. Lookup-table addresses participate. This changes admission at that leader and has no effect on replay validity. External block builders need their own filtering integration. |
| [Token-2022 #1508](https://github.com/solana-program/token-2022/pull/1508) | The mint-level repetition schedule becomes a Bank-level schedule on attempted outer program calls. The mint-specific transfer amount gives way to a native signature-fee basis. Program beneficiary registration and stake-account validation carry over. |
| [Token-wrap #694](https://github.com/solana-program/token-wrap/pull/694) | A share’s claim is its fraction of a reserve at the instant of conversion. Here the reserve is the transaction’s app pool, the supply is its total fee weight and each program holds its contributed weight. Checked integer arithmetic and floor division preserve the residual for network stake. The reference vault additionally implements wrap, unwrap, donations and burns at reserve/supply for comparison with the original proposal. [Registry arithmetic](registry/interface/src/lib.rs) · [Rate vault](src/policy/vault.rs) |

### Reading the whole EIP-8429 discussion

The 14 publicly returned posts run from 1 through 12, then 14 and 15. The opening proposal and authorship disclosure identify the mechanism and its empirical work. The next exchange distinguishes a client-maintained sequence across transactions from a gas-consuming loop inside one contract. The Multicall discussion explains why the Ethereum draft distinguished read-only calls. The revocation exchange replaces permanent enrollment with a public delayed exit and cooldown. The revert discussion establishes that a call can consume a live-state observation even when its writes roll back. The final exchanges address wallet rotation, ordinary traffic in a busy block, off-chain simulation and trades settled through batching or netting. [Complete discussion](https://ethereum-magicians.org/t/eip-8429-escalating-gas-for-repeated-calls/29798) · [Final author clarification](https://ethereum-magicians.org/t/eip-8429-escalating-gas-for-repeated-calls/29798/15)

Holosol follows the final revision’s removal of the per-wallet exemption on the fast counter. Its Solana adaptation makes pricing universal and leaves only beneficiary enrollment optional. The EVM draft’s opted-in contract and call-depth rules therefore give different incidence. Solana’s outer-program boundary also means a CPI-heavy aggregator can settle many economic operations in a single counted instruction. The validator can price the instruction that landed. It cannot infer the number of intents netted off-chain. Two cheap calls can be an entire strategy. Any assessment of the economic effect has to include busy ordinary users and the chain’s actual slot cadence. [Pinned EIP revision](https://github.com/staccDOTsol/YIPs/blob/68c1fd601e707bdf73a9d2233d90a821c6b88e6b/EIPS/eip-8429.md)

## The holographic representation

Each nibble chooses one of sixteen codewords in the extended binary Hamming code H8. Construction A gives a scaled E8 lattice. The local coordinate holds H8(x). Its partner holds H8(x XOR previous), with the last nibble joined back to the first. The differences determine the ring up to a common four-bit translation. One anchor resolves that ambiguity. Minimum distance four allows single-bit correction per word, and intact neighbour relations sometimes recover a lost word. Checksummed records, interleaved parity groups and redundant headers let the file decoder repair some larger erasures. The raw codec costs four bytes per input byte before framing and parity. [Codec](src/e8.rs) · [File format](src/file.rs)

A site is a 32-byte identity. Edges have a kind, source, destination and weight. A payer points to a transaction with the actual reported fee. Transactions point to the programs they invoke and accounts they request. Blocks point to parents. BLAKE3 expands a term into 1,024 little-endian 16-bit coordinates. Mixing a term in or out updates a lattice hash without rereading every relation. The screen has one factor for account terms and another for relational terms. A commitment lets the reader compare two sets of observations. Recovering individual items requires their stored records.

The reader keeps candidate branches above its root. Finalization selects a parent-linked path, incorporates its edges and removes losing candidates. It saves the root and a previous generation in repairable files. RPC supplies availability, finality, lookup resolution and fee metadata. The reader verifies message signatures locally and checks parent hashes. The Geyser archive keeps complete native account fields and data, including deletions, and the exact signed transaction wire bytes in E8-encoded pages. The reader can extract one transaction by index or reconstruct an account from a startup base and its chain of rooted updates. Agave’s native AccountsDB and the public Solana network retain their native formats. [Screen](src/screen.rs) · [Forks and durable roots](src/store.rs) · [Geyser host, configuration and format](geyser/README.md)

Bryce Weiner’s *Little Bangs* proposes an E8 × E8 encoding across scales. His causal-diamond paper describes information at the boundary of a region between two events. The two-coordinate code and the root-to-tip fork structure are engineering interpretations of those ideas. Their claims here can be tested with known vectors, damaged files and divergent banks. The physical rate in Weiner’s cosmological work also has a published correction. Holosol’s clock is the slot number. [Little Bangs](https://ipipublishing.org/index.php/ipil/article/view/177) · [Causal diamonds](https://ipipublishing.org/index.php/ipil/article/view/269) · [Erratum](https://doi.org/10.59973/ipil.324)

There is a narrower lesson from the cryptography research. Anthropic’s HAWK result used structure particular to that signature scheme. OpenAI’s work on closest-vector problems studies hardness in a different representation. A change of coordinates can expose structure worth inspecting. Holosol uses that insight for encoding and repair. Transaction authentication continues to use Solana signatures. [Anthropic research](https://www.anthropic.com/research/discovering-cryptographic-weaknesses) · [OpenAI research](https://openai.com/index/ten-advances-in-mathematics/)

## Why Agave, and where else this can run

| Client or builder | Natural integration point |
| --- | --- |
| Agave | This checkout exposes both sides of the contract in Rust. BankingStage controls admission. SVM and Bank own debit, replay, settlement and snapshots. A Geyser plugin can observe those results independently. [Agave](https://github.com/anza-xyz/agave) |
| Jito-Solana | Its Agave lineage makes the runtime port plausible. Its block engine and bundle paths also need identical intra-bundle ordinals and all-or-nothing rollback on rejection. A relay alone cannot change what a non-Jito validator computes. [Jito architecture](https://docs.jito.wtf/lowlatencytxnsend/) |
| Harmonic | Salsa is its Agave fork and Samba its Firedancer fork. A builder can choose FIFO, fee-based or another order. Both validator back ends still need the same execution and snapshot semantics for whichever candidate the leader picks. [Harmonic’s clients](https://www.harmonic.gg/validators) |
| Firedancer | The independent C client is already on mainnet. Its published FAQ identifies v26.11.1 and distinguishes full Firedancer from the earlier Frankendancer hybrid. A port needs C equivalents for locking, failed prefixes, fee reporting, stake updates, reward distribution and snapshot commitments. Shared wire and hash vectors are the acceptance test. [Firedancer FAQ](https://docs.firedancer.io/guide/faq.html) · [Mainnet validator report](https://reports.firedancer.io/) |
| leansol | A useful example of independent execution and replay in Lean, with separate networking, verification and VM components. Comparing bank hashes across implementations is especially relevant here. A Holosol rule implemented by only one client still needs independent replay evidence. [leansol](https://leansvm.com/) · [Source](https://github.com/MidTermDev/lean-Solana-client) |

## Run it from the repository root

The following commands query data, exercise the local code or build binaries. The standalone CLI defaults to mainnet-beta for reads. Registry deployment, funding, voting and activation each require a separate operator action.

```sh
cargo test --locked --manifest-path holosol/Cargo.toml
cargo run --locked --release --manifest-path holosol/Cargo.toml -- encode 4f4b
cargo run --locked --release --manifest-path holosol/Cargo.toml -- feature-status
cargo run --locked --release --manifest-path holosol/Cargo.toml -- follow --blocks 2 --state ./holosol-mainnet-state
cargo run --locked --release --manifest-path holosol/Cargo.toml -- fit --target-bps 10000 --slots 3 --end-slot 475038042
cargo build --locked --release --bin agave-validator
```

Repeat the follower command with the same state directory to resume. Use a separate directory per cluster. `--registry PROGRAM_ID` resolves finalized historical registrations from an actual deployment. `--programs FILE` accepts a JSON object mapping base58 program IDs to native stake addresses for a local scenario. Both modes estimate allocations. The native Bank authenticates settlement from the fork’s own account state. The reader’s short replay starts with empty slow counts, so exact historical pricing needs the beginning of the window or the native Bank snapshot. Use `--lamports-per-signature` when replaying a cluster with a different schedule. [Follower](src/follow.rs) · [Calibration](src/fit.rs)

The three-slot mainnet sample ending at 475,038,042 contained **984 transactions and 2,687 attempted outer instructions**. With a budget equal to the sample’s total reported fees and the mainnet signature basis, fitting returned a fast coefficient of 1,112 bp and 12,532,123 modeled surcharge lamports. Of the payers with one, two, and at least three sampled calls, 14/22, 13/21 and 289/293 incurred a modeled charge. Those are sample counts under that fit. They establish neither a network-wide rate nor the amount collected on the public chain. The native release coefficient above is 10.

Build the matching Geyser library with `cargo build --locked --release --manifest-path holosol/geyser/Cargo.toml`. The validator entry point is `holosol validator --archive DIR -- AGAVE_ARGUMENTS`. Put the validator identity, ledger, entrypoints and other ordinary Agave arguments after the separator. The launcher creates the Geyser configuration in the archive directory and starts the real validator. It looks beside its executable first. In a checkout it uses the matching debug or release validator and the release Geyser library. `HOLOSOL_VALIDATOR_BIN` and `HOLOSOL_GEYSER_LIB` select explicit builds. A service that already starts Agave can pass the documented configuration directly with `--geyser-plugin-config`. For the registry, the integration test runs a loopback validator and exercises an existing Memo program, stake-account checks, enrollment and exit. The native fee tests run inside this checkout’s Bank and SVM. [Geyser instructions](geyser/README.md) · [Registry instructions](registry/README.md)


The checkout also includes a loopback acceptance test that provisions the release addresses in a disposable genesis, starts this fork’s actual validator, enrolls an unmodified Memo program and submits four Memo instructions in one signed transaction. It checks the RPC-reported fee, the payer balance, the beneficiary credit and the network allocation. Pass a matching Geyser library to recover and compare the exact signed bytes and changed stake account. Add `--follower /path/to/holosol` to start the active node through the validator launcher and independently reconstruct the 63-lamport allocation from finalized RPC. Python with `solders` and the `solana` CLI are required.

```sh
cargo build --locked -p agave-validator --bins
python3 holosol/tests/native_validator.py --plugin holosol/geyser/target/release/libholosol_geyser.so
```

### Verification on 28 November 2026

The running fork charged an ordinary 5,000-lamport signature fee plus 125 lamports on four top-level Memo instructions. The enrolled stake account gained 63. The network allocation was 62. The independent RPC reader estimated the same application credit, and Geyser returned the exact signed transaction and the updated stake account bytes. The fixture creates its own local SOL and never contacts a public cluster.

The Agave runtime library finished with 837 tests passing and two ignored. Its existing bank-hash fixtures still match before activation. The banking-stage regression races two workers on one leader Bank, captures their PoH entries and replays them on an independent Bank with two workers. It checks payer balances, frozen bank hashes and rejection of an unaffordable entry. A separate cold-start test restored the full account archive from a slot-100 validator snapshot and compared the blockhash and a 1,024-byte account against finalized RPC. [Producer and replay test](../core/src/banking_stage/consumer.rs) · [Native acceptance test](tests/native_validator.py) · [Archive restart test](geyser/tests/snapshot.py)
