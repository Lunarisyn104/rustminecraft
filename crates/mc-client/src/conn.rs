//! Connection lifecycle: handshake -> login -> configuration <-> play.
//!
//! One bot = one tokio task running [`run`]. Everything (socket reads,
//! ticks, external commands, handler callbacks) happens on that task, so
//! there are no locks and no per-packet allocations on the hot path.

use crate::bot::Bot;
use crate::config::{BotConfig, ResourcePackPolicy};
use crate::error::ClientError;
use crate::event::{Event, RawPacket};
use crate::handler::Handler;
use mc_protocol::frame::{FrameDecoder, FrameEncoder};
use mc_protocol::packets::{self as p, ResourcePackStatus as Rps};
use mc_protocol::{
    nbt, text, write_body, ConfigCb, ConfigSb, HandshakeSb, LoginCb, LoginSb, PacketKind, PlayCb,
    PlaySb, ProtocolVersion, Reader, State, StatusCb, StatusSb,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{interval, timeout, MissedTickBehavior};

const TICK: Duration = Duration::from_millis(50);

/// Commands that can be sent to a running bot from other tasks.
#[derive(Debug)]
pub enum Command {
    Disconnect,
    /// Run a command (without leading slash).
    Command(String),
    /// Raw play packet: kind + payload bytes (after the id).
    RawPlay(PlaySb, Vec<u8>),
}

type Res<T> = Result<T, ClientError>;

/// Connect and run the bot until it disconnects. Returns `Ok(())` when the
/// bot quit on request, otherwise the reason the connection ended.
pub async fn run<H: Handler + ?Sized>(
    cfg: BotConfig,
    handler: &mut H,
    mut commands: Option<mpsc::Receiver<Command>>,
) -> Res<()> {
    let version = match cfg.version {
        Some(v) => v,
        None => {
            let s = status(&cfg.host, cfg.port, cfg.connect_timeout).await?;
            ProtocolVersion::from_protocol(s.protocol).ok_or(ClientError::UnsupportedVersion {
                protocol: s.protocol,
                name: s.version_name,
            })?
        }
    };

    let mut stream = connect(&cfg).await?;
    let read_timeout = cfg.read_timeout;
    let mut bot = Bot::new(cfg, version);
    let mut dec = FrameDecoder::new();

    // Handshake + Login Start.
    let (host, port, name) = (bot.cfg.host.clone(), bot.cfg.port, bot.cfg.username.clone());
    bot.out.send(version, HandshakeSb::Intention, |w| {
        p::Intention {
            protocol: version.protocol(),
            host: &host,
            port,
            intent: p::INTENT_LOGIN,
        }
        .encode(w)
    })?;
    bot.state = State::Login;
    let uuid = match &bot.cfg.session {
        Some(s) => s.uuid,
        None => mc_protocol::codec::offline_uuid(&name),
    };
    bot.out.send(version, LoginSb::Hello, |w| {
        p::LoginHello { name: &name, uuid }.encode(w)
    })?;
    flush(&mut stream, &mut bot).await?;

    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_rx = Instant::now();

    loop {
        tokio::select! {
            r = stream.read_buf(dec.read_buffer()) => {
                if r? == 0 {
                    return Err(ClientError::Closed);
                }
                last_rx = Instant::now();
                while let Some(body) = dec.next_packet()? {
                    handle_packet(&mut bot, handler, body)?;
                    if let Some(t) = bot.pending_compression.take() {
                        dec.set_compression(t);
                    }
                    if let Some(req) = bot.pending_encryption.take() {
                        // Everything the server sends after its request is
                        // encrypted, so switch before reading on.
                        let secret = answer_encryption(&mut bot, handler, req).await?;
                        flush(&mut stream, &mut bot).await?;
                        dec.enable_encryption(&secret);
                    }
                }
            }
            _ = tick.tick() => {
                if last_rx.elapsed() > read_timeout {
                    return Err(ClientError::Timeout);
                }
                if bot.state == State::Play {
                    handle_teleports(&mut bot, handler)?;
                    if bot.spawned {
                        client_tick(&mut bot, handler)?;
                    }
                }
            }
            Some(cmd) = recv(&mut commands) => match cmd {
                Command::Disconnect => bot.quit = true,
                Command::Command(c) => bot.command(&c)?,
                Command::RawPlay(kind, payload) => bot.send_play(kind, |w| { w.bytes(&payload); })?,
            },
        }
        flush(&mut stream, &mut bot).await?;
        if bot.quit {
            let _ = stream.shutdown().await;
            return Ok(());
        }
    }
}

async fn recv(rx: &mut Option<mpsc::Receiver<Command>>) -> Option<Command> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn connect(cfg: &BotConfig) -> Res<TcpStream> {
    let s = timeout(
        cfg.connect_timeout,
        TcpStream::connect((cfg.host.as_str(), cfg.port)),
    )
    .await
    .map_err(|_| ClientError::Timeout)??;
    s.set_nodelay(true)?;
    Ok(s)
}

async fn flush(stream: &mut TcpStream, bot: &mut Bot) -> Res<()> {
    if !bot.out.wire.is_empty() {
        stream.write_all(&bot.out.wire).await?;
        bot.out.wire.clear();
        if bot.out.wire.capacity() > 16 * 1024 {
            bot.out.wire = Vec::with_capacity(512);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ dispatch

fn handle_packet<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H, body: &[u8]) -> Res<()> {
    let mut r = Reader::new(body);
    let id = r.var_i32()?;
    let v = bot.version;
    let name = match bot.state {
        State::Login => LoginCb::from_id(v, id).map(PacketKind::name),
        State::Configuration => ConfigCb::from_id(v, id).map(PacketKind::name),
        State::Play => PlayCb::from_id(v, id).map(PacketKind::name),
        _ => None,
    }
    .unwrap_or("unknown");
    h.on_packet(
        bot,
        &RawPacket {
            state: bot.state,
            id,
            name,
            payload: r.rest(),
        },
    );
    let res = match bot.state {
        State::Login => match LoginCb::from_id(v, id) {
            Some(k) => login(bot, h, k, &mut r),
            None => Err(mc_protocol::Error::Invalid("unknown login packet").into()),
        },
        State::Configuration => match ConfigCb::from_id(v, id) {
            Some(k) => config(bot, h, k, &mut r),
            None => Ok(()),
        },
        State::Play => match PlayCb::from_id(v, id) {
            Some(k) => play(bot, h, k, &mut r),
            None => Ok(()),
        },
        _ => Ok(()),
    };
    res.map_err(|e| match e {
        ClientError::Protocol(error) => ClientError::BadPacket {
            packet: name,
            error,
        },
        e => e,
    })
}

fn login<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H, k: LoginCb, r: &mut Reader) -> Res<()> {
    let v = bot.version;
    match k {
        LoginCb::LoginDisconnect => Err(ClientError::Kicked(text::json_to_plain(r.str()?))),
        LoginCb::Hello => {
            let req = p::EncryptionRequest::decode(r, v)?;
            if req.should_authenticate && bot.cfg.session.is_none() {
                return Err(ClientError::OnlineMode);
            }
            bot.pending_encryption = Some(crate::bot::EncryptionRequest {
                server_id: req.server_id.to_owned(),
                public_key: req.public_key.to_vec(),
                challenge: req.challenge.to_vec(),
                should_authenticate: req.should_authenticate,
            });
            Ok(())
        }
        LoginCb::LoginCompression => {
            let t = r.var_i32()?;
            bot.out.enc.set_compression(t);
            bot.pending_compression = Some(t);
            Ok(())
        }
        LoginCb::GameProfile | LoginCb::LoginFinished => {
            let fin = p::LoginFinished::decode(r, v)?;
            bot.player.uuid = fin.profile.uuid;
            bot.out.send(v, LoginSb::LoginAcknowledged, |_| {})?;
            bot.state = State::Configuration;
            h.on_event(
                bot,
                &Event::LoggedIn {
                    version: v,
                    uuid: fin.profile.uuid,
                    name: &fin.profile.name,
                },
            );
            begin_configuration(bot)
        }
        LoginCb::CustomQuery => {
            let q = p::CustomQuery::decode(r, v)?;
            bot.out.send(v, LoginSb::CustomQueryAnswer, |w| {
                w.var_i32(q.transaction_id).bool(false);
            })?;
            Ok(())
        }
        LoginCb::CookieRequest => {
            let key = r.str()?;
            bot.out.send(v, LoginSb::CookieResponse, |w| {
                w.str(key).bool(false);
            })?;
            Ok(())
        }
    }
}

/// Client side of the key exchange, like vanilla
/// `ClientHandshakePacketListenerImpl.handleHello`: pick a shared secret, tell
/// the session server (online mode), send `key`, then encrypt. Returns the
/// secret for the decoder.
async fn answer_encryption<H: Handler + ?Sized>(
    bot: &mut Bot,
    h: &mut H,
    req: crate::bot::EncryptionRequest,
) -> Res<[u8; 16]> {
    let v = bot.version;
    let kx = mc_auth::key_exchange(&req.public_key, &req.challenge)?;
    if req.should_authenticate {
        let session = bot.cfg.session.clone().ok_or(ClientError::OnlineMode)?;
        let hash =
            mc_protocol::crypt::server_hash(&req.server_id, &kx.shared_secret, &req.public_key);
        session.join_server(&hash).await?;
    }
    bot.out.send(v, LoginSb::Key, |w| {
        p::EncryptionResponse {
            shared_secret: &kx.encrypted_secret,
            challenge: &kx.encrypted_challenge,
        }
        .encode(w)
    })?;
    bot.out.enc.enable_encryption(&kx.shared_secret);
    h.on_event(
        bot,
        &Event::EncryptionEnabled {
            authenticated: req.should_authenticate,
        },
    );
    Ok(kx.shared_secret)
}

/// Announce the profile key (vanilla `ClientPacketListener.setKeyPair`, run
/// once the play `login` arrived and the key pair is ready).
fn send_chat_session(bot: &mut Bot) -> Res<()> {
    if bot.chat_session.is_some() {
        return Ok(());
    }
    let Some(keys) = bot.cfg.session.as_ref().and_then(|s| s.keys.clone()) else {
        return Ok(());
    };
    if keys.expired(0) {
        return Ok(());
    }
    let session_id = mc_auth::random_uuid();
    bot.out.send(bot.version, PlaySb::ChatSessionUpdate, |w| {
        p::ChatSessionUpdate {
            session_id,
            expires_at: keys.expires_at,
            public_key: &keys.public_key_der,
            key_signature: &keys.signature_v2,
        }
        .encode(w)
    })?;
    bot.chat_session = Some(session_id);
    Ok(())
}

/// What a vanilla client sends on entering configuration.
fn begin_configuration(bot: &mut Bot) -> Res<()> {
    let v = bot.version;
    let info = bot.cfg.client_info.clone();
    bot.out
        .send(v, ConfigSb::ClientInformation, |w| info.encode(w, v))?;
    if let Some(brand) = bot.cfg.brand.clone() {
        bot.out.send(v, ConfigSb::CustomPayload, |w| {
            w.str("minecraft:brand").str(&brand);
        })?;
    }
    Ok(())
}

fn config<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H, k: ConfigCb, r: &mut Reader) -> Res<()> {
    let v = bot.version;
    match k {
        ConfigCb::KeepAlive => {
            let id = r.i64()?;
            bot.out.send(v, ConfigSb::KeepAlive, |w| {
                w.i64(id);
            })?;
        }
        ConfigCb::Ping => {
            let id = r.i32()?;
            bot.out.send(v, ConfigSb::Pong, |w| {
                w.i32(id);
            })?;
        }
        ConfigCb::Disconnect => return Err(kicked_nbt(r)),
        ConfigCb::RegistryData => bot.registries.ingest(p::RegistryData::decode(r, v)?)?,
        ConfigCb::SelectKnownPacks => {
            // Like vanilla: claim the vanilla packs we "have", so the server
            // omits registry bodies we would only throw away.
            let packs = p::decode_known_packs(r)?;
            let known: Vec<_> = packs
                .into_iter()
                .filter(|p| p.namespace == "minecraft")
                .collect();
            bot.out.send(v, ConfigSb::SelectKnownPacks, |w| {
                p::encode_known_packs(w, &known)
            })?;
        }
        ConfigCb::FinishConfiguration => {
            bot.registries.share();
            bot.out.send(v, ConfigSb::FinishConfiguration, |_| {})?;
            bot.state = State::Play;
            h.on_event(bot, &Event::Configured);
        }
        ConfigCb::ResourcePackPush => {
            let pack = p::ResourcePackPush::decode(r, v)?;
            resource_pack(bot, pack.uuid)?;
        }
        ConfigCb::CookieRequest => {
            let key = r.str()?;
            bot.out.send(v, ConfigSb::CookieResponse, |w| {
                w.str(key).bool(false);
            })?;
        }
        ConfigCb::CodeOfConduct => {
            bot.out.send(v, ConfigSb::AcceptCodeOfConduct, |_| {})?;
        }
        ConfigCb::Transfer => {
            let host = r.string()?;
            let port = r.var_i32()? as u16;
            return Err(ClientError::Transfer { host, port });
        }
        // Not needed by a headless bot (or exposed via the raw packet hook):
        // custom_payload, reset_chat, resource_pack_pop, store_cookie,
        // update_enabled_features, update_tags, custom_report_details,
        // server_links, show_dialog, clear_dialog, post_effects.
        _ => {}
    }
    Ok(())
}

fn resource_pack(bot: &mut Bot, uuid: u128) -> Res<()> {
    let v = bot.version;
    let statuses: &[Rps] = match bot.cfg.resource_packs {
        ResourcePackPolicy::Pretend => &[Rps::Accepted, Rps::Downloaded, Rps::SuccessfullyLoaded],
        ResourcePackPolicy::Decline => &[Rps::Declined],
    };
    for &s in statuses {
        match bot.state {
            State::Configuration => bot.out.send(v, ConfigSb::ResourcePack, |w| {
                w.uuid(uuid).var_i32(s as i32);
            })?,
            _ => bot.out.send(v, PlaySb::ResourcePack, |w| {
                w.uuid(uuid).var_i32(s as i32);
            })?,
        }
    }
    Ok(())
}

fn kicked_nbt(r: &mut Reader) -> ClientError {
    match nbt::read(r) {
        Ok(Some(t)) => ClientError::Kicked(text::nbt_to_plain(&t)),
        _ => ClientError::Kicked(String::from("(unreadable reason)")),
    }
}

fn play<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H, k: PlayCb, r: &mut Reader) -> Res<()> {
    let v = bot.version;
    match k {
        PlayCb::KeepAlive => {
            let id = r.i64()?;
            bot.out.send(v, PlaySb::KeepAlive, |w| {
                w.i64(id);
            })?;
        }
        PlayCb::Ping => {
            let id = r.i32()?;
            bot.out.send(v, PlaySb::Pong, |w| {
                w.i32(id);
            })?;
        }
        PlayCb::Disconnect => return Err(kicked_nbt(r)),
        PlayCb::Login => {
            crate::nav::interrupt(bot, h);
            let j = p::JoinGame::decode(r, v)?;
            bot.player.entity_id = j.entity_id;
            apply_spawn(bot, &j.spawn);
            open_world(bot, &j.spawn, j.view_distance);
            // A new play session (vanilla: a fresh packet listener).
            bot.players.clear();
            bot.scoreboard.clear();
            let recipes = std::mem::take(&mut bot.invs.recipes);
            bot.invs = Default::default();
            bot.invs.recipes = recipes;
            open_entities(bot, &j.spawn);
            send_chat_session(bot)?;
            h.on_event(
                bot,
                &Event::Joined {
                    entity_id: j.entity_id,
                    dimension: &j.spawn.dimension,
                    game_mode: j.spawn.game_mode,
                },
            );
        }
        PlayCb::Respawn => {
            crate::nav::interrupt(bot, h);
            let rs = p::Respawn::decode(r, v)?;
            apply_spawn(bot, &rs.spawn);
            let radius = bot.world.as_ref().map_or(0, |w| w.radius());
            open_world(bot, &rs.spawn, radius);
            open_entities(bot, &rs.spawn);
            bot.dead = false;
            bot.invs.inv.close();
            bot.invs.merchant = None;
            h.on_event(
                bot,
                &Event::Respawned {
                    dimension: &rs.spawn.dimension,
                },
            );
        }
        PlayCb::PlayerPosition => {
            let pp = p::PlayerPosition::decode(r, v)?;
            let pl = &mut bot.player;
            let old_rot = (pl.yaw, pl.pitch);
            pp.apply(&mut pl.pos, &mut pl.yaw, &mut pl.pitch);
            let mut vel = bot.phys.velocity;
            pp.apply_velocity(v, &mut vel, old_rot, (pl.yaw, pl.pitch));
            pl.velocity = vel;
            bot.phys.velocity = vel;
            bot.phys.set_position(pl.pos);
            bot.phys.yaw = pl.yaw;
            bot.phys.pitch = pl.pitch;
            // Answered on the next client tick, like vanilla (which handles
            // packets on its main loop). Answering instantly races the 26.3
            // server: its accept path checks movement against a baseline only
            // set on the connection's first server tick ("moved too quickly").
            bot.pending_teleports.push(pp.teleport_id);
        }
        PlayCb::ChunkBatchStart => bot.seen_chunk_batch = true,
        PlayCb::ChunkBatchFinished => {
            bot.seen_chunk_batch = true;
            let rate = bot.cfg.chunks_per_tick;
            bot.out.send(v, PlaySb::ChunkBatchReceived, |w| {
                w.f32(rate);
            })?;
        }
        PlayCb::StartConfiguration => {
            bot.out.send(v, PlaySb::ConfigurationAcknowledged, |_| {})?;
            crate::nav::interrupt(bot, h);
            bot.state = State::Configuration;
            bot.spawned = false;
            bot.world = None;
            bot.entities = None;
            bot.self_data = Vec::new();
            h.on_event(bot, &Event::Reconfiguring);
        }
        PlayCb::SetHealth => {
            let hp = p::SetHealth::decode(r, v)?;
            bot.player.health = hp.health;
            bot.player.food = hp.food;
            bot.phys.food = hp.food;
            bot.player.saturation = hp.saturation;
            h.on_event(
                bot,
                &Event::Health {
                    health: hp.health,
                    food: hp.food,
                    saturation: hp.saturation,
                },
            );
            if hp.health <= 0.0 && !bot.dead {
                bot.dead = true;
                h.on_event(bot, &Event::Died);
                if bot.cfg.auto_respawn {
                    bot.respawn()?;
                }
            }
        }
        PlayCb::SystemChat => {
            let c = p::SystemChat::decode(r, v)?;
            let text = c
                .content
                .as_ref()
                .map(text::nbt_to_plain)
                .unwrap_or_default();
            h.on_event(
                bot,
                &Event::SystemChat {
                    text: &text,
                    overlay: c.overlay,
                },
            );
        }
        PlayCb::ResourcePackPush => {
            let pack = p::ResourcePackPush::decode(r, v)?;
            resource_pack(bot, pack.uuid)?;
        }
        PlayCb::CookieRequest => {
            let key = r.str()?;
            bot.out.send(v, PlaySb::CookieResponse, |w| {
                w.str(key).bool(false);
            })?;
        }
        PlayCb::Transfer => {
            let host = r.string()?;
            let port = r.var_i32()? as u16;
            return Err(ClientError::Transfer { host, port });
        }
        PlayCb::BlockDestruction => {
            let entity_id = r.var_i32()?;
            let pos = r.position()?;
            let stage = r.u8()?;
            h.on_event(
                bot,
                &Event::BlockBreakProgress {
                    entity_id,
                    pos,
                    stage,
                },
            );
        }
        k => {
            if !entity_packet(bot, h, k, r)?
                && !crate::inv::inventory_packet(bot, h, k, r)?
                && !player_packet(bot, h, k, r)?
                && !movement_packet(bot, h, k, r)?
            {
                world_packet(bot, h, k, r)?;
            }
        }
    }
    Ok(())
}

/// Entity packets: kept in the shared entity store. Returns whether `k` is
/// one.
fn entity_packet<H: Handler + ?Sized>(
    bot: &mut Bot,
    h: &mut H,
    k: PlayCb,
    r: &mut Reader,
) -> Res<bool> {
    use mc_protocol::entity as e;
    let v = bot.version;
    let me = bot.player.entity_id;
    // Whether this bot tracks `id` (events fire for tracked entities only,
    // or for every id when tracking is off).
    let tracked = |bot: &Bot, id: i32| bot.entities.as_ref().is_none_or(|w| w.is_tracked(id));
    match k {
        PlayCb::AddEntity => {
            let a = e::AddEntity::decode(r, v)?;
            spawn_entity(bot, h, &a);
        }
        PlayCb::AddExperienceOrb => {
            let o = e::AddExperienceOrb::decode(r, v)?;
            let Some(kind) = bot.entity_types().by_name("minecraft:experience_orb") else {
                return Ok(true);
            };
            let a = e::AddEntity {
                id: o.id,
                uuid: 0,
                kind: kind.id(),
                pos: o.pos,
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                data: o.value as i32,
            };
            spawn_entity(bot, h, &a);
        }
        PlayCb::RemoveEntities => {
            let mut ids = Vec::new();
            e::decode_remove_entities(r, |id| ids.push(id))?;
            for id in ids {
                let was = match bot.entities.as_mut() {
                    Some(w) => w.remove(id),
                    None => true,
                };
                if was {
                    h.on_event(bot, &Event::EntityRemoved { id });
                }
            }
        }
        PlayCb::MoveEntityPos | PlayCb::MoveEntityPosRot | PlayCb::MoveEntityRot => {
            let m = e::MoveEntity::decode(
                r,
                v,
                k != PlayCb::MoveEntityRot,
                k != PlayCb::MoveEntityPos,
            )?;
            if let Some(w) = bot.entities.as_mut() {
                w.move_entity(&m);
            }
            if tracked(bot, m.id) {
                h.on_event(bot, &Event::EntityMoved { id: m.id });
            }
        }
        PlayCb::TeleportEntity => {
            let t = e::TeleportEntity::decode(r, v)?;
            if let Some(w) = bot.entities.as_mut() {
                w.teleport(&t);
            }
            if tracked(bot, t.id) {
                h.on_event(bot, &Event::EntityMoved { id: t.id });
            }
        }
        PlayCb::EntityPositionSync => {
            let p = e::EntityPositionSync::decode(r, v)?;
            if let Some(w) = bot.entities.as_mut() {
                w.sync(&p);
            }
            if tracked(bot, p.id) {
                h.on_event(bot, &Event::EntityMoved { id: p.id });
            }
        }
        PlayCb::MoveMinecartAlongTrack => {
            let (id, step) = e::decode_move_minecart(r)?;
            if let (Some(w), Some(step)) = (bot.entities.as_mut(), step) {
                w.minecart(id, &step);
            }
            if tracked(bot, id) {
                h.on_event(bot, &Event::EntityMoved { id });
            }
        }
        PlayCb::RotateHead => {
            let (id, yaw) = e::decode_rotate_head(r)?;
            if let Some(w) = bot.entities.as_mut() {
                w.head(id, yaw);
            }
        }
        PlayCb::SetEntityMotion => {
            let (id, velocity) = e::decode_set_entity_motion(r, v)?;
            if id == me {
                bot.player.velocity = velocity;
                bot.phys.velocity = velocity;
                h.on_event(bot, &Event::VelocityChanged { velocity });
            } else {
                if let Some(w) = bot.entities.as_mut() {
                    w.motion(id, velocity);
                }
                if tracked(bot, id) {
                    h.on_event(bot, &Event::EntityVelocity { id, velocity });
                }
            }
        }
        PlayCb::SetEntityData => {
            let id = r.var_i32()?;
            let kinds = bot.entity_types().data_serializers();
            let entries = mc_protocol::entity_data::decode_entries(r, kinds, v)?;
            if id == me {
                for e in entries {
                    match bot.self_data.binary_search_by_key(&e.index, |d| d.index) {
                        Ok(i) => bot.self_data[i] = e,
                        Err(i) => bot.self_data.insert(i, e),
                    }
                }
            } else if let Some(w) = bot.entities.as_mut() {
                w.data(id, entries);
            }
            if id == me || tracked(bot, id) {
                h.on_event(bot, &Event::EntityDataChanged { id });
            }
        }
        PlayCb::SetEquipment => {
            let (id, slots) = mc_protocol::entity_data::decode_set_equipment(r, v)?;
            if let Some(w) = bot.entities.as_mut() {
                w.equipment(id, slots);
            }
            if tracked(bot, id) {
                h.on_event(bot, &Event::EntityEquipmentChanged { id });
            }
        }
        PlayCb::SetPassengers => {
            let (vehicle, riders) = e::decode_set_passengers(r)?;
            if let Some(w) = bot.entities.as_mut() {
                w.passengers(vehicle, &riders);
            }
            if tracked(bot, vehicle) {
                h.on_event(bot, &Event::PassengersChanged { vehicle });
            }
        }
        PlayCb::SetEntityLink => {
            let id = r.i32()?;
            let holder = r.i32()?;
            if let Some(w) = bot.entities.as_mut() {
                w.link(id, holder);
            }
        }
        PlayCb::TakeItemEntity => {
            let item = r.var_i32()?;
            let collector = r.var_i32()?;
            let count = r.var_i32()?;
            h.on_event(
                bot,
                &Event::ItemPickedUp {
                    item,
                    collector,
                    count,
                },
            );
        }
        PlayCb::EntityEvent => {
            let id = r.i32()?;
            let status = r.i8()?;
            h.on_event(bot, &Event::EntityStatus { id, status });
        }
        PlayCb::Animate => {
            let id = r.var_i32()?;
            let action = r.u8()?;
            h.on_event(bot, &Event::EntityAnimation { id, action });
        }
        PlayCb::SwingAnimation => {
            let id = r.var_i32()?;
            let hand = r.var_i32()?;
            let action = if hand == 0 { 0 } else { 3 };
            h.on_event(bot, &Event::EntityAnimation { id, action });
        }
        PlayCb::HurtAnimation => {
            let id = r.var_i32()?;
            let yaw = r.f32()?;
            h.on_event(bot, &Event::EntityHurt { id, yaw });
        }
        PlayCb::DamageEvent => {
            let d = e::DamageEvent::decode(r, v)?;
            h.on_event(
                bot,
                &Event::EntityDamaged {
                    id: d.id,
                    damage_type: d.damage_type,
                    cause: d.cause,
                    direct: d.direct,
                },
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn spawn_entity<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H, a: &mc_protocol::entity::AddEntity) {
    let Some(kind) = bot.entity_types().get(a.kind) else {
        return;
    };
    if let Some(w) = bot.entities.as_mut() {
        if !w.add(a) {
            return;
        }
    }
    h.on_event(bot, &Event::EntitySpawned { id: a.id, kind });
}

/// Tab list and scoreboard packets. Returns whether `k` is one.
fn player_packet<H: Handler + ?Sized>(
    bot: &mut Bot,
    h: &mut H,
    k: PlayCb,
    r: &mut Reader,
) -> Res<bool> {
    use mc_protocol::players as pl;
    let v = bot.version;
    match k {
        PlayCb::PlayerInfoUpdate => {
            let mut entries = Vec::new();
            pl::decode_player_info_update(r, v, |e| entries.push(e))?;
            for e in entries {
                let uuid = e.uuid;
                match bot.players.apply(e) {
                    Some(true) => {
                        let name = bot.players.get(uuid).map(|p| p.profile.clone());
                        if let Some(p) = name {
                            h.on_event(
                                bot,
                                &Event::PlayerAdded {
                                    uuid,
                                    name: &p.name,
                                },
                            );
                        }
                    }
                    Some(false) => h.on_event(bot, &Event::PlayerUpdated { uuid }),
                    None => {}
                }
            }
        }
        PlayCb::PlayerInfoRemove => {
            for uuid in pl::decode_player_info_remove(r)? {
                if bot.players.remove(uuid) {
                    h.on_event(bot, &Event::PlayerRemoved { uuid });
                }
            }
        }
        PlayCb::SetPlayerTeam => {
            let (name, u) = pl::decode_set_player_team(r, v)?;
            bot.scoreboard.team_update(name.clone(), u);
            h.on_event(bot, &Event::TeamChanged { name: &name });
        }
        PlayCb::SetObjective => {
            let (name, u) = pl::decode_set_objective(r)?;
            bot.scoreboard.objective_update(name.clone(), u);
            h.on_event(bot, &Event::ObjectiveChanged { name: &name });
        }
        PlayCb::SetDisplayObjective => {
            let (slot, name) = pl::decode_set_display_objective(r)?;
            bot.scoreboard.set_display(slot, name.clone());
            h.on_event(bot, &Event::ObjectiveChanged { name: &name });
        }
        PlayCb::SetScore => {
            let s = pl::SetScore::decode(r)?;
            let (owner, objective) = (s.owner.clone(), s.objective.clone());
            bot.scoreboard.set_score(s);
            h.on_event(
                bot,
                &Event::ScoreChanged {
                    owner: &owner,
                    objective: Some(&objective),
                },
            );
        }
        PlayCb::ResetScore => {
            let (owner, objective) = pl::decode_reset_score(r)?;
            bot.scoreboard.reset_score(&owner, objective.as_deref());
            h.on_event(
                bot,
                &Event::ScoreChanged {
                    owner: &owner,
                    objective: objective.as_deref(),
                },
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Chunk and block packets: kept in the shared world store.
fn world_packet<H: Handler + ?Sized>(
    bot: &mut Bot,
    h: &mut H,
    k: PlayCb,
    r: &mut Reader,
) -> Res<()> {
    let Some(world) = bot.world.as_mut() else {
        return Ok(());
    };
    match k {
        PlayCb::LevelChunkWithLight => {
            let (x, z) = world.load_chunk(r)?;
            h.on_event(bot, &Event::ChunkLoaded { x, z });
        }
        PlayCb::ForgetLevelChunk => {
            let (x, z) = mc_world::wire::read_chunk_pos(r)?;
            if world.forget_chunk(x, z) {
                h.on_event(bot, &Event::ChunkUnloaded { x, z });
            }
        }
        PlayCb::BlockUpdate => {
            let pos = r.position()?;
            let state = r.var_i32()? as u32;
            if let Some(c) = world.block_update(pos, state) {
                h.on_event(
                    bot,
                    &Event::BlockChanged {
                        pos: c.pos,
                        old: c.old,
                        new: c.new,
                    },
                );
            }
        }
        PlayCb::SectionBlocksUpdate => {
            let mut changes = Vec::new();
            world.section_update(r, |c| changes.push(c))?;
            for c in changes {
                h.on_event(
                    bot,
                    &Event::BlockChanged {
                        pos: c.pos,
                        old: c.old,
                        new: c.new,
                    },
                );
            }
        }
        PlayCb::BlockEntityData => {
            if let Some(pos) = world.block_entity_update(r)? {
                h.on_event(bot, &Event::BlockEntityChanged { pos });
            }
        }
        PlayCb::ChunksBiomes => world.biomes_update(r)?,
        PlayCb::LightUpdate => world.light_update(r)?,
        PlayCb::SetChunkCacheCenter => {
            let x = r.var_i32()?;
            let z = r.var_i32()?;
            world.set_center(x, z);
        }
        PlayCb::SetChunkCacheRadius => world.set_radius(r.var_i32()?),
        _ => {}
    }
    Ok(())
}

/// Join the shared world of the dimension we just entered (vanilla creates a
/// fresh client level on join and respawn; the server resends every chunk).
fn open_world(bot: &mut Bot, s: &p::SpawnInfo, view_distance: i32) {
    bot.world = None; // release the old dimension first
    let wc = &bot.cfg.world;
    if !wc.enabled {
        return;
    }
    let dim = bot.player.dimension_type;
    let biomes = bot
        .registries
        .get("minecraft:worldgen/biome")
        .map_or(64, |r| r.entries.len() as u32);
    let key = mc_world::WorldKey {
        server: format!("{}:{}", bot.cfg.host, bot.cfg.port),
        dimension: s.dimension.clone(),
        hashed_seed: s.hashed_seed,
        min_y: dim.min_y,
        height: dim.height.max(0) as u32,
        codec: mc_world::Codec::new(bot.version, biomes),
    };
    let hub = wc
        .hub
        .clone()
        .unwrap_or_else(|| mc_world::WorldHub::global().clone());
    let mut view = mc_world::WorldView::open(&hub, key, wc.light);
    view.set_radius(view_distance);
    bot.world = Some(view);
}

/// Join the shared entity store of the dimension we just entered (vanilla
/// starts every new client level empty; the server re-sends what we see).
fn open_entities(bot: &mut Bot, s: &p::SpawnInfo) {
    bot.entities = None;
    bot.self_data = Vec::new();
    let ec = &bot.cfg.entities;
    if !ec.enabled {
        return;
    }
    let key = mc_entity::EntityKey {
        server: format!("{}:{}", bot.cfg.host, bot.cfg.port),
        dimension: s.dimension.clone(),
        hashed_seed: s.hashed_seed,
        version: bot.version,
    };
    let hub = ec
        .hub
        .clone()
        .unwrap_or_else(|| mc_entity::EntityHub::global().clone());
    bot.entities = Some(mc_entity::EntityView::open(&hub, key));
}

fn apply_spawn(bot: &mut Bot, s: &p::SpawnInfo) {
    // A new LocalPlayer: fresh movement state; the server re-sends
    // abilities, attributes and effects.
    let abilities = bot.phys.abilities;
    let input = bot.phys.input;
    bot.phys = mc_physics::PlayerPhysics::new(bot.version);
    bot.phys.abilities = abilities;
    bot.phys.input = input;
    bot.phys.food = bot.player.food;
    bot.phys.spectator = s.game_mode == p::GameMode::Spectator;
    bot.sync = crate::bot::MoveSync::default();
    bot.player.dimension.clear();
    bot.player.dimension.push_str(&s.dimension);
    bot.player.game_mode = s.game_mode;
    bot.player.dimension_type = bot
        .registries
        .dimension_type(s.dimension_type)
        .unwrap_or_else(|| crate::registry::DimensionType::vanilla(&s.dimension));
    bot.phys.fast_lava = bot.player.dimension_type.fast_lava;
    bot.phys.min_y = bot.player.dimension_type.min_y;
    bot.awaiting_spawn = true;
    bot.spawned = false;
    bot.ticks_since_join = 0;
    bot.seen_chunk_batch = false;
}

/// Upper bound on how long the first teleport answer waits for a chunk batch.
const SPAWN_SETTLE_MAX_TICKS: u32 = 20;

/// Start of a client tick in play: answer pending teleports, finish spawning.
fn handle_teleports<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H) -> Res<()> {
    let v = bot.version;
    bot.ticks_since_join = bot.ticks_since_join.saturating_add(1);
    // After join/respawn, wait for the first chunk batch: chunks are sent from
    // the server's level tick, and the connection tick that sets the 26.3
    // movement baseline runs in that same tick, so the race is then gone.
    let settling = bot.awaiting_spawn
        && !bot.seen_chunk_batch
        && bot.ticks_since_join < SPAWN_SETTLE_MAX_TICKS;
    if bot.pending_teleports.is_empty() || settling {
        return Ok(());
    }
    let (pos, yaw, pitch) = (bot.player.pos, bot.player.yaw, bot.player.pitch);
    for i in 0..bot.pending_teleports.len() {
        let teleport_id = bot.pending_teleports[i];
        bot.out.send(v, PlaySb::AcceptTeleportation, |w| {
            p::AcceptTeleportation {
                teleport_id,
                pos,
                yaw,
                pitch,
            }
            .encode(w, v)
        })?;
    }
    bot.pending_teleports.clear();
    // Before 26.3 the client follows up with a full position packet
    // (on_ground = false); 26.3 folded the position into the accept.
    if v < ProtocolVersion::V26_3 {
        bot.send_position_with(true, false)?;
    }
    if let Some(n) = bot.nav.as_mut() {
        n.nav.replan();
    }
    h.on_event(bot, &Event::Teleported { pos, yaw, pitch });
    if bot.awaiting_spawn {
        bot.awaiting_spawn = false;
        bot.spawned = true;
        if PlaySb::PlayerLoaded.id(v).is_some() {
            bot.out.send(v, PlaySb::PlayerLoaded, |_| {})?;
        }
        h.on_event(bot, &Event::Spawned);
    }
    Ok(())
}

/// One client tick (every 50 ms while spawned), mirroring the vanilla order:
/// plugin logic, movement packets, then `client_tick_end`.
/// Packets that change the local player's movement: abilities, attributes,
/// effects, explosion knockback, game mode.
fn movement_packet<H: Handler + ?Sized>(
    bot: &mut Bot,
    _h: &mut H,
    k: PlayCb,
    r: &mut Reader,
) -> Res<bool> {
    use mc_protocol::movement as mv;
    let v = bot.version;
    let me = bot.player.entity_id;
    match k {
        PlayCb::PlayerAbilities => {
            let a = mv::PlayerAbilities::decode(r)?;
            let ab = &mut bot.phys.abilities;
            ab.invulnerable = a.flags & 1 != 0;
            ab.flying = a.flags & 2 != 0;
            ab.may_fly = a.flags & 4 != 0;
            ab.instabuild = a.flags & 8 != 0;
            ab.fly_speed = a.fly_speed;
            ab.walk_speed = a.walk_speed;
        }
        PlayCb::UpdateAttributes => {
            let u = mv::UpdateAttributes::decode(r)?;
            if u.entity_id == me {
                let data = mc_data::PhysicsData::of(v);
                for a in u.attributes {
                    let Some(name) = data.attribute_name(a.attribute) else {
                        continue;
                    };
                    if let Some(at) = bot.phys.attributes.get_mut(name) {
                        at.base = a.base;
                        at.modifiers.clear();
                        at.modifiers.extend(a.modifiers.into_iter().map(|m| {
                            mc_physics::Modifier {
                                id: m.id,
                                amount: m.amount,
                                operation: m.operation,
                            }
                        }));
                    }
                }
            }
        }
        PlayCb::UpdateMobEffect => {
            let e = mv::UpdateMobEffect::decode(r)?;
            if e.entity_id == me {
                let name = mc_data::PhysicsData::of(v).effect_name(e.effect);
                if let Some(eff) = name.and_then(mc_physics::MoveEffect::from_name) {
                    bot.phys.effects.set(eff, Some(e.amplifier));
                }
            }
        }
        PlayCb::RemoveMobEffect => {
            let (id, effect) = mv::decode_remove_mob_effect(r)?;
            if id == me {
                let name = mc_data::PhysicsData::of(v).effect_name(effect);
                if let Some(eff) = name.and_then(mc_physics::MoveEffect::from_name) {
                    bot.phys.effects.set(eff, None);
                }
            }
        }
        PlayCb::Explode => {
            if let Some(k) = mv::decode_explode_knockback(r, v)? {
                for (a, d) in bot.phys.velocity.iter_mut().zip(k) {
                    *a += d;
                }
                bot.player.velocity = bot.phys.velocity;
            }
        }
        PlayCb::GameEvent => {
            let (event, param) = mv::decode_game_event(r)?;
            if event == mv::GAME_EVENT_CHANGE_GAME_MODE {
                let mode = p::GameMode::from_id(param as i8).unwrap_or(p::GameMode::Survival);
                bot.player.game_mode = mode;
                bot.phys.spectator = mode == p::GameMode::Spectator;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The bot's world as the physics sees it: unloaded chunks are `None`,
/// blocks above/below the world are air.
struct PhysWorld<'a> {
    view: &'a mc_world::WorldView,
    world: &'a mc_world::World,
}

impl mc_physics::BlockGetter for PhysWorld<'_> {
    #[inline]
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        if !self.view.is_loaded(x >> 4, z >> 4) {
            return None;
        }
        Some(
            self.world
                .block_state(mc_protocol::BlockPos { x, y, z })
                .unwrap_or(0),
        )
    }
    #[inline]
    fn is_loaded(&self, x: i32, z: i32) -> bool {
        self.view.is_loaded(x >> 4, z >> 4)
    }
}

/// `LocalPlayer.tick`: run the movement physics, then tell the server what
/// changed, in vanilla's order and cadence.
fn tick_local_player(bot: &mut Bot) -> Res<()> {
    use mc_protocol::movement::{self as mv, PlayerAction};
    let v = bot.version;
    if !bot.spawned {
        return Ok(());
    }
    let Some(view) = bot.world.as_ref() else {
        return Ok(());
    };
    let (bx, bz) = (
        bot.phys.pos[0].floor() as i32,
        bot.phys.pos[2].floor() as i32,
    );
    // 1.21.1 skips the whole tick while the player's chunk is missing.
    if v == ProtocolVersion::V1_21_1 && !view.is_loaded(bx >> 4, bz >> 4) {
        return Ok(());
    }
    let out = {
        let world = view.read();
        bot.phys.tick(&PhysWorld {
            view,
            world: &world,
        })
    };
    let eid = bot.player.entity_id;
    if out.abilities_changed {
        let flying = bot.phys.abilities.flying;
        bot.out.send(v, PlaySb::PlayerAbilities, |w| {
            mv::encode_abilities(w, flying)
        })?;
    }
    let keys = bot.phys.key_presses;
    let send_shift = |bot: &mut Bot| -> Res<()> {
        if keys.shift != bot.sync.shift {
            let a = if keys.shift {
                PlayerAction::PressShiftKey
            } else {
                PlayerAction::ReleaseShiftKey
            };
            if let Some(id) = a.id(v) {
                bot.out.send(v, PlaySb::PlayerCommand, |w| {
                    mv::encode_player_command(w, eid, id)
                })?;
            }
            bot.sync.shift = keys.shift;
        }
        Ok(())
    };
    // 1.21.3-1.21.5: sendShiftKeyState right after the physics.
    if v > ProtocolVersion::V1_21_1 {
        send_shift(bot)?;
        if keys != bot.sync.input {
            bot.out.send(v, PlaySb::PlayerInput, |w| {
                w.u8(keys.flags());
            })?;
            bot.sync.input = keys;
        }
    }
    // sendPosition: sprint state first.
    let sprinting = bot.phys.sprinting;
    if sprinting != bot.sync.sprinting {
        let a = if sprinting {
            PlayerAction::StartSprinting
        } else {
            PlayerAction::StopSprinting
        };
        if let Some(id) = a.id(v) {
            bot.out.send(v, PlaySb::PlayerCommand, |w| {
                mv::encode_player_command(w, eid, id)
            })?;
        }
        bot.sync.sprinting = sprinting;
    }
    if v == ProtocolVersion::V1_21_1 {
        send_shift(bot)?;
    }
    let ph = &bot.phys;
    let (pos, yaw, pitch) = (ph.pos, ph.yaw, ph.pitch);
    let (on_ground, hc) = (ph.on_ground, ph.horizontal_collision);
    let s = &mut bot.sync;
    let d = [pos[0] - s.pos[0], pos[1] - s.pos[1], pos[2] - s.pos[2]];
    s.position_reminder += 1;
    let moved =
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 2.0e-4 * 2.0e-4 || s.position_reminder >= 20;
    let rotated = yaw as f64 - s.yaw as f64 != 0.0 || pitch as f64 - s.pitch as f64 != 0.0;
    let status_changed =
        s.on_ground != on_ground || (v > ProtocolVersion::V1_21_1 && s.horizontal_collision != hc);
    if moved {
        s.pos = pos;
        s.position_reminder = 0;
    }
    if rotated {
        s.yaw = yaw;
        s.pitch = pitch;
    }
    s.on_ground = on_ground;
    s.horizontal_collision = hc;
    let kind = match (moved, rotated) {
        (true, true) => Some(PlaySb::MovePlayerPosRot),
        (true, false) => Some(PlaySb::MovePlayerPos),
        (false, true) => Some(PlaySb::MovePlayerRot),
        (false, false) if status_changed => Some(PlaySb::MovePlayerStatusOnly),
        _ => None,
    };
    if let Some(kind) = kind {
        bot.out.send(v, kind, |w| {
            if moved {
                w.f64(pos[0]).f64(pos[1]).f64(pos[2]);
            }
            if rotated {
                w.f32(yaw).f32(pitch);
            }
            p::encode_move_flags(w, v, on_ground, hc);
        })?;
    }
    // Mirror into the public player state.
    let pl = &mut bot.player;
    pl.pos = pos;
    pl.yaw = yaw;
    pl.pitch = pitch;
    pl.on_ground = on_ground;
    pl.velocity = bot.phys.velocity;
    Ok(())
}

fn client_tick<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H) -> Res<()> {
    bot.tick_count += 1;
    h.on_tick(bot);
    if bot.nav.is_some() {
        crate::nav::tick(bot, h);
    }
    if bot.physics_active() {
        tick_local_player(bot)?;
    } else {
        bot.ticks_since_move += 1;
        if bot.ticks_since_move >= 20 {
            bot.send_position(false)?; // vanilla "position reminder"
        }
    }
    if PlaySb::ClientTickEnd.id(bot.version).is_some() {
        bot.out.send(bot.version, PlaySb::ClientTickEnd, |_| {})?;
    }
    Ok(())
}

// --------------------------------------------------------------------- status

/// Server list ping result.
#[derive(Debug, Clone)]
pub struct ServerStatus {
    pub version_name: String,
    pub protocol: i32,
    pub players_online: i64,
    pub players_max: i64,
    pub description: String,
    pub latency: Duration,
}

/// Query a server's status (server list ping).
pub async fn status(host: &str, port: u16, connect_timeout: Duration) -> Res<ServerStatus> {
    let v = ProtocolVersion::LATEST;
    let mut stream = timeout(connect_timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| ClientError::Timeout)??;
    let mut enc = FrameEncoder::new();
    let (mut body, mut wire) = (Vec::new(), Vec::new());
    write_body(&mut body, v, HandshakeSb::Intention, |w| {
        p::Intention {
            protocol: v.protocol(),
            host,
            port,
            intent: p::INTENT_STATUS,
        }
        .encode(w)
    })?;
    enc.encode(&body, &mut wire)?;
    write_body(&mut body, v, StatusSb::StatusRequest, |_| {})?;
    enc.encode(&body, &mut wire)?;
    stream.write_all(&wire).await?;

    let mut dec = FrameDecoder::new();
    let json = read_one(&mut stream, &mut dec, connect_timeout, |id, r| {
        if StatusCb::from_id(v, id) == Some(StatusCb::StatusResponse) {
            Ok(Some(r.string()?))
        } else {
            Ok(None)
        }
    })
    .await?;

    let started = Instant::now();
    wire.clear();
    write_body(&mut body, v, StatusSb::PingRequest, |w| {
        w.i64(42);
    })?;
    enc.encode(&body, &mut wire)?;
    stream.write_all(&wire).await?;
    let latency = read_one(&mut stream, &mut dec, connect_timeout, |id, _| {
        Ok((StatusCb::from_id(v, id) == Some(StatusCb::PongResponse)).then(|| started.elapsed()))
    })
    .await
    .unwrap_or_default();

    let j: serde_json::Value =
        serde_json::from_str(&json).map_err(|e| ClientError::Status(e.to_string()))?;
    let description = match &j["description"] {
        serde_json::Value::String(s) => s.clone(),
        d => text::json_to_plain(&d.to_string()),
    };
    Ok(ServerStatus {
        version_name: j["version"]["name"].as_str().unwrap_or("?").to_owned(),
        protocol: j["version"]["protocol"]
            .as_i64()
            .ok_or_else(|| ClientError::Status("no protocol".into()))? as i32,
        players_online: j["players"]["online"].as_i64().unwrap_or(0),
        players_max: j["players"]["max"].as_i64().unwrap_or(0),
        description,
        latency,
    })
}

async fn read_one<T>(
    stream: &mut TcpStream,
    dec: &mut FrameDecoder,
    limit: Duration,
    mut f: impl FnMut(i32, &mut Reader) -> Res<Option<T>>,
) -> Res<T> {
    let deadline = Instant::now() + limit;
    loop {
        while let Some(body) = dec.next_packet()? {
            let mut r = Reader::new(body);
            let id = r.var_i32()?;
            if let Some(t) = f(id, &mut r)? {
                return Ok(t);
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let n = timeout(left, stream.read_buf(dec.read_buffer()))
            .await
            .map_err(|_| ClientError::Timeout)??;
        if n == 0 {
            return Err(ClientError::Closed);
        }
    }
}
