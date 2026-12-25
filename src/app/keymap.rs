//! Shortcuts that do not depend on the keyboard layout.
//!
//! The window is told what a key types, so with a Persian or Russian layout active Ctrl+P arrives
//! as Ctrl+ز and no shortcut matches. This hook looks at which *key* was pressed (its place on the
//! keyboard) and, when the layout made it something other than a Latin letter, digit or sign, hands
//! the window the Latin one the same key makes on a US keyboard. Layouts that already type Latin
//! (a French one, say) are left alone: their users know the letters by what the keys say.
//!
//! This is done with Ctrl held (every Ctrl shortcut, also while a text box has the cursor), and for
//! the digits and the volume signs when no text box has it, where typing is not wanted.

use slint::ComponentHandle;
use slint::platform::WindowEvent;
use slint::winit_031::winit::event::{ElementState, WindowEvent as Winit};
use slint::winit_031::winit::keyboard::{Key, KeyCode, ModifiersState, PhysicalKey};
use slint::winit_031::{EventResult, WinitWindowAccessor};

use crate::ui::*;

/// What the key at `code` types on a US keyboard, for the keys that shortcuts use.
pub fn latin(code: KeyCode) -> Option<char> {
    use KeyCode::*;
    Some(match code {
        KeyA => 'a',
        KeyB => 'b',
        KeyC => 'c',
        KeyD => 'd',
        KeyE => 'e',
        KeyF => 'f',
        KeyG => 'g',
        KeyH => 'h',
        KeyI => 'i',
        KeyJ => 'j',
        KeyK => 'k',
        KeyL => 'l',
        KeyM => 'm',
        KeyN => 'n',
        KeyO => 'o',
        KeyP => 'p',
        KeyQ => 'q',
        KeyR => 'r',
        KeyS => 's',
        KeyT => 't',
        KeyU => 'u',
        KeyV => 'v',
        KeyW => 'w',
        KeyX => 'x',
        KeyY => 'y',
        KeyZ => 'z',
        Digit0 => '0',
        Digit1 => '1',
        Digit2 => '2',
        Digit3 => '3',
        Digit4 => '4',
        Digit5 => '5',
        Digit6 => '6',
        Digit7 => '7',
        Digit8 => '8',
        Digit9 => '9',
        Minus => '-',
        Equal => '=',
        Comma => ',',
        Slash => '/',
        _ => return None,
    })
}

/// Whether to put the Latin key in place of what was typed: `typed_latin` is whether the layout
/// already typed something ASCII; `ctrl` is Ctrl without Alt (AltGr is Ctrl+Alt on Windows and
/// types letters); `shortcut_keys` is that the keyboard belongs to the shortcuts.
pub fn should_remap(
    typed_latin: bool,
    ctrl: bool,
    alt_or_meta: bool,
    shortcut_keys: bool,
    c: char,
) -> bool {
    if typed_latin || alt_or_meta {
        return false;
    }
    ctrl || (shortcut_keys && (c.is_ascii_digit() || c == '-' || c == '='))
}

/// Watches the window's keys.
pub fn install(ui: &MainWindow) {
    let weak = ui.as_weak();
    let mods = std::cell::Cell::new(ModifiersState::empty());
    ui.window()
        .on_winit_window_event(move |window, event| match event {
            Winit::ModifiersChanged(m) => {
                mods.set(m.state());
                EventResult::Propagate
            }
            Winit::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return EventResult::Propagate;
                };
                let Some(c) = latin(code) else {
                    return EventResult::Propagate;
                };
                let typed_latin = match &event.logical_key {
                    Key::Character(s) => s.chars().all(|ch| ch.is_ascii()),
                    _ => true,
                };
                let m = mods.get();
                let shortcut_keys = weak
                    .upgrade()
                    .is_some_and(|ui| ui.global::<App>().get_keys_focused());
                if !should_remap(
                    typed_latin,
                    m.control_key(),
                    m.alt_key() || m.meta_key(),
                    shortcut_keys,
                    c,
                ) {
                    return EventResult::Propagate;
                }
                let text: slint::SharedString = c.to_string().into();
                window.dispatch_event(match (event.state, event.repeat) {
                    (ElementState::Pressed, false) => WindowEvent::KeyPressed { text },
                    (ElementState::Pressed, true) => WindowEvent::KeyPressRepeated { text },
                    (ElementState::Released, _) => WindowEvent::KeyReleased { text },
                });
                EventResult::PreventDefault
            }
            _ => EventResult::Propagate,
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_shortcuts_use_have_a_latin_letter() {
        assert_eq!(latin(KeyCode::KeyP), Some('p'));
        assert_eq!(latin(KeyCode::Digit4), Some('4'));
        assert_eq!(latin(KeyCode::Comma), Some(','));
        assert_eq!(latin(KeyCode::Enter), None);
    }

    #[test]
    fn ctrl_keys_are_remapped_only_when_the_layout_is_not_latin() {
        // Persian layout, Ctrl+P: remap.
        assert!(should_remap(false, true, false, false, 'p'));
        // A Latin layout (even AZERTY) is left as it is.
        assert!(!should_remap(true, true, false, false, 'p'));
        // AltGr (Ctrl+Alt) types characters: not touched.
        assert!(!should_remap(false, true, true, false, 'p'));
        // No Ctrl: typing in a text box stays as typed.
        assert!(!should_remap(false, false, false, false, 'p'));
        assert!(!should_remap(false, false, false, false, '1'));
        // The digits and volume signs, when the shortcuts own the keyboard.
        assert!(should_remap(false, false, false, true, '1'));
        assert!(should_remap(false, false, false, true, '-'));
        assert!(!should_remap(false, false, false, true, 'p'));
    }
}
