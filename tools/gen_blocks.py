#!/usr/bin/env python3
"""Block-state data for mc-data.

  gen_blocks.py vendor <reports/blocks.json> <physics.json> <data/versions/V/blocks.json>
      Merge the data-generator block report with BlockExtract's physics dump
      into the compact vendored form (called by tools/fetch_reports.sh).

  gen_blocks.py
      data/versions/*/blocks.json -> crates/mc-data/src/generated.rs

Vendored blocks.json:
  {"state_count": N,
   "shapes": [[[x0,y0,z0,x1,y1,z1], ...], ...],
   "blocks": [{"n": name, "p": [[prop, [values]], ...], "f": first_state,
               "d": default_offset, "k": [friction, speed, jump, resistance, hardness],
               "e": block entity type id (absent: none),
               "s": [record, ...]}, ...],
   "records": [[collision, outline, flags, fluid, amount], ...]}
"s" indexes "records": one entry when every state of the block is the same,
else one per state. States of a block are the cartesian product of its properties in "p"
order, the last property varying fastest (checked here against the report).
flags: 1 air, 2 requires the correct tool, 4 replaceable, 16 fluid source.
fluid: 0 none, 1 water, 2 lava.
"""
import itertools
import json
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))


def state_order(name, names, states):
    """Properties (with values) in the order that enumerates the states by id:
    the report lists them alphabetically, which is not always that order."""
    props = []
    for p in names:
        vals = []
        for st in states:
            v = st["properties"][p]
            if v not in vals:
                vals.append(v)
        stride = next((i for i, st in enumerate(states) if st["properties"][p] != states[0]["properties"][p]), 0)
        props.append((stride, p, vals))
    props.sort(key=lambda t: -t[0])
    return [(p, vals) for _, p, vals in props]


def vendor(report_path, physics_path, out_path):
    report = json.load(open(report_path))
    phys = json.load(open(physics_path))
    pstates, pblocks, shapes = phys["states"], phys["blocks"], phys["shapes"]
    blocks = sorted(report.items(), key=lambda kv: min(s["id"] for s in kv[1]["states"]))
    out_blocks = []
    records, rec_ix = [], {}
    next_id = 0
    for bi, (name, b) in enumerate(blocks):
        states = sorted(b["states"], key=lambda s: s["id"])
        first = states[0]["id"]
        assert first == next_id, (name, first, next_id)
        props = state_order(name, list(b.get("properties", {})), states)
        combos = list(itertools.product(*[vals for _, vals in props])) or [()]
        assert len(combos) == len(states), name
        default = None
        for off, (st, combo) in enumerate(zip(states, combos)):
            assert st["id"] == first + off, name
            got = tuple(st.get("properties", {}).get(p) for p, _ in props)
            assert got == combo, (name, got, combo)
            if st.get("default"):
                default = off
            assert pstates[st["id"]][0] == bi, (name, "physics block order differs")
        next_id += len(states)
        recs = [tuple(pstates[first + i][1:3] + [pstates[first + i][4], pstates[first + i][5], pstates[first + i][6]])
                for i in range(len(states))]
        hard = {pstates[first + i][3] for i in range(len(states))}
        assert len(hard) == 1, (name, hard)
        fr, sp, jm, res, be = pblocks[bi]
        out_blocks.append({
            "n": name, "p": [[p, v] for p, v in props], "f": first, "d": default,
            "k": [fr, sp, jm, res, hard.pop()],
            **({"e": be} if be >= 0 else {}),
            "s": [rec_ix.setdefault(r, len(rec_ix)) for r in (recs[:1] if len(set(recs)) == 1 else recs)],
        })
    assert next_id == len(pstates)
    with open(out_path, "w") as f:
        f.write('{"state_count": %d,\n"shapes": [\n' % next_id)
        f.write(",\n".join(json.dumps(s, separators=(",", ":")) for s in shapes))
        f.write('],\n"blocks": [\n')
        f.write(",\n".join(json.dumps(b, separators=(",", ":")) for b in out_blocks))
        f.write('],\n"records": [\n')
        f.write(",\n".join(json.dumps(list(r), separators=(",", ":")) for r in sorted(rec_ix, key=rec_ix.get)))
        f.write("]}\n")
    print(f"{out_path}: {len(out_blocks)} blocks, {next_id} states, {len(shapes)} shapes")


def rust_f32(x):
    s = repr(float(x))
    return s if ("." in s or "e" in s or "inf" in s) else s + ".0"


def gen():
    from gen_packets import VERSIONS
    tables = []
    for vdir, proto, var, _ in VERSIONS:
        with open(os.path.join(ROOT, "data", "versions", vdir, "blocks.json")) as f:
            tables.append((var, json.load(f)))

    shapes, shape_ix = [], {}
    def shape(boxes):
        key = json.dumps(boxes)
        if key not in shape_ix:
            shape_ix[key] = len(shapes)
            shapes.append(boxes)
        return shape_ix[key]

    def interner():
        items, ix = [], {}
        def get(v):
            if v not in ix:
                ix[v] = len(items)
                items.append(v)
            return ix[v]
        return items, get

    recs, rec = interner()
    phys, phy = interner()
    props, prop = interner()
    kinds, kind = interner()

    versions = []
    for var, t in tables:
        local_shapes, local_recs = t["shapes"], t["records"]
        kind_ids, firsts = [], []
        for b in t["blocks"]:
            prop_ids = tuple(prop((p, tuple(vals))) for p, vals in b["p"])
            count = 1
            for _, vals in b["p"]:
                count *= len(vals)
            state_recs = [rec((shape(local_shapes[s[0]]), shape(local_shapes[s[1]]), s[2], s[3], s[4]))
                          for s in (local_recs[i] for i in b["s"])]
            uniq = sorted(set(state_recs), key=state_recs.index)
            idx = () if len(uniq) == 1 else tuple(uniq.index(r) for r in state_recs)
            k = kind((b["n"], prop_ids, count, b["d"], phy(tuple(b["k"])), tuple(uniq), idx, b.get("e", -1)))
            kind_ids.append(k)
            firsts.append(b["f"])
        by_name = sorted(range(len(t["blocks"])), key=lambda i: t["blocks"][i]["n"])
        versions.append((var, t["state_count"], tuple(kind_ids), tuple(firsts), tuple(by_name)))

    out = []
    w = out.append
    w("// @generated by tools/gen_blocks.py from Mojang data-generator reports and")
    w("// tools/extract/BlockExtract.java. DO NOT EDIT.")
    w("#![allow(clippy::all)]")
    w("use crate::{Aabb, Kind, PhysProps, Prop, StateRec, VersionBlocks};")
    w("use mc_protocol::ProtocolVersion;")
    w("")
    w(f"pub(crate) static SHAPES: [&[Aabb]; {len(shapes)}] = [")
    for s in shapes:
        boxes = ", ".join("Aabb { min: [%s, %s, %s], max: [%s, %s, %s] }" % tuple(rust_f32(x) for x in b) for b in s)
        w(f"    &[{boxes}],")
    w("];")
    w(f"pub(crate) static RECS: [StateRec; {len(recs)}] = [")
    for c, o, fl, fluid, amount in recs:
        w(f"    StateRec {{ collision: {c}, outline: {o}, flags: {fl}, fluid: {fluid}, amount: {amount} }},")
    w("];")
    w(f"pub(crate) static PHYS: [PhysProps; {len(phys)}] = [")
    for fr, sp, jm, res, hard in phys:
        w(f"    PhysProps {{ friction: {rust_f32(fr)}, speed_factor: {rust_f32(sp)}, jump_factor: {rust_f32(jm)}, "
          f"explosion_resistance: {rust_f32(res)}, hardness: {rust_f32(hard)} }},")
    w("];")
    w(f"pub(crate) static PROPS: [Prop; {len(props)}] = [")
    for name, vals in props:
        w(f"    Prop {{ name: {json.dumps(name)}, values: &[{', '.join(json.dumps(v) for v in vals)}] }},")
    w("];")
    w(f"pub(crate) static KINDS: [Kind; {len(kinds)}] = [")
    for name, pids, count, default, ph, uniq, idx, be in kinds:
        w(f"    Kind {{ name: {json.dumps(name)}, props: &[{', '.join(map(str, pids))}], states: {count}, "
          f"default: {default}, phys: {ph}, recs: &[{', '.join(map(str, uniq))}], idx: &[{', '.join(map(str, idx))}], "
          f"block_entity: {be} }},")
    w("];")
    seen = {}
    for var, n, kids, firsts, by_name in versions:
        key = (n, kids, firsts)
        if key in seen:
            continue
        seen[key] = var
        w(f"static {var}: VersionBlocks = VersionBlocks {{")
        w(f"    state_count: {n},")
        w(f"    kinds: &[{', '.join(map(str, kids))}],")
        w(f"    firsts: &[{', '.join(map(str, firsts))}],")
        w(f"    by_name: &[{', '.join(map(str, by_name))}],")
        w("};")
    w("")
    w("pub(crate) fn table(v: ProtocolVersion) -> &'static VersionBlocks {")
    w("    match v {")
    for var, n, kids, firsts, _ in versions:
        w(f"        ProtocolVersion::{var} => &{seen[(n, kids, firsts)]},")
    w("    }")
    w("}")
    path = os.path.join(ROOT, "crates", "mc-data", "src", "generated.rs")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("\n".join(out) + "\n")
    print(f"wrote {path}: {len(kinds)} block kinds, {len(recs)} state records, {len(shapes)} shapes, "
          f"{len(props)} properties, {len(seen)} distinct version tables")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "vendor":
        vendor(*sys.argv[2:5])
    else:
        gen()
