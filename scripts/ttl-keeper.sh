#!/usr/bin/env bash
# Minimal TTL "keeper": calls `trellis extend-ttl` for every tracked agreement
# so idle agreements are not archived when their ledger TTL runs out.
#
# This is a stopgap, not a production keeper network — see DEPLOYMENT.md
# ("Agreement TTL Keeper") for its assumptions and limitations.
#
# Usage:
#   scripts/ttl-keeper.sh [AGREEMENTS_FILE]
#
# AGREEMENTS_FILE defaults to .github/keeper-agreements.txt: one 64-char hex
# agreement ID per line; blank lines and `#` comments are ignored. IDs may
# also be supplied (comma- or whitespace-separated) via
# TRELLIS_KEEPER_AGREEMENT_IDS, which replaces the file when set.
#
# Required environment:
#   TRELLIS_CONTRACT_ID     contract the agreements live in
#   TRELLIS_SOURCE_KEY      fee-paying identity name or S… secret key
#   TRELLIS_KEEPER_CALLER   public G… address recorded as `caller` in the
#                           ttl_extended event (normally the source key's)
# Optional:
#   TRELLIS_BIN             path to the trellis binary (default: trellis)
#   TRELLIS_INDEXER_URL     base URL of the Trellis indexer (see indexer/).
#                           When set, the keeper renews every open agreement
#                           reported by the indexer instead of reading the
#                           agreements file / TRELLIS_KEEPER_AGREEMENT_IDS.
#
# Every agreement is attempted even if an earlier one fails; the script exits
# non-zero at the end if any extension failed.
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

AGREEMENTS_FILE="${1:-.github/keeper-agreements.txt}"
TRELLIS_BIN="${TRELLIS_BIN:-trellis}"

for var in TRELLIS_CONTRACT_ID TRELLIS_SOURCE_KEY TRELLIS_KEEPER_CALLER; do
  if [[ -z "${!var:-}" ]]; then
    echo "error: $var must be set" >&2
    exit 2
  fi
done

# Agreements that are no longer open: once one of these events is the newest
# event for an agreement, the keeper stops renewing it.
CLOSED_EVENTS='trls_cmpl trls_cncl trls_expd trls_rslv'

# Prints the IDs of every open agreement reported by the indexer, one per line.
# The indexer's /events endpoint returns events newest-first; an agreement is
# open when its newest event is not a terminal one.
indexer_open_agreements() {
  local base="${TRELLIS_INDEXER_URL%/}"
  local body
  if ! body=$(curl -fsS --max-time 30 "$base/events?limit=1000"); then
    echo "error: could not read events from indexer at $base" >&2
    return 1
  fi
  if command -v jq >/dev/null 2>&1; then
    jq -r --arg closed "$CLOSED_EVENTS" '
      [ .events[]
        | select(.agreement_id != null and .agreement_id != "")
        | { id: .agreement_id, type: (.event_type // "") } ]
      | group_by(.id)
      | map(.[0])
      | map(select((.type as $t | ($closed | split(" ") | index($t))) | not))
      | .[].id
    ' <<<"$body"
  else
    # Fallback without jq: events are newest-first, so the first event seen
    # for an agreement decides whether it is still open.
    python3 -c '
import json, sys
closed = set(sys.argv[1].split())
seen, out = set(), []
for event in json.load(sys.stdin).get("events", []):
    agreement = event.get("agreement_id")
    if not agreement or agreement in seen:
        continue
    seen.add(agreement)
    if (event.get("event_type") or "") not in closed:
        out.append(agreement)
print("\n".join(out))
' "$CLOSED_EVENTS" <<<"$body"
import json, sys
closed = set(sys.argv[1].split())
seen, out = set(), []
for event in json.load(sys.stdin).get("events", []):
    agreement = event.get("agreement_id")
    if not agreement or agreement in seen:
        continue
    seen.add(agreement)
    if (event.get("event_type") or "") not in closed:
        out.append(agreement)
print("\n".join(out))
PY
  fi
}

if [[ -n "${TRELLIS_INDEXER_URL:-}" ]]; then
  ids=$(indexer_open_agreements) || exit 2
elif [[ -n "${TRELLIS_KEEPER_AGREEMENT_IDS:-}" ]]; then
  ids=$(tr ',' '\n' <<<"$TRELLIS_KEEPER_AGREEMENT_IDS")
elif [[ -f "$AGREEMENTS_FILE" ]]; then
  ids=$(sed -e 's/#.*//' "$AGREEMENTS_FILE")
else
  echo "error: agreements file $AGREEMENTS_FILE not found" >&2
  exit 2
fi

ok=0
failed=()
skipped=0
for id in $ids; do
  if [[ ! "$id" =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "warning: skipping invalid agreement ID '$id' (expected 64 hex characters)" >&2
    skipped=$((skipped + 1))
    continue
  fi
  echo "==> Extending TTL for agreement $id"
  if "$TRELLIS_BIN" extend-ttl \
      --agreement-id "$id" \
      --caller "$TRELLIS_KEEPER_CALLER" \
      --yes; then
    ok=$((ok + 1))
  else
    failed+=("$id")
  fi
done

echo "==> Extended $ok agreement(s); ${#failed[@]} failed; $skipped skipped"
if (( ${#failed[@]} > 0 )); then
  printf '    failed: %s\n' "${failed[@]}" >&2
  exit 1
fi
