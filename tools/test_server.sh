#!/usr/bin/env bash
# Start a vanilla test server for one version (foreground).
#
#   tools/test_server.sh 26.3 25565
#   AUTH_BASE=http://127.0.0.1:8650 tools/test_server.sh 26.3 25565   # online mode
#
# With AUTH_BASE the server runs online-mode=true with enforce-secure-profile,
# and authlib talks to that URL (the mc-auth auth_stub example) instead of
# Mojang: session join/hasJoined, services public keys, discovery (26.2+).
#
# Uses the server jar fetched by tools/fetch_reports.sh (or downloads it),
# a flat world and online-mode=false. Server files live in run/<version>/.
# JAVA21/JAVA25 select the runtime (1.21.x need >= 21, 26.x need >= 25).
set -euo pipefail
V=${1:?usage: test_server.sh <version> [port]}
PORT=${2:-25565}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
DIR=$ROOT/run/$V
mkdir -p "$DIR"
cd "$DIR"

if [ ! -f server.jar ]; then
  src=${WORK:-$ROOT/target/mc-reports}/$V/server.jar
  if [ -f "$src" ]; then cp "$src" server.jar; else
    url=$(curl -fsS https://piston-meta.mojang.com/mc/game/version_manifest_v2.json \
      | python3 -c "import json,sys;m=json.load(sys.stdin);print([v['url'] for v in m['versions'] if v['id']=='$V'][0])")
    curl -fsS -o server.jar "$(curl -fsS "$url" | python3 -c "import json,sys;print(json.load(sys.stdin)['downloads']['server']['url'])")"
  fi
fi

AUTH_BASE=${AUTH_BASE:-}
ONLINE=false SECURE=false AUTH_FLAGS=()
if [ -n "$AUTH_BASE" ]; then
  ONLINE=true SECURE=true
  AUTH_FLAGS=(-Dminecraft.api.session.host="$AUTH_BASE" -Dminecraft.api.services.host="$AUTH_BASE"
    -Dminecraft.api.profiles.host="$AUTH_BASE" -Dminecraft.api.discovery.host="$AUTH_BASE/discovery")
fi

echo "eula=true" > eula.txt
cat > server.properties <<EOF
online-mode=$ONLINE
server-port=$PORT
level-type=minecraft\:flat
generate-structures=false
spawn-protection=0
difficulty=peaceful
view-distance=4
simulation-distance=4
max-players=500
enforce-secure-profile=$SECURE
white-list=false
enforce-whitelist=false
network-compression-threshold=256
sync-chunk-writes=false
motd=rustminecraft test $V
EOF

case $V in
  26.*) JAVA=${JAVA25:-java} ;;
  *) JAVA=${JAVA21:-java} ;;
esac
exec "$JAVA" "${AUTH_FLAGS[@]}" -Xms256M -Xmx${XMX:-1G} -jar server.jar --nogui
