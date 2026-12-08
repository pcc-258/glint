//! Windows virtual key codes, and the modifier bits a synthetic message carries.
//!
//! `WM_KEYDOWN` takes a virtual-key code; the modifier state travels separately in
//! the `lParam` scan code and, for a target that reads it, in the thread's key
//! state. Since input arrives through `PostMessage` rather than `SendInput`, the
//! key state is never changed for the user, so every chord is built from codes and
//! explicit `WM_KEYDOWN`/`WM_KEYUP` pairs.

/// A virtual-key code from `WinUser.h`.
pub type Vk = u16;

pub const VK_BACK: Vk = 0x08;
pub const VK_TAB: Vk = 0x09;
pub const VK_RETURN: Vk = 0x0D;
pub const VK_SHIFT: Vk = 0x10;
pub const VK_CONTROL: Vk = 0x11;
pub const VK_MENU: Vk = 0x12; // Alt
pub const VK_ESCAPE: Vk = 0x1B;
pub const VK_SPACE: Vk = 0x20;
pub const VK_PRIOR: Vk = 0x21; // Page Up
pub const VK_NEXT: Vk = 0x22; // Page Down
pub const VK_END: Vk = 0x23;
pub const VK_HOME: Vk = 0x24;
pub const VK_LEFT: Vk = 0x25;
pub const VK_UP: Vk = 0x26;
pub const VK_RIGHT: Vk = 0x27;
pub const VK_DOWN: Vk = 0x28;
pub const VK_DELETE: Vk = 0x2E;
pub const VK_LWIN: Vk = 0x5B;

use crate::keys::{Chord, Key, NamedKey};

/// Virtual-key code for the parsed key, or `None` for a character that has none.
pub fn key_code(key: &Key) -> Option<Vk> {
    Some(match key {
        Key::Named(named) => match named {
            NamedKey::Return => VK_RETURN,
            NamedKey::Tab => VK_TAB,
            NamedKey::Escape => VK_ESCAPE,
            NamedKey::Space => VK_SPACE,
            NamedKey::Delete => VK_BACK,
            NamedKey::ForwardDelete => VK_DELETE,
            NamedKey::Home => VK_HOME,
            NamedKey::End => VK_END,
            NamedKey::PageUp => VK_PRIOR,
            NamedKey::PageDown => VK_NEXT,
            NamedKey::Up => VK_UP,
            NamedKey::Down => VK_DOWN,
            NamedKey::Left => VK_LEFT,
            NamedKey::Right => VK_RIGHT,
            // F1..F12 are contiguous from 0x70 on Windows.
            NamedKey::F(index) => 0x70 + (*index as u16).saturating_sub(1),
        },
        // A printable character is sent as text (WM_CHAR) rather than as a key
        // code: Windows has no layout-independent code for "the letter q".
        Key::Character(_) => return None,
    })
}

/// The modifier keys that must be pressed *around* the main key, in the order
/// Windows expects them.
pub fn modifier_keys(chord: &Chord) -> Vec<Vk> {
    let mut keys = Vec::new();
    if chord.modifiers.control {
        keys.push(VK_CONTROL);
    }
    if chord.modifiers.option {
        keys.push(VK_MENU);
    }
    if chord.modifiers.shift {
        keys.push(VK_SHIFT);
    }
    if chord.modifiers.command {
        // Windows has no Command key; the protocol means "the platform's primary
        // modifier", which is Ctrl here. This is stated in the README so a model
        // that learned `cmd+c` on macOS still gets a copy.
        keys.push(VK_CONTROL);
    }
    keys.dedup();
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::parse_chord;

    #[test]
    fn function_keys_are_contiguous() {
        assert_eq!(key_code(&Key::Named(NamedKey::F(1)), ), Some(0x70));
        assert_eq!(key_code(&Key::Named(NamedKey::F(12)), ), Some(0x7B));
    }

    #[test]
    fn cmd_maps_to_control() {
        let chord = parse_chord("cmd+c").expect("chord");
        assert_eq!(modifier_keys(&chord), vec![VK_CONTROL]);
    }

    #[test]
    fn a_character_has_no_virtual_key_code() {
        let chord = parse_chord("t").expect("chord");
        assert_eq!(key_code(&chord.key), None);
    }
}
