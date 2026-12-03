#!/usr/bin/env python3
"""Item data and network codec schemas for mc-protocol / mc-data.

  gen_items.py vendor <ItemExtract out.json> <golden.bin> <reports/registries.json> <data/versions/V>
      Keep what the client needs from tools/extract/ItemExtract.java's dump
      (called by tools/fetch_reports.sh): items.json and the gzipped golden
      component file.

  gen_items.py
      data/versions/*/items.json ->
        crates/mc-protocol/src/generated_schema.rs  (stream codec schemas)
        crates/mc-data/src/generated_items.rs       (items, menus)

Schema nodes (JSON, as dumped by ItemExtract):
  {"t": primitive}                 bool byte short int varint long varlong float
                                   double bytes longs string nbt vec3f quat uuid
                                   text item item_delimited patch patch_delimited
                                   typed_component profile_props game_profile unit
  {"t":"fixbytes","n":N}           N raw bytes
  {"t":"opt","c":X}                bool + X
  {"t":"list","c":X}               VarInt count + X*
  {"t":"fixlist","n":N,"c":X}      X*N
  {"t":"map","k":K,"v":V}          VarInt count + (K V)*
  {"t":"either","l":L,"r":R}       bool (true = left) + L | R
  {"t":"lenpre","c":X}             VarInt byte length + X
  {"t":"reg","r":registry}         VarInt registry id
  {"t":"holder","r":reg,"c":X}     VarInt id+1, or 0 + inline X
  {"t":"holderset","r":reg}        VarInt n+1 + holders, or 0 + tag name
  {"t":"bounds","c":X}             flags byte, X if bit 0, X if bit 1
  {"t":"struct","f":[X...]}        fields in order
  {"t":"dispatch","k":K,"cases":[[name, X|null]...]}
                                   key K, then the case's X (case index = key
                                   id; for an either key: left ids, then right)
  {"ref": name}                    a named codec from "defs"
"""
import gzip
import json
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))

PRIMS = {
    "unit": "Unit", "bool": "Bool", "byte": "Byte", "short": "Short", "int": "Int",
    "varint": "VarInt", "long": "Long", "varlong": "VarLong", "float": "Float",
    "double": "Double", "bytes": "Bytes", "longs": "Longs", "string": "Str",
    "nbt": "Nbt", "vec3f": "Vec3f", "quat": "Quat", "uuid": "Uuid", "text": "Text",
    "item": "Item", "item_delimited": "ItemDelimited", "patch": "Patch",
    "patch_delimited": "PatchDelimited", "typed_component": "TypedComponent",
    "profile_props": "ProfileProps", "game_profile": "GameProfile", "custom": "Custom",
}

CODECS = ["slot_display", "recipe_display", "recipe_display_entry", "merchant_offers",
          "resolvable_profile", "painting_variant", "wolf_variant", "particle",
          "recipe_property_set", "select_recipes", "hashed_stack"]


# Equipment slots as stored in the flags table ("" = main hand).
EQUIP = ["", "offhand", "feet", "legs", "chest", "head", "body", "saddle"]


def strip(n):
    return n[len("minecraft:"):] if n.startswith("minecraft:") else n


def vendor(dump_path, golden_path, registries_path, out_dir):
    d = json.load(open(dump_path))
    assert not d["problems"], d["problems"]
    reg = json.load(open(registries_path))
    menus = sorted(reg["minecraft:menu"]["entries"].items(), key=lambda kv: kv[1]["protocol_id"])
    out = {
        "components": d["components"],
        "particles": d["particles"],
        "codecs": d["codecs"],
        "defs": d["defs"],
        "items": d["items"],
        "menus": [strip(k) for k, _ in menus],
    }
    os.makedirs(out_dir, exist_ok=True)
    with open(os.path.join(out_dir, "items.json"), "w") as f:
        json.dump(out, f, indent=0, sort_keys=True, separators=(",", ":"))
        f.write("\n")
    with open(golden_path, "rb") as src, gzip.GzipFile(os.path.join(out_dir, "golden_components.bin.gz"), "wb", 9, mtime=0) as dst:
        shutil.copyfileobj(src, dst)


class Nodes:
    """Interns schema nodes into one Rust array shared by all versions."""

    def __init__(self):
        self.nodes = []        # rust expressions
        self.index = {}        # rust expression -> index
        self.registries = []
        self.reg_index = {}
        self.slices = {}       # tuple -> name
        self.slice_defs = []

    def reg(self, name):
        name = strip(name)
        if name not in self.reg_index:
            self.reg_index[name] = len(self.registries)
            self.registries.append(name)
        return self.reg_index[name]

    def slice(self, items):
        t = tuple(items)
        if t not in self.slices:
            n = f"S{len(self.slices)}"
            self.slices[t] = n
            self.slice_defs.append(f"static {n}: [u16; {len(t)}] = [{', '.join(map(str, t))}];")
        return self.slices[t]

    def add(self, expr):
        if expr not in self.index:
            self.index[expr] = len(self.nodes)
            self.nodes.append(expr)
        return self.index[expr]


def compile_version(nodes, data):
    defs = data["defs"]
    done = {}     # def name -> node index
    pending = {}  # def name -> placeholder index (recursive defs)

    def node(x):
        if x is None:
            return 0xFFFF
        if "ref" in x:
            name = x["ref"]
            if name in done:
                return done[name]
            if name in pending:
                return pending[name]
            # Reserve a slot so recursive references resolve to it.
            idx = len(nodes.nodes)
            nodes.nodes.append(None)
            pending[name] = idx
            body = node(defs[name])
            # Point the slot at the body (a Ref node keeps recursion cheap).
            nodes.nodes[idx] = f"N::Ref({body})"
            del pending[name]
            done[name] = idx
            return idx
        t = x["t"]
        if t in PRIMS:
            return nodes.add(f"N::{PRIMS[t]}")
        if t == "fixbytes":
            return nodes.add(f"N::FixBytes({x['n']})")
        if t == "opt":
            return nodes.add(f"N::Opt({node(x['c'])})")
        if t == "list":
            return nodes.add(f"N::List({node(x['c'])})")
        if t == "fixlist":
            return nodes.add(f"N::FixList({x['n']}, {node(x['c'])})")
        if t == "map":
            return nodes.add(f"N::Map({node(x['k'])}, {node(x['v'])})")
        if t == "either":
            return nodes.add(f"N::Either({node(x['l'])}, {node(x['r'])})")
        if t == "lenpre":
            return nodes.add(f"N::LenPrefixed({node(x['c'])})")
        if t == "reg":
            return nodes.add(f"N::Reg({nodes.reg(x['r'])})")
        if t == "holder":
            return nodes.add(f"N::Holder({nodes.reg(x['r'])}, {node(x['c'])})")
        if t == "holderset":
            return nodes.add(f"N::HolderSet({nodes.reg(x['r'])})")
        if t == "bounds":
            return nodes.add(f"N::Bounds({node(x['c'])})")
        if t == "struct":
            return nodes.add(f"N::Struct(&{nodes.slice(node(f) for f in x['f'])})")
        if t == "dispatch":
            left = sum(1 for c in x["cases"] if c[0].startswith("L:"))
            cases = nodes.slice(node(c[1]) for c in x["cases"])
            return nodes.add(f"N::Dispatch({node(x['k'])}, {left}, &{cases})")
        raise ValueError(t)

    comps = [(strip(n), node(c)) for n, c in data["components"]]
    parts = [(strip(n), node(c)) for n, c in data["particles"]]
    codecs = [(n, node(data["codecs"][n])) for n in CODECS if n in data["codecs"]]
    return comps, parts, codecs


def gen():
    from gen_packets import VERSIONS
    nodes = Nodes()
    nodes.add("N::Custom")  # index 0
    out_versions = []
    items_versions = []
    for vdir, _proto, var, _ in VERSIONS:
        with open(os.path.join(ROOT, "data", "versions", vdir, "items.json")) as f:
            d = json.load(f)
        comps, parts, codecs = compile_version(nodes, d)
        out_versions.append((var, comps, parts, codecs))
        items_versions.append((var, d["items"], d["menus"]))

    lines = ["// Generated by tools/gen_items.py from data/versions/*/items.json. Do not edit.",
             "#![allow(clippy::all)]",
             "use super::schema::{N, VersionSchema};", ""]
    lines += nodes.slice_defs
    lines.append("")
    lines.append(f"pub(crate) static NODES: [N; {len(nodes.nodes)}] = [")
    for i, n in enumerate(nodes.nodes):
        lines.append(f"    {n}, // {i}")
    lines.append("];")
    lines.append("")
    regs = ", ".join(json.dumps(r) for r in nodes.registries)
    lines.append(f"pub(crate) static REGISTRIES: [&str; {len(nodes.registries)}] = [{regs}];")
    lines.append("")
    for var, comps, parts, codecs in out_versions:
        c = ", ".join(f"({json.dumps(n)}, {i})" for n, i in comps)
        p = ", ".join(f"({json.dumps(n)}, {i})" for n, i in parts)
        k = ", ".join(f"({json.dumps(n)}, {i})" for n, i in codecs)
        lines.append(f"pub(crate) static {var}: VersionSchema = VersionSchema {{")
        lines.append(f"    components: &[{c}],")
        lines.append(f"    particles: &[{p}],")
        lines.append(f"    codecs: &[{k}],")
        lines.append("};")
    lines.append("")
    lines.append("pub(crate) static ALL: [&VersionSchema; %d] = [%s];" % (len(out_versions), ", ".join("&" + v[0] for v in out_versions)))
    path = os.path.join(ROOT, "crates", "mc-protocol", "src", "generated_schema.rs")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")
    print("wrote", path, len(nodes.nodes), "nodes")

    # Items and menus: one shared name table, per-version index arrays.
    lines = ["// Generated by tools/gen_items.py from data/versions/*/items.json. Do not edit.",
             "use super::items::VersionItems;", ""]
    names = []
    name_idx = {}
    for _var, items, menus in items_versions:
        for n in [i[0] for i in items] + menus:
            if n not in name_idx:
                name_idx[n] = len(names)
                names.append(n)
    lines.append(f"pub(crate) static NAMES: [&str; {len(names)}] = [")
    for i in range(0, len(names), 8):
        lines.append("    " + ", ".join(json.dumps(n) for n in names[i:i + 8]) + ",")
    lines.append("];")
    tables = {}

    def table(prefix, ty, values):
        key = (ty, tuple(values))
        if key not in tables:
            tables[key] = f"{prefix}{len(tables)}"
            body = []
            for i in range(0, len(values), 24):
                body.append("    " + ", ".join(str(v) for v in values[i:i + 24]) + ",")
            lines.append(f"static {tables[key]}: [{ty}; {len(values)}] = [\n" + "\n".join(body) + "\n];")
        return tables[key]

    for var, items, menus in items_versions:
        ids = {i[0]: k for k, i in enumerate(items)}
        n = table("N", "u16", [name_idx[i[0]] for i in items])
        st = table("S", "u8", [i[1] for i in items])
        dm = table("D", "u16", [i[2] for i in items])
        # flags: equipment slot (low 4 bits), bit 4 = cannot go inside
        # container items (shulker boxes)
        fl = table("F", "u8", [EQUIP.index(i[3]) | (0 if i[6] else 16) for i in items])
        fuel = [x for k, i in enumerate(items) if i[4] for x in (k, min(i[4], 65535))]
        fu = table("U", "u16", fuel)
        # menu flags: 1 brewing ingredient, 2 brewing fuel, 4 beacon payment,
        # 8 brewing bottle input
        mf = table("G", "u8", [i[7] for i in items])
        rem = [x for k, i in enumerate(items) if i[5] for x in (k, ids[i[5]])]
        rm = table("R", "u16", rem)
        mn = table("M", "u16", [name_idx[m] for m in menus])
        lines.append(f"pub(crate) static {var}: VersionItems = VersionItems {{ names: &{n}, max_stack: &{st}, max_damage: &{dm}, flags: &{fl}, menu_flags: &{mf}, fuel: &{fu}, remainder: &{rm}, menus: &{mn} }};")
    lines.append("")
    lines.append("pub(crate) static ALL: [&VersionItems; %d] = [%s];" % (len(items_versions), ", ".join("&" + v[0] for v in items_versions)))
    path = os.path.join(ROOT, "crates", "mc-data", "src", "generated_items.rs")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")
    print("wrote", path)


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "vendor":
        vendor(*sys.argv[2:6])
    else:
        gen()
