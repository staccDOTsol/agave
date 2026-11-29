#!/usr/bin/env python3
"""Compare a witnessed ledger-tool run with original frozen Bank fields."""

import argparse
import gzip
import hashlib
import json
import re
from pathlib import Path


FIELDS = ('bank_hash', 'blockhash', 'capitalization', 'accounts_lt_hash_checksum', 'signature_count')
BANK = re.compile(
    r'^\[[^\]]+ INFO\s+solana_runtime::bank\] bank frozen: (?P<slot>\d+) '
    r'hash: (?P<bank_hash>\w+) signature_count: (?P<signature_count>\d+) '
    r'last_blockhash: (?P<blockhash>\w+) capitalization: (?P<capitalization>\d+), '
    r'accounts_lt_hash checksum: (?P<accounts_lt_hash_checksum>\w+), stats:'
)


def open_text(path):
    return gzip.open(path, 'rt') if path.suffix == '.gz' else path.open()


def check(witness, log, base, halt):
    if halt <= base:
        raise ValueError('the halt slot must follow the base')
    expected = {}
    previous = None
    with open_text(witness) as stream:
        for line in stream:
            row = json.loads(line)
            slot = row['slot']
            if base <= slot <= halt:
                if previous is None and slot != base:
                    raise ValueError(f'missing restored Bank {base}')
                if previous is not None and (slot <= previous or row['parent_slot'] != previous):
                    raise ValueError(f'witness chain breaks at {slot}, previous Bank {previous}')
                expected[slot] = tuple(row[k] for k in FIELDS)
                previous = slot
    if previous != halt:
        raise ValueError(f'witness ends at {previous}, requested {halt}')
    seen = set()
    with open_text(log) as stream:
        for line in stream:
            frozen = BANK.match(line)
            if not frozen:
                continue
            slot = int(frozen['slot'])
            if not base <= slot <= halt:
                continue
            if slot not in expected:
                raise ValueError(f'unexpected frozen Bank at {slot}')
            for field, original in zip(FIELDS, expected[slot]):
                value = frozen[field]
                if field in ('capitalization', 'signature_count'):
                    value = int(value)
                if value != original:
                    raise ValueError(f'{field} differs at Bank {slot}: {value} vs {original}')
            seen.add(slot)
    missing = expected.keys() - seen
    if missing:
        raise ValueError(f'missing {len(missing)} frozen Banks in the native log, first {min(missing)}')
    # The published trial digest covers successors in witnessed order. The
    # restored base is compared above and has its own hash in the report.
    digest = hashlib.sha256()
    for slot, values in expected.items():
        if slot != base:
            digest.update((json.dumps([slot, *values], separators=(',', ':')) + '\n').encode())
    return {
        'base': base,
        'base_bank_hash': expected[base][0],
        'halt': halt,
        'verified_successors': len(expected) - 1,
        'original_replay_fields_sha256': digest.hexdigest(),
    }


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--witness', required=True, type=Path)
    parser.add_argument('--log', required=True, type=Path)
    parser.add_argument('--base-slot', required=True, type=int)
    parser.add_argument('--halt-at-slot', required=True, type=int)
    args = parser.parse_args()
    try:
        report = check(args.witness, args.log, args.base_slot, args.halt_at_slot)
    except (ValueError, KeyError, OSError) as error:
        parser.exit(1, f'{error}\n')
    print(json.dumps(report))
