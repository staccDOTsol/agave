# Signed-transaction lookup on four original mainnet roots

With all four root archives in tmpfs, the shipped `holosol-geyser-read transaction MANIFEST INDEX` returned a signed transaction in **21.11 ms at p50 and 24.40 ms at p95**. Each lookup started a fresh native process, decoded the complete original per-root E8 pack, verified its content hash and returned the original wire on stdout. The child used **4.125 MiB peak RSS**. The whole timing cgroup, including its Python controller, peaked at **26.00 MiB** under a **64 MiB** hard limit and one pinned physical core. This measures the native file-reader CLI. HTTP request handling, JSON serialization and network latency are outside the measured interval.

## Inputs and controls

The four manifests cover consecutive mainnet slots 475089180–475089183. Their 1,472 signed wires had already matched finalized public `getBlock` responses in block order. Before timing, the experiment checked each retained manifest SHA-256, verified every encoded pack with the shipped reader, then reconstructed the length-prefixed per-root wire digest from the independent canonical record stream. Every timed output matched the corresponding wire length and SHA-256.

Two independently shuffled exhaustive passes made **2,944 signed lookups**. Each pass also interleaved fresh reader starts returning the usage message, manifest-only reads and full pack verification. The controller used a small C launcher to time the interval immediately before `fork` through `wait4` on the reader. Linux reported the child CPU time, peak RSS, major page faults and block I/O. The controller checked the returned wire after the timer stopped. Each treatment reports its median and nearest-rank p95. All timed readers reported zero major faults and zero block inputs. Setup of the controller and its helper accounted for 224 KiB of cgroup reads on the system mirror.

| Operation | Calls | Wall p50 | Wall p95 | CPU p50 | CPU p95 | Peak child RSS |
|---|---:|---:|---:|---:|---:|---:|
| Return one verified signed wire | 2,944 | 21.114 ms | 24.398 ms | 20.985 ms | 24.248 ms | 4.125 MiB |
| Verify complete root | 128 | 19.490 ms | 23.954 ms | 19.387 ms | 23.846 ms | 4.125 MiB |
| Read manifest | 128 | 0.726 ms | 0.889 ms | 0.560 ms | 0.685 ms | 2.250 MiB |
| Start reader and return usage | 128 | 0.605 ms | 0.703 ms | 0.494 ms | 0.567 ms | 2.250 MiB |

Each root contributed equally to the three controls. The signed-lookup distribution weights each transaction equally, so roots with more signed transactions contribute more observations.

| Slot | Signed wires | Encoded pack bytes | Lookup wall p50 | Lookup wall p95 |
|---:|---:|---:|---:|---:|
| 475089180 | 513 | 38,309,800 | 23.360 ms | 25.394 ms |
| 475089181 | 263 | 27,576,056 | 17.567 ms | 19.519 ms |
| 475089182 | 349 | 33,564,416 | 21.187 ms | 23.356 ms |
| 475089183 | 347 | 22,307,480 | 14.130 ms | 16.016 ms |

The 121,773,528 encoded manifest and pack bytes were copied once to the private tmpfs before the timed interval. This benchmark uses cache-resident files and measures CPU and memory needed for full-root integrity verification. A larger archive, different encoding, cold filesystem pages or an HTTP service has a different workload.

The aggregate receipt records the shipped binary digest, exact copy digests, per-slot source hashes, shuffle seeds and per-pass distributions. The compressed call log contains the measured wire SHA-256 and kernel counters for each individual lookup, including each control. [Aggregate receipt](warm-four-roots.json) · [Individual call receipts](warm-calls.jsonl.gz) · [Cgroup limits and observed memory](warm-cgroup.json) · [Public RPC comparison](../mainnet-2026-11-28.json)
