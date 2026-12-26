#!/usr/bin/env bash
# Deploys trellis_core to the local devnet (docker compose `deployer` service)
# and writes frontend/.env.local so the dev server points at it (#502).
set -euo pipefail

RPC_URL="${RPC_URL:-http://stellar:8000/soroban/rpc}"
PASSPHRASE="Standalone Network ; February 2017"
OUT="${ENV_OUT:-/workspace/frontend/.env.local}"

stellar network add local --rpc-url "$RPC_URL" --network-passphrase "$PASSPHRASE" >/dev/null
for _ in $(seq 1 60); do
  curl -s -X POST "$RPC_URL" -H 'Content-Type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"getHealth"}' | grep -q '"status":"healthy"' && break
  sleep 2
done

stellar keys generate deployer --network local --fund >/dev/null 2>&1 || stellar keys fund deployer --network local >/dev/null

# Demo accounts for a full agreement lifecycle (payer, payee, resolver).
for identity in payer payee resolver; do
  if ! stellar keys address "$identity" >/dev/null 2>&1; then
    stellar keys generate "$identity" --network local --fund >/dev/null
  else
    stellar keys fund "$identity" --network local >/dev/null 2>&1 || true
  fi
done
PAYER=$(stellar keys address payer)
PAYEE=$(stellar keys address payee)
RESOLVER=$(stellar keys address resolver)

# Test SAC (native XLM Stellar Asset Contract) used as the agreement token.
TOKEN_ID=$(stellar contract id asset --asset native --network local 2>/dev/null | tail -1)
if ! stellar contract info interface --contract-id "$TOKEN_ID" --network local >/dev/null 2>&1; then
  stellar contract asset deploy --asset native --source deployer --network local >/dev/null 2>&1
fi

# Build with the same command CI and releases use (#816) so local WASM matches
# the published artifact. `stellar contract build` emits
# target/wasm32v1-none/release/trellis_core.wasm; fall back to the
# wasm32-unknown-unknown path if the CLI produced that instead.
stellar contract build --manifest-path contracts/trellis_core/Cargo.toml >/dev/null
WASM=target/wasm32v1-none/release/trellis_core.wasm
if [ ! -f "$WASM" ]; then
  WASM=target/wasm32-unknown-unknown/release/trellis_core.wasm
fi
if command -v stellar >/dev/null 2>&1; then
  stellar contract optimize --wasm "$WASM" >/dev/null 2>&1 || true
fi
CONTRACT_ID=$(stellar contract deploy \
  --wasm "$WASM" \
  --source deployer --network local | tail -1)

cat > "$OUT" <<ENV
VITE_CONTRACT_ID=$CONTRACT_ID
VITE_RPC_URL=${PUBLIC_RPC_URL:-http://localhost:8000/soroban/rpc}
VITE_NETWORK_PASSPHRASE=$PASSPHRASE
VITE_INDEXER_URL=${PUBLIC_INDEXER_URL:-http://localhost:8787}
ENV
echo "Deployed trellis_core: $CONTRACT_ID"
echo "Test SAC (token): $TOKEN_ID"
echo "Demo payer:    $PAYER"
echo "Demo payee:    $PAYEE"
echo "Demo resolver: $RESOLVER"
