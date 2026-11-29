#!/usr/bin/env python3
"""Compare native Geyser output from a loopback validator and cold ledger replay."""

import argparse
import base64
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from snapshot import ACCOUNT, SYSTEM, node, rpc, wait


def checked_base(args, directory, slot, blockhash, observed):
    (base,) = directory.glob(f"base-{slot}-*.holo")
    summary = json.loads(subprocess.check_output([args.reader, base]))
    assert summary["slot"] == slot and summary["blockhash"] == blockhash
    assert summary["records"] > 0
    account = json.loads(subprocess.check_output([args.reader, "account", ACCOUNT, base]))
    assert account["pubkey"] == ACCOUNT and account["data_base64"] == observed["data"][0]
    assert account["lamports"] == observed["lamports"] and account["owner"] == observed["owner"]
    assert account["executable"] == observed["executable"] and account["rent_epoch"] == observed["rentEpoch"]
    return summary["records"], account


def run(args):
    index_options = ["--accounts-index-limit", args.compact_index] if args.compact_archive else []
    if args.initial_accounts_count is not None:
        index_options.extend(["--accounts-index-initial-accounts-count", str(args.initial_accounts_count)])
    plugin_options = {"archive_codec": "e8-lz4"} if args.compact_archive else {}
    with tempfile.TemporaryDirectory(prefix="holosol-native-replay-") as name:
        work = Path(name)
        account = work / "fixture.json"
        account.write_text(json.dumps({"pubkey": ACCOUNT, "account": {
            "executable": False, "lamports": 25000000, "owner": SYSTEM,
            "rentEpoch": 0, "data": ["AQID", "base64"]}}))
        ledger = work / "ledger"
        with node(args, work, "live", account, plugin_options=plugin_options) as (original, process, log):
            snapshot = wait(process, lambda: next(ledger.glob("snapshot-*.tar.zst"), None), log)
            base_slot = int(snapshot.name.split("-")[1])
            if args.compact_archive:
                query = [ACCOUNT, {"encoding": "base64", "commitment": "finalized"}]
                initial_account = rpc(args.port, "getAccountInfo", query)["value"]
            # The faucet signs a real transfer on this private loopback cluster.
            signature = rpc(args.port, "requestAirdrop", [ACCOUNT, 1000000])
            def finalized_transfer():
                result = rpc(args.port, "getSignatureStatuses", [[signature]])["value"][0]
                if result and result["confirmationStatus"] == "finalized":
                    assert result["err"] is None
                    return result["slot"]
            missing = wait(process, finalized_transfer, log)
            assert missing > base_slot
            if args.compact_archive:
                updated_account = rpc(args.port, "getAccountInfo", query)["value"]
                assert updated_account["lamports"] == initial_account["lamports"] + 1_000_000
            tx = rpc(args.port, "getTransaction", [signature, {"commitment": "finalized",
                     "encoding": "base64", "maxSupportedTransactionVersion": 0}])
            signed_wire = base64.b64decode(tx["transaction"][0], validate=True)
            signatures = rpc(args.port, "getBlock", [missing, {"commitment": "finalized",
                             "transactionDetails": "signatures", "rewards": False}])["signatures"]
            tx_index = signatures.index(signature)
            wait(process, lambda: (original / f"archive-{missing + 4}.holo").exists(), log)
            slots = rpc(args.port, "getBlocks", [base_slot, missing + 4, {"commitment": "finalized"}])
            assert slots[0] == base_slot and len(slots) > 2, slots
            blocks = {s: rpc(args.port, "getBlock", [s, {"commitment": "finalized",
                      "transactionDetails": "none", "rewards": False}]) for s in slots}
        observed = {}
        pattern = re.compile(r"bank frozen: (\d+) hash: (\w+) signature_count: \d+ last_blockhash: (\w+)")
        for slot, bank_hash, blockhash in pattern.findall((ledger / "validator.log").read_text()):
            observed.setdefault((int(slot), blockhash), set()).add(bank_hash)
        witness = work / "witness.jsonl"
        with witness.open("w") as out:
            for slot in slots:
                block = blocks[slot]
                (bank_hash,) = observed[(slot, block["blockhash"])]
                print(json.dumps({"slot": slot, "parent_slot": block["parentSlot"],
                                  "blockhash": block["blockhash"], "bank_hash": bank_hash}), file=out)
        target = work / "offline-ledger"
        target.mkdir()
        shutil.copytree(ledger / "rocksdb", target / "rocksdb")
        for item in (snapshot, *ledger.glob("genesis.*")):
            os.link(item, target / item.name)
        staged = work / "staged"
        config = work / "offline.json"
        config.write_text(json.dumps({"libpath": str(args.plugin.resolve()),
                          "output_dir": str(staged), "capture_snapshot_accounts": args.compact_archive, **plugin_options}))
        checkpoint_slot = slots[-3]
        assert base_slot < missing <= checkpoint_slot
        subtree = Path("checkpoint-snapshots")
        subprocess.run([args.ledger_tool, "--ledger", target, "verify", *index_options,
                        "--use-snapshot-archives-at-startup", "always", "--halt-at-slot", str(checkpoint_slot),
                        "--geyser-plugin-config", config, "--geyser-root-witness", witness,
                        "--write-witnessed-checkpoint", target / subtree / "snapshots"], check=True)
        assert (target / subtree / "snapshots" / str(checkpoint_slot) / str(checkpoint_slot)).is_file()
        expected_hash, = observed[(slots[-1], blocks[slots[-1]]["blockhash"])]
        for capture in (False, True):
            clone = work / ("warm-on" if capture else "warm-off")
            shutil.copytree(target, clone)
            # Remove the bulk archive data while retaining its name. Fastboot
            # uses the archive descriptor for discovery but must never unpack it.
            (clone / snapshot.name).write_bytes(b"fixture deliberately lacks archive bytes")
            cmd = [args.ledger_tool, "--ledger", clone, "verify", *index_options,
                   "--use-snapshot-archives-at-startup", "never",
                   "--snapshots", clone / subtree, "--accounts", clone / "ledger_tool" / "accounts",
                   "--full-snapshot-archive-path", clone,
                   "--halt-at-slot", str(slots[-1]), "--geyser-root-witness", witness, "--print-bank-hash"]
            if capture:
                warm_staged = work / "warm-staged"
                warm_config = work / "warm.json"
                warm_config.write_text(json.dumps({"libpath": str(args.plugin.resolve()),
                                       "output_dir": str(warm_staged), "capture_snapshot_accounts": args.compact_archive, **plugin_options}))
                cmd.extend(["--geyser-plugin-config", warm_config])
            assert expected_hash in subprocess.check_output(cmd, text=True)
            if capture:
                if args.compact_archive:
                    _, warm_account = checked_base(args, warm_staged, checkpoint_slot,
                                                   blocks[checkpoint_slot]["blockhash"], updated_account)
                else:
                    assert not list(warm_staged.glob("base-*.holo"))
                for slot in slots[-2:]:
                    assert (warm_staged / f"archive-{slot}.holo").read_bytes() == (original / f"archive-{slot}.holo").read_bytes()
                for item in warm_staged.iterdir():
                    if item.is_file() and item.suffix in (".holo", ".hpack"):
                        other = staged / item.name
                        if other.exists():
                            assert other.read_bytes() == item.read_bytes()
                        else:
                            os.link(item, other)
        if args.compact_archive:
            cold_records, cold_account = checked_base(args, staged, base_slot,
                                                      blocks[base_slot]["blockhash"], initial_account)
        else:
            assert not list(staged.glob("base-*.holo"))
        survivors = work / "survivors"
        survivors.mkdir()
        for item in original.iterdir():
            if item.is_file() and item.suffix in (".holo", ".hpack") and item.name not in (
                    f"archive-{missing}.holo", f"rooted-{missing}.holo"):
                os.link(item, survivors / item.name)
        command = [os.sys.executable, Path(__file__).resolve().parents[1] / "verify_replayed_archive.py",
                   "--reader", args.reader, "--witness", witness, "--staged", staged,
                   "--original", survivors, "--base-slot", str(base_slot), "--halt-at-slot", str(slots[-1])]
        report = json.loads(subprocess.check_output(command))
        assert report["verified_previously_missing"] == [missing] and report["byte_exact_overlap"] == len(slots)-2
        # The untouched original is available for this fixture's withheld slot.
        assert (staged / f"archive-{missing}.holo").read_bytes() == (original / f"archive-{missing}.holo").read_bytes()
        manifest = json.loads(subprocess.check_output([args.reader, staged / f"archive-{missing}.holo"]))
        assert manifest["transactions"] and manifest["changed_accounts"], manifest
        pack = f'data-{manifest["pack_hash"]}.hpack'
        assert (staged / pack).read_bytes() == (original / pack).read_bytes()
        for directory in (staged, original):
            wire = subprocess.check_output([args.reader, "transaction", directory / f"archive-{missing}.holo",
                                           str(tx_index)])
            assert wire == signed_wire
        report["verified_wire_bytes"] = len(signed_wire)
        report["withheld_slot_changed_accounts"] = manifest["changed_accounts"]
        report["warm_checkpoint_slot"] = checkpoint_slot
        report["warm_with_and_without_capture_verified_slots"] = slots[-2:]
        report["warm_final_bank_hash"] = expected_hash
        if args.compact_archive:
            report.update(archive_codec="e8-lz4", native_index=args.compact_index, cold_base_records=cold_records,
                          cold_base_account=cold_account, warm_base_account=warm_account)
        if args.initial_accounts_count is not None:
            report["initial_accounts_count"] = args.initial_accounts_count
        print(json.dumps(report))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("validator", "ledger-tool", "plugin", "reader"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--compact-index", choices=("compact", "compact-file"), default="compact",
                        help="primary index to exercise when --compact-archive is enabled")
    parser.add_argument("--initial-accounts-count", type=int,
                        help="pass an explicit initial account count to each cold and warm ledger replay")
    parser.add_argument("--compact-archive", action="store_true",
                        help="rebuild the compact native index and verify complete e8-lz4 startup bases")
    parser.add_argument("--port", type=int, default=29761)
    run(parser.parse_args())
