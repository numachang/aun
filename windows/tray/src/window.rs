//! 設定の窓。標準の部品を並べ、色だけをWindowsの設定に合わせる。

use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

use aun_windows::theme::Theme;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{SS_NOPREFIX, SS_NOTIFY};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, HSTRING, PCWSTR, Result, w};

use crate::edition::{Edition, Model};

const CLASS: PCWSTR = w!("aun-settings");
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);

// 大きさは、表示倍率100%での画素。
const WIDTH: i32 = 480;
const MARGIN: i32 = 24;
const SECTION_HEIGHT: i32 = 288;
/// 窓の部品の番号は、（版の番号＋1）×これ＋[`Action`]。これより小さい番号は、EscなどにWindowsが使う。
const IDS_PER_EDITION: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    ChooseModel = 1,
    RecordRetyping,
    ToggleRecording,
    OpenFolder,
    Forget,
    CheckUpdates,
    ToggleUpdates,
}

impl Action {
    const ALL: [Self; 7] = [
        Self::ChooseModel,
        Self::RecordRetyping,
        Self::ToggleRecording,
        Self::OpenFolder,
        Self::Forget,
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

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Heading,
    Text,
    Faint,
    Control,
}

struct Part {
    window: HWND,
    look: Look,
    place: RECT,
}

struct Section {
    edition: Edition,
    updates: HWND,
    model: HWND,
    record: HWND,
    lessons: HWND,
    forget: HWND,
}

pub struct Settings {
    window: HWND,
    sections: Vec<Section>,
    parts: Vec<Part>,
    theme: Cell<Theme>,
    background: Cell<HBRUSH>,
    fonts: Cell<[HFONT; 2]>,
}

impl Settings {
    /// 前に開いた窓があれば、それを前に出す。
    pub fn open(editions: impl FnOnce() -> Vec<Edition>) -> Result<HWND> {
        if let Ok(open) = unsafe { FindWindowExW(None, None, CLASS, None) }
            && belongs_to_this_process(open)
        {
            unsafe {
                let _ = ShowWindow(open, SW_RESTORE);
                let _ = SetForegroundWindow(open);
            }
            return Ok(open);
        }
        let window = Self::create(editions())?;
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(window);
        }
        Ok(window)
    }

    fn create(editions: Vec<Edition>) -> Result<HWND> {
        let instance = unsafe { GetModuleHandleW(None)? }.into();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: unsafe { LoadIconW(Some(instance), PCWSTR(ptr::without_provenance(1)))? },
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
            lpszClassName: CLASS,
            ..Default::default()
        };
        // 2回目からは、登録してあるので失敗する。
        unsafe { RegisterClassExW(&class) };
        let height = editions.len() as i32 * SECTION_HEIGHT;
        let window = unsafe {
            let size = outer_size(height, GetDpiForSystem());
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
                w!("aunの設定"),
                STYLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                size.cx,
                size.cy,
                None,
                None,
                Some(instance),
                None,
            )?
        };
        let mut builder = Builder {
            window,
            instance,
            parts: Vec::new(),
        };
        let sections = editions.into_iter().enumerate();
        let sections = sections
            .map(|(index, edition)| builder.section(index, edition))
            .collect::<Result<Vec<_>>>()?;
        let settings = Rc::new(Self {
            window,
            sections,
            parts: builder.parts,
            theme: Cell::new(Theme::LIGHT),
            background: Cell::default(),
            fonts: Cell::default(),
        });
        settings.recolor(Theme::current());
        settings.arrange(unsafe { GetDpiForWindow(window) });
        unsafe {
            // 窓の倍率が、システムの倍率と違うことがある。
            let size = outer_size(height, GetDpiForWindow(window));
            let keep = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(window, None, 0, 0, size.cx, size.cy, keep)?;
            SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(settings) as _);
        }
        Ok(window)
    }

    fn recolor(&self, theme: Theme) {
        self.theme.set(theme);
        let old = self
            .background
            .replace(unsafe { CreateSolidBrush(theme.background) });
        let is_dark = BOOL::from(theme == Theme::DARK);
        let (combo, button) = if is_dark.as_bool() {
            (w!("DarkMode_CFD"), w!("DarkMode_Explorer"))
        } else {
            (w!("CFD"), w!("Explorer"))
        };
        unsafe {
            let _ = DeleteObject(old.into());
            let _ = DwmSetWindowAttribute(
                self.window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                ptr::from_ref(&is_dark).cast(),
                size_of_val(&is_dark) as u32,
            );
            for part in self.parts.iter().filter(|part| part.look == Look::Control) {
                let is_combo = self.sections.iter().any(|s| s.model == part.window);
                let _ = SetWindowTheme(part.window, if is_combo { combo } else { button }, None);
            }
            let _ = InvalidateRect(Some(self.window), None, true);
        }
    }

    fn arrange(&self, dpi: u32) {
        let heading = font(20, FW_SEMIBOLD.0 as i32, dpi);
        let text = font(14, FW_NORMAL.0 as i32, dpi);
        for part in &self.parts {
            let font = if part.look == Look::Heading {
                heading
            } else {
                text
            };
            let place = part.place;
            let [x, y, right, bottom] =
                [place.left, place.top, place.right, place.bottom].map(|at| scaled(at, dpi));
            unsafe {
                let font = Some(WPARAM(font.0 as usize));
                SendMessageW(part.window, WM_SETFONT, font, Some(LPARAM(0)));
                let _ = MoveWindow(part.window, x, y, right - x, bottom - y, true);
            }
        }
        for old in self.fonts.replace([heading, text]) {
            let _ = unsafe { DeleteObject(old.into()) };
        }
    }

    fn act(&self, id: usize, event: u32) {
        let Some((index, action)) = Action::of(id) else {
            return;
        };
        let Some(section) = self.sections.get(index) else {
            return;
        };
        if matches!(action, Action::RecordRetyping | Action::CheckUpdates)
            && matches!(event, BN_SETFOCUS | BN_KILLFOCUS)
        {
            let _ = unsafe { InvalidateRect(Some(self.window), None, true) };
        }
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
            (Action::Forget, BN_CLICKED) if self.confirms_forgetting(edition) => {
                edition.forget_lessons().map_err(Into::into)
            }
            _ => return,
        };
        // 書けなかったときに、変わったように見せない。
        section.show();
        if let Err(error) = result {
            self.tell(&error.message(), MB_ICONERROR);
        }
    }

    fn open_folder(&self, edition: &Edition) -> Result<()> {
        // まだ何も覚えていないと、フォルダーがない。
        std::fs::create_dir_all(&edition.records)?;
        let folder = HSTRING::from(edition.records.as_path());
        let opened = unsafe {
            ShellExecuteW(
                Some(self.window),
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

    fn confirms_forgetting(&self, edition: &Edition) -> bool {
        let name = edition.name;
        let question = format!("{name}が覚えた語を、すべて消しますか？\n消すと、元に戻せません。");
        self.tell(&question, MB_ICONWARNING | MB_OKCANCEL | MB_DEFBUTTON2) == IDOK
    }

    fn tell(&self, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
        unsafe {
            MessageBoxW(
                Some(self.window),
                &HSTRING::from(text),
                w!("aunの設定"),
                style,
            )
        }
    }

    /// チェックの部品は自分の文字の周りに枠を描くが、文字は隣にあるので、代わりに両方を囲む。
    fn frame_focused_check(&self, canvas: HDC) {
        let focused = unsafe { GetFocus() };
        let hides = unsafe { SendMessageW(self.window, WM_QUERYUISTATE, None, None) };
        let is_shown = hides.0 as u32 & UISF_HIDEFOCUS == 0;
        let sections = || self.sections.iter();
        if !is_shown
            || !sections().any(|section| [section.record, section.updates].contains(&focused))
        {
            return;
        }
        let Some(at) = self.parts.iter().position(|part| part.window == focused) else {
            return;
        };
        // 文字は、チェックのすぐ後に作ってある。
        let (check, label) = (self.parts[at].place, self.parts[at + 1].place);
        let dpi = unsafe { GetDpiForWindow(self.window) };
        let frame = RECT {
            left: scaled(check.left - 4, dpi),
            top: scaled(check.top - 3, dpi),
            right: scaled(label.right, dpi) + 1,
            bottom: scaled(label.bottom, dpi) + 1,
        };
        unsafe {
            let brush = CreateSolidBrush(self.theme.get().text);
            FrameRect(canvas, &frame, brush);
            let _ = DeleteObject(brush.into());
        }
    }

    fn color_of(&self, window: HWND) -> COLORREF {
        let theme = self.theme.get();
        let part = self.parts.iter().find(|part| part.window == window);
        match part.map(|part| part.look) {
            Some(Look::Faint) => theme.faint,
            _ => theme.text,
        }
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background.get().into());
            for font in self.fonts.get() {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

impl Section {
    /// 今の設定を、窓に映す。
    fn show(&self) {
        let model = match self.edition.model() {
            Model::Standard => 0,
            Model::Light => 1,
        };
        let count = self.edition.lesson_count();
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
            let _ = SetWindowTextW(self.lessons, &lessons_text(count));
            let _ = EnableWindow(self.forget, count > 0);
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

fn lessons_text(count: usize) -> HSTRING {
    format!("直して覚えた記録: {count}件").into()
}

struct Builder {
    window: HWND,
    instance: HINSTANCE,
    parts: Vec<Part>,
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
            top + 78,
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
        let model = self.control(WC_COMBOBOXW, "", list, id(Action::ChooseModel), place)?;
        for choice in ["標準（変換の正確さを優先）", "軽量（メモリと速さを優先）"]
        {
            let choice = HSTRING::from(choice);
            let text = Some(LPARAM(choice.as_ptr() as isize));
            unsafe { SendMessageW(model, CB_ADDSTRING, None, text) };
        }
        let record = self.check(
            "打ち直した入力を、このPCに記録する",
            [Action::RecordRetyping, Action::ToggleRecording].map(id),
            top + 130,
        )?;
        let note = "打ち間違いを調べるための記録で、外部には送りません。\n\
                    ターミナルなどで打ち直したパスワードも、残ることがあります。";
        let place = [MARGIN + 24, top + 154, right, top + 196];
        self.text(Look::Faint, note, 0, place)?;
        let place = [MARGIN, top + 214, 220, top + 236];
        let lessons = self.text(Look::Text, "", 0, place)?;
        let push = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let place = [228, top + 208, 348, top + 238];
        self.control(
            WC_BUTTONW,
            "フォルダーを開く",
            push,
            id(Action::OpenFolder),
            place,
        )?;
        let place = [356, top + 208, right, top + 238];
        let forget = self.control(WC_BUTTONW, "すべて消す", push, id(Action::Forget), place)?;
        let section = Section {
            edition,
            model,
            updates,
            record,
            lessons,
            forget,
        };
        section.show();
        Ok(section)
    }

    /// 暗い色では、チェックの文字の色を変えられない。文字は隣に置き、名前だけを部品に持たせる。
    fn check(&mut self, text: &str, [id, label]: [usize; 2], top: i32) -> Result<HWND> {
        let style = WINDOW_STYLE((BS_AUTOCHECKBOX | BS_NOTIFY) as u32) | WS_TABSTOP;
        let place = [MARGIN, top, MARGIN + 15, top + 20];
        let check = self.control(WC_BUTTONW, text, style, id, place)?;
        let place = [MARGIN + 24, top, WIDTH - MARGIN, top + 20];
        self.text(Look::Text, text, label, place)?;
        Ok(check)
    }

    fn text(&mut self, look: Look, text: &str, id: usize, place: [i32; 4]) -> Result<HWND> {
        let notify = if id == 0 { 0 } else { SS_NOTIFY.0 };
        let style = SS_NOPREFIX.0 | notify;
        self.part(look, WC_STATICW, text, WINDOW_STYLE(style), id, place)
    }

    fn control(
        &mut self,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        id: usize,
        place: [i32; 4],
    ) -> Result<HWND> {
        self.part(Look::Control, class, text, style, id, place)
    }

    fn part(
        &mut self,
        look: Look,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        id: usize,
        [left, top, right, bottom]: [i32; 4],
    ) -> Result<HWND> {
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(text),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                Some(self.window),
                Some(HMENU(ptr::without_provenance_mut(id))),
                Some(self.instance),
                None,
            )?
        };
        self.parts.push(Part {
            window,
            look,
            place: RECT {
                left,
                top,
                right,
                bottom,
            },
        });
        Ok(window)
    }
}

fn scaled(size: i32, dpi: u32) -> i32 {
    size * dpi as i32 / USER_DEFAULT_SCREEN_DPI as i32
}

fn outer_size(height: i32, dpi: u32) -> SIZE {
    let mut area = RECT {
        right: scaled(WIDTH, dpi),
        bottom: scaled(height, dpi),
        ..Default::default()
    };
    let _ = unsafe { AdjustWindowRectExForDpi(&mut area, STYLE, false, WS_EX_CONTROLPARENT, dpi) };
    SIZE {
        cx: area.right - area.left,
        cy: area.bottom - area.top,
    }
}

fn font(size: i32, weight: i32, dpi: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -scaled(size, dpi),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Yu Gothic UI"),
        )
    }
}

fn belongs_to_this_process(window: HWND) -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process == std::process::id()
}

extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const Settings;
    if pointer.is_null() {
        return default();
    }
    // 確認の窓を出している間に、この窓が閉じることがある。処理が終わるまで、ここでも持つ。
    // SAFETY: `create`が`into_raw`で入れ、`WM_NCDESTROY`で外すまで、消えない。
    let settings = unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    match message {
        // Escを押したとき。
        WM_COMMAND if wparam.0 == IDCANCEL.0 as usize => {
            let _ = unsafe { DestroyWindow(window) };
            LRESULT(0)
        }
        WM_COMMAND => {
            settings.act(wparam.0 & 0xffff, (wparam.0 >> 16) as u32);
            LRESULT(0)
        }
        // ほかの場所で変えた設定も、窓に戻ったときに映す。
        WM_ACTIVATE => {
            settings.sections.iter().for_each(Section::show);
            default()
        }
        WM_ERASEBKGND => {
            let mut area = RECT::default();
            unsafe {
                let _ = GetClientRect(window, &mut area);
                FillRect(HDC(wparam.0 as *mut _), &area, settings.background.get());
            }
            settings.frame_focused_check(HDC(wparam.0 as *mut _));
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let canvas = HDC(wparam.0 as *mut _);
            unsafe {
                SetTextColor(canvas, settings.color_of(HWND(lparam.0 as *mut _)));
                SetBkColor(canvas, settings.theme.get().background);
            }
            LRESULT(settings.background.get().0 as isize)
        }
        WM_DPICHANGED => {
            // SAFETY: この通知の`lparam`は、勧める窓の位置を指す。
            let place = unsafe { *(lparam.0 as *const RECT) };
            let (width, height) = (place.right - place.left, place.bottom - place.top);
            settings.arrange((wparam.0 & 0xffff) as u32);
            let keep = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ =
                unsafe { SetWindowPos(window, None, place.left, place.top, width, height, keep) };
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => {
            settings.recolor(Theme::current());
            default()
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                // SAFETY: `create`の`into_raw`に対応する。もう、この窓には何も届かない。
                drop(Rc::from_raw(pointer));
            }
            default()
        }
        _ => default(),
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, thread};

    use windows::Win32::Foundation::GENERIC_ALL;
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_ESCAPE};

    use super::*;
    use crate::edition::tests::Installed;

    /// 使っている人の画面に出さないように、専用のデスクトップで窓を作る。
    fn with_window(installed: &Installed, test: impl FnOnce(&Settings) + Send) {
        let editions = installed.editions();
        let name = HSTRING::from(installed.folder.file_name().unwrap());
        thread::scope(|scope| {
            scope.spawn(move || unsafe {
                let flags = DESKTOP_CONTROL_FLAGS(0);
                let desktop = CreateDesktopW(&name, None, None, flags, GENERIC_ALL.0, None);
                SetThreadDesktop(desktop.unwrap()).unwrap();
                let window = Settings::create(editions).unwrap();
                let _ = ShowWindow(window, SW_SHOWNORMAL);
                test(&*(GetWindowLongPtrW(window, GWLP_USERDATA) as *const Settings));
                let _ = DestroyWindow(window);
            });
        });
    }

    fn click(button: HWND) {
        unsafe { SendMessageW(button, BM_CLICK, None, None) };
    }

    fn part(settings: &Settings, index: usize, action: Action) -> HWND {
        unsafe { GetDlgItem(Some(settings.window), action.id(index) as i32).unwrap() }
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
                SendMessageW(settings.window, WM_COMMAND, Some(WPARAM(clicked)), label);
            }
            assert!(!rust.records_retyping() && blood.records_retyping());

            let model = settings.sections[1].model;
            unsafe {
                SendMessageW(model, CB_SETCURSEL, Some(WPARAM(1)), None);
                let changed = (CBN_SELCHANGE as usize) << 16 | GetDlgCtrlID(model) as usize;
                let model = Some(LPARAM(model.0 as isize));
                SendMessageW(settings.window, WM_COMMAND, Some(WPARAM(changed)), model);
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
            let (window, record) = (settings.window, settings.sections[0].record);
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
    fn the_window_can_close_while_it_asks_a_question() {
        let installed = Installed::new("closing", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        fs::create_dir_all(&rust.records).unwrap();
        fs::write(rust.records.join("learned.jsonl"), "{}\n").unwrap();
        with_window(&installed, |settings| {
            let (window, forget) = (settings.window, settings.sections[0].forget);
            unsafe {
                // 確認の窓が開いてから届く。
                PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
                click(forget);
                assert!(!IsWindow(Some(window)).as_bool());
            }
        });
        assert_eq!(rust.lesson_count(), 1);
    }

    #[test]
    fn coming_back_to_the_window_shows_what_changed_elsewhere() {
        let installed = Installed::new("return", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        with_window(&installed, |settings| {
            let section = &settings.sections[0];
            let can_forget = || unsafe { IsWindowEnabled(section.forget).as_bool() };
            assert!(!can_forget() && section.chosen_model() == Model::Standard);
            rust.set_model(Model::Light).unwrap();
            fs::create_dir_all(&rust.records).unwrap();
            fs::write(rust.records.join("learned.jsonl"), "{}\n{}\n").unwrap();
            unsafe { SendMessageW(settings.window, WM_ACTIVATE, Some(WPARAM(1)), None) };
            assert!(can_forget() && section.chosen_model() == Model::Light);
            let mut text = [0; 64];
            let length = unsafe { GetWindowTextW(section.lessons, &mut text) } as usize;
            assert_eq!(text[..length], *lessons_text(2));
        });
    }
}
