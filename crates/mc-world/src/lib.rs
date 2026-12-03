//! Shared world storage for Minecraft bots (Java Edition 1.21 – 26.3).
//!
//! Chunk sections stay packed as the server sends them (bits-per-entry
//! storage, decoded on access) and are deduplicated by content: N bots in the
//! same area of the same server store that area once, and identical
//! sections (air, flat-world layers, ...) are stored once across all
//! chunks. See [`World`] for the sharing model.

mod palette;
mod section;
pub mod wire;
mod world;

pub use palette::{PalettedContainer, Strategy};
pub use section::{BlockEntity, ChunkLight, Codec, LightLayer, Section};
pub use world::{chunk_key, BlockChange, Chunk, World, WorldHub, WorldKey, WorldStats, WorldView};

#[cfg(test)]
mod tests;
