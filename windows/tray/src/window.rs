//! 設定の窓。

use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR, Result, w};

use aun_windows::retyping::Record;

use crate::edition::{Edition, Model};
use crate::frame::{self, Builder, Frame, Look, MARGIN, Screen};
use crate::words::Words;

const CLASS: PCWSTR = w!("aun-settings");

// 大きさは、表示倍率100%での画素。
const WIDTH: i32 = 480;
const SECTION_HEIGHT: i32 = 316;
/// 窓の部品の番号は、（版の番号＋1）×これ＋[`Action`]。これより小さい番号は、EscなどにWindowsが使う。
const IDS_PER_EDITION: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    ChooseModel = 1,
    ChooseRecord,
    ForgetStrokes,
    OpenFolder,
    OpenWords,
    CheckUpdates,
    ToggleUpdates,
}

impl Action {
    const ALL: [Self; 7] = [
        Self::ChooseModel,
        Self::ChooseRecord,
        Self::ForgetStrokes,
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
    forget: HWND,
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

    fn confirms_forgetting_strokes(&self, edition: &Edition) -> bool {
        let name = edition.name;
        let question = format!(
            "{name}の打鍵の記録を、消しますか？\n覚えた語は残ります。消すと、元に戻せません。"
        );
        let style = MB_ICONWARNING | MB_OKCANCEL | MB_DEFBUTTON2;
        self.frame.tell(&question, style) == IDOK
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
            (Action::ChooseRecord, CBN_SELCHANGE) => edition.set_record(section.chosen_record()),
            (Action::ForgetStrokes, BN_CLICKED) if self.confirms_forgetting_strokes(edition) => {
                edition.forget_strokes().map_err(Into::into)
            }
            (Action::CheckUpdates, BN_CLICKED) => {
                edition.check_updates(is_checked(section.updates))
            }
            (Action::ToggleUpdates, STN_CLICKED) => {
                unsafe { SendMessageW(section.updates, BM_CLICK, None, None) };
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
        let record = Record::CHOICES
            .iter()
            .position(|&it| it == self.edition.record());
        let has_strokes = self.edition.has_strokes();
        let count = self.edition.words().map_or(0, |words| words.len());
        unsafe {
            SendMessageW(self.model, CB_SETCURSEL, Some(WPARAM(model)), None);
            SendMessageW(self.record, CB_SETCURSEL, record.map(WPARAM), None);
            let state = if self.edition.checks_updates() {
                BST_CHECKED
            } else {
                BST_UNCHECKED
            };
            SendMessageW(
                self.updates,
                BM_SETCHECK,
                Some(WPARAM(state.0 as usize)),
                None,
            );
            // 押したボタンが無効になると、キーがどこにも届かなくなる。
            if !has_strokes && GetFocus() == self.forget {
                let _ = SetFocus(Some(self.record));
            }
            let _ = EnableWindow(self.forget, has_strokes);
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

    fn chosen_record(&self) -> Record {
        let at = unsafe { SendMessageW(self.record, CB_GETCURSEL, None, None) };
        let choice = usize::try_from(at.0)
            .ok()
            .and_then(|at| Record::CHOICES.get(at));
        choice.copied().unwrap_or_default()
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
        let place = [168, top + 88, right, top + 220];
        let choices = ["標準（変換の正確さを優先）", "軽量（メモリと速さを優先）"];
        let model = self.list(id(Action::ChooseModel), place, choices)?;
        self.text(
            Look::Text,
            "打鍵の記録",
            0,
            [MARGIN, top + 130, 160, top + 152],
        )?;
        let place = [168, top + 126, right, top + 260];
        let choices = Record::CHOICES.map(|record| match record {
            Record::Off => "残さない",
            Record::Retyping => "打ち直しだけ",
            Record::All => "全部（パスワードに注意）",
        });
        let record = self.list(id(Action::ChooseRecord), place, choices)?;
        let note = "打ち間違いを調べるための記録で、外部には送りません。\n\
                    ターミナルなどで打ったパスワードも、残ることがあります。";
        let place = [MARGIN, top + 160, right, top + 202];
        self.text(Look::Faint, note, 0, place)?;
        // 右に消すボタンを置くので、この行だけ短くする。
        let note = "「全部」では、打ち直していなくても残ります。";
        let place = [MARGIN, top + 206, 340, top + 228];
        self.text(Look::Faint, note, 0, place)?;
        let push = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let place = [344, top + 202, right, top + 232];
        let forget = self.control(
            Look::Control,
            WC_BUTTONW,
            "記録を消す",
            push,
            id(Action::ForgetStrokes),
            place,
        )?;
        let place = [MARGIN, top + 248, 220, top + 270];
        let count = self.text(Look::Text, "", 0, place)?;
        let place = [228, top + 242, 336, top + 272];
        let words = self.control(
            Look::Control,
            WC_BUTTONW,
            "一覧を見る",
            push,
            id(Action::OpenWords),
            place,
        )?;
        let place = [344, top + 242, right, top + 272];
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
            forget,
            count,
            words,
        };
        section.show();
        Ok(section)
    }

    fn list<const N: usize>(
        &mut self,
        id: usize,
        place: [i32; 4],
        choices: [&str; N],
    ) -> Result<HWND> {
        let style = WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_VSCROLL | WS_TABSTOP;
        let list = self.control(Look::Combo, WC_COMBOBOXW, "", style, id, place)?;
        for choice in choices {
            let choice = HSTRING::from(choice);
            let text = Some(LPARAM(choice.as_ptr() as isize));
            unsafe { SendMessageW(list, CB_ADDSTRING, None, text) };
        }
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI32, Ordering};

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

    fn notify(settings: &Settings, part: HWND, event: u32) {
        unsafe {
            let sent = (event as usize) << 16 | GetDlgCtrlID(part) as usize;
            let part = Some(LPARAM(part.0 as isize));
            SendMessageW(settings.frame.window, WM_COMMAND, Some(WPARAM(sent)), part);
        }
    }

    fn choose(settings: &Settings, list: HWND, at: usize) {
        unsafe { SendMessageW(list, CB_SETCURSEL, Some(WPARAM(at)), None) };
        notify(settings, list, CBN_SELCHANGE);
    }

    /// 確認の窓が開いたら、`ANSWER`を押す。
    static ANSWER: AtomicI32 = AtomicI32::new(0);

    unsafe extern "system" fn answer(_: HWND, _: u32, timer: usize, _: u32) {
        unsafe {
            if let Ok(question) = FindWindowW(w!("#32770"), w!("aunの設定")) {
                let _ = KillTimer(None, timer);
                let answer = WPARAM(ANSWER.load(Ordering::Relaxed) as usize);
                let _ = PostMessageW(Some(question), WM_COMMAND, answer, LPARAM(0));
            }
        }
    }

    #[test]
    fn the_strokes_are_erased_only_after_confirming() {
        let installed = Installed::new("strokes", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        for edition in [&rust, &blood] {
            edition.write_lessons(&["講演"]);
            std::fs::write(edition.records.join("retyped.jsonl"), "{}\n").unwrap();
        }
        with_window(&installed, |settings| {
            let forget = settings.sections[0].forget;
            let press = |choice: MESSAGEBOX_RESULT| unsafe {
                ANSWER.store(choice.0, Ordering::Relaxed);
                SetTimer(None, 0, 10, Some(answer));
                click(forget);
            };
            press(IDCANCEL);
            assert!(rust.has_strokes() && unsafe { IsWindowEnabled(forget).as_bool() });
            press(IDOK);
            assert!(!rust.has_strokes() && !unsafe { IsWindowEnabled(forget).as_bool() });
        });
        assert!(blood.has_strokes());
        assert_eq!(rust.words().unwrap().len(), 1);
    }

    #[test]
    fn each_part_changes_the_setting_of_its_own_edition() {
        let installed = Installed::new("window", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        rust.set_record(Record::Retyping).unwrap();
        with_window(&installed, |settings| {
            let [first, second] = [0, 1].map(|at| settings.sections[at].chosen_record());
            assert_eq!((first, second), (Record::Retyping, Record::Off));
            assert!(is_checked(settings.sections[0].updates));
            click(settings.sections[0].updates);
            assert!(!rust.checks_updates() && blood.checks_updates());
            choose(settings, settings.sections[1].record, 2);
            assert_eq!(
                (rust.record(), blood.record()),
                (Record::Retyping, Record::All)
            );
            // 隣の文字を押しても切り替わる。
            let label = part(settings, 0, Action::ToggleUpdates);
            notify(settings, label, STN_CLICKED);
            assert!(rust.checks_updates());

            let model = settings.sections[1].model;
            choose(settings, model, 1);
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
            SendMessageW(record, CB_SETCURSEL, Some(WPARAM(2)), None);
            let escape = MSG {
                hwnd: record,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_ESCAPE.0.into()),
                ..Default::default()
            };
            assert!(IsDialogMessageW(window, &escape).as_bool());
            assert!(!IsWindow(Some(window)).as_bool());
        });
        assert_eq!(rust.record(), Record::Off);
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
