"""Collect finalized signed transactions and account-size proxies for the archive benchmark."""
import argparse
import base64
import collections
import json
from pathlib import Path
import time
import urllib.error
import urllib.request

from solders.transaction import VersionedTransaction


def rpc(url, method, params):
    request = urllib.request.Request(
        url, json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)).encode(),
        {"Content-Type": "application/json", "Accept-Encoding": "identity"})
    for retry in range(6):
        try:
            with urllib.request.urlopen(request, timeout=60) as reply:
                body = json.load(reply)
            if "error" in body:
                raise ValueError(f"{method}: {body['error']}")
            return body["result"]
        except urllib.error.HTTPError as error:
            if error.code not in (429, 502, 503, 504) or retry == 5:
                raise
            time.sleep(max(2 ** retry, int(error.headers.get("Retry-After", 0))))


def transaction(row, writes):
    wire = row["transaction"][0]
    meta = row["meta"]
    message = VersionedTransaction.from_bytes(base64.b64decode(wire)).message
    loaded = meta["loadedAddresses"]
    keys = list(map(str, message.account_keys))
    header = message.header
    signed = header.num_required_signatures
    candidates = (
        keys[:signed - header.num_readonly_signed_accounts]
        + keys[signed:len(keys) - header.num_readonly_unsigned_accounts]
        + loaded["writable"]
    )
    # Failed transactions usually retain only the payer. Nonce rollback, sysvars,
    # rewards, runtime key demotion and off-transaction writes need real Geyser data.
    writes.update(candidates if meta["err"] is None else keys[:1])
    return dict(wire=wire, loaded=loaded, ok=meta["err"] is None, fee=meta["fee"])


def collect(args):
    get = lambda method, params: rpc(args.rpc, method, params)
    commitment = {"commitment": "finalized"}
    slots = get("getBlocks", [args.first_slot, args.first_slot + args.slots - 1, commitment])
    if not slots:
        raise ValueError("no finalized blocks in range")
    blocks = []
    all_keys = set()
    for slot in slots:
        raw = get("getBlock", [slot, {**commitment, "encoding": "base64", "transactionDetails": "full",
                                     "maxSupportedTransactionVersion": 1, "rewards": False}])
        writes = collections.Counter()
        txs = [transaction(row, writes) for row in raw["transactions"]]
        blocks.append(dict(slot=slot, parent=raw["parentSlot"], parent_hash=raw["previousBlockhash"],
                           hash=raw["blockhash"], time=raw["blockTime"], txs=txs, writes=writes))
        all_keys.update(writes)
    keys = sorted(all_keys)
    spaces = {}
    contexts = []
    for i in range(0, len(keys), 100):
        batch = keys[i:i + 100]
        reply = get("getMultipleAccounts", [batch, {**commitment, "encoding": "base64",
                                                   "dataSlice": {"offset": 0, "length": 0},
                                                   "minContextSlot": slots[-1]}])
        contexts.append(reply["context"]["slot"])
        spaces.update((key, None if account is None else account["space"])
                      for key, account in zip(batch, reply["value"], strict=True))
    performance = get("getRecentPerformanceSamples", [60])
    parent_time = get("getBlockTime", [blocks[0]["parent"]])
    tape = dict(blocks=blocks, spaces=spaces, context=[min(contexts), max(contexts)] if contexts else [],
                parent_time=parent_time, performance=performance)
    args.out.write_text(json.dumps(tape, separators=(",", ":")))
    print(json.dumps(dict(first=slots[0], last=slots[-1], blocks=len(blocks),
                          transactions=sum(len(b["txs"]) for b in blocks), keys=len(keys),
                          absent=sum(n is None for n in spaces.values()), account_slot_range=tape["context"])))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--rpc", default="https://api.mainnet-beta.solana.com")
    p.add_argument("--first-slot", type=int, required=True)
    p.add_argument("--slots", type=int, default=12)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    if args.slots < 1:
        p.error("--slots must be positive")
    collect(args)
