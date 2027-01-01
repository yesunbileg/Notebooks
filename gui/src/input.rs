//! Keyboard fixes applied to raw input, before egui interprets it.

use eframe::egui::{self, Event, Key, ViewportCommand};

/// egui only knows `Shift+Insert` (paste) and `Ctrl+Insert` (copy) on Windows, although
/// they are just as common on a Linux desktop.
pub fn fix(ctx: &egui::Context, events: &mut [Event]) {
    for event in events {
        let Event::Key {
            key: Key::Insert,
            pressed: true,
            modifiers,
            ..
        } = *event
        else {
            continue;
        };
        if modifiers.shift_only() {
            // The text arrives as an ordinary paste event on the next frame.
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
        } else if modifiers.command_only() {
            *event = Event::Copy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn fixed(modifiers: Modifiers) -> Event {
        let mut events = [Event::Key {
            key: Key::Insert,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }];
        fix(&egui::Context::default(), &mut events);
        let [event] = events;
        event
    }

    #[test]
    fn control_insert_copies() {
        assert_eq!(fixed(Modifiers::COMMAND), Event::Copy);
        assert_ne!(fixed(Modifiers::NONE), Event::Copy);
    }
}
