#!/usr/bin/env bash
# Regenerate the vendored data for one Minecraft version straight from
# Mojang's own server jar:
#   * the built-in data generator (--reports): packet ids, block states
#   * tools/extract/BlockExtract.java: per-state collision/outline shapes,
#     hardness, friction, fluids (asks the server's own classes via
#     reflection; 1.21.x jars are resolved with Mojang's published mappings)
#   * tools/extract/EntityExtract.java: entity types, sizes, synced-data
#     fields and serializer ids
#   * tools/extract/ItemExtract.java (+ Golden.java): per-item data and the
#     network layout of every data component / particle / slot display;
#     needs a fully remapped jar on 1.21.x (tools/extract/Remap.java, which
#     uses the JDK's internal copy of ASM)
#
#   tools/fetch_reports.sh 26.3      # -> data/versions/26.3/{packets,blocks,entities,items}.json
#   WORK=/tmp/mc tools/fetch_reports.sh 26.3
#
# Needs: curl, python3, a JDK new enough for that version (21 for 1.21.x,
# 25 for 26.x; override with JAVA=/path/to/java, JAVAC=/path/to/javac).
# After running it for a new version, add the version to tools/gen_packets.py,
# tools/gen_blocks.py and tools/gen_entities.py and re-run them (and
# tools/gen_items.py).
set -euo pipefail
V=${1:?usage: fetch_reports.sh <minecraft version>}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-$ROOT/target/mc-reports}
JAVA=${JAVA:-java}
JAVAC=${JAVAC:-javac}  # any JDK >= 21
mkdir -p "$WORK/$V"
cd "$WORK/$V"

MANIFEST=https://piston-meta.mojang.com/mc/game/version_manifest_v2.json
url=$(curl -fsS "$MANIFEST" | python3 -c "import json,sys;m=json.load(sys.stdin);print([v['url'] for v in m['versions'] if v['id']=='$V'][0])")
curl -fsS "$url" -o version-meta.json
dl() { python3 -c "import json,sys;d=json.load(open('version-meta.json'))['downloads'];print(d.get('$1',{}).get('url',''))"; }
[ -f server.jar ] || curl -fsS -o server.jar "$(dl server)"

[ -f out/reports/blocks.json ] || "$JAVA" -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports --output out > gen.log 2>&1

# Block physics extractor (runs against the unpacked bundler jars).
mappings=()
murl=$(dl server_mappings)
if [ -n "$murl" ]; then
  [ -f server.txt ] || curl -fsS -o server.txt "$murl"
  mappings=(server.txt)
fi
mkdir -p "$WORK/extract-classes"
"$JAVAC" --release 21 -d "$WORK/extract-classes" "$ROOT/tools/extract/BlockExtract.java" "$ROOT/tools/extract/EntityExtract.java"
rm -f out/physics.json
CP=$(find versions libraries -name '*.jar' | sort | tr '\n' ':')
"$JAVA" -cp "$CP$WORK/extract-classes" rustmc.BlockExtract out/physics.json "${mappings[@]}" 2>&1 | grep -a 'states ' || true
[ -s out/physics.json ] || { echo "block extractor failed" >&2; exit 1; }
rm -f out/entities.json
"$JAVA" -cp "$CP$WORK/extract-classes" rustmc.EntityExtract out/entities.json "${mappings[@]}" 2>&1 | grep -a 'entity types ' || true
[ -s out/entities.json ] || { echo "entity extractor failed" >&2; exit 1; }

# Item/component extractor: wants a jar whose names all resolve, so the
# obfuscated 1.21.x jars are remapped first.
ASM=(--add-exports java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED --add-exports java.base/jdk.internal.org.objectweb.asm.commons=ALL-UNNAMED)
JAR=versions/$V/server-$V.jar
if [ -n "$murl" ]; then
  "$JAVAC" "${ASM[@]}" -d "$WORK/extract-classes" "$ROOT/tools/extract/Remap.java" 2>&1 | grep -v '^Note' || true
  [ -f mapped.jar ] || "$JAVA" "${ASM[@]}" -cp "$WORK/extract-classes" Remap "$JAR" server.txt mapped.jar
  JAR=mapped.jar
fi
"$JAVAC" --release 21 -d "$WORK/extract-classes" "$ROOT/tools/extract/ItemExtract.java" "$ROOT/tools/extract/Golden.java" 2>&1 | grep -v '^Note' || true
LIBS=$(find libraries -name '*.jar' | sort | tr '\n' ':')
rm -f out/items.json out/golden.bin
"$JAVA" -cp "$LIBS$JAR:$WORK/extract-classes" rustmc.ItemExtract out/items.json out/golden.bin > items.log 2>&1 || { tail -20 items.log >&2; exit 1; }

mkdir -p "$ROOT/data/versions/$V"
python3 "$ROOT/tools/gen_items.py" vendor out/items.json out/golden.bin out/reports/registries.json "$ROOT/data/versions/$V"
python3 - "$WORK/$V/out/reports/packets.json" "$ROOT/data/versions/$V/packets.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
out = {s: {dr: {n: v["protocol_id"] for n, v in sorted(d[s][dr].items(), key=lambda kv: kv[1]["protocol_id"])}
           for dr in d[s]} for s in d}
json.dump(out, open(sys.argv[2], "w"), indent=1)
PY
python3 "$ROOT/tools/gen_entities.py" vendor out/entities.json out/reports/registries.json "$ROOT/data/versions/$V/entities.json"
python3 "$ROOT/tools/gen_blocks.py" vendor out/reports/blocks.json out/physics.json "$ROOT/data/versions/$V/blocks.json"
python3 "$ROOT/tools/gen_physics.py" vendor "versions/$V/server-$V.jar" out/reports/registries.json "$ROOT/data/versions/$V/physics.json"
unzip -p server.jar version.json | python3 -c "import json,sys;d=json.load(sys.stdin);print('$V protocol', d['protocol_version'])"
