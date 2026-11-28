#!/usr/bin/env python3
"""Validate every staged replay delta and compare surviving original archive bytes."""

import argparse
import json
from pathlib import Path
import subprocess


def require(condition, message):
    if not condition:
        raise ValueError(message)


def compare_files(left, right):
    with left.open("rb") as a, right.open("rb") as b:
        while True:
            chunk = a.read(1024 * 1024)
            require(chunk == b.read(1024 * 1024), f"byte mismatch in {left} and {right}")
            if not chunk:
                return


def check(args):
    base = None
    overlap = 0
    missing = []
    with args.witness.open() as source:
        for line in source:
            row = json.loads(line)
            slot = row["slot"]
            if slot < args.base_slot:
                continue
            if slot > args.halt_at_slot:
                break
            require(row.get("bank_hash") and row.get("blockhash"), f"incomplete witness at {slot}")
            if base is None:
                require(slot == args.base_slot, "missing authenticated base in witness")
                base = row
                continue
            require(row["parent_slot"] == base["slot"] and slot > base["slot"],
                    f"discontinuous witness at {slot}")
            archive = f"archive-{slot}.holo"
            summary = f"rooted-{slot}.holo"
            path = args.staged / archive
            manifest = json.loads(subprocess.check_output([args.reader, path]))
            require(manifest["format"] == "holosol-rooted-archive-v1"
                    and manifest["slot"] == slot and manifest["blockhash"] == row["blockhash"]
                    and manifest["parent_slot"] == base["slot"]
                    and manifest["parent_blockhash"] == base["blockhash"],
                    f"archive disagrees with signed block ancestry at {slot}")
            subprocess.run([args.reader, "verify", path], check=True)
            # The observation and full archive describe the same bank. The full
            # archive adds the pack hash and byte length to the observation.
            observation = json.loads(subprocess.check_output([args.reader, args.staged / summary]))
            expected = dict(manifest)
            del expected["pack_hash"], expected["pack_bytes"]
            expected["format"] = "holosol-rooted-observation-v1"
            require(observation == expected, f"staged observation differs at {slot}")
            pack = f'data-{manifest["pack_hash"]}.hpack'
            if (args.original / archive).exists():
                compare_files(path, args.original / archive)
                compare_files(args.staged / pack, args.original / pack)
                overlap += 1
            else:
                missing.append(slot)
            if (args.original / summary).exists():
                compare_files(args.staged / summary, args.original / summary)
            base = row
    require(base and base["slot"] == args.halt_at_slot, "witness stopped before requested tip")
    require(overlap, "no independently archived overlap for a byte comparison")
    return {"base": args.base_slot, "tip": args.halt_at_slot, "byte_exact_overlap": overlap,
            "verified_previously_missing": missing}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("reader", "witness", "staged", "original"):
        parser.add_argument("--" + name, required=True, type=Path)
    for name in ("base-slot", "halt-at-slot"):
        parser.add_argument("--" + name, required=True, type=int)
    print(json.dumps(check(parser.parse_args())))
