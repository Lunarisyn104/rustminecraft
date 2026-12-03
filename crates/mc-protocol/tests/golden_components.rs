//! Every item's default components, encoded by the vanilla server's own
//! stream codecs (`tools/extract/Golden.java`), must decode to exactly
//! their encoded length with our schemas, and survive a patch round trip.

use flate2::read::GzDecoder;
use mc_protocol::item::{ItemStack, PatchEntry};
use mc_protocol::schema::Schema;
use mc_protocol::{ProtocolVersion, Reader, Writer};
use std::io::Read;

pub struct Golden {
    pub item: u32,
    /// (type id, value bytes, vanilla HashOps hash)
    pub comps: Vec<(u32, Vec<u8>, Option<i32>)>,
}

pub fn load(v: ProtocolVersion) -> Vec<Golden> {
    let dir = match v.name() {
        "26.1" => "26.1.2",
        n => n,
    };
    let path = format!(
        "{}/../../data/versions/{dir}/golden_components.bin.gz",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut raw = Vec::new();
    GzDecoder::new(std::fs::File::open(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
        .read_to_end(&mut raw)
        .unwrap();
    let mut r = Reader::new(&raw);
    let n = r.var_i32().unwrap();
    let mut out = Vec::new();
    for _ in 0..n {
        let item = r.var_i32().unwrap() as u32;
        let k = r.var_i32().unwrap();
        let mut comps = Vec::new();
        for _ in 0..k {
            let id = r.var_i32().unwrap() as u32;
            let bytes = r.byte_array().unwrap().to_vec();
            let hash = if r.u8().unwrap() == 1 {
                Some(r.i32().unwrap())
            } else {
                None
            };
            comps.push((id, bytes, hash));
        }
        out.push(Golden { item, comps });
    }
    assert!(r.is_empty());
    out
}

#[test]
fn vanilla_default_components_decode_exactly() {
    for &v in ProtocolVersion::ALL {
        let s = Schema::of(v);
        let mut n = 0;
        for g in load(v) {
            for (id, bytes, _) in &g.comps {
                let name = s.component_name(*id).unwrap();
                let c = s
                    .component(*id)
                    .unwrap_or_else(|| panic!("{v:?} {name}: no codec"));
                let mut r = Reader::new(bytes);
                c.skip(&mut r)
                    .unwrap_or_else(|e| panic!("{v:?} item {} {name}: {e}", g.item));
                assert!(
                    r.is_empty(),
                    "{v:?} item {} {name}: {} bytes left",
                    g.item,
                    r.remaining()
                );
                c.read_all(bytes)
                    .unwrap_or_else(|e| panic!("{v:?} {name}: {e}"));
                n += 1;
            }
            // The whole default component set as one patch on a stack.
            let mut wire = Vec::new();
            let mut w = Writer::new(&mut wire);
            w.var_i32(2)
                .var_i32(g.item as i32)
                .var_i32(g.comps.len() as i32)
                .var_i32(0);
            for (id, bytes, _) in &g.comps {
                w.var_i32(*id as i32).bytes(bytes);
            }
            let mut r = Reader::new(&wire);
            let stack = ItemStack::decode(&mut r, s).unwrap();
            assert!(r.is_empty());
            let mut again = Vec::new();
            stack.encode(&mut Writer::new(&mut again));
            assert_eq!(again, wire);
            let entries = stack.entries(s).unwrap();
            assert_eq!(entries.len(), g.comps.len());
            for (e, (id, bytes, _)) in entries.iter().zip(&g.comps) {
                assert_eq!(*e, PatchEntry::Set(*id, bytes));
            }
        }
        assert!(n > 8000, "{v:?}: only {n} components");
    }
}

/// Every default component we know how to hash must hash exactly as
/// vanilla's `HashOps` (1.21.5+).
#[test]
fn vanilla_component_hashes() {
    use mc_protocol::hash::{component_hash, NoRegistries};
    use std::collections::BTreeMap;
    for &v in ProtocolVersion::ALL {
        if v < ProtocolVersion::V1_21_5 {
            continue;
        }
        let s = Schema::of(v);
        let mut checked: BTreeMap<&str, usize> = BTreeMap::new();
        for g in load(v) {
            for (id, bytes, hash) in &g.comps {
                let name = s.component_name(*id).unwrap();
                let Some(ours) = component_hash(s, *id, bytes, &NoRegistries) else {
                    continue;
                };
                let want = hash.unwrap_or_else(|| panic!("{v:?} {name}: no golden hash"));
                assert_eq!(ours.as_i32(), want, "{v:?} item {} {name}", g.item);
                *checked.entry(name).or_default() += 1;
            }
        }
        for c in [
            "damage",
            "max_damage",
            "max_stack_size",
            "repair_cost",
            "rarity",
            "item_name",
            "lore",
            "glider",
            "enchantments",
            "enchantment_glint_override",
        ] {
            assert!(
                checked.contains_key(c),
                "{v:?}: {c} never checked: {checked:?}"
            );
        }
    }
}
