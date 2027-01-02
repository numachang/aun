//! 覚えた語の一覧。選んだ語を、記録から消す。

use std::cell::RefCell;
use std::io;

use aun_windows::lessons::Word;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR, Result, w};

use crate::edition::Edition;
use crate::frame::{self, Builder, Frame, Look, MARGIN, Screen};

const CLASS: PCWSTR = w!("aun-words");
const SIZE: SIZE = SIZE { cx: 420, cy: 480 };

const LIST: usize = 16;
const FORGET: usize = 17;
const FORGET_ALL: usize = 18;

pub struct Words {
    frame: Frame,
    edition: Edition,
    list: HWND,
    forget: HWND,
    forget_all: HWND,
    shown: RefCell<Vec<Word>>,
}

impl Words {
    /// 閉じるまで、`owner`は操作できない。
    pub fn open(edition: Edition, owner: HWND) -> Result<HWND> {
        let title = format!("{}が覚えた語", edition.name);
        let window = frame::create(CLASS, &title, SIZE, Some(owner), |builder| {
            Self::build(edition, builder)
        })?;
        frame::bring_to_front(window);
        Ok(window)
    }

    fn build(edition: Edition, mut builder: Builder) -> Result<Self> {
        let (right, bottom) = (SIZE.cx - MARGIN, SIZE.cy - MARGIN);
        let note = "新しく覚えたものから並んでいます。";
        builder.text(Look::Text, note, 0, [MARGIN, 20, right, 42])?;
        let style = LBS_NOTIFY | LBS_EXTENDEDSEL | LBS_NOINTEGRALHEIGHT;
        let style = WINDOW_STYLE(style as u32) | WS_VSCROLL | WS_BORDER | WS_TABSTOP;
        let place = [MARGIN, 50, right, bottom - 46];
        let list = builder.control(Look::Control, WC_LISTBOXW, "", style, LIST, place)?;
        let style = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let mut button = |text, id, left, width| {
            let place = [left, bottom - 30, left + width, bottom];
            builder.control(Look::Control, WC_BUTTONW, text, style, id, place)
        };
        let forget = button("選んだ語を消す", FORGET, MARGIN, 140)?;
        let forget_all = button("すべて消す", FORGET_ALL, right - 110, 110)?;
        let words = Self {
            frame: builder.finish(),
            edition,
            list,
            forget,
            forget_all,
            shown: RefCell::default(),
        };
        words.show();
        Ok(words)
    }

    fn selected(&self) -> Vec<Word> {
        let shown = self.shown.borrow();
        let is_selected = |at: usize| {
            let state = unsafe { SendMessageW(self.list, LB_GETSEL, Some(WPARAM(at)), None) };
            state.0 > 0
        };
        let words = shown.iter().enumerate();
        let words = words.filter(|&(at, _)| is_selected(at));
        words.map(|(_, word)| word.clone()).collect()
    }

    fn confirms_forgetting_all(&self) -> bool {
        let name = self.edition.name;
        let question = format!("{name}が覚えた語を、すべて消しますか？\n消すと、元に戻せません。");
        let style = MB_ICONWARNING | MB_OKCANCEL | MB_DEFBUTTON2;
        self.frame.tell(&question, style) == IDOK
    }

    fn fill(&self, words: Vec<Word>) {
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(0)), None);
            SendMessageW(self.list, LB_RESETCONTENT, None, None);
            for Word { reading, surface } in &words {
                let line = HSTRING::from(format!("{surface}（{reading}）"));
                let line = Some(LPARAM(line.as_ptr() as isize));
                SendMessageW(self.list, LB_ADDSTRING, None, line);
            }
            SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(1)), None);
        }
        self.shown.replace(words);
    }

    fn enable_buttons(&self) {
        let has_selected = !self.selected().is_empty();
        let has_words = !self.shown.borrow().is_empty();
        unsafe {
            let focused = GetFocus();
            let _ = EnableWindow(self.forget, has_selected);
            let _ = EnableWindow(self.forget_all, has_words);
            // 押したボタンが無効になると、キーがどこにも届かなくなる。
            if (focused == self.forget && !has_selected)
                || (focused == self.forget_all && !has_words)
            {
                let _ = SetFocus(Some(self.list));
            }
        }
    }
}

impl Screen for Words {
    fn frame(&self) -> &Frame {
        &self.frame
    }

    fn act(&self, id: usize, event: u32) {
        let result: io::Result<()> = match (id, event) {
            (LIST, LBN_SELCHANGE) => Ok(()),
            (FORGET, BN_CLICKED) => self.edition.forget(&self.selected()),
            (FORGET_ALL, BN_CLICKED) if self.confirms_forgetting_all() => self.edition.forget_all(),
            _ => return,
        };
        self.show();
        if let Err(error) = result {
            self.frame.tell(&error.to_string(), MB_ICONERROR);
        }
    }

    fn show(&self) {
        // 読めないときは、前の一覧を残す。
        if let Ok(words) = self.edition.words()
            && words != *self.shown.borrow()
        {
            self.fill(words);
        }
        self.enable_buttons();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

    use super::*;
    use crate::edition::tests::{Installed, lesson};
    use crate::frame::tests::{click, on_own_desktop};

    #[test]
    fn selected_words_are_erased_and_the_rest_stay() {
        let installed = Installed::new("words", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        for edition in [&rust, &blood] {
            edition.write_lessons(&["講演", "公演", "後援"]);
        }
        on_own_desktop(&installed, || {
            let owner = crate::window::Settings::open(|| installed.editions()).unwrap();
            let window = Words::open(rust.clone(), owner).unwrap();
            let part = |id: usize| unsafe { GetDlgItem(Some(window), id as i32).unwrap() };
            let (list, forget, all) = (part(LIST), part(FORGET), part(FORGET_ALL));
            let is_enabled = |part| unsafe { IsWindowEnabled(part).as_bool() };
            let count = || unsafe { SendMessageW(list, LB_GETCOUNT, None, None).0 };
            assert!(!is_enabled(owner) && !is_enabled(forget) && is_enabled(all));
            unsafe {
                let mut text = [0; 64];
                let line = Some(LPARAM(text.as_mut_ptr() as isize));
                let length = SendMessageW(list, LB_GETTEXT, Some(WPARAM(0)), line).0 as usize;
                assert_eq!(text[..length], *HSTRING::from("後援（こうえん）"));
                for at in [0, 2] {
                    SendMessageW(list, LB_SETSEL, Some(WPARAM(1)), Some(LPARAM(at)));
                }
                let changed = (LBN_SELCHANGE as usize) << 16 | LIST;
                let from = Some(LPARAM(list.0 as isize));
                SendMessageW(window, WM_COMMAND, Some(WPARAM(changed)), from);
            }
            assert!(is_enabled(forget));
            click(forget);
            assert!(count() == 1 && !is_enabled(forget));
            // 開いている間に、ほかのアプリで覚えた語も出る。
            let records = rust.records.join("learned.jsonl");
            let grown = fs::read_to_string(&records).unwrap() + &lesson("高遠");
            fs::write(&records, grown).unwrap();
            unsafe {
                SendMessageW(window, WM_ACTIVATE, Some(WPARAM(1)), None);
                assert_eq!(count(), 2);
                SendMessageW(window, WM_CLOSE, None, None);
                assert!(!IsWindow(Some(window)).as_bool() && is_enabled(owner));
                let _ = DestroyWindow(owner);
            }
        });
        let surfaces = |edition: &Edition| -> Vec<_> {
            let words = edition.words().unwrap().into_iter();
            words.map(|word| word.surface).collect()
        };
        assert_eq!(surfaces(&rust), ["高遠", "公演"]);
        assert_eq!(surfaces(&blood), ["後援", "公演", "講演"]);
    }

    #[test]
    fn the_window_can_close_while_it_asks_a_question() {
        let installed = Installed::new("closing", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        rust.write_lessons(&["講演"]);
        on_own_desktop(&installed, || unsafe {
            let owner = crate::window::Settings::open(|| installed.editions()).unwrap();
            let window = Words::open(rust.clone(), owner).unwrap();
            // 確認の窓が開いてから届く。
            PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            click(GetDlgItem(Some(window), FORGET_ALL as i32).unwrap());
            assert!(!IsWindow(Some(window)).as_bool());
            let _ = DestroyWindow(owner);
        });
        assert_eq!(rust.words().unwrap().len(), 1);
    }
}
