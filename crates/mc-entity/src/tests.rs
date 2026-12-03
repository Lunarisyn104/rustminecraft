use super::*;
use mc_protocol::entity::MoveDelta;
use mc_protocol::entity_data::DataValue;
use ProtocolVersion::*;

fn key(v: ProtocolVersion) -> EntityKey {
    EntityKey {
        server: "test:25565".into(),
        dimension: "minecraft:overworld".into(),
        hashed_seed: 7,
        version: v,
    }
}

fn add(id: i32, kind: &str, pos: [f64; 3], v: ProtocolVersion) -> AddEntity {
    AddEntity {
        id,
        uuid: id as u128 + 1000,
        kind: EntityTypes::of(v).by_name(kind).unwrap().id(),
        pos,
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 90.0,
        head_yaw: 90.0,
        data: 0,
    }
}

fn mv(id: i32, d: [i16; 3]) -> MoveEntity {
    MoveEntity {
        id,
        delta: MoveDelta::Linear(d),
        rot: None,
        on_ground: true,
    }
}

#[test]
fn shared_with_leader_updates() {
    let hub = EntityHub::new();
    let mut a = EntityView::open(&hub, key(V26_3));
    let mut b = EntityView::open(&hub, key(V26_3));
    assert!(Arc::ptr_eq(a.store(), b.store()));

    let p = add(5, "zombie", [10.0, 64.0, 10.0], V26_3);
    assert!(a.add(&p));
    assert!(b.add(&p));
    assert_eq!(hub.stats().entities, 1);
    assert_eq!(hub.stats().views, 2);

    // Both bots get the same relative move: applied once.
    let m = mv(5, [4096, 0, 0]);
    assert!(a.move_entity(&m));
    assert!(!b.move_entity(&m));
    assert_eq!(b.get(5).unwrap().pos, [11.0, 64.0, 10.0]);
    assert!(b.get(5).unwrap().on_ground);

    // Leader leaves: b takes over.
    assert!(a.remove(5));
    assert!(a.get(5).is_none());
    assert!(b.move_entity(&m));
    assert_eq!(b.get(5).unwrap().pos, [12.0, 64.0, 10.0]);

    drop(b);
    assert_eq!(hub.stats().entities, 0);
    drop(a);
    assert_eq!(hub.stats().stores, 0);
}

#[test]
fn data_equipment_and_passengers() {
    let hub = EntityHub::new();
    let v = V1_21_1;
    let mut a = EntityView::open(&hub, key(v));
    a.add(&add(1, "zombie", [0.0; 3], v));
    a.add(&add(2, "horse", [0.0; 3], v));
    let t = EntityTypes::of(v);
    let zombie = t.by_name("zombie").unwrap();
    a.data(
        1,
        vec![
            DataEntry {
                index: zombie.data_index("DATA_HEALTH_ID").unwrap(),
                value: DataValue::Float(12.5),
            },
            DataEntry {
                index: 0,
                value: DataValue::Byte(flags::CROUCHING as i8),
            },
            DataEntry {
                index: zombie.data_index("DATA_POSE").unwrap(),
                value: DataValue::Pose(5),
            },
        ],
    );
    let sword = t.item_id("minecraft:diamond_sword").unwrap();
    a.equipment(
        1,
        vec![(
            0,
            ItemStack {
                item: sword,
                count: 1,
                ..Default::default()
            },
        )],
    );
    a.passengers(2, &[1]);
    let r = a.read();
    let z = r.get(1).unwrap();
    assert_eq!(z.health(), Some(12.5));
    assert!(z.is_crouching());
    assert_eq!(z.pose(), "crouching");
    assert_eq!(z.equipment("mainhand").map(|i| i.item), Some(sword));
    assert_eq!(z.equipment_all().count(), 1);
    assert_eq!(z.vehicle, Some(2));
    assert_eq!(&*r.get(2).unwrap().passengers, &[1]);
    assert_eq!(
        r.nearest([0.0; 3], |e| e.kind.name() == "minecraft:horse")
            .map(|e| e.id),
        Some(2)
    );
}

#[test]
fn teleport_and_sync() {
    let hub = EntityHub::new();
    for v in [V1_21_1, V1_21_4] {
        let mut a = EntityView::open(&hub, key(v));
        a.add(&add(3, "pig", [0.0; 3], v));
        a.motion(3, [0.5, 0.0, 0.0]);
        let tp = TeleportEntity {
            id: 3,
            change: PositionMoveRotation {
                pos: [100.0, 70.0, 0.0],
                delta: [0.0; 3],
                yaw: 10.0,
                pitch: 0.0,
            },
            relatives: if v == V1_21_1 {
                mc_protocol::packets::relative::DELTA_X
                    | mc_protocol::packets::relative::DELTA_Y
                    | mc_protocol::packets::relative::DELTA_Z
            } else {
                0
            },
            on_ground: false,
        };
        a.teleport(&tp);
        let e = a.get(3).unwrap();
        assert_eq!(e.pos, [100.0, 70.0, 0.0]);
        if v == V1_21_1 {
            assert_eq!(e.velocity, [0.5, 0.0, 0.0]);
            assert_eq!(e.packet_base(), [100.0, 70.0, 0.0]);
        } else {
            assert_eq!(e.velocity, [0.0; 3]);
            assert_eq!(e.packet_base(), [0.0; 3]);
        }
        a.sync(&EntityPositionSync {
            id: 3,
            pos: [1.0, 2.0, 3.0],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        });
        a.move_entity(&mv(3, [2048, 0, 0]));
        assert_eq!(a.get(3).unwrap().pos, [1.5, 2.0, 3.0]);
    }
}

#[test]
fn id_reuse_replaces() {
    let hub = EntityHub::new();
    let mut a = EntityView::open(&hub, key(V26_3));
    let mut b = EntityView::open(&hub, key(V26_3));
    a.add(&add(9, "cow", [0.0; 3], V26_3));
    let mut p = add(9, "sheep", [5.0, 0.0, 0.0], V26_3);
    p.uuid = 42;
    b.add(&p);
    assert_eq!(a.get(9).unwrap().kind.name(), "minecraft:sheep");
    assert_eq!(hub.stats().views, 2);
    a.clear();
    b.clear();
    assert_eq!(hub.stats().entities, 0);
}
