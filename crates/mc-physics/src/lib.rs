//! Sans-IO port of the vanilla local player's movement (`LocalPlayer`,
//! `Player`, `LivingEntity` and `Entity` movement code) for every protocol
//! version from 1.21 to 26.3, version differences included.
//!
//! The caller owns a [`PlayerPhysics`], sets [`PlayerPhysics::input`] and
//! the look angles, and calls [`PlayerPhysics::tick`] once per client tick
//! with a [`BlockGetter`] over its world. What gets sent to the server
//! (position packets, sprint and sneak commands, `player_input`) is decided
//! by the client from the resulting state, the way `LocalPlayer.sendPosition`
//! does.
//!
//! Not simulated yet: entity collisions (boats, shulkers), the world border,
//! elytra flight, vehicles, item-use slowdown, leather boots on powder
//! snow, and the fall-damage-resetting ray clip.

// `!(a < b)` keeps Java's NaN behaviour; per-axis loops mirror vanilla.
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::needless_range_loop)]

mod level;
mod math;
mod player;

pub use level::BlockGetter;
pub use math::Aabb;
pub use player::{
    Abilities, Attribute, Attributes, Effects, Input, Modifier, MoveEffect, PlayerPhysics, Pose,
    TickOutput,
};

#[cfg(test)]
mod tests;
