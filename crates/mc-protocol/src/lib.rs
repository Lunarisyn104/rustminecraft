//! Sans-IO Minecraft: Java Edition protocol for 1.21 through 26.3
//! (protocol 767–777).
//!
//! * [`codec`]: primitive wire types (VarInt, strings, positions, UUIDs).
//! * [`frame`]: length framing, zlib compression and encryption.
//! * [`crypt`]: AES-128-CFB8 stream cipher and the session-server hash.
//! * [`generated`]: per-version packet id tables, generated from Mojang's own
//!   data-generator reports by `tools/gen_packets.py`.
//! * [`packets`]: typed, version-aware packet layouts.
//! * [`entity`], [`entity_data`], [`players`]: entities, synced entity data,
//!   item stacks, player list, teams and scoreboard.
//! * [`nbt`], [`text`]: network NBT and text components.
//! * [`item`], [`schema`]: item stacks and the per-version network layout
//!   of every data component (and particle options, slot displays, ...),
//!   extracted from the server jar by `tools/extract/ItemExtract.java`.
//! * [`hash`]: component hashes for 1.21.5+ container clicks.

pub mod codec;
pub mod crypt;
pub mod entity;
pub mod entity_data;
pub mod frame;
#[rustfmt::skip]
pub mod generated;
#[rustfmt::skip]
#[doc(hidden)]
pub mod generated_schema;
pub mod hash;
pub mod item;
pub mod movement;
pub mod nbt;
pub mod packets;
pub mod players;
pub mod schema;
pub mod text;

pub use codec::{BlockPos, Error, Reader, Result, Writer};
pub use generated::*;

/// Common interface of the generated packet-kind enums.
pub trait PacketKind: Copy + Eq + std::fmt::Debug + 'static {
    fn from_id(v: ProtocolVersion, id: i32) -> Option<Self>;
    fn id(self, v: ProtocolVersion) -> Option<i32>;
    fn name(self) -> &'static str;
}

macro_rules! impl_kind {
    ($($t:ty),*) => {$(
        impl PacketKind for $t {
            #[inline] fn from_id(v: ProtocolVersion, id: i32) -> Option<Self> { <$t>::from_id(v, id) }
            #[inline] fn id(self, v: ProtocolVersion) -> Option<i32> { <$t>::id(self, v) }
            #[inline] fn name(self) -> &'static str { <$t>::name(self) }
        }
    )*};
}
impl_kind!(
    HandshakeSb,
    StatusCb,
    StatusSb,
    LoginCb,
    LoginSb,
    ConfigCb,
    ConfigSb,
    PlayCb,
    PlaySb
);

/// Connection state.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}

/// Write a packet body (`VarInt id + payload`) for `kind` into `body`
/// (cleared first). Fails if the packet does not exist in this version.
pub fn write_body<K: PacketKind>(
    body: &mut Vec<u8>,
    v: ProtocolVersion,
    kind: K,
    payload: impl FnOnce(&mut Writer),
) -> std::result::Result<(), UnsupportedPacket> {
    let id = kind.id(v).ok_or(UnsupportedPacket {
        packet: kind.name(),
        version: v,
    })?;
    body.clear();
    let mut w = Writer::new(body);
    w.var_i32(id);
    payload(&mut w);
    Ok(())
}

/// A packet was requested that the negotiated version does not have.
#[derive(Debug, Clone, Copy)]
pub struct UnsupportedPacket {
    pub packet: &'static str,
    pub version: ProtocolVersion,
}

impl std::fmt::Display for UnsupportedPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "packet {} does not exist in {}",
            self.packet,
            self.version.name()
        )
    }
}

impl std::error::Error for UnsupportedPacket {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_tables_are_consistent() {
        macro_rules! check {
            ($($t:ty),*) => {$(
                for &v in ProtocolVersion::ALL {
                    for &k in <$t>::ALL {
                        if let Some(id) = k.id(v) {
                            assert_eq!(<$t>::from_id(v, id), Some(k), "{:?} {:?}", v, k);
                        }
                    }
                }
            )*};
        }
        check!(
            HandshakeSb,
            StatusCb,
            StatusSb,
            LoginCb,
            LoginSb,
            ConfigCb,
            ConfigSb,
            PlayCb,
            PlaySb
        );
    }

    #[test]
    fn known_ids() {
        // Spot checks against the vanilla reports.
        assert_eq!(PlayCb::KeepAlive.id(ProtocolVersion::V1_21_1), Some(0x26));
        assert_eq!(LoginCb::GameProfile.id(ProtocolVersion::V1_21_1), Some(2));
        assert_eq!(LoginCb::GameProfile.id(ProtocolVersion::V1_21_3), None);
        assert_eq!(LoginCb::LoginFinished.id(ProtocolVersion::V26_3), Some(2));
        assert_eq!(
            ProtocolVersion::from_name("1.21.7"),
            Some(ProtocolVersion::V1_21_8)
        );
        assert_eq!(ProtocolVersion::V26_3.protocol(), 777);
    }
}
