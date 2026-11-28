#!/usr/bin/env python3
"""Round-trip full account bytes from both genesis and a real cold snapshot restore."""
import argparse
import base64
import contextlib
import json
from pathlib import Path
import subprocess
import tempfile
import time
import urllib.request


ACCOUNT = "3Ev3nG4fEZam1zRezKjMi7gHphyHboPvX5WXHF2NxBSR"
SYSTEM = "11111111111111111111111111111111"


def rpc(port, method, params):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}",
        json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode(),
        {"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=3) as response:
        result = json.load(response)
    if "error" in result:
        raise RuntimeError(result["error"])
    return result["result"]


def wait(process, check, log):
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(log.read_text()[-4000:])
        result = check()
        if result:
            return result
        time.sleep(0.2)
    raise RuntimeError(f"timed out waiting for {check}, {log.read_text()[-2000:]}")


@contextlib.contextmanager
def node(args, work, phase, account_file):
    ledger = work / "ledger"
    output = work / phase
    config = work / f"{phase}.json"
    settings = {"libpath": str(args.plugin.resolve()), "output_dir": str(output)}
    if codec := getattr(args, "archive_codec", None):
        settings["archive_codec"] = codec
    config.write_text(json.dumps(settings))
    command = [args.validator, "--quiet", "--ledger", ledger, "--geyser-plugin-config", config,
               "--account", ACCOUNT, account_file, "--mint", "6CbuN3ssK9RrBPbZGLQLTLfxMuYMShdpwTX7DUTsUdFS",
               "--rpc-port", str(args.port), "--faucet-port", str(args.port + 5),
               "--gossip-port", str(args.port + 6), "--bind-address", "127.0.0.1",
               "--dynamic-port-range", f"{args.port + 10}-{args.port + 50}"]
    log = work / f"{phase}.log"
    with log.open("wb") as handle:
        process = subprocess.Popen(command, stdout=handle, stderr=handle)
        try:
            yield output, process, log
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def run(args):
    data = bytes(range(256)) * 4
    value = {"data": [base64.b64encode(data).decode(), "base64"], "owner": SYSTEM,
             "lamports": 42_000_000, "executable": False, "rentEpoch": (1 << 64) - 1}
    with tempfile.TemporaryDirectory(prefix="holosol-geyser-cold-") as tmp:
        work = Path(tmp)
        fixture = work / "account.json"
        fixture.write_text(json.dumps({"pubkey": ACCOUNT, "account": value}))
        for phase in ["genesis", "restored"]:
            with node(args, work, phase, fixture) as (output, process, log):
                base = wait(process, lambda: next(output.glob("base-*.holo"), None), log)
                summary = json.loads(subprocess.check_output([args.reader, base]))
                slot = summary["slot"]
                assert (slot == 0 if phase == "genesis" else slot >= 100), summary
                if slot:
                    block = rpc(args.port, "getBlock", [slot, {"commitment": "finalized", "transactionDetails": "none", "rewards": False}])
                    assert block["blockhash"] == summary["blockhash"], summary
                account = json.loads(subprocess.check_output([args.reader, "account", ACCOUNT, base]))
                observed = rpc(args.port, "getAccountInfo", [ACCOUNT, {"encoding": "base64", "commitment": "finalized"}])["value"]
                assert observed["data"][0] == value["data"][0] == account["data_base64"]
                assert observed["owner"] == value["owner"] == account["owner"]
                assert observed["lamports"] == value["lamports"] == account["lamports"]
                assert observed["executable"] == value["executable"] == account["executable"]
                assert observed["rentEpoch"] == value["rentEpoch"] == account["rent_epoch"]
                print(json.dumps({"base": phase, "slot": slot, "account_bytes": len(data), "base_records": summary["records"]}), flush=True)
                if phase == "genesis":
                    def first_roots():
                        roots = sorted(output.glob("archive-*.holo"),
                                       key=lambda path: int(path.stem.split("-")[1]))
                        return roots[:4] if len(roots) >= 4 else None

                    roots = wait(process, first_roots, log)
                    slots = [path.stem.split("-")[1] for path in roots]
                    volume = subprocess.check_output(
                        [args.reader, "compact", output, work / "sealed", *slots[1:3]],
                        text=True).strip()
                    cold_inputs = [roots[0], volume, roots[3]]
                    clock = "SysvarC1ock11111111111111111111111111111111"
                    for address in (ACCOUNT, clock):
                        command = [args.reader, "account", address, base]
                        hot = subprocess.check_output(command + roots)
                        cold = subprocess.check_output(command + cold_inputs)
                        assert cold == hot, address
                        state = json.loads(cold)
                        if address == clock:
                            assert state["source_slot"] == int(slots[-1]), state
                            # End on the volume too, so a later hot clock update
                            # cannot hide a missed cold write.
                            sealed = subprocess.check_output(command + cold_inputs[:2])
                            assert sealed == subprocess.check_output(command + roots[:3])
                            assert json.loads(sealed)["source_slot"] == int(slots[2])
                        else:
                            assert state == account
                    print(json.dumps({"mixed_archive_slots": slots, "verified_accounts": 2}), flush=True)
                    wait(process, lambda: next((work / "ledger").glob("snapshot-*.tar.zst"), None), log)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("validator", "plugin", "reader"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--port", type=int, default=19630)
    run(parser.parse_args())
