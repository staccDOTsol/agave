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


def run(args):
    with tempfile.TemporaryDirectory(prefix="holosol-native-replay-") as name:
        work = Path(name)
        account = work / "fixture.json"
        account.write_text(json.dumps({"pubkey": ACCOUNT, "account": {
            "executable": False, "lamports": 25000000, "owner": SYSTEM,
            "rentEpoch": 0, "data": ["AQID", "base64"]}}))
        ledger = work / "ledger"
        with node(args, work, "live", account) as (original, process, log):
            snapshot = wait(process, lambda: next(ledger.glob("snapshot-*.tar.zst"), None), log)
            base_slot = int(snapshot.name.split("-")[1])
            # The faucet signs a real transfer on this private loopback cluster.
            signature = rpc(args.port, "requestAirdrop", [ACCOUNT, 1000000])
            def finalized_transfer():
                result = rpc(args.port, "getSignatureStatuses", [[signature]])["value"][0]
                if result and result["confirmationStatus"] == "finalized":
                    assert result["err"] is None
                    return result["slot"]
            missing = wait(process, finalized_transfer, log)
            assert missing > base_slot
            tx = rpc(args.port, "getTransaction", [signature, {"commitment": "finalized",
                     "encoding": "base64", "maxSupportedTransactionVersion": 0}])
            signed_wire = base64.b64decode(tx["transaction"][0], validate=True)
            signatures = rpc(args.port, "getBlock", [missing, {"commitment": "finalized",
                             "transactionDetails": "signatures", "rewards": False}])["signatures"]
            tx_index = signatures.index(signature)
            wait(process, lambda: (original / f"archive-{missing + 2}.holo").exists(), log)
            slots = rpc(args.port, "getBlocks", [base_slot, missing + 2, {"commitment": "finalized"}])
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
                          "output_dir": str(staged), "capture_snapshot_accounts": False}))
        subprocess.run([args.ledger_tool, "--ledger", target, "verify",
                        "--use-snapshot-archives-at-startup", "always", "--halt-at-slot", str(slots[-1]),
                        "--geyser-plugin-config", config, "--geyser-root-witness", witness], check=True)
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
        print(json.dumps(report))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("validator", "ledger-tool", "plugin", "reader"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--port", type=int, default=29761)
    run(parser.parse_args())
