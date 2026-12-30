//! Windowsのキーを、共通コアのキーに直す。

use aun::Key;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// `ToUnicodeEx`に、デッドキーなどのキーボードの状態を変えさせない。
const KEEP_KEYBOARD_STATE: u32 = 1 << 2;

#[derive(Clone, Copy, Default)]
struct Modifiers {
    shift: bool,
    /// Ctrl、Alt、Winのどれか。
    command: bool,
}

/// 半角/全角キー。押すたびに、2つのキーコードが入れ替わる。
pub fn is_toggle(key: VIRTUAL_KEY) -> bool {
    matches!(key, VK_KANJI | VK_DBE_SBCSCHAR | VK_DBE_DBCSCHAR)
}

/// 押されたキー。修飾キーだけなら`None`。
pub fn pressed(wparam: WPARAM, lparam: LPARAM) -> Option<Key> {
    let key = VIRTUAL_KEY(wparam.0 as u16);
    let mut state = [0; 256];
    // SAFETY: このスレッドのキーの状態を、配列に写すだけ。
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return Some(Key::Other);
    }
    let held = |key: VIRTUAL_KEY| state[key.0 as usize] & 0x80 != 0;
    let modifiers = Modifiers {
        shift: held(VK_SHIFT),
        command: [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(held),
    };
    let scan_code = (lparam.0 >> 16) as u32 & 0xff;
    translate(key, modifiers, character(key, scan_code, &state))
}

fn character(key: VIRTUAL_KEY, scan_code: u32, state: &[u8; 256]) -> Option<char> {
    let mut buffer = [0; 8];
    // SAFETY: 配列の長さは、スライスが渡す。
    let length = unsafe {
        ToUnicodeEx(
            key.0.into(),
            scan_code,
            state,
            &mut buffer,
            KEEP_KEYBOARD_STATE,
            Some(GetKeyboardLayout(0)),
        )
    };
    let units = &buffer[..usize::try_from(length).ok()?];
    let mut characters = char::decode_utf16(units.iter().copied());
    match (characters.next(), characters.next()) {
        (Some(Ok(character)), None) => Some(character),
        _ => None,
    }
}

fn translate(key: VIRTUAL_KEY, modifiers: Modifiers, character: Option<char>) -> Option<Key> {
    if is_modifier(key) {
        return None;
    }
    if modifiers.command {
        return Some(Key::Other);
    }
    Some(match (key, modifiers.shift) {
        (VK_SPACE, false) => Key::Space,
        (VK_SPACE, true) => Key::ShiftSpace,
        (VK_LEFT, false) => Key::Left,
        (VK_LEFT, true) => Key::ShiftLeft,
        (VK_RIGHT, false) => Key::Right,
        (VK_RIGHT, true) => Key::ShiftRight,
        (VK_UP, _) => Key::Up,
        (VK_DOWN, _) => Key::Down,
        (VK_RETURN, _) => Key::Enter,
        (VK_ESCAPE, _) => Key::Escape,
        (VK_BACK, _) => Key::Backspace,
        (VK_DELETE, _) => Key::Delete,
        (VK_F6, _) => Key::ToKana,
        (VK_F10, _) => Key::ToLetters,
        _ => match character {
            Some(character) if !character.is_control() => Key::Char(character),
            _ => Key::Other,
        },
    })
}

fn is_modifier(key: VIRTUAL_KEY) -> bool {
    matches!(
        key,
        VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
            | VK_CAPITAL
            | VK_NUMLOCK
            | VK_SCROLL
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers {
        shift: false,
        command: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        command: false,
    };
    const COMMAND: Modifiers = Modifiers {
        shift: false,
        command: true,
    };

    #[test]
    fn keys_become_the_keys_of_the_core() {
        let table = [
            (VK_A, NONE, Some('a'), Some(Key::Char('a'))),
            (VK_A, SHIFT, Some('A'), Some(Key::Char('A'))),
            (VK_OEM_PERIOD, NONE, Some('.'), Some(Key::Char('.'))),
            (VK_NUMPAD7, NONE, Some('7'), Some(Key::Char('7'))),
            (VK_SPACE, NONE, Some(' '), Some(Key::Space)),
            (VK_SPACE, SHIFT, Some(' '), Some(Key::ShiftSpace)),
            (VK_RETURN, NONE, Some('\r'), Some(Key::Enter)),
            (VK_ESCAPE, NONE, Some('\x1b'), Some(Key::Escape)),
            (VK_BACK, NONE, Some('\x08'), Some(Key::Backspace)),
            (VK_DELETE, NONE, None, Some(Key::Delete)),
            (VK_LEFT, NONE, None, Some(Key::Left)),
            (VK_LEFT, SHIFT, None, Some(Key::ShiftLeft)),
            (VK_RIGHT, NONE, None, Some(Key::Right)),
            (VK_RIGHT, SHIFT, None, Some(Key::ShiftRight)),
            (VK_UP, NONE, None, Some(Key::Up)),
            (VK_DOWN, NONE, None, Some(Key::Down)),
            (VK_F6, NONE, None, Some(Key::ToKana)),
            (VK_F10, NONE, None, Some(Key::ToLetters)),
            (VK_F5, NONE, None, Some(Key::Other)),
            (VK_TAB, NONE, Some('\t'), Some(Key::Other)),
            (VK_HOME, NONE, None, Some(Key::Other)),
            (VK_S, COMMAND, Some('\x13'), Some(Key::Other)),
            (VK_S, COMMAND, Some('s'), Some(Key::Other)),
            (VK_SPACE, COMMAND, Some(' '), Some(Key::Other)),
            (VK_RETURN, COMMAND, Some('\n'), Some(Key::Other)),
        ];
        for (key, modifiers, character, expected) in table {
            assert_eq!(
                translate(key, modifiers, character),
                expected,
                "{key:?} {character:?}"
            );
        }
    }

    #[test]
    fn a_modifier_key_alone_is_not_a_key() {
        for key in [
            VK_SHIFT, VK_LSHIFT, VK_CONTROL, VK_RMENU, VK_LWIN, VK_CAPITAL,
        ] {
            for modifiers in [NONE, SHIFT, COMMAND] {
                assert_eq!(translate(key, modifiers, None), None, "{key:?}");
            }
        }
    }

    #[test]
    fn both_codes_of_the_hankaku_key_toggle() {
        for (key, expected) in [
            (VK_DBE_SBCSCHAR, true),
            (VK_DBE_DBCSCHAR, true),
            (VK_KANJI, true),
            (VK_CONVERT, false),
            (VK_A, false),
        ] {
            assert_eq!(is_toggle(key), expected, "{key:?}");
        }
    }
}
