#!/usr/bin/env bash
# Integration test: for every supported version, boot a vanilla server,
# connect a bot, require that it spawns, stays connected and leaves cleanly.
#
#   cargo build --release && tools/test_all_versions.sh [versions...]
#
# Env: JAVA21 / JAVA25 (see test_server.sh), PARALLEL (default 4).
#
# Online mode (F2): run the mc-auth auth_stub example, log in once with
#   RUSTMINECRAFT_AUTH_BASE=http://127.0.0.1:8650 mcbot login <account>
# then set AUTH_BASE=http://127.0.0.1:8650 ACCOUNT=<account> (plus the same
# RUSTMINECRAFT_* variables). Servers then run online-mode with
# enforce-secure-profile, and the bot must also finish the key exchange.
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSIONS=("$@")
[ ${#VERSIONS[@]} -eq 0 ] && VERSIONS=(1.21.1 1.21.3 1.21.4 1.21.5 1.21.6 1.21.8 1.21.10 1.21.11 26.1.2 26.2 26.3)
PARALLEL=${PARALLEL:-4}
LOGS=$ROOT/target/version-tests
mkdir -p "$LOGS"

test_one() {
  local v=$1 port=$2 log=$LOGS/$1
  AUTH_BASE=${AUTH_BASE:-} "$ROOT/tools/test_server.sh" "$v" "$port" > "$log.server.log" 2>&1 &
  local spid=$!
  for _ in $(seq 1 120); do grep -aq 'Done (' "$log.server.log" && break; sleep 1; done
  local who=(--name "T${v//./_}")
  [ -n "${ACCOUNT:-}" ] && who=(--account "$ACCOUNT")
  timeout 60 "$ROOT/target/release/mcbot" run "127.0.0.1:$port" "${who[@]}" \
    --on-spawn "help" --stay-secs 10 > "$log.bot.log" 2>&1
  pkill -P $spid 2>/dev/null; kill $spid 2>/dev/null; wait $spid 2>/dev/null
  if grep -q ' spawned in ' "$log.bot.log" && grep -q '] disconnected$' "$log.bot.log" \
     && grep -q 'SystemChat' "$log.bot.log" \
     && { [ -z "${ACCOUNT:-}" ] || grep -q 'EncryptionEnabled { authenticated: true }' "$log.bot.log"; } \
     && ! grep -aqiE 'moved too quickly|signature|was kicked' "$log.server.log"; then
    echo "PASS $v"
  else
    echo "FAIL $v (see $log.bot.log)"; tail -5 "$log.bot.log" | sed 's/^/    /'
  fi
}

i=0
for v in "${VERSIONS[@]}"; do
  test_one "$v" $((26000 + i)) &
  i=$((i + 1))
  if (( i % PARALLEL == 0 )); then wait; fi
done
wait
