"""Run the release rule and registry on two disposable loopback Agave ledgers."""
import argparse
import base64
import contextlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from solders.hash import Hash
from solders.instruction import Instruction
from solders.keypair import Keypair
from solders.pubkey import Pubkey
from solders.transaction import Transaction

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "holosol/registry"))
from beneficiary import account, rpc

STAKE = "Stake11111111111111111111111111111111111111"
SINK = "9t5JYz4VbCC4wFiWaTiBoSdkjbVRoaHHBX7veeBw3Bnp"
REGISTRY = "48VmcJqcBoZFoiFw4CpgPzND2eMYtPHb67L69ptwcUW2"
INCINERATOR = Pubkey.from_string("1nc1nerator11111111111111111111111111111111")


def until(read, timeout=70):
    stop = time.monotonic() + timeout
    while time.monotonic() < stop:
        try:
            result = read()
            if result:
                return result
        except (OSError, ValueError):
            pass
        time.sleep(0.25)
    raise TimeoutError(f"timeout after {timeout}s")


@contextlib.contextmanager
def node(binary, work, port, mint, extra, *, launcher=None, plugin=None, archive=None):
    url = f"http://127.0.0.1:{port}"
    work.mkdir()
    with (work / "start.log").open("wb") as output:
        command = [binary, "--ledger", work / "ledger", "--quiet", "--bind-address", "127.0.0.1",
                   "--rpc-port", str(port), "--faucet-port", str(port + 5),
                   "--gossip-port", str(port + 6), "--dynamic-port-range", f"{port + 10}-{port + 50}",
                   "--mint", str(mint), *extra]
        environment = os.environ.copy()
        if launcher and plugin:
            environment.update(HOLOSOL_VALIDATOR_BIN=str(binary.resolve()), HOLOSOL_GEYSER_LIB=str(plugin.resolve()))
            command = [launcher, "validator", "--archive", archive, "--", *command[1:]]
        process = subprocess.Popen(command, env=environment, stdout=output, stderr=output)
        def started():
            if process.poll() is not None:
                logs = [work / "start.log", work / "ledger/validator.log"]
                raise RuntimeError("\n".join(p.read_text(errors="replace")[-3500:] for p in logs if p.is_file()))
            return rpc(url, "getSlot", [{"commitment": "confirmed"}]) >= 2
        try:
            until(started)
            yield url
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def genesis_account(directory, key, value):
    path = directory / f"{key}.json"
    path.write_text(json.dumps({"pubkey": key, "account": value}))
    return ["--account", key, path]


def confirmed_meta(url, signature):
    result = until(lambda: rpc(url, "getTransaction", [signature, {
        "commitment": "confirmed", "encoding": "json", "maxSupportedTransactionVersion": 1}]))
    return result["slot"], result["meta"]


def run(args):
    payer, app = Keypair(), Keypair().pubkey()
    with tempfile.TemporaryDirectory(prefix="holosol-native-") as tmp:
        work = Path(tmp)
        with node(args.validator, work / "source", args.port, payer.pubkey(), []) as url:
            vote = rpc(url, "getVoteAccounts", [])["current"][0]["votePubkey"]
            vote_account = account(url, vote)
            genesis_stake_key = Keypair.from_bytes(bytes(json.loads(
                (work / "source/ledger/stake-account-keypair.json").read_text()))).pubkey()
            sink = account(url, genesis_stake_key)
            state = bytearray(base64.b64decode(sink["data"][0]))
            assert len(state) >= 200 and state[:4] == bytes([2, 0, 0, 0])
            assert state[124:156] == bytes(Pubkey.from_string(vote))
            # Retain the native vote and stake layout from this validator. Restrict
            # the extra vote account to 1 SOL so the new leader can finalize alone.
            state[12:76] = bytes(INCINERATOR) * 2
            state[76:124] = bytes(48)
            struct.pack_into("<Q", state, 156, 1_000_000_000)
            sink["data"] = [base64.b64encode(state).decode(), "base64"]
            sink["lamports"] = 1_000_000_000 + max(1, rpc(url, "getMinimumBalanceForRentExemption", [len(state)]))
        memo = ROOT / "program-binaries/src/programs/spl_memo-3.0.0.so"
        extras = [*genesis_account(work, vote, vote_account), *genesis_account(work, SINK, sink),
                  "--bpf-program", REGISTRY, args.registry_elf,
                  "--upgradeable-program", str(app), memo, str(payer.pubkey())]
        if args.plugin and not args.follower:
            config = work / "plugin.json"
            config.write_text(json.dumps({"libpath": str(args.plugin.resolve()), "output_dir": str(work / "observations")}))
            extras += ["--geyser-plugin-config", config]
        keyfile = work / "test-payer.json"
        keyfile.touch(mode=0o600)
        keyfile.write_text(json.dumps(list(bytes(payer))))
        with node(args.validator, work / "active", args.port + 70, payer.pubkey(), extras,
                  launcher=args.follower, plugin=args.plugin, archive=work / "observations") as url:
            stake_key = Keypair()
            stake_file = work / "test-app-stake.json"
            stake_file.touch(mode=0o600)
            stake_file.write_text(json.dumps(list(bytes(stake_key))))
            subprocess.run(["solana", "create-stake-account", stake_file, "2", "-u", url, "-k", keyfile,
                            "--commitment", "confirmed"], check=True, stdout=subprocess.DEVNULL)
            registration = subprocess.check_output([sys.executable, ROOT / "holosol/registry/beneficiary.py",
                "enroll", "--registry", REGISTRY, "--target", str(app), "--authority", keyfile,
                "--destination", str(stake_key.pubkey()), "--withdrawer", str(payer.pubkey()), "--min-lockup-epoch", "0",
                "--rpc", url], text=True)
            start, _ = confirmed_meta(url, json.loads(registration)["signature"])
            until(lambda: rpc(url, "getSlot", [{"commitment":"confirmed"}]) > start)
            if args.follower:
                follow = [args.follower, "follow", "--rpc", url, "--registry", REGISTRY, "--state", work / "follower"]
                initial = subprocess.check_output([*follow, "--blocks", "0"], text=True)
                anchor = int(re.search(r"finalized root (\d+) \(", initial).group(1))
            original = account(url, stake_key.pubkey())["lamports"]
            sink_start = account(url, SINK)["lamports"]
            blockhash = rpc(url, "getLatestBlockhash", [{"commitment":"confirmed"}])["value"]["blockhash"]
            instructions = [Instruction(app, bytes([65 + i]), []) for i in range(4)]
            tx = Transaction.new_signed_with_payer(instructions, payer.pubkey(), [payer], Hash.from_string(blockhash))
            sig = rpc(url, "sendTransaction", [base64.b64encode(bytes(tx)).decode(),
                                               {"encoding":"base64", "preflightCommitment":"confirmed"}])
            slot, meta = confirmed_meta(url, sig)
            assert meta["err"] is None and meta["fee"] == 5125, meta
            assert meta["preBalances"][0] - meta["postBalances"][0] == 5125, meta
            assert account(url, stake_key.pubkey())["lamports"] == original + 63
            # Other transactions (e.g. votes) can independently credit the network.
            assert account(url, SINK)["lamports"] >= sink_start + 62
            if args.plugin:
                directory = work / "observations"
                archive = directory / f"archive-{slot}.holo"
                until(lambda: archive.exists())
                block = rpc(url, "getBlock", [slot, {"commitment":"confirmed", "transactionDetails":"signatures",
                                                      "maxSupportedTransactionVersion":1}])
                index = block["signatures"].index(sig)
                reader = args.plugin.parent / "holosol-geyser-read"
                recovered = subprocess.check_output([reader, "transaction", archive, str(index)])
                assert recovered == bytes(tx), "archived transaction differs from the signed wire message"
                records = subprocess.check_output([reader, "records", archive], text=True)
                updated = [json.loads(line) for line in records.splitlines()]
                saved = next(row for row in updated if row.get("pubkey") == str(stake_key.pubkey()))
                assert saved["lamports"] == original + 63
                assert saved["data_base64"] == account(url, stake_key.pubkey())["data"][0]
            if args.follower:
                until(lambda: rpc(url, "getSlot", [{"commitment":"finalized"}]) >= slot)
                children = rpc(url, "getBlocks", [anchor + 1, slot, {"commitment":"finalized"}])
                result = subprocess.check_output([*follow, "--blocks", str(len(children))], text=True)
                assert str(stake_key.pubkey()) in result and re.search(
                    re.escape(str(stake_key.pubkey())) + r'["]?: 63', result), result
            print(json.dumps({"slot":slot,"ordinary_fee":5000,"surcharge":125,"app_stake_credit":63,
                              "network_allocation":62,"geyser_root_verified":bool(args.plugin)}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--validator", type=Path, default=ROOT / "target/debug/solana-test-validator")
    parser.add_argument("--registry-elf", type=Path, default=ROOT / "holosol/registry/target/deploy/holosol_registry.so")
    parser.add_argument("--plugin", type=Path)
    parser.add_argument("--follower", type=Path)
    parser.add_argument("--port", type=int, default=19340)
    run(parser.parse_args())
