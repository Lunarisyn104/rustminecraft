//! Real-server check of entities, tab list and scoreboard (F4). Needs an
//! offline-mode server where `EC1` is an operator (tools/test_entities.sh
//! sets that up):
//!
//!   cargo run --release -p mc-client --example entity_check -- 127.0.0.1:25565
//!
//! 1. `EC1` and `EC2` join with one shared entity store. `EC1` summons test
//!    entities with commands (a husk with health, glow and a sword, an
//!    invisible named armor stand with a helmet, a dropped item, a pig with
//!    a chicken riding it, a cow that is killed), sets up a team, an
//!    objective and scores, and moves the pig with small and large
//!    teleports and turns. Both bots check what they see.
//! 2. `EC2` leaves (the entities it led are handed over to `EC1`) and the pig
//!    moves on.
//! 3. `EC3` joins with a private store and so decodes every entity fresh
//!    from its spawn packets. Each test entity must match the shared copy:
//!    type, position, rotation, synced data, equipment, passengers.
//!
//! Prints `ENTITY CHECK PASS` or `ENTITY CHECK FAIL: ...` (exit code 1).

use mc_client::entity::{Entity, EntityHub};
use mc_client::{Bot, BotConfig, EntityConfig, Event, Handler};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct Shared {
    /// Test entities by tag, uuid filled in once seen.
    uuids: HashMap<&'static str, u128>,
    /// Where the pig should be at the end.
    pig_pos: [f64; 3],
    pig_yaw: f32,
    peer_checked: bool,
    peer_gone: bool,
    fresh_done: bool,
    done: bool,
    failure: Option<String>,
    log: Vec<String>,
}

type S = Rc<RefCell<Shared>>;

fn fail(s: &S, msg: String) {
    let mut s = s.borrow_mut();
    if s.failure.is_none() {
        s.failure = Some(msg);
    }
}

const TAGS: [&str; 5] = ["ecz", "ecs", "eci", "ecp", "ecc"];

/// The test entity with a tag, found by its custom name / type at summon.
fn find<'a>(
    es: impl Iterator<Item = &'a Entity>,
    kind: &str,
    near: [f64; 3],
) -> Option<&'a Entity> {
    es.filter(|e| e.kind.name() == kind)
        .min_by(|a, b| a.distance_sq(near).total_cmp(&b.distance_sq(near)))
        .filter(|e| e.distance_sq(near) < 64.0)
}

fn kinds(tag: &str) -> &'static str {
    match tag {
        "ecz" => "minecraft:husk",
        "ecs" => "minecraft:armor_stand",
        "eci" => "minecraft:item",
        "ecp" => "minecraft:pig",
        "ecc" => "minecraft:chicken",
        _ => unreachable!(),
    }
}

fn unquote(s: &str) -> &str {
    s.trim_matches('"')
}

struct Commander {
    s: S,
    phase: u32,
    wait_until: u64,
    base: [f64; 3],
    queue: Vec<String>,
    deadline: u64,
    removed: Vec<i32>,
    cow: Option<i32>,
    peer_entity: Option<i32>,
    peer_entity_removed: bool,
    peer_unlisted: bool,
}

impl Commander {
    fn at(&self, dx: f64, dy: f64, dz: f64) -> String {
        format!(
            "{:.5} {:.5} {:.5}",
            self.base[0] + dx,
            self.base[1] + dy,
            self.base[2] + dz
        )
    }

    fn summon(&mut self) {
        let husk = format!(
            "summon minecraft:husk {} {{Tags:[\"ec\",\"ecz\"],NoAI:1b,NoGravity:1b,Silent:1b,\
             PersistenceRequired:1b,Health:12f,Glowing:1b}}",
            self.at(-3.0, 0.0, 4.0)
        );
        let stand = format!(
            "summon minecraft:armor_stand {} {{Tags:[\"ec\",\"ecs\"],NoGravity:1b,Invisible:1b,\
             CustomName:'\"Stand\"'}}",
            self.at(0.0, 0.0, 4.0)
        );
        let item = format!(
            "summon minecraft:item {} {{Tags:[\"ec\",\"eci\"],NoGravity:1b,PickupDelay:32767,\
             Age:-32768,Motion:[0.0,0.0,0.0],Item:{{id:\"minecraft:diamond\",count:3}}}}",
            self.at(3.0, 0.5, 4.0)
        );
        let pig = format!(
            "summon minecraft:pig {} {{Tags:[\"ec\",\"ecp\"],NoAI:1b,NoGravity:1b,Silent:1b,\
             Passengers:[{{id:\"minecraft:chicken\",Tags:[\"ec\",\"ecc\"],NoAI:1b,Silent:1b}}]}}",
            self.at(0.0, 0.0, 7.0)
        );
        let cow = format!(
            "summon minecraft:cow {} {{Tags:[\"ec\",\"eck\"],NoAI:1b,NoGravity:1b,Silent:1b}}",
            self.at(-3.0, 0.0, 7.0)
        );
        self.queue = vec![
            "time set day".into(),
            "difficulty easy".into(),
            husk,
            stand,
            item,
            pig,
            cow,
            "item replace entity @e[tag=ecz,limit=1] weapon.mainhand with minecraft:iron_sword"
                .into(),
            "item replace entity @e[tag=ecs,limit=1] armor.head with minecraft:diamond_helmet"
                .into(),
            "team add ecteam".into(),
            "team modify ecteam color red".into(),
            "team modify ecteam collisionRule never".into(),
            "team join ecteam EC2".into(),
            "scoreboard objectives add eckills dummy".into(),
            "scoreboard objectives setdisplay sidebar eckills".into(),
            "scoreboard players set EC2 eckills 7".into(),
            "scoreboard players set Fake eckills 3".into(),
            "scoreboard players reset Fake eckills".into(),
        ];
        self.queue.reverse();
    }

    /// Pig moves: small steps (move_entity_pos), a turn (rot), a long jump
    /// (teleport / position sync), more small steps.
    fn moves(&mut self, round: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut s = self.s.borrow_mut();
        let steps: &[(f64, f64, f64, f32)] = if round == 0 {
            &[
                (0.3, 0.0, 7.0, 0.0),
                (0.9, 0.25, 7.2, 0.0),
                (1.7, 0.5, 7.9, 45.0),
                (14.5, 1.0, 7.9, 90.0),
                (15.125, 1.0, 8.5, 90.0),
            ]
        } else {
            &[
                (15.6, 0.75, 9.1, 180.0),
                (2.2, 0.0, 9.3, -90.0),
                (2.7, 0.125, 9.0, -45.0),
            ]
        };
        for &(dx, dy, dz, yaw) in steps {
            out.push(format!(
                "tp @e[tag=ecp,limit=1] {} {yaw} 0",
                self.at(dx, dy, dz)
            ));
            s.pig_pos = [self.base[0] + dx, self.base[1] + dy, self.base[2] + dz];
            s.pig_yaw = yaw;
        }
        out
    }

    fn check_entities(&mut self, bot: &Bot) -> Result<(), String> {
        let types = bot.entity_types();
        let r = bot.entities().ok_or("no entity view")?;
        let near = |dx, dz| [self.base[0] + dx, self.base[1], self.base[2] + dz];
        let husk = find(r.iter(), "minecraft:husk", near(-3.0, 4.0)).ok_or("husk not tracked")?;
        if husk.health() != Some(12.0) {
            return Err(format!("husk health {:?}", husk.health()));
        }
        if !husk.is_glowing() {
            return Err(format!("husk flags {:#x}", husk.flags()));
        }
        let sword = types.item_id("minecraft:iron_sword");
        if husk.equipment("mainhand").map(|i| i.item) != sword {
            return Err(format!("husk mainhand {:?}", husk.equipment("mainhand")));
        }
        let stand =
            find(r.iter(), "minecraft:armor_stand", near(0.0, 4.0)).ok_or("stand not tracked")?;
        if !stand.is_invisible() || stand.custom_name().map(unquote) != Some("Stand") {
            return Err(format!(
                "stand flags {:#x} name {:?}",
                stand.flags(),
                stand.custom_name()
            ));
        }
        if stand.equipment("head").map(|i| i.item) != types.item_id("minecraft:diamond_helmet") {
            return Err(format!("stand head {:?}", stand.equipment("head")));
        }
        let item = find(r.iter(), "minecraft:item", near(3.0, 4.0)).ok_or("item not tracked")?;
        if item.item_name() != Some("minecraft:diamond") || item.item().map(|i| i.count) != Some(3)
        {
            return Err(format!(
                "item entity holds {:?} {:?}",
                item.item_name(),
                item.item()
            ));
        }
        let pig = find(r.iter(), "minecraft:pig", near(0.0, 7.0)).ok_or("pig not tracked")?;
        let chicken = r
            .iter()
            .find(|e| e.kind.name() == "minecraft:chicken" && e.vehicle == Some(pig.id))
            .ok_or_else(|| {
                format!(
                    "no chicken riding the pig (passengers {:?})",
                    pig.passengers
                )
            })?;
        let mut s = self.s.borrow_mut();
        for (tag, e) in [
            ("ecz", husk),
            ("ecs", stand),
            ("eci", item),
            ("ecp", pig),
            ("ecc", chicken),
        ] {
            s.uuids.insert(tag, e.uuid);
        }
        s.log.push(format!(
            "EC1 sees husk (health 12, glowing, iron sword), stand (invisible, named, helmet), \
             3 diamonds, pig {} ridden by chicken {}",
            pig.id, chicken.id
        ));
        Ok(())
    }

    fn check_pig(&self, bot: &Bot) -> Result<(), String> {
        let s = self.s.borrow();
        let pig = bot
            .entities()
            .and_then(|r| r.by_uuid(s.uuids["ecp"]).cloned())
            .ok_or("pig gone")?;
        let d = (0..3)
            .map(|i| (pig.pos[i] - s.pig_pos[i]).abs())
            .fold(0.0, f64::max);
        let dyaw = ((pig.yaw - s.pig_yaw + 540.0) % 360.0 - 180.0).abs();
        if d > 1.0 / 4096.0 || dyaw > 1.5 {
            return Err(format!(
                "pig at {:?} yaw {} (want {:?} yaw {})",
                pig.pos, pig.yaw, s.pig_pos, s.pig_yaw
            ));
        }
        Ok(())
    }
}

impl Handler for Commander {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        match ev {
            Event::Spawned if self.phase == 0 => self.phase = 1,
            Event::EntityRemoved { id } => {
                self.removed.push(*id);
                if Some(*id) == self.peer_entity {
                    self.peer_entity_removed = true;
                }
            }
            Event::SystemChat {
                text,
                overlay: false,
            } if std::env::var_os("EC_VERBOSE").is_some() => {
                println!("EC1 chat: {text}");
            }
            Event::PlayerRemoved { .. } => {
                self.peer_unlisted = bot.players().by_name("EC2").is_none();
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        let t = bot.ticks();
        if self.s.borrow().failure.is_some() {
            bot.disconnect();
            return;
        }
        if t < self.wait_until {
            return;
        }
        if let Some(c) = self.queue.pop() {
            let _ = bot.command(&c);
            self.wait_until = t + 2;
            return;
        }
        match self.phase {
            // Wait for EC2 to be in the tab list and tracked as an entity.
            1 if t >= 40 => {
                let Some(peer) = bot.players().by_name("EC2").map(|p| p.uuid()) else {
                    return;
                };
                let ent = bot
                    .entities()
                    .and_then(|r| r.by_uuid(peer).map(|e| (e.id, e.kind)));
                let Some((id, kind)) = ent else { return };
                if !kind.is_player() {
                    fail(&self.s, format!("EC2 tracked as {kind}"));
                }
                self.peer_entity = Some(id);
                let p = bot.position();
                self.base = [p[0].floor() + 0.5, p[1], p[2].floor() + 0.5];
                self.s.borrow_mut().log.push(format!(
                    "EC1 sees EC2 in the tab list and as player entity {id}"
                ));
                self.summon();
                self.phase = 2;
                self.wait_until = t + 20;
                self.deadline = t + 400;
            }
            2 => match self.check_entities(bot) {
                Ok(()) => {
                    let r = bot.entities().unwrap();
                    self.cow = find(
                        r.iter(),
                        "minecraft:cow",
                        [self.base[0] - 3.0, self.base[1], self.base[2] + 7.0],
                    )
                    .map(|e| e.id);
                    drop(r);
                    if self.cow.is_none() {
                        fail(&self.s, "cow not tracked".into());
                    }
                    let mut q = self.moves(0);
                    q.push("kill @e[tag=eck]".into());
                    q.reverse();
                    self.queue = q;
                    self.phase = 3;
                    self.wait_until = t + 10;
                    self.deadline = t + 400;
                }
                Err(e) if t > self.deadline => fail(&self.s, format!("EC1: {e}")),
                Err(_) => {}
            },
            3 => {
                let cow_gone = self
                    .cow
                    .is_some_and(|c| self.removed.contains(&c) && bot.entity(c).is_none());
                match self.check_pig(bot) {
                    Ok(()) if cow_gone && self.s.borrow().peer_checked => {
                        let st = bot.entity_view().unwrap().read().store().stats();
                        self.s.borrow_mut().log.push(format!(
                            "EC1 pig moved/turned/teleported as commanded, cow removed; shared store: \
                             {} entities, {} bot views",
                            st.entities, st.views
                        ));
                        if st.views <= st.entities {
                            fail(&self.s, "EC1 and EC2 do not share entities".into());
                        }
                        self.s.borrow_mut().peer_gone = false;
                        self.phase = 4;
                        self.deadline = t + 400;
                    }
                    Err(e) if t > self.deadline => fail(&self.s, format!("EC1: {e}")),
                    _ if t > self.deadline => fail(
                        &self.s,
                        format!(
                            "cow removed {cow_gone}, EC2 checked {}",
                            self.s.borrow().peer_checked
                        ),
                    ),
                    _ => {}
                }
            }
            // EC2 leaves on its own once it checked; wait for that.
            4 if self.peer_entity_removed && self.peer_unlisted => {
                self.s
                    .borrow_mut()
                    .log
                    .push("EC1 saw EC2 leave (entity removed, tab list entry removed)".into());
                let mut q = self.moves(1);
                q.reverse();
                self.queue = q;
                self.phase = 5;
                self.wait_until = t + 10;
                self.deadline = t + 400;
            }
            4 if t > self.deadline => fail(&self.s, "EC2 did not leave".into()),
            5 => match self.check_pig(bot) {
                Ok(()) => {
                    self.s
                        .borrow_mut()
                        .log
                        .push("EC1 pig correct after leader hand-over".into());
                    self.s.borrow_mut().peer_gone = true;
                    self.phase = 6;
                }
                Err(e) if t > self.deadline => fail(&self.s, format!("EC1 after hand-over: {e}")),
                Err(_) => {}
            },
            6 if self.s.borrow().fresh_done => {
                self.s.borrow_mut().done = true;
                bot.disconnect();
            }
            _ => {}
        }
    }
}

/// EC2: shares EC1's store, checks tab list, team and scores, then leaves.
struct Peer {
    s: S,
    deadline: u64,
}

impl Handler for Peer {
    fn on_tick(&mut self, bot: &mut Bot) {
        let t = bot.ticks();
        if self.deadline == 0 {
            self.deadline = t + 1200;
        }
        let sb = bot.scoreboard();
        let team = sb.team("ecteam");
        let ok_team = team.is_some_and(|t| t.members.contains("EC2") && t.params.color.is_some())
            && sb.team_of("EC2") == Some("ecteam");
        let ok_score = sb.score("EC2", "eckills").map(|s| s.value) == Some(7)
            && sb.displayed(1) == Some("eckills")
            && sb.score("Fake", "eckills").is_none();
        let ok_players = bot.players().by_name("EC1").is_some_and(|p| p.listed);
        let s1 = self.s.borrow().uuids.len() == TAGS.len();
        if ok_team && ok_score && ok_players && s1 && !self.s.borrow().peer_checked {
            let (color, rule) = team
                .map(|t| (t.params.color, t.params.collision_rule))
                .unwrap();
            self.s.borrow_mut().log.push(format!(
                "EC2 sees team ecteam (color {color:?}, collision {rule}) with EC2, sidebar eckills, \
                 EC2 = 7, Fake reset, EC1 listed ({} players)",
                bot.players().len()
            ));
            self.s.borrow_mut().peer_checked = true;
        }
        // Leave once EC1 has checked the first round of moves.
        if self.s.borrow().peer_checked && bot.ticks() > 0 && {
            let s = self.s.borrow();
            s.log.iter().any(|l| l.contains("shared store"))
        } {
            bot.disconnect();
        } else if t > self.deadline {
            fail(
                &self.s,
                format!("EC2: team {ok_team} score {ok_score} players {ok_players}"),
            );
            bot.disconnect();
        }
    }
}

/// EC3: private store; compares its fresh entities with the shared copy.
struct Fresh {
    s: S,
    shared: Arc<EntityHub>,
}

fn compare(fresh: &Entity, live: &Entity) -> Result<(), String> {
    let name = fresh.kind.name();
    if fresh.kind != live.kind {
        return Err(format!("{name}: kind {} vs {}", fresh.kind, live.kind));
    }
    if fresh.vehicle.is_none() {
        let d = (0..3)
            .map(|i| (fresh.pos[i] - live.pos[i]).abs())
            .fold(0.0, f64::max);
        if d > 1.0 / 4096.0 {
            return Err(format!(
                "{name}: pos {:?} vs shared {:?}",
                fresh.pos, live.pos
            ));
        }
        let dyaw = ((fresh.yaw - live.yaw + 540.0) % 360.0 - 180.0).abs();
        if dyaw > 1.5 {
            return Err(format!("{name}: yaw {} vs shared {}", fresh.yaw, live.yaw));
        }
    }
    for e in fresh.data() {
        if live.data_at(e.index) != Some(&e.value) {
            return Err(format!(
                "{name}: data {} ({:?}) = {:?} vs shared {:?}",
                e.index,
                fresh.kind.data_field_name(e.index),
                e.value,
                live.data_at(e.index)
            ));
        }
    }
    let eq = |e: &Entity| {
        e.equipment_all()
            .map(|(s, i)| (s, i.item, i.count))
            .collect::<Vec<_>>()
    };
    if eq(fresh) != eq(live) {
        return Err(format!(
            "{name}: equipment {:?} vs {:?}",
            eq(fresh),
            eq(live)
        ));
    }
    if fresh.passengers.len() != live.passengers.len()
        || fresh.vehicle.is_some() != live.vehicle.is_some()
    {
        return Err(format!("{name}: passengers/vehicle differ"));
    }
    Ok(())
}

impl Handler for Fresh {
    fn on_tick(&mut self, bot: &mut Bot) {
        if bot.ticks() < 60 {
            return;
        }
        let uuids = self.s.borrow().uuids.clone();
        let stores = self.shared.stores();
        let Some(store) = stores
            .iter()
            .find(|s| s.read().unwrap().key().dimension == "minecraft:overworld")
        else {
            fail(&self.s, "no shared overworld store".into());
            bot.disconnect();
            return;
        };
        let live = store.read().unwrap();
        let fresh = bot.entities().unwrap();
        let mut compared = 0;
        let mut all = 0;
        for tag in TAGS {
            let Some(f) = fresh.by_uuid(uuids[tag]) else {
                fail(&self.s, format!("EC3 does not see {}", kinds(tag)));
                break;
            };
            let Some(l) = live.iter().find(|e| e.uuid == uuids[tag]) else {
                fail(&self.s, format!("shared store lost {}", kinds(tag)));
                break;
            };
            if let Err(e) = compare(f, l) {
                fail(&self.s, format!("EC3 fresh vs shared: {e}"));
            }
            compared += 1;
        }
        // Other entities (natural spawns, drops): the bots stand in different
        // places, so only count the ones both see.
        for f in fresh.iter() {
            if !f.kind.is_player() && live.iter().any(|l| l.uuid == f.uuid && l.kind == f.kind) {
                all += 1;
            }
        }
        self.s.borrow_mut().log.push(format!(
            "EC3 fresh decode == shared store for {compared} test entities \
             (type, position, rotation, data, equipment, passengers); {all} entities seen by both"
        ));
        self.s.borrow_mut().fresh_done = true;
        drop(fresh);
        bot.disconnect();
    }
}

fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:25565".into());
    let (host, port) = addr
        .rsplit_once(':')
        .map(|(h, p)| (h.to_owned(), p.parse().unwrap()))
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let s: S = Rc::default();
    let ok = local.block_on(&rt, async {
        let shared = Arc::new(EntityHub::new());
        let cfg = |name: &str, hub: Arc<EntityHub>| {
            let mut c = BotConfig::new(host.clone(), port, name);
            c.world.enabled = false;
            c.entities = EntityConfig {
                enabled: true,
                hub: Some(hub),
            };
            c
        };
        let mut commander = Commander {
            s: s.clone(),
            phase: 0,
            wait_until: 0,
            base: [0.0; 3],
            queue: Vec::new(),
            deadline: 0,
            removed: Vec::new(),
            cow: None,
            peer_entity: None,
            peer_entity_removed: false,
            peer_unlisted: false,
        };
        let c1 = cfg("EC1", shared.clone());
        let s1 = s.clone();
        let t1 = tokio::task::spawn_local(async move {
            if let Err(e) = mc_client::run(c1, &mut commander, None).await {
                fail(&s1, format!("EC1 ended: {e}"));
            }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let c2 = cfg("EC2", shared.clone());
        let s2 = s.clone();
        let t2 = tokio::task::spawn_local(async move {
            let mut peer = Peer {
                s: s2.clone(),
                deadline: 0,
            };
            if let Err(e) = mc_client::run(c2, &mut peer, None).await {
                fail(&s2, format!("EC2 ended: {e}"));
            }
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(150);
        while !s.borrow().peer_gone
            && s.borrow().failure.is_none()
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(10), t2).await;
        if s.borrow().peer_gone && s.borrow().failure.is_none() {
            let mut fresh = Fresh {
                s: s.clone(),
                shared: shared.clone(),
            };
            if let Err(e) =
                mc_client::run(cfg("EC3", Arc::new(EntityHub::new())), &mut fresh, None).await
            {
                fail(&s, format!("EC3 ended: {e}"));
            }
        } else if s.borrow().failure.is_none() {
            fail(&s, "first phase did not finish".into());
        }
        let _ = tokio::time::timeout(Duration::from_secs(20), t1).await;
        let left = shared.stats();
        if left.entities != 0 {
            fail(
                &s,
                format!(
                    "{} entities left in the shared store after all bots quit",
                    left.entities
                ),
            );
        }
        let s = s.borrow();
        for l in &s.log {
            println!("{l}");
        }
        match &s.failure {
            Some(f) => {
                println!("ENTITY CHECK FAIL: {f}");
                false
            }
            None if s.done => {
                println!("ENTITY CHECK PASS");
                true
            }
            None => {
                println!("ENTITY CHECK FAIL: did not finish");
                false
            }
        }
    });
    std::process::exit(if ok { 0 } else { 1 });
}
