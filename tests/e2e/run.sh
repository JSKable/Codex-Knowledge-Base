#!/usr/bin/env bash
# Runs the browser end-to-end tests and the 200-user whiteboard load test against a real
# server. Used by CI; also works locally:
#
#   (cd crates/codex-web && trunk build --release)
#   cargo build --release -p codex-server
#   tests/e2e/run.sh [out-dir]
#
# Needs node and Playwright with Chromium. Screenshots land in <out-dir>/shots.
set -euo pipefail
cd "$(dirname "$0")/../.."
OUT=$(realpath -m "${1:-target/e2e}")
BIN=${CODEX_BIN:-target/release/codex-server}
mkdir -p "$OUT"
PIDS=()
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

start() { # port data-dir
  rm -rf "$2"; mkdir -p "$2"
  CODEX_BIND=127.0.0.1:$1 CODEX_DATA_DIR=$2 CODEX_WEB_DIR=crates/codex-web/dist CODEX_BACKUP_HOURS=0 \
    "$BIN" >"$2.log" 2>&1 &
  PIDS+=($!)
  for _ in $(seq 1 60); do curl -sf "http://127.0.0.1:$1/api/info" >/dev/null && return; sleep 0.5; done
  echo "server on port $1 did not start"; cat "$2.log"; exit 1
}

echo "== single-user tour"
start 8099 "$OUT/data"
node tests/e2e/e2e.js "$OUT"

echo "== two people at once"
T=$(curl -sf http://127.0.0.1:8099/api/auth/login -H 'content-type: application/json' \
  -d '{"email":"ada@example.com","password":"supersecret1"}' | node -e 'process.stdin.on("data",d=>console.log(JSON.parse(d).token))')
curl -sf http://127.0.0.1:8099/api/admin/users -H "authorization: Bearer $T" -H 'content-type: application/json' \
  -d '{"email":"grace@example.com","name":"Grace Hopper","password":"supersecret2","role":"member"}' >/dev/null
node tests/e2e/e2e2.js "$OUT"

echo "== editor"
node tests/e2e/editor.js "$OUT"

echo "== collaboration"
node tests/e2e/collaboration.js "$OUT"

echo "== databases"
node tests/e2e/databases.js "$OUT"

echo "== whiteboards"
node tests/e2e/whiteboards.js "$OUT"

echo "== search and AI"
node tests/e2e/search_ai.js "$OUT"

echo "== Claude connector (MCP) with the official SDK"
if [ -n "${MCP_PYTHON:-}" ]; then
  "$MCP_PYTHON" tests/mcp/sdk_flow.py http://127.0.0.1:8099
else
  echo "skipped: set MCP_PYTHON to a Python with tests/mcp/requirements.txt installed"
fi

echo "== 200 people on one whiteboard"
node tests/e2e/load.js "${LOAD_CLIENTS:-200}" "${LOAD_SECONDS:-15}"

echo "== phone layout"
start 8097 "$OUT/data-mobile"
node tests/e2e/mobile.js http://127.0.0.1:8097/

echo "== onboarding, phones, accessibility, admin"
start 8096 "$OUT/data-polish"
node tests/e2e/polish.js http://127.0.0.1:8096/ "$OUT"

echo "all end-to-end tests passed"
