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
# OPS="a b" makes those offline players operators; LEVEL_TYPE (default
# minecraft:flat, e.g. minecraft:normal) and VIEW_DISTANCE (default 4) tune
# the world. Delete run/<version>/world to regenerate it.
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
# OPS="name1 name2": make these offline players operators (level 4).
python3 - "${OPS:-}" > ops.json <<'PY'
import hashlib, json, sys
def offline_uuid(name):
    h = bytearray(hashlib.md5(("OfflinePlayer:" + name).encode()).digest())
    h[6] = h[6] & 0x0F | 0x30
    h[8] = h[8] & 0x3F | 0x80
    s = h.hex()
    return f"{s[:8]}-{s[8:12]}-{s[12:16]}-{s[16:20]}-{s[20:]}"
print(json.dumps([{"uuid": offline_uuid(n), "name": n, "level": 4, "bypassesPlayerLimit": False}
                  for n in sys.argv[1].split()], indent=2))
PY
cat > server.properties <<EOF
online-mode=$ONLINE
server-port=$PORT
level-type=${LEVEL_TYPE:-minecraft\:flat}
generate-structures=false
spawn-protection=0
difficulty=peaceful
view-distance=${VIEW_DISTANCE:-4}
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
