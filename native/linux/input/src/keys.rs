//! Key translation from the wire format to Linux. The wire carries macOS
//! virtual keycodes (`kVK_*`, US ANSI positions); uinput takes evdev `KEY_*`
//! codes, which are also physical positions: the desktop applies its layout.

/// macOS virtual keycode → evdev key code, by physical position.
const MAC_TO_KEY: &[(u16, u16)] = &[
    (0, 30),    // A
    (1, 31),    // S
    (2, 32),    // D
    (3, 33),    // F
    (4, 35),    // H
    (5, 34),    // G
    (6, 44),    // Z
    (7, 45),    // X
    (8, 46),    // C
    (9, 47),    // V
    (10, 86),   // ISO section, the key beside left Shift (KEY_102ND)
    (11, 48),   // B
    (12, 16),   // Q
    (13, 17),   // W
    (14, 18),   // E
    (15, 19),   // R
    (16, 21),   // Y
    (17, 20),   // T
    (18, 2),    // 1
    (19, 3),    // 2
    (20, 4),    // 3
    (21, 5),    // 4
    (22, 7),    // 6
    (23, 6),    // 5
    (24, 13),   // =
    (25, 10),   // 9
    (26, 8),    // 7
    (27, 12),   // -
    (28, 9),    // 8
    (29, 11),   // 0
    (30, 27),   // ]
    (31, 24),   // O
    (32, 22),   // U
    (33, 26),   // [
    (34, 23),   // I
    (35, 25),   // P
    (36, 28),   // Return
    (37, 38),   // L
    (38, 36),   // J
    (39, 40),   // '
    (40, 37),   // K
    (41, 39),   // ;
    (42, 43),   // \
    (43, 51),   // ,
    (44, 53),   // /
    (45, 49),   // N
    (46, 50),   // M
    (47, 52),   // .
    (48, 15),   // Tab
    (49, 57),   // Space
    (50, 41),   // `
    (51, 14),   // Delete (Backspace)
    (53, 1),    // Escape
    (64, 187),  // F17
    (65, 83),   // Keypad .
    (67, 55),   // Keypad *
    (69, 78),   // Keypad +
    (71, 69),   // Keypad Clear (Num Lock)
    (72, 115),  // Volume up
    (73, 114),  // Volume down
    (74, 113),  // Mute
    (75, 98),   // Keypad /
    (76, 96),   // Keypad Enter
    (78, 74),   // Keypad -
    (79, 188),  // F18
    (80, 189),  // F19
    (81, 117),  // Keypad =
    (82, 82),   // Keypad 0
    (83, 79),   // Keypad 1
    (84, 80),   // Keypad 2
    (85, 81),   // Keypad 3
    (86, 75),   // Keypad 4
    (87, 76),   // Keypad 5
    (88, 77),   // Keypad 6
    (89, 71),   // Keypad 7
    (90, 190),  // F20
    (91, 72),   // Keypad 8
    (92, 73),   // Keypad 9
    (93, 124),  // JIS Yen (KEY_YEN)
    (94, 89),   // JIS underscore (KEY_RO)
    (95, 121),  // JIS keypad comma (KEY_KPCOMMA)
    (96, 63),   // F5
    (97, 64),   // F6
    (98, 65),   // F7
    (99, 61),   // F3
    (100, 66),  // F8
    (101, 67),  // F9
    (102, 94),  // JIS Eisu (KEY_MUHENKAN)
    (103, 87),  // F11
    (104, 93),  // JIS Kana (KEY_KATAKANAHIRAGANA)
    (105, 183), // F13
    (106, 186), // F16
    (107, 184), // F14
    (109, 68),  // F10
    (110, 127), // Context menu
    (111, 88),  // F12
    (113, 185), // F15
    (114, 110), // Help (Insert)
    (115, 102), // Home
    (116, 104), // Page up
    (117, 111), // Forward delete
    (118, 62),  // F4
    (119, 107), // End
    (120, 60),  // F2
    (121, 109), // Page down
    (122, 59),  // F1
    (123, 105), // Left
    (124, 106), // Right
    (125, 108), // Down
    (126, 103), // Up
];

/// Modifier mask bits on the wire, left and right keys.
const SHIFT: u8 = 1;
const CONTROL: u8 = 2;
const OPTION: u8 = 4;
const COMMAND: u8 = 8;
const RIGHT: u8 = 0x10;

/// Key codes for each modifier: (bit, left, right). Option is Alt and Command
/// is Meta, matching their keyboard positions.
const MODIFIERS: [(u8, u16, u16); 4] = [
    (SHIFT, 42, 54),
    (CONTROL, 29, 97),
    (OPTION, 56, 100),
    (COMMAND, 125, 126),
];

pub fn mac_to_key(code: u16) -> Option<u16> {
    MAC_TO_KEY
        .iter()
        .find(|&&(mac, _)| mac == code)
        .map(|&(_, key)| key)
}

/// Keys to hold for a wire modifier mask: the right-hand key when the
/// modifier's right bit is set, otherwise the left one.
pub fn modifier_keys(mask: u8) -> Vec<u16> {
    MODIFIERS
        .iter()
        .enumerate()
        .filter(|(_, (bit, _, _))| mask & bit != 0)
        .map(|(index, &(_, left, right))| {
            if mask & (RIGHT << index) != 0 {
                right
            } else {
                left
            }
        })
        .collect()
}

/// Every key the keyboard device has to declare.
pub fn all() -> impl Iterator<Item = u16> {
    MAC_TO_KEY
        .iter()
        .map(|&(_, key)| key)
        .chain(MODIFIERS.iter().flat_map(|&(_, left, right)| [left, right]))
}

/// The Windows table, which the tests hold this one against.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../windows/shared/keys.rs"]
mod windows;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The kernel's own numbering of set-1 scancodes. The basic block keeps
    /// its scancodes; the extended and Japanese keys were numbered separately.
    fn scan_to_key(scan: u16) -> u16 {
        match scan {
            0x01..=0x53 | 0x56..=0x58 => scan,
            0x59 => 117,                            // KEY_KPEQUAL
            0x64..=0x6B => scan - 0x64 + 183,       // KEY_F13 to KEY_F20
            0x70 => 93,                             // KEY_KATAKANAHIRAGANA
            0x73 => 89,                             // KEY_RO
            0x7B => 94,                             // KEY_MUHENKAN
            0x7D => 124,                            // KEY_YEN
            0x7E => 121,                            // KEY_KPCOMMA
            0xE01C => 96,                           // KEY_KPENTER
            0xE01D => 97,                           // KEY_RIGHTCTRL
            0xE020 => 113,                          // KEY_MUTE
            0xE02E => 114,                          // KEY_VOLUMEDOWN
            0xE030 => 115,                          // KEY_VOLUMEUP
            0xE035 => 98,                           // KEY_KPSLASH
            0xE038 => 100,                          // KEY_RIGHTALT
            0xE047..=0xE049 => scan - 0xE047 + 102, // KEY_HOME, KEY_UP, KEY_PAGEUP
            0xE04B => 105,                          // KEY_LEFT
            0xE04D => 106,                          // KEY_RIGHT
            0xE04F..=0xE053 => scan - 0xE04F + 107, // KEY_END to KEY_DELETE
            0xE05B..=0xE05D => scan - 0xE05B + 125, // KEY_LEFTMETA to KEY_COMPOSE
            _ => panic!("no key for scancode {scan:#x}"),
        }
    }

    #[test]
    fn every_key_windows_knows_is_at_the_same_position() {
        for code in 0..128 {
            assert_eq!(
                mac_to_key(code),
                windows::mac_to_scan(code).map(scan_to_key),
                "macOS key {code}"
            );
        }
        for mask in 0..=u8::MAX {
            let scans = windows::modifier_keys(mask);
            let keys: Vec<u16> = scans.into_iter().map(scan_to_key).collect();
            assert_eq!(modifier_keys(mask), keys, "mask {mask:#x}");
        }
    }

    #[test]
    fn keys_are_distinct_and_fit_an_x11_keycode() {
        let keys: BTreeSet<u16> = all().collect();
        assert_eq!(keys.len(), MAC_TO_KEY.len() + 2 * MODIFIERS.len());
        // X11 adds 8 to a key code and stops at 255, so Xwayland loses others.
        assert!(keys.iter().all(|&key| key > 0 && key + 8 <= 255));
    }

    #[test]
    fn regional_keys_keep_their_positions() {
        assert_eq!(mac_to_key(10), Some(86)); // KEY_102ND
        assert_eq!(mac_to_key(50), Some(41)); // KEY_GRAVE
        assert_eq!(mac_to_key(52), None);
        assert_eq!(mac_to_key(56), None);
    }
}
