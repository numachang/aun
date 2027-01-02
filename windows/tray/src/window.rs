//! 設定の窓。

use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR, Result, w};

use crate::edition::{Edition, Model};
use crate::frame::{self, Builder, Frame, Look, MARGIN, Screen};
use crate::words::Words;

const CLASS: PCWSTR = w!("aun-settings");

// 大きさは、表示倍率100%での画素。
const WIDTH: i32 = 480;
const SECTION_HEIGHT: i32 = 288;
/// 窓の部品の番号は、（版の番号＋1）×これ＋[`Action`]。これより小さい番号は、EscなどにWindowsが使う。
const IDS_PER_EDITION: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    ChooseModel = 1,
    RecordRetyping,
    ToggleRecording,
    OpenFolder,
    OpenWords,
    CheckUpdates,
    ToggleUpdates,
}

impl Action {
    const ALL: [Self; 7] = [
        Self::ChooseModel,
        Self::RecordRetyping,
        Self::ToggleRecording,
        Self::OpenFolder,
        Self::OpenWords,
        Self::CheckUpdates,
        Self::ToggleUpdates,
    ];

    fn id(self, index: usize) -> usize {
        (index + 1) * IDS_PER_EDITION + self as usize
    }

    fn of(id: usize) -> Option<(usize, Self)> {
        let action = Self::ALL
            .into_iter()
            .find(|&a| a as usize == id % IDS_PER_EDITION)?;
        Some(((id / IDS_PER_EDITION).checked_sub(1)?, action))
    }
}

struct Section {
    edition: Edition,
    updates: HWND,
    model: HWND,
    record: HWND,
    count: HWND,
    words: HWND,
}

pub struct Settings {
    frame: Frame,
    sections: Vec<Section>,
}

impl Settings {
    /// 前に開いた窓があれば、それを前に出す。
    pub fn open(editions: impl FnOnce() -> Vec<Edition>) -> Result<HWND> {
        if let Ok(open) = unsafe { FindWindowExW(None, None, CLASS, None) }
            && frame::belongs_to_this_process(open)
        {
            frame::bring_to_front(open);
            return Ok(open);
        }
        let window = Self::create(editions())?;
        frame::bring_to_front(window);
        Ok(window)
    }

    fn create(editions: Vec<Edition>) -> Result<HWND> {
        let size = SIZE {
            cx: WIDTH,
            cy: editions.len() as i32 * SECTION_HEIGHT,
        };
        frame::create(CLASS, "aunの設定", size, None, |mut builder| {
            let sections = editions.into_iter().enumerate();
            let sections = sections
                .map(|(index, edition)| builder.section(index, edition))
                .collect::<Result<Vec<_>>>()?;
            Ok(Self {
                frame: builder.finish(),
                sections,
            })
        })
    }

    fn open_folder(&self, edition: &Edition) -> Result<()> {
        // まだ何も覚えていないと、フォルダーがない。
        std::fs::create_dir_all(&edition.records)?;
        let folder = HSTRING::from(edition.records.as_path());
        let opened = unsafe {
            ShellExecuteW(
                Some(self.frame.window),
                w!("explore"),
                &folder,
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        // 32以下は、失敗を表す。
        if opened.0 as usize > 32 {
            Ok(())
        } else {
            Err(windows_core::Error::from_thread())
        }
    }
}

impl Screen for Settings {
    fn frame(&self) -> &Frame {
        &self.frame
    }

    fn act(&self, id: usize, event: u32) {
        let Some((index, action)) = Action::of(id) else {
            return;
        };
        let Some(section) = self.sections.get(index) else {
            return;
        };
        let edition = &section.edition;
        let result = match (action, event) {
            (Action::ChooseModel, CBN_SELCHANGE) => edition.set_model(section.chosen_model()),
            (Action::RecordRetyping, BN_CLICKED) => {
                edition.record_retyping(is_checked(section.record))
            }
            (Action::CheckUpdates, BN_CLICKED) => {
                edition.check_updates(is_checked(section.updates))
            }
            (Action::ToggleRecording | Action::ToggleUpdates, STN_CLICKED) => {
                let check = match action {
                    Action::ToggleUpdates => section.updates,
                    _ => section.record,
                };
                unsafe { SendMessageW(check, BM_CLICK, None, None) };
                Ok(())
            }
            (Action::OpenFolder, BN_CLICKED) => self.open_folder(edition),
            (Action::OpenWords, BN_CLICKED) => {
                Words::open(edition.clone(), self.frame.window).map(|_| ())
            }
            _ => return,
        };
        // 書けなかったときに、変わったように見せない。
        section.show();
        if let Err(error) = result {
            self.frame.tell(&error.message(), MB_ICONERROR);
        }
    }

    fn show(&self) {
        self.sections.iter().for_each(Section::show);
    }
}

impl Section {
    /// 今の設定を、窓に映す。
    fn show(&self) {
        let model = match self.edition.model() {
            Model::Standard => 0,
            Model::Light => 1,
        };
        let count = self.edition.words().map_or(0, |words| words.len());
        unsafe {
            SendMessageW(self.model, CB_SETCURSEL, Some(WPARAM(model)), None);
            let checks = [
                (self.updates, self.edition.checks_updates()),
                (self.record, self.edition.records_retyping()),
            ];
            for (check, on) in checks {
                let state = if on { BST_CHECKED } else { BST_UNCHECKED };
                SendMessageW(check, BM_SETCHECK, Some(WPARAM(state.0 as usize)), None);
            }
            let _ = SetWindowTextW(self.count, &count_text(count));
            let _ = EnableWindow(self.words, count > 0);
        }
    }

    fn chosen_model(&self) -> Model {
        match unsafe { SendMessageW(self.model, CB_GETCURSEL, None, None) } {
            LRESULT(1) => Model::Light,
            _ => Model::Standard,
        }
    }
}

fn is_checked(check: HWND) -> bool {
    let state = unsafe { SendMessageW(check, BM_GETCHECK, None, None) };
    state.0 == BST_CHECKED.0 as isize
}

fn count_text(count: usize) -> HSTRING {
    format!("直して覚えた語: {count}語").into()
}

impl Builder {
    fn section(&mut self, index: usize, edition: Edition) -> Result<Section> {
        let top = index as i32 * SECTION_HEIGHT;
        let right = WIDTH - MARGIN;
        let id = |action: Action| action.id(index);
        // 説明の文は、その部品より先に作る。読み上げが、直前の文を部品の名前にする。
        self.text(
            Look::Heading,
            edition.name,
            0,
            [MARGIN, top + 20, 200, top + 50],
        )?;
        let version = format!("バージョン {}", edition.version);
        self.text(
            Look::Faint,
            &version,
            0,
            [MARGIN, top + 50, right, top + 72],
        )?;
        let updates = self.check(
            "新しい版が出ていないか、1日に1回確かめる",
            [Action::CheckUpdates, Action::ToggleUpdates].map(id),
            [MARGIN, top + 78, right, top + 98],
        )?;
        // ここから下は、上の項目の分だけ下げる。
        let top = top + 32;
        self.text(
            Look::Text,
            "変換に使うAI",
            0,
            [MARGIN, top + 92, 160, top + 114],
        )?;
        let list = WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_VSCROLL | WS_TABSTOP;
        let place = [168, top + 88, right, top + 220];
        let model = self.control(
            Look::Combo,
            WC_COMBOBOXW,
            "",
            list,
            id(Action::ChooseModel),
            place,
        )?;
        for choice in ["標準（変換の正確さを優先）", "軽量（メモリと速さを優先）"]
        {
            let choice = HSTRING::from(choice);
            let text = Some(LPARAM(choice.as_ptr() as isize));
            unsafe { SendMessageW(model, CB_ADDSTRING, None, text) };
        }
        let record = self.check(
            "打ち直した入力を、このPCに記録する",
            [Action::RecordRetyping, Action::ToggleRecording].map(id),
            [MARGIN, top + 130, right, top + 150],
        )?;
        let note = "打ち間違いを調べるための記録で、外部には送りません。\n\
                    ターミナルなどで打ち直したパスワードも、残ることがあります。";
        let place = [MARGIN + 24, top + 154, right, top + 196];
        self.text(Look::Faint, note, 0, place)?;
        let place = [MARGIN, top + 214, 220, top + 236];
        let count = self.text(Look::Text, "", 0, place)?;
        let push = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let place = [228, top + 208, 336, top + 238];
        let words = self.control(
            Look::Control,
            WC_BUTTONW,
            "一覧を見る",
            push,
            id(Action::OpenWords),
            place,
        )?;
        let place = [344, top + 208, right, top + 238];
        self.control(
            Look::Control,
            WC_BUTTONW,
            "フォルダー",
            push,
            id(Action::OpenFolder),
            place,
        )?;
        let section = Section {
            edition,
            model,
            updates,
            record,
            count,
            words,
        };
        section.show();
        Ok(section)
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_ESCAPE};

    use super::*;
    use crate::edition::tests::Installed;
    use crate::frame::tests::{click, on_own_desktop};

    fn with_window(installed: &Installed, test: impl FnOnce(&Settings) + Send) {
        let editions = installed.editions();
        on_own_desktop(installed, move || unsafe {
            let window = Settings::create(editions).unwrap();
            let _ = ShowWindow(window, SW_SHOWNORMAL);
            test(&*(GetWindowLongPtrW(window, GWLP_USERDATA) as *const Settings));
            let _ = DestroyWindow(window);
        });
    }

    fn part(settings: &Settings, index: usize, action: Action) -> HWND {
        unsafe { GetDlgItem(Some(settings.frame.window), action.id(index) as i32).unwrap() }
    }

    #[test]
    fn each_part_changes_the_setting_of_its_own_edition() {
        let installed = Installed::new("window", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        rust.record_retyping(true).unwrap();
        with_window(&installed, |settings| {
            assert!(is_checked(settings.sections[0].record));
            assert!(!is_checked(settings.sections[1].record));
            assert!(is_checked(settings.sections[0].updates));
            click(settings.sections[0].updates);
            assert!(!rust.checks_updates() && blood.checks_updates());
            click(settings.sections[1].record);
            assert!(rust.records_retyping() && blood.records_retyping());
            // 隣の文字を押しても切り替わる。
            let label = part(settings, 0, Action::ToggleRecording);
            unsafe {
                let clicked = (STN_CLICKED as usize) << 16 | GetDlgCtrlID(label) as usize;
                let label = Some(LPARAM(label.0 as isize));
                SendMessageW(
                    settings.frame.window,
                    WM_COMMAND,
                    Some(WPARAM(clicked)),
                    label,
                );
            }
            assert!(!rust.records_retyping() && blood.records_retyping());

            let model = settings.sections[1].model;
            unsafe {
                SendMessageW(model, CB_SETCURSEL, Some(WPARAM(1)), None);
                let changed = (CBN_SELCHANGE as usize) << 16 | GetDlgCtrlID(model) as usize;
                let model = Some(LPARAM(model.0 as isize));
                SendMessageW(
                    settings.frame.window,
                    WM_COMMAND,
                    Some(WPARAM(changed)),
                    model,
                );
            }
            assert_eq!(
                (rust.model(), blood.model()),
                (Model::Standard, Model::Light)
            );
        });
    }

    #[test]
    fn escape_closes_the_window_and_changes_nothing() {
        let installed = Installed::new("escape", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        with_window(&installed, |settings| unsafe {
            let (window, record) = (settings.frame.window, settings.sections[0].record);
            // 保存していない見た目だけの変化を、Escで保存しない。
            SendMessageW(record, BM_SETCHECK, Some(WPARAM(1)), None);
            let escape = MSG {
                hwnd: record,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_ESCAPE.0.into()),
                ..Default::default()
            };
            assert!(IsDialogMessageW(window, &escape).as_bool());
            assert!(!IsWindow(Some(window)).as_bool());
        });
        assert!(!rust.records_retyping());
    }

    #[test]
    fn coming_back_to_the_window_shows_what_changed_elsewhere() {
        let installed = Installed::new("return", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        with_window(&installed, |settings| {
            let section = &settings.sections[0];
            let has_words = || unsafe { IsWindowEnabled(section.words).as_bool() };
            assert!(!has_words() && section.chosen_model() == Model::Standard);
            rust.set_model(Model::Light).unwrap();
            rust.write_lessons(&["講演", "公演", "講演"]);
            unsafe { SendMessageW(settings.frame.window, WM_ACTIVATE, Some(WPARAM(1)), None) };
            assert!(has_words() && section.chosen_model() == Model::Light);
            let mut text = [0; 64];
            let length = unsafe { GetWindowTextW(section.count, &mut text) } as usize;
            assert_eq!(text[..length], *count_text(2));
        });
    }
}
