# Holosol on Home Wi-Fi — AMD ROG Flow Z13 Cutover Kit

Run **Solana mainnet voting + live RPC + verifiable historical disk archive** concurrently on a consumer **ASUS ROG Flow Z13 (GZ302EA)** (AMD Ryzen AI Max+ 395, 16c/32t, 128 GiB unified RAM, 2 TB PCIe 4.0 x4 NVMe) over home Wi-Fi.

**Evidence boundary:** This is a cutover runbook, not a completed home Wi-Fi receipt. The Holosol vote account did earn **8,246,751 mainnet credits in epoch 1101**; on-chain records do not identify which host or internet connection earned them. Frankfurt memory-capped RPC and archive runs are separate. The epoch-1101/1102 instructions below describe the historical cutover plan, not current admission. [Counted voting and current-status snapshot](../../STATUS.md#counted-mainnet-voting)

## 1. Hardware & Disk Budget (2.048 TB / 1.863 TiB NVMe)

- **OS:** Native Linux (Ubuntu 24.04 LTS / Arch) is strongly recommended for direct NVMe, Btrfs `zstd:1` compression, and clean UDP without Hyper-V NAT. *(If keeping Windows 11, use 24H2+ WSL2 with `networkingMode=mirrored`, `memory=96GB`, `swap=0`, and a dedicated ext4/Btrfs disk.)*
- **BIOS / iGPU RAM:** Set iGPU UMA carveout to `512M`–`4G` so Linux sees `~124–127 GiB` RAM (our verified realtime floor is **32 GiB / 8 cores**, so the Z13 has nearly 4× RAM headroom and 2× core headroom).
- **2 TB NVMe space plan:**
  - Live AccountsDB: `~533 GB`
  - `compact-file` unlinked index rows (`--accounts-index-path`): `~69 GB` (`64 GiB`)
  - Native ledger (`--limit-blockstore-size 50000000`): `~30–40 GB`
  - Local snapshots (`1` full + `2` incrementals): `~128 GB`
  - **Validator working baseline:** **`~765 GB`**
  - **Rolling E8-LZ4 archive** (`capture_snapshot_accounts: false`): archives every finalized block, signed transaction, and changed account from boot onward (`~1.30 TB/day` hot → **`0.586 TB/day` sealed** with 64-root delta volumes). With `~1.1–1.8 TB` free, you can retain ~1–1.5 days of rolling sealed history on the internal 2 TB drive.

## 2. Home Router & Wi-Fi Prep

With `--gossip-low-bandwidth` (verified `-89.4%` gossip upload, `-85.6%` TX pps on live mainnet) and `0` Turbine retransmit shreds on a low-stake leaf validator:
- **Expected wire rate:** `~65–70 Mbps` down (`~95 Mbps` peak), **`~5–8 Mbps` up** (`< 1,500` UDP pps).
- **Router port forwarding:** Give the Z13 a static LAN IP and forward **UDP + TCP `8000–8025`** to it.

## 3. Grab the Prebuilt Linux Kit from Cherry Frankfurt

On the Z13 (Linux shell):

```bash
mkdir -p ~/holosol-z13 && cd ~/holosol-z13
scp -i <your_cherry_key> root@185.191.118.103:/srv/holosol/archive/holosol-z13-kit/holosol-z13-bins.tar.gz .
tar -xzf holosol-z13-bins.tar.gz
```

Optionally also copy Cherry's latest full + incremental snapshot so the Z13 boots locally without a 120 GB public download (check available LAN/WAN speed first):

```bash
mkdir -p ~/holosol-z13/data/snapshots
scp -i <your_cherry_key> root@185.191.118.103:/srv/holosol/snapshots/snapshot-*.tar.zst ~/holosol-z13/data/snapshots/
scp -i <your_cherry_key> root@185.191.118.103:/srv/holosol/snapshots/incremental-snapshot-*.tar.zst ~/holosol-z13/data/snapshots/
```

## 4. Phase 1 — Safe Non-Voting Warmup Over Wi-Fi (Zero Double-Sign Risk)

Keep Cherry Frankfurt running while the Z13 syncs using a **throwaway warmup identity**:

```bash
./bin/solana-keygen new --no-bip39-passphrase -o ~/holosol-z13/warmup-identity.json
./run-z13-holosol.sh --mode warmup --data-dir ~/holosol-z13/data --bin-dir ~/holosol-z13/bin
```

In a second terminal, start the live X-receipt telemetry recorder (replace `wlan0` with your Wi-Fi interface from `ip -br link`):

```bash
python3 ./record-z13-receipts.py \
  --rpc http://127.0.0.1:8899 \
  --archive-dir ~/holosol-z13/data/archive \
  --reader ~/holosol-z13/bin/holosol-geyser-read \
  --vote-account MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9 \
  --iface wlan0 \
  --out ~/holosol-z13/z13-wifi-receipts.jsonl
```

Wait until local RPC reports `"ok"` (`0` slot lag against public mainnet) and Wi-Fi throughput/RAM stay steady for 15–30 minutes.

## 5. Phase 2 — Atomic Zero-Double-Sign Cutover (Cherry → Z13)

**CRITICAL:** Never run two voting validators with `EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv` at the same time.

1. Copy the real validator identity securely to the Z13 (keep it offline while Cherry is running):
   ```bash
   scp -i <your_cherry_key> root@185.191.118.103:/var/lib/holosol/identity.json ~/holosol-z13/identity.json
   chmod 600 ~/holosol-z13/identity.json
   ```
2. Stop Cherry's validator cleanly and verify it has completely exited:
   ```bash
   ssh -i <your_cherry_key> root@185.191.118.103 '
     systemctl stop holosol-mainnet.service
     systemctl disable holosol-mainnet.service
     systemctl is-active holosol-mainnet.service || true
     ss -ulnp | grep 8001 || echo "PORT 8001 FREE"
   '
   ```
3. Copy the tower file from Cherry (if present) into the Z13 ledger directory:
   ```bash
   scp -i <your_cherry_key> root@185.191.118.103:/srv/holosol/ledger/tower-1_9-EimgziyPcdpPeQArPdAf1FBLh8G4Mtw8payWdEaXn7cv.bin ~/holosol-z13/data/ledger/ 2>/dev/null || true
   ```
4. Switch the Z13 to voting mode:
   - Stop the warmup validator (`./bin/agave-validator --ledger ~/holosol-z13/data/ledger exit --force`)
   - Start with `--mode vote`:
     ```bash
     ./run-z13-holosol.sh \
       --mode vote \
       --confirm-cherry-stopped \
       --identity ~/holosol-z13/identity.json \
       --vote-account MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9 \
       --data-dir ~/holosol-z13/data \
       --bin-dir ~/holosol-z13/bin
     ```
5. Watch `record-z13-receipts.py` confirm:
   - Local tip matches independent mainnet RPC (`lag <= 2`)
   - On-chain vote credits increasing on `MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9` once Epoch `1101` begins (slot `475,632,000`)
   - Live RPC current-state queries + historical disk archive reads (outside hot ledger) succeeding concurrently
   - Peak RAM, NVMe usage, archive growth, and Wi-Fi RX/TX Mbps logged cleanly!

> **Epoch 1102 VAT reminder:** Vote account `MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9` already paid its `0.8 SOL` VAT ticket for Epoch `1101` and now sits at exact rent reserve (`0.019761200 SOL`). Send **`>= 0.8 SOL`** to the vote account before Epoch `1101` ends (~2.5 days after slot `475,632,000`) so it stays admitted for Epoch `1102`.
