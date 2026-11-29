#!/usr/bin/env bash
set -euo pipefail

MODE="warmup"
DATA_DIR="${HOME}/holosol-z13/data"
BIN_DIR="${HOME}/holosol-z13/bin"
IDENTITY=""
VOTE_ACCOUNT="MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9"
CONFIRM_CHERRY_STOPPED="0"
CAPTURE_SNAPSHOT_ACCOUNTS="false"
NO_SNAPSHOT_FETCH="0"
BLOCKSTORE_LIMIT="50000000"

usage() {
  cat <<EOF
Usage: $0 [options]
  --mode warmup|vote              Run non-voting warmup (default) or live voting
  --data-dir DIR                  Base data directory (default: ~/holosol-z13/data)
  --bin-dir DIR                   Directory containing agave-validator & libholosol_geyser.so
  --identity PATH                 Validator identity keypair (default: warmup-identity.json in warmup mode)
  --vote-account PUBKEY           Vote account pubkey (default: MJnfCZPZFDjKVMDSiNAug4gdeURDM1CpJQtFyL23NL9)
  --confirm-cherry-stopped        Required with --mode vote to prevent double-signing
  --capture-snapshot-accounts     Also archive startup snapshot base pack (+352 GB Btrfs)
  --no-snapshot-fetch             Boot strictly from local snapshots in DATA_DIR/snapshots
  --limit-blockstore-size N       Shred limit (default: 50000000)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode) MODE="$2"; shift 2 ;;
    --data-dir) DATA_DIR="$2"; shift 2 ;;
    --bin-dir) BIN_DIR="$2"; shift 2 ;;
    --identity) IDENTITY="$2"; shift 2 ;;
    --vote-account) VOTE_ACCOUNT="$2"; shift 2 ;;
    --confirm-cherry-stopped) CONFIRM_CHERRY_STOPPED="1"; shift ;;
    --capture-snapshot-accounts) CAPTURE_SNAPSHOT_ACCOUNTS="true"; shift ;;
    --no-snapshot-fetch) NO_SNAPSHOT_FETCH="1"; shift ;;
    --limit-blockstore-size) BLOCKSTORE_LIMIT="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown arg: $1" >&2; usage; exit 2 ;;
  esac
done

VALIDATOR="${BIN_DIR}/agave-validator"
GEYSER_SO="${BIN_DIR}/libholosol_geyser.so"

if [[ ! -x "${VALIDATOR}" ]]; then
  echo "ERROR: executable not found: ${VALIDATOR}" >&2
  exit 1
fi
if [[ ! -f "${GEYSER_SO}" ]]; then
  echo "ERROR: Geyser library not found: ${GEYSER_SO}" >&2
  exit 1
fi

if [[ "${MODE}" == "vote" ]]; then
  if [[ "${CONFIRM_CHERRY_STOPPED}" != "1" ]]; then
    echo "REFUSING TO START IN VOTE MODE without --confirm-cherry-stopped." >&2
    echo "Verify holosol-mainnet.service is STOPPED on Cherry first to prevent double-signing!" >&2
    exit 2
  fi
  if [[ -z "${IDENTITY}" || ! -f "${IDENTITY}" ]]; then
    echo "ERROR: --identity PATH required and must exist in vote mode." >&2
    exit 2
  fi
elif [[ "${MODE}" == "warmup" ]]; then
  if [[ -z "${IDENTITY}" ]]; then
    IDENTITY="$(dirname "${DATA_DIR}")/warmup-identity.json"
  fi
  if [[ ! -f "${IDENTITY}" ]]; then
    echo "ERROR: warmup identity not found at ${IDENTITY}. Create with solana-keygen new." >&2
    exit 2
  fi
else
  echo "ERROR: --mode must be warmup or vote" >&2
  exit 2
fi

mkdir -p \
  "${DATA_DIR}/ledger" \
  "${DATA_DIR}/accounts" \
  "${DATA_DIR}/index" \
  "${DATA_DIR}/snapshots" \
  "${DATA_DIR}/archive" \
  "${DATA_DIR}/logs"

GEYSER_CFG="${DATA_DIR}/geyser-z13.json"
cat > "${GEYSER_CFG}" <<EOF
{
  "libpath": "${GEYSER_SO}",
  "output_dir": "${DATA_DIR}/archive",
  "name": "holosol-z13-wifi",
  "archive_codec": "e8-lz4",
  "capture_snapshot_accounts": ${CAPTURE_SNAPSHOT_ACCOUNTS}
}
EOF

ulimit -n 1000000 2>/dev/null || true

ARGS=(
  --identity "${IDENTITY}"
  --private-rpc
  --full-rpc-api
  --enable-rpc-transaction-history
  --rpc-bind-address 127.0.0.1
  --rpc-port 8899
  --gossip-port 8001
  --dynamic-port-range 8000-8025
  --gossip-low-bandwidth
  --accounts-index-limit compact-file
  --accounts-index-path "${DATA_DIR}/index"
  --ledger "${DATA_DIR}/ledger"
  --accounts "${DATA_DIR}/accounts"
  --snapshots "${DATA_DIR}/snapshots"
  --geyser-plugin-config "${GEYSER_CFG}"
  --expected-genesis-hash 5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d
  --limit-blockstore-size "${BLOCKSTORE_LIMIT}"
  --maximum-full-snapshots-to-retain 1
  --maximum-incremental-snapshots-to-retain 2
  --no-xdp
  --only-known-rpc
  --entrypoint entrypoint.mainnet-beta.solana.com:8001
  --entrypoint entrypoint2.mainnet-beta.solana.com:8001
  --entrypoint entrypoint3.mainnet-beta.solana.com:8001
  --entrypoint entrypoint4.mainnet-beta.solana.com:8001
  --entrypoint entrypoint5.mainnet-beta.solana.com:8001
  --known-validator 7Np41oeYqPefeNQEHSv1UDhYrehxin3NStELsSKCT4K2
  --known-validator GdnSyH3YtwcxFvQrVVJMm1JhTS4QVX7MFsX56uJLUfiZ
  --known-validator DE1bawNcRJB9rVm3buyMVfr8mBEoyyu73NBovf2oXJsJ
  --known-validator CakcnaRDHka2gXyfbEd2d3xsvkJkqsLw2akB3zsN1D2S
  --log "${DATA_DIR}/logs/validator.log"
)

if [[ "${MODE}" == "warmup" ]]; then
  ARGS+=(--no-voting)
else
  ARGS+=(--vote-account "${VOTE_ACCOUNT}")
fi

if [[ "${NO_SNAPSHOT_FETCH}" == "1" ]]; then
  ARGS+=(--no-snapshot-fetch)
fi

echo "Starting Holosol (${MODE}) on Z13 with --accounts-index-limit compact-file and --gossip-low-bandwidth..."
exec "${VALIDATOR}" "${ARGS[@]}"
