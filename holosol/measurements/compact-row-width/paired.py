import hashlib
import json
import os
from pathlib import Path
import re
import resource
import statistics
import subprocess
import time

from argparse import ArgumentParser

parser = ArgumentParser(description="Compare two native accounts-db test executables on identical account locators.")
parser.add_argument("--wide", type=Path, required=True)
parser.add_argument("--narrow", type=Path, required=True)
parser.add_argument("--fixtures", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
args = parser.parse_args()
binaries = {"wide": args.wide.resolve(), "narrow": args.narrow.resolve()}
data = args.fixtures.resolve()
cases = {
    "dense": (2, "native-sample.bin", None, None),
    "sparse": (8192, "native-sample.bin", None, None),
    "ordered": (8192, "sample-with-trace.bin", "trace-ordered-hits.bin", None),
    "mixed": (8192, "sample-before-writes.bin", None, "trace-native-writes.bin"),
}
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
hashes = {k: digest(b) for k, b in binaries.items()}
assert hashes["wide"] != hashes["narrow"]
evidence = {p: digest(data / p) for case in cases.values() for p in case[1:] if p}
test_namespace = "accounts_index::compact::tests::"
result = {
    "start": time.time(), "affinity": sorted(os.sched_getaffinity(0)),
    "base_commit": "d2d650a3af5660eae070250571fab23d24b31328",
    "candidate_commit": "e66c690f4453da69c3c818b4c833b618475fa305",
    "bins_offset": 178, "binaries_sha256": hashes,
    "fixture_sha256": evidence, "tests": {}, "measurements": [],
}
assert len(result["affinity"]) == 1, "pin the runner to one CPU with taskset"
for variant, binary in binaries.items():
    proc = subprocess.run([binary, test_namespace, "--test-threads=1", "--nocapture"],
                          check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    result["tests"][variant] = proc.stdout
    if variant == "narrow":
        assert "a_bin_promotes_exactly_at_the_first_unrepresentable_offset ... ok" in proc.stdout
    assert "native_compact_restore_fork_reclaim_shrink_and_deletion_match_unlimited ... ok" in proc.stdout

def run(case, variant, trial):
    bins, sample, trace, writes = cases[case]
    env = dict(os.environ, HOLOSOL_NATIVE_INDEX_MODE="compact", HOLOSOL_NATIVE_INDEX_BINS=str(bins),
               HOLOSOL_NATIVE_INDEX_BIN_OFFSET="178", HOLOSOL_NATIVE_INDEX_FIXTURE=str(data/sample))
    if trace:
        env["HOLOSOL_NATIVE_INDEX_TRACE"] = str(data/trace)
    if writes:
        env["HOLOSOL_NATIVE_INDEX_WRITES"] = str(data/writes)
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter_ns()
    proc = subprocess.run([binaries[variant], test_namespace + "native_locator_sample", "--exact",
                           "--ignored", "--test-threads=1", "--nocapture"], env=env,
                          check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    duration = time.perf_counter_ns() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    assert "1 passed; 0 failed" in proc.stdout
    fields = {}
    for line in proc.stdout.splitlines():
        vals = dict(re.findall(r"([a-zA-Z_]+)=([0-9.]+)", line))
        if "cache_requested" in vals:
            fields["trace_ns_" + vals["cache_requested"]] = float(vals["ns_per_key"])
            fields["accesses"] = int(vals["accesses"])
        elif "native_writes" in vals or "allocated_bytes" in vals:
            fields.update({k: float(v) if "." in v else int(v) for k,v in vals.items()})
    assert fields["keys"] == fields["cold"] and fields["bin_offset"] == 178 and fields["bins"] == bins
    if trace:
        assert fields["accesses"] == 69021
    if writes:
        assert fields["native_writes"] == 3165 and fields["root_batches"] == 64
    fields.update(variant=variant, case=case, pair=trial, wall_s=duration/1e9,
                  user_s=after.ru_utime-before.ru_utime, system_s=after.ru_stime-before.ru_stime)
    print(json.dumps(fields), flush=True)
    return fields

for case in cases:
    for variant in binaries:
        run(case, variant, -1)
for trial in range(8):
    for j, case in enumerate(cases):
        variants = tuple(binaries) if (trial+j)%2 == 0 else tuple(reversed(binaries))
        for variant in variants:
            result["measurements"].append(run(case, variant, trial))

result["end"] = time.time()
args.output.write_text(json.dumps(result, indent=2) + "\n")
domain = ["keys", "allocated_bytes", "bytes_per_key", "startup_ms", "lookup_ns_per_key",
          "trace_ns_1", "trace_ns_2", "ns_per_read_upsert_flush", "user_s", "system_s", "wall_s"]
for case in cases:
    for variant in binaries:
        rows = [r for r in result["measurements"] if r["case"]==case and r["variant"]==variant]
        print("median",case,variant,{k:round(statistics.median(r[k] for r in rows),4) for k in domain if k in rows[0]},flush=True)
