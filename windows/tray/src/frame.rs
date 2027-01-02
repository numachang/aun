//! 窓の枠組み。標準の部品を並べ、色と大きさをWindowsの設定に合わせる。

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
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, HSTRING, PCWSTR, Result, w};

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);

// 大きさは、表示倍率100%での画素。
pub const MARGIN: i32 = 24;

/// 枠組みの中身。
pub trait Screen {
    fn frame(&self) -> &Frame;
    /// 部品が知らせてきた。`id`は部品の番号、`event`は`BN_CLICKED`など。
    fn act(&self, id: usize, event: u32);
    /// 今の設定や記録を、窓に映す。
    fn show(&self);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Heading,
    Text,
    Faint,
    Control,
    Combo,
    /// 文字を、すぐ後の部品に持つチェック。
    Check,
}

struct Part {
    window: HWND,
    look: Look,
    place: RECT,
}

pub struct Frame {
    pub window: HWND,
    parts: Vec<Part>,
    theme: Cell<Theme>,
    background: Cell<HBRUSH>,
    fonts: Cell<[HFONT; 2]>,
}

/// `owner`があれば、閉じるまで`owner`を操作できないようにする。
pub fn create<T: Screen>(
    class: PCWSTR,
    title: &str,
    size: SIZE,
    owner: Option<HWND>,
    build: impl FnOnce(Builder) -> Result<T>,
) -> Result<HWND> {
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let registered = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc::<T>),
        hInstance: instance,
        hIcon: unsafe { LoadIconW(Some(instance), PCWSTR(ptr::without_provenance(1)))? },
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: class,
        ..Default::default()
    };
    // 2回目からは、登録してあるので失敗する。
    unsafe { RegisterClassExW(&registered) };
    let window = unsafe {
        let outer = outer_size(size, GetDpiForSystem());
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class,
            &HSTRING::from(title),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            outer.cx,
            outer.cy,
            owner,
            None,
            Some(instance),
            None,
        )?
    };
    let screen = Rc::new(build(Builder {
        window,
        instance,
        parts: Vec::new(),
    })?);
    screen.frame().recolor(Theme::current());
    screen.frame().arrange(unsafe { GetDpiForWindow(window) });
    unsafe {
        // 窓の倍率が、システムの倍率と違うことがある。
        let outer = outer_size(size, GetDpiForWindow(window));
        let keep = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, None, 0, 0, outer.cx, outer.cy, keep)?;
        SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(screen) as _);
        if let Some(owner) = owner {
            let _ = EnableWindow(owner, false);
        }
    }
    Ok(window)
}

/// 前に出して、キーを受け取れるようにする。
pub fn bring_to_front(window: HWND) {
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
    }
}

fn close(window: HWND) {
    unsafe {
        // 先に戻さないと、ほかのアプリの窓が前に出る。
        if let Ok(owner) = GetWindow(window, GW_OWNER) {
            let _ = EnableWindow(owner, true);
        }
        let _ = DestroyWindow(window);
    }
}

impl Frame {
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
            for part in &self.parts {
                let name = match part.look {
                    Look::Combo => combo,
                    Look::Control | Look::Check => button,
                    _ => continue,
                };
                let _ = SetWindowTheme(part.window, name, None);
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

    pub fn tell(&self, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
        unsafe {
            MessageBoxW(
                Some(self.window),
                &HSTRING::from(text),
                w!("aunの設定"),
                style,
            )
        }
    }

    fn look_of(&self, window: HWND) -> Option<Look> {
        let part = self.parts.iter().find(|part| part.window == window);
        part.map(|part| part.look)
    }

    /// チェックの部品は自分の文字の周りに枠を描くが、文字は隣にあるので、代わりに両方を囲む。
    fn frame_focused_check(&self, canvas: HDC) {
        let focused = unsafe { GetFocus() };
        let hides = unsafe { SendMessageW(self.window, WM_QUERYUISTATE, None, None) };
        if hides.0 as u32 & UISF_HIDEFOCUS != 0 {
            return;
        }
        let is_focused = |part: &Part| part.look == Look::Check && part.window == focused;
        let Some(at) = self.parts.iter().position(is_focused) else {
            return;
        };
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
        match self.look_of(window) {
            Some(Look::Faint) => theme.faint,
            _ => theme.text,
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background.get().into());
            for font in self.fonts.get() {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

pub struct Builder {
    window: HWND,
    instance: HINSTANCE,
    parts: Vec<Part>,
}

impl Builder {
    pub fn finish(self) -> Frame {
        Frame {
            window: self.window,
            parts: self.parts,
            theme: Cell::new(Theme::LIGHT),
            background: Cell::default(),
            fonts: Cell::default(),
        }
    }

    /// 暗い色では、チェックの文字の色を変えられない。文字は隣に置き、名前だけを部品に持たせる。
    pub fn check(
        &mut self,
        text: &str,
        [id, label]: [usize; 2],
        [left, top, right, bottom]: [i32; 4],
    ) -> Result<HWND> {
        let style = WINDOW_STYLE((BS_AUTOCHECKBOX | BS_NOTIFY) as u32) | WS_TABSTOP;
        let place = [left, top, left + 15, bottom];
        let check = self.control(Look::Check, WC_BUTTONW, text, style, id, place)?;
        let place = [left + 24, top, right, bottom];
        self.text(Look::Text, text, label, place)?;
        Ok(check)
    }

    pub fn text(&mut self, look: Look, text: &str, id: usize, place: [i32; 4]) -> Result<HWND> {
        let notify = if id == 0 { 0 } else { SS_NOTIFY.0 };
        let style = SS_NOPREFIX.0 | notify;
        self.part(look, WC_STATICW, text, WINDOW_STYLE(style), id, place)
    }

    pub fn control(
        &mut self,
        look: Look,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        id: usize,
        place: [i32; 4],
    ) -> Result<HWND> {
        self.part(look, class, text, style, id, place)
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

fn outer_size(size: SIZE, dpi: u32) -> SIZE {
    let mut area = RECT {
        right: scaled(size.cx, dpi),
        bottom: scaled(size.cy, dpi),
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

pub fn belongs_to_this_process(window: HWND) -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process == std::process::id()
}

extern "system" fn window_proc<T: Screen>(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const T;
    if pointer.is_null() {
        return default();
    }
    // 確認の窓を出している間に、この窓が閉じることがある。処理が終わるまで、ここでも持つ。
    // SAFETY: `create`が`into_raw`で入れ、`WM_NCDESTROY`で外すまで、消えない。
    let screen = unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    let frame = screen.frame();
    match message {
        // Escを押したとき。
        WM_COMMAND if wparam.0 == IDCANCEL.0 as usize => {
            close(window);
            LRESULT(0)
        }
        WM_CLOSE => {
            close(window);
            LRESULT(0)
        }
        WM_COMMAND => {
            let event = (wparam.0 >> 16) as u32;
            if matches!(event, BN_SETFOCUS | BN_KILLFOCUS)
                && frame.look_of(HWND(lparam.0 as *mut _)) == Some(Look::Check)
            {
                let _ = unsafe { InvalidateRect(Some(window), None, true) };
            }
            screen.act(wparam.0 & 0xffff, event);
            LRESULT(0)
        }
        // ほかの場所で変えた設定も、窓に戻ったときに映す。
        WM_ACTIVATE => {
            screen.show();
            default()
        }
        WM_ERASEBKGND => {
            let mut area = RECT::default();
            unsafe {
                let _ = GetClientRect(window, &mut area);
                FillRect(HDC(wparam.0 as *mut _), &area, frame.background.get());
            }
            frame.frame_focused_check(HDC(wparam.0 as *mut _));
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLORLISTBOX => {
            let canvas = HDC(wparam.0 as *mut _);
            unsafe {
                SetTextColor(canvas, frame.color_of(HWND(lparam.0 as *mut _)));
                SetBkColor(canvas, frame.theme.get().background);
            }
            LRESULT(frame.background.get().0 as isize)
        }
        WM_DPICHANGED => {
            // SAFETY: この通知の`lparam`は、勧める窓の位置を指す。
            let place = unsafe { *(lparam.0 as *const RECT) };
            let (width, height) = (place.right - place.left, place.bottom - place.top);
            frame.arrange((wparam.0 & 0xffff) as u32);
            let keep = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ =
                unsafe { SetWindowPos(window, None, place.left, place.top, width, height, keep) };
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => {
            frame.recolor(Theme::current());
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
pub(crate) mod tests {
    use std::thread;

    use windows::Win32::System::StationsAndDesktops::*;

    use super::*;
    use crate::edition::tests::Installed;

    /// 使っている人の画面に出さないように、専用のデスクトップで動かす。
    pub(crate) fn on_own_desktop(installed: &Installed, test: impl FnOnce() + Send) {
        let name = HSTRING::from(installed.folder.file_name().unwrap());
        thread::scope(|scope| {
            scope.spawn(move || {
                unsafe {
                    let flags = DESKTOP_CONTROL_FLAGS(0);
                    let desktop = CreateDesktopW(&name, None, None, flags, GENERIC_ALL.0, None);
                    SetThreadDesktop(desktop.unwrap()).unwrap();
                }
                test();
            });
        });
    }

    pub(crate) fn click(button: HWND) {
        unsafe { SendMessageW(button, BM_CLICK, None, None) };
    }
}
