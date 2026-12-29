//! ANSI laptop keyboard layout and physical key-state polling through
//! GetAsyncKeyState. Physical virtual-key codes let us light up keys such as
//! Win, PrintScreen, NumLock and the numpad, which egui's logical Key events
//! do not all expose.

use std::collections::HashSet;

use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

/// Keyboard geometry in key units. Keys may span rows (numpad + / Enter).
pub struct KeyCap {
    pub label: &'static str,
    pub sub: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub vkeys: &'static [u16],
}

pub const TOTAL_WIDTH_UNITS: f32 = 22.65;
pub const TOTAL_HEIGHT_UNITS: f32 = 6.0;
const NAV_X: f32 = 15.30;
const NUM_X: f32 = 18.65;

const fn k(
    label: &'static str,
    sub: &'static str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    vkeys: &'static [u16],
) -> KeyCap {
    KeyCap {
        label,
        sub,
        x,
        y,
        w,
        h,
        vkeys,
    }
}

/// The full layout of a typical laptop with a numeric keypad.
pub const LAYOUT: &[KeyCap] = &[
    // Function row
    k("Esc", "", 0.0, 0.0, 1.0, 1.0, &[0x1B]),
    k("F1", "", 1.25, 0.0, 1.0, 1.0, &[0x70]),
    k("F2", "", 2.25, 0.0, 1.0, 1.0, &[0x71]),
    k("F3", "", 3.25, 0.0, 1.0, 1.0, &[0x72]),
    k("F4", "", 4.25, 0.0, 1.0, 1.0, &[0x73]),
    k("F5", "", 5.50, 0.0, 1.0, 1.0, &[0x74]),
    k("F6", "", 6.50, 0.0, 1.0, 1.0, &[0x75]),
    k("F7", "", 7.50, 0.0, 1.0, 1.0, &[0x76]),
    k("F8", "", 8.50, 0.0, 1.0, 1.0, &[0x77]),
    k("F9", "", 9.75, 0.0, 1.0, 1.0, &[0x78]),
    k("F10", "", 10.75, 0.0, 1.0, 1.0, &[0x79]),
    k("F11", "", 11.75, 0.0, 1.0, 1.0, &[0x7A]),
    k("F12", "", 12.75, 0.0, 1.0, 1.0, &[0x7B]),
    k("PrtSc", "", NAV_X, 0.0, 1.0, 1.0, &[0x2C]),
    k("ScrLk", "", NAV_X + 1.0, 0.0, 1.0, 1.0, &[0x91]),
    k("Pause", "", NAV_X + 2.0, 0.0, 1.0, 1.0, &[0x13]),
    // Number row
    k("`", "Ё", 0.0, 1.0, 1.0, 1.0, &[0xC0]),
    k("1", "!", 1.0, 1.0, 1.0, 1.0, &[0x31]),
    k("2", "@", 2.0, 1.0, 1.0, 1.0, &[0x32]),
    k("3", "#", 3.0, 1.0, 1.0, 1.0, &[0x33]),
    k("4", "$", 4.0, 1.0, 1.0, 1.0, &[0x34]),
    k("5", "%", 5.0, 1.0, 1.0, 1.0, &[0x35]),
    k("6", "^", 6.0, 1.0, 1.0, 1.0, &[0x36]),
    k("7", "&", 7.0, 1.0, 1.0, 1.0, &[0x37]),
    k("8", "*", 8.0, 1.0, 1.0, 1.0, &[0x38]),
    k("9", "(", 9.0, 1.0, 1.0, 1.0, &[0x39]),
    k("0", ")", 10.0, 1.0, 1.0, 1.0, &[0x30]),
    k("-", "_", 11.0, 1.0, 1.0, 1.0, &[0xBD]),
    k("=", "+", 12.0, 1.0, 1.0, 1.0, &[0xBB]),
    k("Backspace", "", 13.0, 1.0, 2.0, 1.0, &[0x08]),
    k("Ins", "", NAV_X, 1.0, 1.0, 1.0, &[0x2D]),
    k("Home", "", NAV_X + 1.0, 1.0, 1.0, 1.0, &[0x24]),
    k("PgUp", "", NAV_X + 2.0, 1.0, 1.0, 1.0, &[0x21]),
    k("NumLk", "", NUM_X, 1.0, 1.0, 1.0, &[0x90]),
    k("/", "", NUM_X + 1.0, 1.0, 1.0, 1.0, &[0x6F]),
    k("*", "", NUM_X + 2.0, 1.0, 1.0, 1.0, &[0x6A]),
    k("-", "", NUM_X + 3.0, 1.0, 1.0, 1.0, &[0x6D]),
    // QWERTY row
    k("Tab", "", 0.0, 2.0, 1.5, 1.0, &[0x09]),
    k("Q", "Й", 1.5, 2.0, 1.0, 1.0, &[0x51]),
    k("W", "Ц", 2.5, 2.0, 1.0, 1.0, &[0x57]),
    k("E", "У", 3.5, 2.0, 1.0, 1.0, &[0x45]),
    k("R", "К", 4.5, 2.0, 1.0, 1.0, &[0x52]),
    k("T", "Е", 5.5, 2.0, 1.0, 1.0, &[0x54]),
    k("Y", "Н", 6.5, 2.0, 1.0, 1.0, &[0x59]),
    k("U", "Г", 7.5, 2.0, 1.0, 1.0, &[0x55]),
    k("I", "Ш", 8.5, 2.0, 1.0, 1.0, &[0x49]),
    k("O", "Щ", 9.5, 2.0, 1.0, 1.0, &[0x4F]),
    k("P", "З", 10.5, 2.0, 1.0, 1.0, &[0x50]),
    k("[", "Х", 11.5, 2.0, 1.0, 1.0, &[0xDB]),
    k("]", "Ъ", 12.5, 2.0, 1.0, 1.0, &[0xDD]),
    k("\\", "/", 13.5, 2.0, 1.5, 1.0, &[0xDC]),
    k("Del", "", NAV_X, 2.0, 1.0, 1.0, &[0x2E]),
    k("End", "", NAV_X + 1.0, 2.0, 1.0, 1.0, &[0x23]),
    k("PgDn", "", NAV_X + 2.0, 2.0, 1.0, 1.0, &[0x22]),
    k("7", "Home", NUM_X, 2.0, 1.0, 1.0, &[0x67]),
    k("8", "вверх", NUM_X + 1.0, 2.0, 1.0, 1.0, &[0x68]),
    k("9", "PgUp", NUM_X + 2.0, 2.0, 1.0, 1.0, &[0x69]),
    k("+", "", NUM_X + 3.0, 2.0, 1.0, 2.0, &[0x6B]),
    // Home row
    k("CapsLk", "", 0.0, 3.0, 1.75, 1.0, &[0x14]),
    k("A", "Ф", 1.75, 3.0, 1.0, 1.0, &[0x41]),
    k("S", "Ы", 2.75, 3.0, 1.0, 1.0, &[0x53]),
    k("D", "В", 3.75, 3.0, 1.0, 1.0, &[0x44]),
    k("F", "А", 4.75, 3.0, 1.0, 1.0, &[0x46]),
    k("G", "П", 5.75, 3.0, 1.0, 1.0, &[0x47]),
    k("H", "Р", 6.75, 3.0, 1.0, 1.0, &[0x48]),
    k("J", "О", 7.75, 3.0, 1.0, 1.0, &[0x4A]),
    k("K", "Л", 8.75, 3.0, 1.0, 1.0, &[0x4B]),
    k("L", "Д", 9.75, 3.0, 1.0, 1.0, &[0x4C]),
    k(";", "Ж", 10.75, 3.0, 1.0, 1.0, &[0xBA]),
    k("'", "Э", 11.75, 3.0, 1.0, 1.0, &[0xDE]),
    k("Enter", "", 12.75, 3.0, 2.25, 1.0, &[0x0D]),
    k("Up", "вверх", NAV_X + 1.0, 4.0, 1.0, 1.0, &[0x26]),
    k("4", "влево", NUM_X, 3.0, 1.0, 1.0, &[0x64]),
    k("5", "", NUM_X + 1.0, 3.0, 1.0, 1.0, &[0x65]),
    k("6", "вправо", NUM_X + 2.0, 3.0, 1.0, 1.0, &[0x66]),
    // Shift / ZXCV row
    k("Shift", "слева", 0.0, 4.0, 2.25, 1.0, &[0xA0]),
    k("Z", "Я", 2.25, 4.0, 1.0, 1.0, &[0x5A]),
    k("X", "Ч", 3.25, 4.0, 1.0, 1.0, &[0x58]),
    k("C", "С", 4.25, 4.0, 1.0, 1.0, &[0x43]),
    k("V", "М", 5.25, 4.0, 1.0, 1.0, &[0x56]),
    k("B", "И", 6.25, 4.0, 1.0, 1.0, &[0x42]),
    k("N", "Т", 7.25, 4.0, 1.0, 1.0, &[0x4E]),
    k("M", "Ь", 8.25, 4.0, 1.0, 1.0, &[0x4D]),
    k(",", "Б", 9.25, 4.0, 1.0, 1.0, &[0xBC]),
    k(".", "Ю", 10.25, 4.0, 1.0, 1.0, &[0xBE]),
    k("/", ".", 11.25, 4.0, 1.0, 1.0, &[0xBF]),
    k("Shift", "справа", 12.25, 4.0, 2.75, 1.0, &[0xA1]),
    k("1", "End", NUM_X, 4.0, 1.0, 1.0, &[0x61]),
    k("2", "вниз", NUM_X + 1.0, 4.0, 1.0, 1.0, &[0x62]),
    k("3", "PgDn", NUM_X + 2.0, 4.0, 1.0, 1.0, &[0x63]),
    k("Enter", "Num", NUM_X + 3.0, 4.0, 1.0, 2.0, &[0x0D]),
    // Bottom row
    k("Ctrl", "слева", 0.0, 5.0, 1.25, 1.0, &[0xA2]),
    k("Win", "слева", 1.25, 5.0, 1.25, 1.0, &[0x5B]),
    k("Alt", "слева", 2.5, 5.0, 1.25, 1.0, &[0xA4]),
    k("Space", "", 3.75, 5.0, 6.5, 1.0, &[0x20]),
    k("Alt", "справа", 10.25, 5.0, 1.25, 1.0, &[0xA5]),
    k("Fn", "ОС не видит", 11.5, 5.0, 1.0, 1.0, &[]),
    k("Menu", "", 12.5, 5.0, 1.25, 1.0, &[0x5D]),
    k("Ctrl", "справа", 13.75, 5.0, 1.25, 1.0, &[0xA3]),
    k("Left", "влево", NAV_X, 5.0, 1.0, 1.0, &[0x25]),
    k("Down", "вниз", NAV_X + 1.0, 5.0, 1.0, 1.0, &[0x28]),
    k("Right", "вправо", NAV_X + 2.0, 5.0, 1.0, 1.0, &[0x27]),
    k("0", "Ins", NUM_X, 5.0, 2.0, 1.0, &[0x60]),
    k(".", "Del", NUM_X + 2.0, 5.0, 1.0, 1.0, &[0x6E]),
];

pub fn key_is_down(vk: u16) -> bool {
    // High bit set means the key is currently down. VK codes fit in i32.
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// Poll all physical keys represented by the layout. `pressed` contains VKs
/// held now; `visited` accumulates every VK seen during this test session.
/// Returns true if either set changed.
pub fn poll(pressed: &mut HashSet<u16>, visited: &mut HashSet<u16>) -> bool {
    let mut changed = false;
    for cap in LAYOUT {
        for vk in cap.vkeys {
            let down = key_is_down(*vk);
            if down {
                changed |= pressed.insert(*vk);
                changed |= visited.insert(*vk);
            } else {
                changed |= pressed.remove(vk);
            }
        }
    }
    changed
}

pub fn unique_vkeys() -> HashSet<u16> {
    LAYOUT
        .iter()
        .flat_map(|cap| cap.vkeys.iter().copied())
        .collect()
}

pub fn visited_labels(visited: &HashSet<u16>) -> Vec<String> {
    let mut labels = Vec::new();
    for cap in LAYOUT {
        if cap.vkeys.iter().any(|vk| visited.contains(vk)) {
            let text = if cap.sub.is_empty() || cap.sub == "ОС не видит" {
                cap.label.to_string()
            } else if cap.label.chars().count() == 1 && cap.sub.chars().count() == 1 {
                format!("{} / {}", cap.label, cap.sub)
            } else {
                format!("{} ({})", cap.label, cap.sub)
            };
            if !labels.contains(&text) {
                labels.push(text);
            }
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_stays_inside_its_bounds() {
        for cap in LAYOUT {
            assert!(
                cap.x >= 0.0 && cap.y >= 0.0,
                "{} has negative origin",
                cap.label
            );
            assert!(
                cap.x + cap.w <= TOTAL_WIDTH_UNITS + 0.001,
                "{} overflows width",
                cap.label
            );
            assert!(
                cap.y + cap.h <= TOTAL_HEIGHT_UNITS + 0.001,
                "{} overflows height",
                cap.label
            );
        }
    }

    #[test]
    fn every_detectable_vkey_is_unique_to_one_key_except_enter() {
        let mut seen: Vec<u16> = Vec::new();
        for cap in LAYOUT {
            for vk in cap.vkeys {
                if seen.contains(vk) {
                    // Only the main Enter and numpad Enter may share a VK.
                    assert_eq!(*vk, 0x0D, "duplicate VK {vk:#X} on {}", cap.label);
                }
                seen.push(*vk);
            }
        }
        assert!(unique_vkeys().len() > 90);
        assert!(LAYOUT
            .iter()
            .any(|cap| cap.label == "Fn" && cap.vkeys.is_empty()));
    }
}
