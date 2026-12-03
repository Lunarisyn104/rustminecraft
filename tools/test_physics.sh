#!/usr/bin/env bash
# F5 integration test: for every supported version, boot a vanilla server on
# a fresh flat world and run the mc-client `physics_check` example (one bot
# runs test courses with key presses and compares the outcome with vanilla
# numbers and with the server's view; see
# crates/mc-client/examples/physics_check.rs). The server log must not
# contain "moved wrongly" / "moved too quickly".
#
#   cargo build --release --examples -p mc-client && tools/test_physics.sh [versions...]
#
# Env: JAVA21 / JAVA25 (see test_server.sh), PARALLEL (default 4).
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSIONS=("$@")
[ ${#VERSIONS[@]} -eq 0 ] && VERSIONS=(1.21.1 1.21.3 1.21.4 1.21.5 1.21.6 1.21.8 1.21.10 1.21.11 26.1.2 26.2 26.3)
PARALLEL=${PARALLEL:-4}
LOGS=$ROOT/target/physics-tests
mkdir -p "$LOGS"

test_one() {
  local v=$1 port=$2 log=$LOGS/$1
  rm -rf "$ROOT/run/$v/world"
  OPS="PC1" "$ROOT/tools/test_server.sh" "$v" "$port" > "$log.server.log" 2>&1 &
  local spid=$!
  for _ in $(seq 1 120); do grep -aq 'Done (' "$log.server.log" && break; sleep 1; done
  timeout 200 "$ROOT/target/release/examples/physics_check" "127.0.0.1:$port" > "$log.check.log" 2>&1
  local rc=$?
  pkill -P $spid 2>/dev/null; kill $spid 2>/dev/null; wait $spid 2>/dev/null
  local bad
  bad=$(grep -aE 'moved (wrongly|too quickly)|flying is not enabled' "$log.server.log" | head -1)
  if [ $rc -eq 0 ] && grep -q 'PHYSICS CHECK PASS' "$log.check.log" && [ -z "$bad" ]; then
    echo "PASS $v: $(grep -o '[0-9]* checks' "$log.check.log")"
  else
    echo "FAIL $v (see $log.check.log)"; tail -3 "$log.check.log" | sed 's/^/    /'
    [ -n "$bad" ] && echo "    server: $bad"
  fi
}

i=0
for v in "${VERSIONS[@]}"; do
  test_one "$v" $((26300 + i)) &
  i=$((i + 1))
  if (( i % PARALLEL == 0 )); then wait; fi
done
wait
