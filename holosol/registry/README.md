# Holosol beneficiary registry

An application's upgrade authority can claim its share of the reference fee for a native Solana stake account. It submits a separate setup transaction. Existing programs can keep their deployed binary, instruction format, and account lists. Fee eligibility is universal, including programs with no beneficiary record. Agave's fee rule determines the disposition of fees and the network stake share.

The designated registry address is `48VmcJqcBoZFoiFw4CpgPzND2eMYtPHb67L69ptwcUW2` and the designated network stake account is `9t5JYz4VbCC4wFiWaTiBoSdkjbVRoaHHBX7veeBw3Bnp`. Public deployment and cluster activation are separate operations. The program derives addresses relative to its actual deployment ID, so local clusters can use disposable addresses.

## Build and exercise

```sh
cargo test --locked --workspace --manifest-path holosol/registry/Cargo.toml
cargo-build-sbf --manifest-path holosol/registry/Cargo.toml -- --locked
python3 holosol/registry/tests/local_validator.py holosol/registry/target/deploy/holosol_registry.so
```

The local integration test needs `solana-test-validator`, `solana`, and Python with `solders`. It starts a local validator with an immutable registry and an unmodified SPL Memo program, then connects to RPC over loopback. It creates a native stake account and uses the Memo upgrade authority to set a beneficiary, invoke the program, and schedule exit. The test also checks unauthorized signing, short lockup, repeated enrollment, repeated exit and cooldown.

## Set a beneficiary

Use the registry actually deployed on your cluster. The command signs with the upgrade authority, submits the transaction to the supplied RPC URL, and waits for confirmation. The fee payer funds rent for the registry PDAs. A separate payer can be supplied with `--fee-payer KEYPAIR`.

```sh
python3 holosol/registry/beneficiary.py enroll \
  --rpc "$RPC_URL" --registry "$REGISTRY" --target "$PROGRAM" \
  --authority "$UPGRADE_AUTHORITY_KEYPAIR" \
  --destination "$STAKE_ACCOUNT" --withdrawer "$STAKE_WITHDRAWER" \
  --min-lockup-epoch "$LOCKUP_EPOCH"
```

The beneficiary must be an initialized or delegated native stake account owned by the stake program. At enrollment, the registry checks the named withdraw authority and minimum lockup epoch. A positive minimum also requires a zero custodian, matching the processor in [Token-2022 PR 1508](https://github.com/solana-program/token-2022/pull/1508). The registered beneficiary starts the next slot. Runtime settlement must account for subsequent changes to the stake account.

```sh
python3 holosol/registry/beneficiary.py exit \
  --rpc "$RPC_URL" --registry "$REGISTRY" --target "$PROGRAM" \
  --authority "$UPGRADE_AUTHORITY_KEYPAIR"
```

The designated beneficiary receives the app share until its published exit slot. A scheduled exit is irreversible. With a window of 1,512,000 slots, a request at slot N takes effect at `(N / window + 2) * window` using integer division. A new claim is allowed at or after `exit + window` and begins one slot after its transaction. The notice and cooldown follow the [registry rules in EIP-8429](https://github.com/staccDOTsol/YIPs/blob/68c1fd601e707bdf73a9d2233d90a821c6b88e6b/EIPS/eip-8429.md).

## Instruction and account layout

Every integer below is unsigned little-endian. All PDAs use the canonical bump.

| Instruction | Data | Accounts in order |
| --- | --- | --- |
| Enroll or re-enroll | `0`, withdrawer (32 bytes), minimum lockup epoch (8 bytes) | rent payer (signer, writable), target executable, authority (signer), head (writable), interval (writable), native stake beneficiary, system program, loader proof if applicable |
| Schedule exit | `1` | target executable, authority (signer), head (writable), current interval (writable), loader proof if applicable |

The upgradeable loader-v3 proof is the target's loader-owned ProgramData account. The registry checks its linkage, state, and current upgrade authority. A deployed loader-v4 program stores its authority in the executable account itself and needs no extra proof. A target can also authorize with CPI by signing for `[b"holosol-enroll", registry_id]` in its own PDA namespace. The CPI path requires no loader proof and can be used by immutable programs built with that capability.

| Account | PDA seeds under the registry | Content |
| --- | --- | --- |
| Head | `[b"registration", target]` | 56 bytes. `HOLHED01` (8), target (32), latest serial (8), earliest re-enrollment slot (8, zero until exit scheduled). |
| Interval | `[b"beneficiary", target, serial_le]` | 136 bytes. `HOLBEN01` (8), target (32), serial (8), inclusive start (8), exclusive exit (8, zero for open), stake destination (32), withdrawer (32), minimum lockup epoch (8). |

Serial numbers start at zero. The head and first interval are created at initial enrollment. Each re-enrollment creates a fresh interval. An interval's only subsequent write is its scheduled exit. Historical records remain queryable without resizing any individual account.

The shared `holosol-registry-interface` crate decodes interval records, derives their seeds and checks active slot bounds. RPC consumers use the configured registry owner, verify each record's PDA, and query a finalized context at or after their replay range. An executable registry with a retained upgrade authority can change those guarantees. An immutable deployment fixes the published rules.
