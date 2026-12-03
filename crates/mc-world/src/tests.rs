use crate::*;
use mc_protocol::{nbt, BlockPos, ProtocolVersion, Reader, Writer};
use std::sync::Arc;

const STONE: u32 = 1;

fn key(v: ProtocolVersion) -> WorldKey {
    WorldKey {
        server: "test:25565".into(),
        dimension: "minecraft:overworld".into(),
        hashed_seed: 1,
        min_y: -64,
        height: 384,
        codec: Codec::new(v, 65),
    }
}

/// A flat chunk: bottom section stone with one block of `marker` at local
/// (1, 2, 3), the rest air.
fn chunk_packet(v: ProtocolVersion, x: i32, z: i32, marker: u32) -> Vec<u8> {
    let c = key(v).codec;
    let mut data = Vec::new();
    {
        let mut w = Writer::new(&mut data);
        let mut s = Section {
            non_air: 4096,
            fluids: 0,
            blocks: PalettedContainer::single(STONE),
            biomes: PalettedContainer::single(0),
        };
        s.set_block(2 << 8 | 3 << 4 | 1, marker, &c);
        s.write(&mut w, v);
        let air = Section {
            non_air: 0,
            fluids: 0,
            blocks: PalettedContainer::single(0),
            biomes: PalettedContainer::single(0),
        };
        for _ in 1..24 {
            air.write(&mut w, v);
        }
    }
    let mut p = Vec::new();
    let mut w = Writer::new(&mut p);
    w.i32(x).i32(z);
    if v < ProtocolVersion::V1_21_5 {
        nbt::write_empty_compound(w.buf);
    } else {
        w.var_i32(1).var_i32(4).var_i32(2).i64(7).i64(8);
    }
    w.byte_array(&data);
    // One block entity with a small compound.
    w.var_i32(1).u8(0x13).i16(-60).var_i32(7);
    w.bytes(&[nbt::COMPOUND, nbt::INT, 0, 1, b'a', 0, 0, 0, 5, nbt::END]);
    // Light: sky for section index 1, nothing else.
    w.var_i32(1).i64(0b10).var_i32(0).var_i32(0).var_i32(0);
    w.var_i32(1).var_i32(2048).bytes(&[0xFF; 2048]).var_i32(0);
    p
}

#[test]
fn shared_store_dedups_and_refcounts() {
    for v in [ProtocolVersion::V1_21_1, ProtocolVersion::V26_3] {
        let hub = WorldHub::new();
        let mut a = WorldView::open(&hub, key(v), true);
        let mut b = WorldView::open(&hub, key(v), false);
        assert!(Arc::ptr_eq(a.world(), b.world()));

        for x in 0..3 {
            let p = chunk_packet(v, x, 0, 9);
            assert_eq!(a.load_chunk(&mut Reader::new(&p)).unwrap(), (x, 0));
            b.load_chunk(&mut Reader::new(&p)).unwrap();
        }
        let st = hub.stats();
        assert_eq!((st.chunks, st.chunk_views), (3, 6));
        // Stone-with-marker + air: 2 distinct sections for 72 slots.
        assert_eq!(st.unique_sections, 2, "{v:?}");
        assert!(st.unshared_bytes > 5 * st.stored_bytes, "{st:?}");

        let pos = BlockPos::new(17, -62, 3);
        assert_eq!(a.block_state(pos), Some(9));
        assert_eq!(a.block_state(BlockPos::new(17, -63, 3)), Some(STONE));
        assert_eq!(a.block_state(BlockPos::new(17, 0, 3)), Some(0));
        assert_eq!(a.block_state(BlockPos::new(17, 400, 3)), None);
        assert_eq!(a.block_state(BlockPos::new(100, 0, 3)), None);
        {
            let w = a.read();
            let be = w.block_entity(BlockPos::new(17, -60, 3)).unwrap();
            assert_eq!(be.kind, 7);
            assert_eq!(be.nbt().unwrap().get("a").and_then(|t| t.as_i64()), Some(5));
            assert_eq!(w.sky_light(BlockPos::new(0, -64, 0)), Some(15));
            assert_eq!(w.sky_light(BlockPos::new(0, -40, 0)), Some(0));
        }

        // Copy-on-write: changing one chunk leaves the others alone, and the
        // second bot's identical update is a no-op.
        let ch = a.block_update(pos, 42).unwrap();
        assert_eq!((ch.old, ch.new), (9, 42));
        assert_eq!(b.block_update(pos, 42).unwrap().old, 42);
        assert_eq!(b.block_state(pos), Some(42));
        assert_eq!(b.block_state(BlockPos::new(1, -62, 3)), Some(9));
        assert_eq!(hub.stats().unique_sections, 3);

        // Section update batch with growth past the indirect palette.
        let mut su = Vec::new();
        let mut w = Writer::new(&mut su);
        let (sx, sy, sz) = (2i64, -4i64, std::hint::black_box(0i64));
        let section = ((sx & 0x3FFFFF) << 42) | (sy & 0xFFFFF) | ((sz & 0x3FFFFF) << 20);
        w.i64(section).var_i32(300);
        for i in 0..300i64 {
            w.var_i64((1000 + i) << 12 | (i % 4096));
        }
        let mut changes = 0;
        a.section_update(&mut Reader::new(&su), |_| changes += 1)
            .unwrap();
        assert_eq!(changes, 300);
        for i in 0..300i32 {
            let p = BlockPos::new(32 + (i >> 8 & 15), -64 + (i & 15), i >> 4 & 15);
            assert_eq!(b.block_state(p), Some(1000 + i as u32));
        }

        // Unloading: shared chunks survive until the last viewer leaves.
        assert!(a.forget_chunk(0, 0));
        assert!(!a.forget_chunk(0, 0));
        assert_eq!(a.block_state(BlockPos::new(1, -62, 3)), None);
        assert_eq!(b.block_state(BlockPos::new(1, -62, 3)), Some(9));
        assert_eq!(hub.stats().chunks, 3);
        drop(b);
        assert_eq!(hub.stats().chunks, 2);
        drop(a);
        assert_eq!(hub.stats(), WorldStats::default());
    }
}

#[test]
fn rejects_truncated_chunk() {
    let v = ProtocolVersion::V26_3;
    let hub = WorldHub::new();
    let mut a = WorldView::open(&hub, key(v), false);
    let p = chunk_packet(v, 0, 0, 9);
    for cut in [10, 40, p.len() / 2] {
        assert!(a.load_chunk(&mut Reader::new(&p[..cut])).is_err());
    }
    assert_eq!(a.loaded_count(), 0);
}
