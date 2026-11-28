#!/usr/bin/env python3
"""Set or schedule the end of an app beneficiary using its live upgrade authority."""

import argparse
import base64
import json
import struct
import sys
import time
from pathlib import Path
from urllib.request import Request, urlopen

from solders.hash import Hash
from solders.instruction import AccountMeta, Instruction
from solders.keypair import Keypair
from solders.pubkey import Pubkey
from solders.transaction import Transaction


UPGRADEABLE = Pubkey.from_string("BPFLoaderUpgradeab1e11111111111111111111111")
LOADER_V4 = Pubkey.from_string("LoaderV411111111111111111111111111111111111")
SYSTEM = Pubkey.default()


def rpc(url, method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    request = Request(url, data=body, headers={"Content-Type": "application/json"})
    with urlopen(request, timeout=20) as response:
        reply = json.load(response)
    if "error" in reply:
        raise ValueError(f"{method} failed: {reply['error']}")
    return reply["result"]


def account(url, key):
    return rpc(url, "getAccountInfo", [str(key), {"encoding": "base64", "commitment": "confirmed"}])["value"]


def keypair(path):
    return Keypair.from_bytes(bytes(json.loads(Path(path).read_text())))


def submit(url, instruction, payer, authority):
    hash_text = rpc(url, "getLatestBlockhash", [{"commitment": "confirmed"}])["value"]["blockhash"]
    signers = [payer] if payer.pubkey() == authority.pubkey() else [payer, authority]
    tx = Transaction.new_signed_with_payer([instruction], payer.pubkey(), signers, Hash.from_string(hash_text))
    signature = rpc(url, "sendTransaction", [
        base64.b64encode(bytes(tx)).decode(), {"encoding": "base64", "preflightCommitment": "confirmed"}
    ])
    for _ in range(120):
        status = rpc(url, "getSignatureStatuses", [[signature]])["value"][0]
        if status:
            if status["err"]:
                raise ValueError(f"{signature} failed: {status['err']}")
            if status["confirmationStatus"] in ("confirmed", "finalized"):
                return signature
        time.sleep(0.5)
    raise ValueError(f"Confirmation timed out for {signature}; inspect the signature before retrying")


def manage(args):
    authority = keypair(args.authority)
    payer = keypair(args.fee_payer) if args.fee_payer else authority
    target, registry = args.target, args.registry
    target_info = account(args.rpc, target)
    if not target_info or not target_info["executable"]:
        raise ValueError("target must be an executable account")
    owner = Pubkey.from_string(target_info["owner"])
    if owner == UPGRADEABLE:
        data = base64.b64decode(target_info["data"][0])
        if len(data) < 36 or data[:4] != bytes([2, 0, 0, 0]):
            raise ValueError("invalid loader-v3 program state")
        proof = [AccountMeta(Pubkey.from_bytes(data[4:36]), False, False)]
    elif owner == LOADER_V4:
        proof = []
    else:
        raise ValueError("direct setup requires a loader-v3 or loader-v4 upgrade authority")

    head = Pubkey.find_program_address([b"registration", bytes(target)], registry)[0]
    previous = account(args.rpc, head)
    serial = 0
    if previous and previous["owner"] != str(SYSTEM):
        raw = base64.b64decode(previous["data"][0])
        if previous["owner"] != str(registry) or len(raw) != 56 or raw[:40] != b"HOLHED01" + bytes(target):
            raise ValueError("unexpected registry head account")
        serial = struct.unpack_from("<Q", raw, 40)[0] + (args.action == "enroll")
    interval = Pubkey.find_program_address(
        [b"beneficiary", bytes(target), struct.pack("<Q", serial)], registry
    )[0]
    accounts = [
        AccountMeta(target, False, False), AccountMeta(authority.pubkey(), True, False),
        AccountMeta(head, False, True), AccountMeta(interval, False, True),
    ]
    if args.action == "enroll":
        data = b"\x00" + bytes(args.withdrawer) + struct.pack("<Q", args.min_lockup_epoch)
        accounts.insert(0, AccountMeta(payer.pubkey(), True, True))
        accounts.extend([AccountMeta(args.destination, False, False), AccountMeta(SYSTEM, False, False)])
    else:
        data = b"\x01"
    signature = submit(args.rpc, Instruction(registry, data, accounts + proof), payer, authority)
    return {"signature": signature, "head": str(head), "interval": str(interval)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    for action in ("enroll", "exit"):
        sub = actions.add_parser(action)
        sub.add_argument("--rpc", required=True)
        sub.add_argument("--registry", required=True, type=Pubkey.from_string)
        sub.add_argument("--target", required=True, type=Pubkey.from_string)
        sub.add_argument("--authority", required=True, help="path to the current program upgrade authority keypair")
        sub.add_argument("--fee-payer", help="optional separate payer keypair path")
        if action == "enroll":
            sub.add_argument("--destination", type=Pubkey.from_string, required=True, help="native stake account")
            sub.add_argument("--withdrawer", type=Pubkey.from_string, required=True)
            sub.add_argument("--min-lockup-epoch", type=int, required=True)
    try:
        print(json.dumps(manage(parser.parse_args())))
    except (ValueError, OSError, KeyError, struct.error) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
