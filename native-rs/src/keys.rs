//! Key chord parsing, shared by every platform.
//!
//! The same vocabulary the model already uses on macOS: `cmd+shift+t`, `return`,
//! `f5`, `up`. Each platform maps the resolved key to its own virtual key code,
//! so the model never learns a platform-specific spelling.

/// Modifier flags, platform-neutral.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
    pub function: bool,
}

impl Modifiers {
    pub fn is_empty(&self) -> bool {
        !self.command && !self.shift && !self.option && !self.control && !self.function
    }
}

/// Key names that mean the same thing everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    Return,
    Tab,
    Escape,
    Space,
    Delete,
    ForwardDelete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    F(u8),
}

/// A parsed chord: modifiers plus either a named key or a printable character.
#[derive(Debug, Clone, PartialEq)]
pub struct Chord {
    pub modifiers: Modifiers,
    pub key: Key,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Named(NamedKey),
    Character(char),
}

/// A bare modifier name, which `hold_key` needs and a chord parser naturally rejects.
///
/// `"shift"` is not a key to *press and release*; it is a key to hold. `parse_chord`
/// rightly treats it as an unknown key name (`shift` alone is not a chord), so
/// `hold_key` asks for it separately rather than teaching the chord grammar a special
/// case that every other caller would then have to know about.
pub fn parse_modifier_hold(name: &str) -> Option<Modifiers> {
    let mut modifiers = Modifiers::default();
    match name.trim().to_ascii_lowercase().as_str() {
        "cmd" | "command" | "meta" | "super" => modifiers.command = true,
        "shift" => modifiers.shift = true,
        "alt" | "option" | "opt" => modifiers.option = true,
        "ctrl" | "control" => modifiers.control = true,
        "fn" | "function" => modifiers.function = true,
        _ => return None,
    }
    Some(modifiers)
}

/// Parse `cmd+shift+t`, `return`, `f5`, or a single character.
pub fn parse_chord(chord: &str) -> Option<Chord> {
    let parts: Vec<String> = chord
        .split('+')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    let key_name = parts.last()?;

    let mut modifiers = Modifiers::default();
    for part in &parts[..parts.len().saturating_sub(1)] {
        match part.as_str() {
            "cmd" | "command" | "meta" | "super" => modifiers.command = true,
            "shift" => modifiers.shift = true,
            "alt" | "option" | "opt" => modifiers.option = true,
            "ctrl" | "control" => modifiers.control = true,
            "fn" | "function" => modifiers.function = true,
            _ => return None,
        }
    }

    Some(Chord { modifiers, key: parse_key(key_name)? })
}

fn parse_key(name: &str) -> Option<Key> {
    let named = match name {
        "return" | "enter" => NamedKey::Return,
        "tab" => NamedKey::Tab,
        "escape" | "esc" => NamedKey::Escape,
        "space" => NamedKey::Space,
        "delete" | "backspace" => NamedKey::Delete,
        "forwarddelete" => NamedKey::ForwardDelete,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" => NamedKey::PageUp,
        "pagedown" => NamedKey::PageDown,
        "up" => NamedKey::Up,
        "down" => NamedKey::Down,
        "left" => NamedKey::Left,
        "right" => NamedKey::Right,
        _ => {
            // f1..f12 are spelled consistently on both platforms.
            if let Some(number) = name.strip_prefix('f') {
                if let Ok(index) = number.parse::<u8>() {
                    if (1..=12).contains(&index) {
                        return Some(Key::Named(NamedKey::F(index)));
                    }
                }
            }
            let mut chars = name.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            return Some(Key::Character(first));
        }
    };
    Some(Key::Named(named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_chord_shape() {
        let chord = parse_chord("cmd+shift+t").expect("chord");
        assert!(chord.modifiers.command);
        assert!(chord.modifiers.shift);
        assert_eq!(chord.key, Key::Character('t'));
    }

    #[test]
    fn parses_named_keys() {
        assert_eq!(parse_chord("return").unwrap().key, Key::Named(NamedKey::Return));
        assert_eq!(parse_chord("f5").unwrap().key, Key::Named(NamedKey::F(5)));
        assert_eq!(parse_chord("up").unwrap().key, Key::Named(NamedKey::Up));
    }

    #[test]
    fn rejects_unknown_names() {
        assert!(parse_chord("nonsense").is_none());
        assert!(parse_chord("cmd+nonsense_key").is_none());
    }
}
