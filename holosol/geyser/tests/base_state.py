#!/usr/bin/env python3
"""Audit a real cold snapshot capture against its original validator's frozen Bank."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from snapshot import ACCOUNT, SYSTEM, node, wait


FROZEN = re.compile(
    r"bank frozen: (\d+) hash: (\w+) signature_count: \d+ last_blockhash: (\w+) "
    r"capitalization: (\d+), accounts_lt_hash checksum: (\w+)"
)


def run(args):
    args.archive_codec = "e8-lz4"
    os.environ["RUST_LOG"] = "warn,solana_runtime::bank=info"
    with tempfile.TemporaryDirectory(prefix="holosol-base-state-") as directory:
        work = Path(directory)
        account = work / "account.json"
        account.write_text(json.dumps({"pubkey": ACCOUNT, "account": {
            "lamports": 42000000, "data": ["AQID", "base64"], "owner": SYSTEM,
            "executable": False, "rentEpoch": 0}}))
        ledger = work / "ledger"
        with node(args, work, "live", account) as (_, process, log):
            wait(process, lambda: next(ledger.glob("snapshot-*.tar.zst"), None), log)
        original = (ledger / "validator.log").read_text()
        with node(args, work, "restored", account) as (capture, process, log):
            base = wait(process, lambda: next(capture.glob("base-*.holo"), None), log)
        manifest = json.loads(subprocess.check_output([args.reader, base]))
        slot = manifest["slot"]
        matches = {(bank_hash, blockhash, int(cap), checksum)
                   for n, bank_hash, blockhash, cap, checksum in FROZEN.findall(original)
                   if int(n) == slot and blockhash == manifest["blockhash"]}
        assert slot > 0 and len(matches) == 1, (slot, manifest["blockhash"], len(matches),
                [line[-700:] for line in original.splitlines() if f"bank frozen: {slot} " in line][:2])
        bank, block, cap, checksum = matches.pop()
        frozen = {"slot": slot, "bank_hash": bank, "blockhash": block,
                  "capitalization": cap, "accounts_lt_hash_checksum": checksum}
        witness = work / "witness.jsonl"
        witness.write_text(json.dumps(frozen) + "\n")
        cmd = [args.reader, "audit-base", base, witness, work]
        report = json.loads(subprocess.check_output(cmd))
        assert all(report[k] == value for k, value in frozen.items())
        assert report["records"] == manifest["records"]
        if args.evidence_directory:
            args.evidence_directory.mkdir(parents=True, exist_ok=False)
            pack = base.parent / f"data-{manifest['pack_hash']}.hpack"
            for source in (witness, base, pack):
                shutil.copyfile(source, args.evidence_directory / source.name)
        for field, wrong in (("capitalization", cap + 1), ("accounts_lt_hash_checksum", SYSTEM)):
            witness.write_text(json.dumps({**frozen, field: wrong}) + "\n")
            rejected = subprocess.run(cmd, capture_output=True, text=True)
            assert rejected.returncode != 0 and "startup state differs" in rejected.stderr
        print(json.dumps({**report, "incorrect_capitalization_and_checksum_rejected": True}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("validator", "plugin", "reader"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--evidence-directory", type=Path, help="save the startup pack, manifest and independent Bank witness to a new directory")
    parser.add_argument("--port", type=int, default=29380)
    run(parser.parse_args())
