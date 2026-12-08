//! macOS virtual key codes.
//!
//! These come from `Carbon/HIToolbox/Events.h`. Only the keys the chord parser can
//! produce are listed; anything else is a character and goes through the Unicode
//! path instead.

use crate::keys::{Chord, Key, NamedKey};
use core_graphics::event::CGEventFlags;

/// Virtual key code for a named key.
pub fn key_code(key: Key) -> Option<u16> {
    Some(match key {
        Key::Named(NamedKey::Return) => 0x24,
        Key::Named(NamedKey::Tab) => 0x30,
        Key::Named(NamedKey::Escape) => 0x35,
        Key::Named(NamedKey::Space) => 0x31,
        Key::Named(NamedKey::Delete) => 0x33,
        Key::Named(NamedKey::ForwardDelete) => 0x75,
        Key::Named(NamedKey::Home) => 0x73,
        Key::Named(NamedKey::End) => 0x77,
        Key::Named(NamedKey::PageUp) => 0x74,
        Key::Named(NamedKey::PageDown) => 0x79,
        Key::Named(NamedKey::Up) => 0x7E,
        Key::Named(NamedKey::Down) => 0x7D,
        Key::Named(NamedKey::Left) => 0x7B,
        Key::Named(NamedKey::Right) => 0x7C,
        Key::Named(NamedKey::F(index)) => match index {
            1 => 0x7A, 2 => 0x78, 3 => 0x63, 4 => 0x76,
            5 => 0x60, 6 => 0x61, 7 => 0x62, 8 => 0x64,
            9 => 0x65, 10 => 0x6D, 11 => 0x67, 12 => 0x6F,
            _ => return None,
        },
        Key::Character(character) => return char_code(character),
    })
}

/// Virtual key code for a printable character on a US layout.
///
/// A character outside this table still works through the Unicode event path; this
/// exists so that shortcuts like `cmd+c` carry a real key code, which some apps
/// require even when the flags are set.
fn char_code(character: char) -> Option<u16> {
    let code = match character.to_ascii_lowercase() {
        'a' => 0x00, 's' => 0x01, 'd' => 0x02, 'f' => 0x03, 'h' => 0x04,
        'g' => 0x05, 'z' => 0x06, 'x' => 0x07, 'c' => 0x08, 'v' => 0x09,
        'b' => 0x0B, 'q' => 0x0C, 'w' => 0x0D, 'e' => 0x0E, 'r' => 0x0F,
        'y' => 0x10, 't' => 0x11, '1' => 0x12, '2' => 0x13, '3' => 0x14,
        '4' => 0x15, '6' => 0x16, '5' => 0x17, '9' => 0x19, '7' => 0x1A,
        '8' => 0x1C, '0' => 0x1D, 'o' => 0x1F, 'u' => 0x20, 'i' => 0x22,
        'p' => 0x23, 'l' => 0x25, 'j' => 0x26, 'k' => 0x28, 'n' => 0x2D,
        'm' => 0x2E, '-' => 0x1B, '=' => 0x18, '[' => 0x21, ']' => 0x1E,
        '\\' => 0x2A, ';' => 0x29, '\'' => 0x27, ',' => 0x2B, '/' => 0x2C,
        '.' => 0x2F, '`' => 0x32,
        _ => return None,
    };
    Some(code)
}

/// CGEventFlags for a chord's modifiers.
pub fn chord_flags(modifiers: crate::keys::Modifiers) -> CGEventFlags {
    let mut flags = CGEventFlags::empty();
    if modifiers.command { flags.insert(CGEventFlags::CGEventFlagCommand); }
    if modifiers.shift { flags.insert(CGEventFlags::CGEventFlagShift); }
    if modifiers.option { flags.insert(CGEventFlags::CGEventFlagAlternate); }
    if modifiers.control { flags.insert(CGEventFlags::CGEventFlagControl); }
    if modifiers.function { flags.insert(CGEventFlags::CGEventFlagSecondaryFn); }
    flags
}

/// The modifier key codes, in the order they should be pressed.
pub fn modifier_key_codes(modifiers: crate::keys::Modifiers) -> Vec<(CGEventFlags, u16)> {
    let mut result = Vec::new();
    if modifiers.control { result.push((CGEventFlags::CGEventFlagControl, 0x3B)); }
    if modifiers.option { result.push((CGEventFlags::CGEventFlagAlternate, 0x3A)); }
    if modifiers.shift { result.push((CGEventFlags::CGEventFlagShift, 0x38)); }
    if modifiers.command { result.push((CGEventFlags::CGEventFlagCommand, 0x37)); }
    result
}

/// Resolve a chord into the key code the event layer needs.
pub fn resolve(chord: &Chord) -> Option<u16> {
    key_code(chord.key.clone())
}
