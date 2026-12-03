use crate::bot::Bot;
use crate::event::{Event, RawPacket};

/// Bot behaviour hooks. Called inline on the bot's own task; keep them
/// non-blocking. This is the foundation the plugin system builds on.
pub trait Handler {
    /// High-level events (joined, spawned, died, chat, ...).
    fn on_event(&mut self, _bot: &mut Bot, _event: &Event) {}
    /// Every packet received, before the client processes it.
    fn on_packet(&mut self, _bot: &mut Bot, _packet: &RawPacket) {}
    /// Every client tick (50 ms) while spawned.
    fn on_tick(&mut self, _bot: &mut Bot) {}
}

impl Handler for () {}

/// Several handlers in order (a minimal plugin stack).
impl Handler for Vec<Box<dyn Handler>> {
    fn on_event(&mut self, bot: &mut Bot, event: &Event) {
        self.iter_mut().for_each(|h| h.on_event(bot, event));
    }
    fn on_packet(&mut self, bot: &mut Bot, packet: &RawPacket) {
        self.iter_mut().for_each(|h| h.on_packet(bot, packet));
    }
    fn on_tick(&mut self, bot: &mut Bot) {
        self.iter_mut().for_each(|h| h.on_tick(bot));
    }
}

impl<H: Handler + ?Sized> Handler for &mut H {
    fn on_event(&mut self, bot: &mut Bot, event: &Event) {
        (**self).on_event(bot, event)
    }
    fn on_packet(&mut self, bot: &mut Bot, packet: &RawPacket) {
        (**self).on_packet(bot, packet)
    }
    fn on_tick(&mut self, bot: &mut Bot) {
        (**self).on_tick(bot)
    }
}
