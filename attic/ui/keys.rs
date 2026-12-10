//! The desktop's save shortcut, rendered from the portal's own description of it.
//!
//! The xdg global-shortcut portal answers with GTK accelerator syntax
//! (`<Control>F8`, `<Primary><Shift>space`); the keycap display is the kit's `Kbd`,
//! which reads a GPUI [`Keystroke`]. This is the conversion between the two dialects.

// The kit re-exports its GPUI foundation; Keystroke and Modifiers come from there,
// not from a direct gpui dependency (the project ships one crate and gpui-kit).
use gpui_kit::{Keystroke, Modifiers};

/// Reads the portal's accelerator string into one keystroke.
///
/// Handles the canonical forms (`<Control>F8`, `<Primary><Shift>space`) and the
/// loose ones (`Control+F8`). Anything the portal invents beyond that falls back to
/// the raw text in the interface, which is why this returns an option instead of
/// guessing a key.
pub(super) fn save_keystroke(trigger: &str) -> Option<Keystroke> {
    let mut modifiers = Modifiers::default();
    let mut rest = trigger.trim();

    // The bracketed modifiers come first in GTK accelerator syntax.
    while let Some(open) = rest.find('<') {
        if open != 0 || rest.len() <= open {
            return None;
        }
        let end = rest.find('>')?;
        set(&mut modifiers, &rest[open + 1..end])?;
        rest = &rest[end + 1..];
    }

    // The loose `Control+F8` spelling: every part before the last is a modifier.
    if let Some(last_plus) = rest.rfind('+') {
        for part in rest[..last_plus].split('+') {
            set(&mut modifiers, part)?;
        }
        rest = &rest[last_plus + 1..];
    }

    if rest.is_empty() {
        return None;
    }
    // A printable character rides along in `key_char`; icons and F-keys need none.
    let key_char = if rest.chars().count() == 1 { rest.to_owned().into() } else { None };
    Some(Keystroke { key: rest.to_ascii_lowercase(), key_char, modifiers })
}

/// A local in-app binding for the keycap hints, named the way GPUI names keys
/// (`binding("z", true)` displays as `Ctrl+Z` through the kit's `Kbd`).
pub(super) fn binding(key: &str, control: bool) -> Keystroke {
    Keystroke {
        key: key.to_owned(),
        key_char: None,
        modifiers: Modifiers { control, ..Default::default() },
    }
}

fn set(modifiers: &mut Modifiers, name: &str) -> Option<()> {
    match name {
        "Control" | "Primary" | "primary" => modifiers.control = true,
        "Shift" => modifiers.shift = true,
        "Alt" => modifiers.alt = true,
        "Super" | "Meta" | "Logo" => modifiers.platform = true,
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(trigger: &str, key: &str, control: bool, shift: bool, alt: bool) {
        let stroke = save_keystroke(trigger).expect(trigger);
        let modifiers = stroke.modifiers;
        assert_eq!(stroke.key, key, "{trigger}");
        assert_eq!(modifiers.control, control, "{trigger}");
        assert_eq!(modifiers.shift, shift, "{trigger}");
        assert_eq!(modifiers.alt, alt, "{trigger}");
    }

    #[test]
    fn the_canonical_portal_forms_convert() {
        is("<Control>F8", "f8", true, false, false);
        is("<Primary><Shift>space", "space", true, true, false);
        is("<Alt>Return", "return", false, false, true);
        is("F8", "f8", false, false, false);
    }

    #[test]
    fn the_loose_form_converts() {
        is("Control+F8", "f8", true, false, false);
        is("Control+Shift+F8", "f8", true, true, false);
    }

    #[test]
    fn unknown_or_empty_triggers_convert_to_nothing() {
        assert!(save_keystroke("").is_none());
        assert!(save_keystroke("<Unknown>F8").is_none());
        assert!(save_keystroke("<Control>").is_none());
    }
}
