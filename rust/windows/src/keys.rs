use aun::{Form, Key};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// `ToUnicodeEx`に、デッドキーなどのキーボードの状態を変えさせない。
const KEEP_KEYBOARD_STATE: u32 = 1 << 2;

#[derive(Clone, Copy, Default)]
struct Modifiers {
    shift: bool,
    command: bool,
}

impl Modifiers {
    fn held(state: &[u8; 256]) -> Self {
        let held = |key: VIRTUAL_KEY| state[key.0 as usize] & 0x80 != 0;
        Self {
            shift: held(VK_SHIFT),
            command: [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
                .into_iter()
                .any(held),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

pub fn switch(wparam: WPARAM) -> Option<Switch> {
    let modifiers = keyboard_state().map(|state| Modifiers::held(&state));
    switch_of(VIRTUAL_KEY(wparam.0 as u16), modifiers.unwrap_or_default())
}

fn switch_of(key: VIRTUAL_KEY, modifiers: Modifiers) -> Option<Switch> {
    // 変換と無変換は、ほかのキーと組み合わせて、アプリのショートカットに使われる。
    let is_alone = !modifiers.shift && !modifiers.command;
    match key {
        // 半角/全角キー。押すたびに、2つのキーコードが入れ替わる。
        VK_KANJI | VK_DBE_SBCSCHAR | VK_DBE_DBCSCHAR => Some(Switch::Toggle),
        VK_CONVERT if is_alone => Some(Switch::On),
        VK_NONCONVERT if is_alone => Some(Switch::Off),
        _ => None,
    }
}

fn keyboard_state() -> Option<[u8; 256]> {
    let mut state = [0; 256];
    // SAFETY: このスレッドのキーの状態を、配列に写すだけ。
    unsafe { GetKeyboardState(&mut state) }.ok()?;
    Some(state)
}

pub fn pressed(wparam: WPARAM, lparam: LPARAM) -> Option<Key> {
    let key = VIRTUAL_KEY(wparam.0 as u16);
    let Some(state) = keyboard_state() else {
        return Some(Key::Other);
    };
    let modifiers = Modifiers::held(&state);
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
        (VK_TAB, false) => Key::Tab,
        (VK_ESCAPE, _) => Key::Escape,
        (VK_BACK, _) => Key::Backspace,
        (VK_DELETE, _) => Key::Delete,
        (VK_F6, _) => Key::To(Form::Hiragana),
        (VK_F7, _) => Key::To(Form::Katakana),
        (VK_F8, _) => Key::To(Form::HalfKatakana),
        (VK_F9, _) => Key::To(Form::WideLetters),
        (VK_F10, _) => Key::To(Form::Letters),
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
            (VK_F6, NONE, None, Some(Key::To(Form::Hiragana))),
            (VK_F7, NONE, None, Some(Key::To(Form::Katakana))),
            (VK_F8, NONE, None, Some(Key::To(Form::HalfKatakana))),
            (VK_F9, NONE, None, Some(Key::To(Form::WideLetters))),
            (VK_F10, NONE, None, Some(Key::To(Form::Letters))),
            (VK_F5, NONE, None, Some(Key::Other)),
            (VK_TAB, NONE, Some('\t'), Some(Key::Tab)),
            (VK_TAB, SHIFT, Some('\t'), Some(Key::Other)),
            (VK_TAB, COMMAND, None, Some(Key::Other)),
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
    fn some_keys_turn_aun_on_and_off() {
        for (key, modifiers, expected) in [
            (VK_DBE_SBCSCHAR, NONE, Some(Switch::Toggle)),
            (VK_DBE_DBCSCHAR, NONE, Some(Switch::Toggle)),
            (VK_KANJI, COMMAND, Some(Switch::Toggle)),
            (VK_CONVERT, NONE, Some(Switch::On)),
            (VK_CONVERT, SHIFT, None),
            (VK_NONCONVERT, NONE, Some(Switch::Off)),
            (VK_NONCONVERT, COMMAND, None),
            (VK_A, NONE, None),
        ] {
            assert_eq!(switch_of(key, modifiers), expected, "{key:?}");
        }
    }
}
