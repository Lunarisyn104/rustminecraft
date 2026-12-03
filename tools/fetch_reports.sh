#!/usr/bin/env bash
# Regenerate the vendored protocol data for one Minecraft version straight from
# Mojang's own server jar (the built-in data generator).
#
#   tools/fetch_reports.sh 26.3            # -> data/versions/26.3/packets.json
#   WORK=/tmp/mc tools/fetch_reports.sh 26.3
#
# Needs: curl, python3, and a Java runtime new enough for that version
# (Java 21 for 1.21.x, Java 25 for 26.x; override with JAVA=/path/to/java).
# After running it for a new version, add the version to tools/gen_packets.py
# and re-run that script.
set -euo pipefail
V=${1:?usage: fetch_reports.sh <minecraft version>}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-$ROOT/target/mc-reports}
JAVA=${JAVA:-java}
mkdir -p "$WORK/$V"
cd "$WORK/$V"

MANIFEST=https://piston-meta.mojang.com/mc/game/version_manifest_v2.json
url=$(curl -fsS "$MANIFEST" | python3 -c "import json,sys;m=json.load(sys.stdin);print([v['url'] for v in m['versions'] if v['id']=='$V'][0])")
surl=$(curl -fsS "$url" | python3 -c "import json,sys;print(json.load(sys.stdin)['downloads']['server']['url'])")
[ -f server.jar ] || curl -fsS -o server.jar "$surl"

"$JAVA" -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports --output out > gen.log 2>&1

mkdir -p "$ROOT/data/versions/$V"
python3 - "$WORK/$V/out/reports/packets.json" "$ROOT/data/versions/$V/packets.json" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1]))
out = {s: {dr: {n: v["protocol_id"] for n, v in sorted(d[s][dr].items(), key=lambda kv: kv[1]["protocol_id"])}
           for dr in d[s]} for s in d}
json.dump(out, open(sys.argv[2], "w"), indent=1)
EOF
unzip -p server.jar version.json | python3 -c "import json,sys;d=json.load(sys.stdin);print('$V protocol', d['protocol_version'])"
