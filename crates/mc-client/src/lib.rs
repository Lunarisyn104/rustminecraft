//! Headless Minecraft bot client (Java Edition 1.21 – 26.3).
//!
//! ```no_run
//! use mc_client::{BotConfig, Bot, Event, Handler};
//!
//! struct Greeter;
//! impl Handler for Greeter {
//!     fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
//!         if let Event::Spawned = ev {
//!             let _ = bot.command("say hello");
//!         }
//!     }
//! }
//!
//! # async fn demo() {
//! let cfg = BotConfig::new("127.0.0.1", 25565, "Bot");
//! mc_client::run(cfg, &mut Greeter, None).await.unwrap();
//! # }
//! ```

mod bot;
mod config;
mod conn;
mod error;
mod event;
mod handler;
mod inv;
mod nav;
mod players;
mod registry;

pub use bot::{Bot, PlayerState};
pub use config::{BotConfig, EntityConfig, ResourcePackPolicy, WorldConfig};
pub use conn::{run, status, Command, ServerStatus};
pub use error::ClientError;
pub use event::{Event, RawPacket};
pub use handler::Handler;
pub use inv::{MerchantOffers, RecipeRef};
pub use mc_data as data;
pub use mc_entity as entity;
pub use mc_inventory as inventory;
pub use mc_inventory::{ClickType, Inventory, MenuKind};
pub use mc_path as path;
pub use mc_path::Goal;
pub use mc_physics as physics;
pub use mc_physics::Input;
pub use mc_protocol as protocol;
pub use mc_world as world;
pub use players::{Objective, PlayerInfo, PlayerList, Profile, Score, Scoreboard, Team};
pub use registry::{DimensionType, Registries, Registry};
