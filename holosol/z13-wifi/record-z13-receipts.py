#!/usr/bin/env python3
"""Live X-receipt telemetry & proof recorder for Holosol on home Wi-Fi (AMD Z13).

Records every 15s:
- Local finalized slot vs independent public mainnet RPC lag
- On-chain vote credits for the configured vote account (delta + epoch credits)
- Live RPC latency (getHealth, getSlot, getAccountInfo)
- Historical disk archive read latency + SHA-256 verification via holosol-geyser-read
- Peak process RSS / system RAM, NVMe usage, archive dir growth
- Live Wi-Fi NIC RX/TX Mbps and packet rate (pps)
"""
import argparse
import datetime
import json
import os
import shutil
import subprocess
import time
import urllib.request
from pathlib import Path

PUBLIC_RPC = "https://api.mainnet-beta.solana.com"


def rpc_call(url, method, params=None, timeout=5):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or []}).encode()
    req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"})
    t0 = time.monotonic()
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            data = json.loads(resp.read().decode())
            ms = round((time.monotonic() - t0) * 1000.0, 2)
            return data.get("result"), data.get("error"), ms
    except Exception as e:
        return None, str(e), round((time.monotonic() - t0) * 1000.0, 2)


def read_nic(iface):
    base = Path(f"/sys/class/net/{iface}/statistics")
    if not base.is_dir():
        return None
    return {
        "rx_bytes": int((base / "rx_bytes").read_text().strip()),
        "tx_bytes": int((base / "tx_bytes").read_text().strip()),
        "rx_packets": int((base / "rx_packets").read_text().strip()),
        "tx_packets": int((base / "tx_packets").read_text().strip()),
    }


def find_validator_pid():
    try:
        out = subprocess.check_output(["pgrep", "-f", "agave-validator"], text=True).strip().splitlines()
        return int(out[0]) if out else None
    except Exception:
        return None


def read_proc_mem(pid):
    if not pid:
        return None
    status = Path(f"/proc/{pid}/status")
    if not status.is_file():
        return None
    vals = {}
    for line in status.read_text().splitlines():
        for k in ("VmRSS", "VmHWM", "RssAnon", "RssFile", "VmSwap"):
            if line.startswith(k + ":"):
                vals[k] = int(line.split()[1]) * 1024
    return vals


def probe_archive_read(archive_dir: Path, reader: Path, local_min_slot):
    if not archive_dir.is_dir() or not reader.is_file():
        return None
    manifests = sorted(archive_dir.glob("archive-*.holo"))
    if not manifests:
        return None
    # Prefer the oldest archived root (especially if outside the hot ledger window!)
    target = manifests[0]
    slot = int(target.stem.split("-")[1])
    outside_hot = (local_min_slot is not None and slot < local_min_slot)
    t0 = time.monotonic()
    try:
        meta = json.loads(subprocess.check_output([str(reader), str(target)], text=True, timeout=15))
        subprocess.run([str(reader), "verify", str(target)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
        ms = round((time.monotonic() - t0) * 1000.0, 2)
        return {
            "slot": slot,
            "outside_hot_ledger": outside_hot,
            "transactions": meta.get("transactions"),
            "changed_accounts": meta.get("changed_accounts"),
            "pack_hash": meta.get("pack_hash"),
            "verify_ms": ms,
            "ok": True,
        }
    except Exception as e:
        return {"slot": slot, "outside_hot_ledger": outside_hot, "ok": False, "error": str(e)}


def dir_bytes(path: Path):
    total = 0
    count = 0
    if not path.is_dir():
        return 0, 0
    for entry in os.scandir(path):
        try:
            if entry.is_file(follow_symlinks=False):
                st = entry.stat(follow_symlinks=False)
                total += st.st_blocks * 512
                count += 1
        except OSError:
            pass
    return total, count


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rpc", default="http://127.0.0.1:8899")
    ap.add_argument("--public-rpc", default=PUBLIC_RPC)
    ap.add_argument("--archive-dir", required=True)
    ap.add_argument("--reader", required=True)
    ap.add_argument("--vote-account", default="MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9")
    ap.add_argument("--iface", default="wlan0")
    ap.add_argument("--interval", type=float, default=15.0)
    ap.add_argument("--out", default="z13-wifi-receipts.jsonl")
    args = ap.parse_args()

    archive_dir = Path(args.archive_dir)
    reader = Path(args.reader)
    out_path = Path(args.out)

    prev_nic = read_nic(args.iface)
    prev_t = time.monotonic()
    first_credits = None
    step = 0

    print(f"Recording Holosol Wi-Fi demo receipts -> {out_path} (iface={args.iface})", flush=True)
    while True:
        t_start = time.monotonic()
        utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
        local_health, _, health_ms = rpc_call(args.rpc, "getHealth")
        local_slot, _, slot_ms = rpc_call(args.rpc, "getSlot", [{"commitment": "finalized"}])
        local_min, _, _ = rpc_call(args.rpc, "minimumLedgerSlot")
        acct_res, _, acct_ms = rpc_call(args.rpc, "getAccountInfo", [args.vote_account, {"encoding": "base64"}])
        pub_slot, _, _ = rpc_call(args.public_rpc, "getSlot", [{"commitment": "finalized"}])

        # Query on-chain vote credits every 4th sample (~60s) to stay friendly to public RPC
        vote_info = None
        if step % 4 == 0:
            va, _, _ = rpc_call(args.public_rpc, "getVoteAccounts", [{"votePubkey": args.vote_account}], timeout=10)
            if isinstance(va, dict):
                rows = (va.get("current") or []) + (va.get("delinquent") or [])
                if rows:
                    r = rows[0]
                    ep = r.get("epochCredits") or []
                    latest_credits = ep[-1][1] if ep else 0
                    if first_credits is None:
                        first_credits = latest_credits
                    vote_info = {
                        "active": r in (va.get("current") or []),
                        "activated_stake_sol": round(r.get("activatedStake", 0) / 1e9, 4),
                        "last_vote": r.get("lastVote"),
                        "root_slot": r.get("rootSlot"),
                        "latest_epoch_credits": latest_credits,
                        "credits_gained_this_run": latest_credits - first_credits,
                    }

        # Historical disk archive verify probe every 8th sample (~2 min)
        archive_probe = probe_archive_read(archive_dir, reader, local_min) if (step % 8 == 0) else None

        now_t = time.monotonic()
        nic = read_nic(args.iface)
        net = None
        if nic and prev_nic and now_t > prev_t:
            dt = now_t - prev_t
            net = {
                "rx_mbps": round((nic["rx_bytes"] - prev_nic["rx_bytes"]) * 8 / dt / 1e6, 2),
                "tx_mbps": round((nic["tx_bytes"] - prev_nic["tx_bytes"]) * 8 / dt / 1e6, 2),
                "rx_pps": round((nic["rx_packets"] - prev_nic["rx_packets"]) / dt, 1),
                "tx_pps": round((nic["tx_packets"] - prev_nic["tx_packets"]) / dt, 1),
            }
        prev_nic, prev_t = nic, now_t

        pid = find_validator_pid()
        mem = read_proc_mem(pid)
        du = shutil.disk_usage(archive_dir if archive_dir.exists() else ".")
        arch_bytes, arch_files = dir_bytes(archive_dir)

        lag = (pub_slot - local_slot) if (isinstance(pub_slot, int) and isinstance(local_slot, int)) else None
        row = {
            "utc": utc,
            "local_health": local_health,
            "local_slot": local_slot,
            "public_slot": pub_slot,
            "slot_lag": lag,
            "local_min_ledger_slot": local_min,
            "rpc_latency_ms": {"getHealth": health_ms, "getSlot": slot_ms, "getAccountInfo": acct_ms, "acct_ok": acct_res is not None},
            "vote": vote_info,
            "archive_probe": archive_probe,
            "wifi": net,
            "validator_mem": mem,
            "disk_free_gb": round(du.free / 1e9, 2),
            "archive_allocated_gb": round(arch_bytes / 1e9, 2),
            "archive_files": arch_files,
        }
        with out_path.open("a") as f:
            f.write(json.dumps(row, separators=(",", ":")) + "\n")

        rss_g = f"{mem['VmRSS']/1073741824:.1f}G" if mem and "VmRSS" in mem else "?"
        hwm_g = f"{mem['VmHWM']/1073741824:.1f}G" if mem and "VmHWM" in mem else "?"
        net_s = f"rx={net['rx_mbps']}M tx={net['tx_mbps']}M ({net['tx_pps']}pps)" if net else "wifi=n/a"
        vote_s = f" credits={vote_info['latest_epoch_credits']}(+{vote_info['credits_gained_this_run']})" if vote_info else ""
        arch_s = f" disk_verify={archive_probe['verify_ms']}ms(slot={archive_probe['slot']},outside_hot={archive_probe['outside_hot_ledger']})" if archive_probe else ""
        print(f"{utc[11:19]} health={local_health} slot={local_slot} lag={lag} rss={rss_g}(hwm={hwm_g}) {net_s} arch={arch_bytes/1e9:.1f}GB free={du.free/1e9:.0f}GB{vote_s}{arch_s}", flush=True)

        step += 1
        sleep_s = max(0.5, args.interval - (time.monotonic() - t_start))
        time.sleep(sleep_s)


if __name__ == "__main__":
    main()
