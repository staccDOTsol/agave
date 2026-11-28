"""Exercise the compiled SBF registry on a disposable loopback Agave validator."""

import argparse
import base64
import json
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from beneficiary import account, rpc, submit
from solders.instruction import Instruction
from solders.keypair import Keypair
from solders.pubkey import Pubkey


def run(elf, rpc_port, wait_file):
    # This target is the unmodified Memo binary; its own code never calls the registry.
    programs = Path(__file__).resolve().parents[3] / "program-binaries/src/programs"
    memo = programs / "spl_memo-3.0.0.so"
    cli = Path(__file__).resolve().parents[1] / "beneficiary.py"
    url = f"http://127.0.0.1:{rpc_port}"
    registry, target = Keypair().pubkey(), Keypair().pubkey()
    payer, stake, stranger = Keypair(), Keypair(), Keypair()
    with tempfile.TemporaryDirectory(prefix="holosol-registry-") as tmp:
        work = Path(tmp)
        def save(name, key):
            path = work / name
            path.write_text(json.dumps(list(bytes(key))))
            path.chmod(0o600)
            return str(path)
        payer_file, stake_file, stranger_file = save("payer", payer), save("stake", stake), save("stranger", stranger)
        with (work / "log").open("wb") as log:
            validator = subprocess.Popen([
                "solana-test-validator", "--ledger", str(work / "ledger"), "--quiet",
                "--bind-address", "127.0.0.1", "--rpc-port", str(rpc_port),
                "--faucet-port", str(rpc_port + 10), "--gossip-port", str(rpc_port + 11),
                "--dynamic-port-range", f"{rpc_port+20}-{rpc_port+50}",
                "--mint", str(payer.pubkey()), "--bpf-program", str(registry), str(elf),
                "--upgradeable-program", str(target), str(memo), str(payer.pubkey()),
                "--bpf-program", "Stake11111111111111111111111111111111111111", str(programs / "core_bpf_stake-5.1.0.so"),
            ], stdout=log, stderr=log)
            try:
                for _ in range(160):
                    if validator.poll() is not None:
                        raise RuntimeError((work / "log").read_text()[-3000:])
                    try:
                        if (rpc(url, "getHealth", []) == "ok"
                            and rpc(url, "getSlot", [{"commitment": "confirmed"}]) >= 3): break
                    except (ValueError, OSError): pass
                    time.sleep(0.25)
                else: raise RuntimeError("validator did not start")
                subprocess.run([
                    "solana", "create-stake-account", stake_file, "2", "--lockup-epoch", "10",
                    "--custodian", str(Pubkey.default()), "-u", url, "-k", payer_file,
                    "--commitment", "confirmed",
                ], check=True, stdout=subprocess.DEVNULL)
                common = ["--registry", str(registry), "--target", str(target), "--rpc", url, "--fee-payer", payer_file]
                def call(action, auth, extra, expect_success):
                    result = subprocess.run([sys.executable, str(cli), action, "--authority", auth, *common, *extra], text=True, capture_output=True)
                    if (result.returncode == 0) != expect_success:
                        raise AssertionError((action, result.stdout, result.stderr))
                    return json.loads(result.stdout) if expect_success else None
                destination = ["--destination", str(stake.pubkey()), "--withdrawer", str(payer.pubkey()), "--min-lockup-epoch"]
                call("enroll", stranger_file, [*destination, "8"], False)
                call("enroll", payer_file, [*destination, "11"], False)
                # A third party may have already sent lamports to the predictable PDA.
                prefunded = Pubkey.find_program_address([b"registration", bytes(target)], registry)[0]
                subprocess.run(["solana", "transfer", str(prefunded), "0.002", "--allow-unfunded-recipient",
                                "--keypair", payer_file, "--url", url, "--commitment", "confirmed"],
                               check=True, stdout=subprocess.DEVNULL)
                first = call("enroll", payer_file, [*destination, "8"], True)
                record = Pubkey.from_string(first["interval"])
                data = base64.b64decode(account(url, record)["data"][0])
                assert len(data) == 136 and data[:40] == b"HOLBEN01" + bytes(target)
                assert struct.unpack_from("<Q", data, 40)[0] == 0 and data[64:96] == bytes(stake.pubkey())
                call("enroll", payer_file, [*destination, "8"], False)
                call("exit", stranger_file, [], False)
                sigs = [submit(url, Instruction(target, b"holosol test", []), payer, payer) for _ in range(3)]
                end = call("exit", payer_file, [], True)
                assert end["interval"] == first["interval"]
                status = rpc(url, "getSignatureStatuses", [[end["signature"]]])["value"][0]
                exit_slot = struct.unpack_from("<Q", base64.b64decode(account(url, record)["data"][0]), 56)[0]
                assert exit_slot == (status["slot"] // 1_512_000 + 2) * 1_512_000
                call("exit", payer_file, [], False)
                call("enroll", payer_file, [*destination, "8"], False)
                print(json.dumps({"rpc": url, "registry": str(registry), "target": str(target),
                                  "beneficiary": str(stake.pubkey()), "interval": str(record),
                                  "enroll": first["signature"], "calls": sigs, "exit": end["signature"],
                                  "start": struct.unpack_from("<Q", data, 48)[0], "end": exit_slot}), flush=True)
                if wait_file:
                    while not wait_file.exists(): time.sleep(1)
            finally:
                validator.terminate()
                try: validator.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    validator.kill()
                    validator.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("elf", type=Path)
    parser.add_argument("--rpc-port", type=int, default=18699)
    parser.add_argument("--wait-file", type=Path, help="keep the validator available until this file exists")
    args = parser.parse_args()
    run(args.elf.resolve(strict=True), args.rpc_port, args.wait_file)
