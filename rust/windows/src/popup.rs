use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::ptr;
use std::rc::Rc;
use std::sync::OnceLock;

use aun::CANDIDATES_PER_PAGE;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, BSTR, Error, GUID, Result, implement, w};

use crate::guard::{Bound, Guard, catch};
use crate::theme::Theme;

const LIST_ELEMENT: GUID = GUID::from_u128(0x5956a107_aa7a_4a53_b0ad_c6f6d80dfd84);
const KEYS_ELEMENT: GUID = GUID::from_u128(0x1c0f8a52_6b7e_4d39_9e14_7ad25b3c60f1);
/// 打鍵の表示に出す最後の文字数。窓が画面の幅を超えないようにする。
const SHOWN_KEYS: usize = 60;

const COMPLETION_HINT: &str = "Tabで選ぶ";

#[derive(Clone, PartialEq)]
pub enum Content {
    Typing(Typing),
    List(List),
}

/// 打っている途中の、打鍵と、英単語の候補。
#[derive(Clone, PartialEq)]
pub struct Typing {
    keys: String,
    completions: Vec<String>,
}

impl Content {
    pub fn typing(keys: &str, completions: &[&str]) -> Self {
        Self::Typing(Typing {
            keys: end_of(keys),
            completions: completions.iter().map(|&text| text.to_owned()).collect(),
        })
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Self::List(_))
    }
}

/// 打鍵はASCIIだけ。
fn end_of(keys: &str) -> String {
    match keys.len().checked_sub(SHOWN_KEYS) {
        Some(hidden @ 1..) => format!("…{}", &keys[hidden..]),
        _ => keys.to_owned(),
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct List {
    pub keys: String,
    pub texts: Vec<String>,
    /// それぞれの候補の種類。種類を出さない候補は空。
    pub notes: Vec<String>,
    pub selected: usize,
    pub meaning: Vec<String>,
}

impl List {
    fn page(&self) -> usize {
        self.selected / CANDIDATES_PER_PAGE
    }

    fn page_count(&self) -> usize {
        self.texts.len().div_ceil(CANDIDATES_PER_PAGE)
    }

    fn rows(&self) -> Range<usize> {
        let start = self.page() * CANDIDATES_PER_PAGE;
        start..(start + CANDIDATES_PER_PAGE).min(self.texts.len())
    }
}

pub struct Popup {
    contents: Rc<Contents>,
    manager: ITfUIElementMgr,
    id: u32,
}

impl Popup {
    pub fn open(
        guard: Rc<Guard>,
        manager: ITfUIElementMgr,
        context: ITfContext,
        content: Content,
    ) -> Result<Self> {
        let is_list = content.is_list();
        let contents = Rc::new(Contents {
            guard,
            context,
            content: RefCell::new(content),
            anchor: Cell::new(None),
            is_drawn_by_us: Cell::new(true),
            window: Cell::new(None),
            look: Cell::new(Look {
                dpi: USER_DEFAULT_SCREEN_DPI,
                theme: Theme::LIGHT,
            }),
            layout: Cell::new(Layout::default()),
            is_rounded: Cell::new(false),
        });
        let element: ITfUIElement = if is_list {
            let element: ITfCandidateListUIElement =
                CandidateElement(Bound::new(contents.clone())).into();
            element.into()
        } else {
            let element: ITfReadingInformationUIElement =
                KeysElement(Bound::new(contents.clone())).into();
            element.into()
        };
        let mut is_drawn_by_us = BOOL::from(true);
        let mut id = 0;
        unsafe { manager.BeginUIElement(&element, &mut is_drawn_by_us, &mut id)? };
        contents.is_drawn_by_us.set(is_drawn_by_us.as_bool());
        Ok(Self {
            contents,
            manager,
            id,
        })
    }

    pub fn is_list(&self) -> bool {
        self.contents.content.borrow().is_list()
    }

    /// 窓をアプリに任せていれば`false`。アプリに渡す打鍵の型には、英単語の候補が入らない。
    pub fn is_drawn_by_us(&self) -> bool {
        self.contents.is_drawn_by_us.get()
    }

    /// 打鍵と候補の一覧は、入れ替えない。TSFに渡す型が違うため。
    pub fn update(&self, content: Content) {
        debug_assert_eq!(self.is_list(), content.is_list());
        self.contents.content.replace(content);
        // 描かないアプリは、更新を受け取らないだけ。
        let _ = unsafe { self.manager.UpdateUIElement(self.id) };
    }

    pub fn place(&self, anchor: Option<Anchor>) {
        self.contents.anchor.set(anchor);
        self.contents.refresh();
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        self.contents.hide();
        if let Some(window) = self.contents.window.take() {
            let _ = unsafe { DestroyWindow(window) };
        }
        let _ = unsafe { self.manager.EndUIElement(self.id) };
    }
}

#[derive(Clone, Copy)]
pub struct Anchor {
    pub phrase: RECT,
    pub owner: Option<HWND>,
}

struct Contents {
    guard: Rc<Guard>,
    context: ITfContext,
    content: RefCell<Content>,
    anchor: Cell<Option<Anchor>>,
    is_drawn_by_us: Cell<bool>,
    window: Cell<Option<HWND>>,
    look: Cell<Look>,
    layout: Cell<Layout>,
    /// 角を丸めて縁を描くのを、Windowsに任せた。
    is_rounded: Cell<bool>,
}

#[derive(Clone, Copy)]
pub struct Look {
    pub dpi: u32,
    pub theme: Theme,
}

impl Contents {
    fn refresh(self: &Rc<Self>) {
        match self.anchor.get().filter(|_| self.is_drawn_by_us.get()) {
            Some(anchor) => drop(self.show(anchor)),
            None => self.hide(),
        }
    }

    fn show(self: &Rc<Self>, anchor: Anchor) -> Result<()> {
        let window = match self.window.get() {
            Some(window) => window,
            None => self.create_window(anchor.owner)?,
        };
        let dpi = match unsafe { GetDpiForWindow(anchor.owner.unwrap_or(window)) } {
            0 => USER_DEFAULT_SCREEN_DPI,
            dpi => dpi,
        };
        let look = Look {
            dpi,
            theme: Theme::current(),
        };
        self.look.set(look);
        let _ = set_window_attribute(window, DWMWA_BORDER_COLOR, look.theme.border);
        let work = work_area(anchor.phrase)?;
        let content = self.content.borrow().clone();
        let screen = unsafe { GetDC(None) };
        let gap = scale(GAP, dpi);
        let phrase = RECT {
            top: anchor.phrase.top - gap,
            bottom: anchor.phrase.bottom + gap,
            ..anchor.phrase
        };
        let placed =
            Painter::new(screen, look).map(|painter| painter.place(&content, phrase, work));
        unsafe { ReleaseDC(None, screen) };
        let (area, layout) = placed?;
        self.layout.set(layout);
        let was_visible = unsafe { IsWindowVisible(window) }.as_bool();
        unsafe {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )?;
            let _ = InvalidateRect(Some(window), None, false);
        }
        notify(
            window,
            if was_visible {
                EVENT_OBJECT_IME_CHANGE
            } else {
                EVENT_OBJECT_IME_SHOW
            },
        );
        Ok(())
    }

    fn hide(&self) {
        if let Some(window) = self.window.get()
            && unsafe { ShowWindow(window, SW_HIDE) }.as_bool()
        {
            notify(window, EVENT_OBJECT_IME_HIDE);
        }
    }

    fn create_window(self: &Rc<Self>, owner: Option<HWND>) -> Result<HWND> {
        let class = window_class()?;
        // SAFETY: 窓は`self`の参照を1つ持ち、`WM_NCDESTROY`で手放す。
        unsafe {
            let window = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                owner,
                None,
                Some(crate::module()?.into()),
                None,
            )?;
            SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(self.clone()) as _);
            self.window.set(Some(window));
            // Windows 10では断られるので、四角い縁を自分で描く。
            let rounded =
                set_window_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
            self.is_rounded.set(rounded.is_ok());
            Ok(window)
        }
    }

    fn paint(&self, window: HWND) {
        let mut info = PAINTSTRUCT::default();
        let mut area = RECT::default();
        unsafe {
            let dc = BeginPaint(window, &mut info);
            let _ = GetClientRect(window, &mut area);
            // 描いている途中を見せないように、別の場所に描いてから写す。
            let buffer = CreateCompatibleDC(Some(dc));
            let bitmap = CreateCompatibleBitmap(dc, area.right, area.bottom);
            let old = SelectObject(buffer, bitmap.into());
            if let Ok(painter) = Painter::new(buffer, self.look.get()) {
                painter.paint(&self.content.borrow(), area, self.layout.get());
                if !self.is_rounded.get() {
                    painter.frame(area);
                }
            }
            let _ = BitBlt(
                dc,
                0,
                0,
                area.right,
                area.bottom,
                Some(buffer),
                0,
                0,
                SRCCOPY,
            );
            SelectObject(buffer, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(buffer);
            let _ = EndPaint(window, &info);
        }
    }
}

fn set_window_attribute<T>(window: HWND, name: DWMWINDOWATTRIBUTE, value: T) -> Result<()> {
    type Set =
        unsafe extern "system" fn(HWND, u32, *const std::ffi::c_void, u32) -> windows_core::HRESULT;
    static SET: OnceLock<Option<Set>> = OnceLock::new();
    let set = SET
        .get_or_init(|| {
            let address = crate::system_proc("dwmapi.dll", c"DwmSetWindowAttribute")?;
            // SAFETY: Set は DwmSetWindowAttribute の型と一致する。
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, Set>(address)
            })
        })
        .ok_or(E_FAIL)?;
    let size = size_of::<T>() as u32;
    // SAFETY: value のアドレスと実際のサイズを渡す。
    unsafe { set(window, name.0 as u32, ptr::from_ref(&value).cast(), size).ok() }
}

fn scale(length: i32, dpi: u32) -> i32 {
    length * dpi as i32 / USER_DEFAULT_SCREEN_DPI as i32
}

fn notify(window: HWND, event: u32) {
    unsafe { NotifyWinEvent(event, window, OBJID_WINDOW.0, CHILDID_SELF as i32) };
}

fn window_class() -> Result<windows_core::PCWSTR> {
    const NAME: windows_core::PCWSTR = w!("aun.popup");
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let module = crate::module()?;
    let is_registered = *REGISTERED.get_or_init(|| {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_IME,
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            lpszClassName: NAME,
            ..Default::default()
        };
        // SAFETY: DLLはアプリが終わるまで外れないので、`window_proc`はずっと有効。
        unsafe { RegisterClassExW(&class) != 0 }
    });
    is_registered.then_some(NAME).ok_or_else(Error::from_thread)
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    catch(LRESULT(0), || {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const Contents;
        if pointer.is_null() {
            return default();
        }
        if message == WM_NCDESTROY {
            // SAFETY: `create_window`が渡した参照を、ここで1度だけ引き取る。
            let contents = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(pointer)
            };
            contents.window.set(None);
            return default();
        }
        // SAFETY: 窓が参照を1つ持っている。処理の途中で窓が壊れても残るように、もう1つ持つ。
        let contents = unsafe {
            Rc::increment_strong_count(pointer);
            Rc::from_raw(pointer)
        };
        contents.guard.enter(LRESULT(0), || match message {
            WM_PAINT => {
                contents.paint(window);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => default(),
        })
    })
}

fn work_area(near: RECT) -> Result<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(MonitorFromRect(&near, MONITOR_DEFAULTTONEAREST), &mut info).ok()? };
    Ok(info.rcWork)
}

fn position(phrase: RECT, size: SIZE, work: RECT) -> POINT {
    let above = phrase.top - size.cy;
    let y = if phrase.bottom + size.cy > work.bottom && above >= work.top {
        above
    } else {
        phrase.bottom
    };
    POINT {
        x: phrase.left.min(work.right - size.cx).max(work.left),
        y: y.min(work.bottom - size.cy).max(work.top),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    list: RECT,
    meaning: Option<RECT>,
}

/// 意味を出しても一覧が動かないように、一覧の場所を先に決める。
/// 意味は右に出し、入らなければ左に出す。どちらにも入らなければ出さない。
fn lay_out(
    phrase: RECT,
    list: SIZE,
    work: RECT,
    measure_meaning: impl FnOnce(i32) -> SIZE,
) -> (RECT, Layout) {
    let at = position(phrase, list, work);
    let mut window = RECT {
        left: at.x,
        top: at.y,
        right: at.x + list.cx,
        bottom: at.y + list.cy,
    };
    let list = window;
    let is_above = list.top < phrase.top;
    let room = if is_above {
        list.bottom - work.top
    } else {
        work.bottom - list.top
    };
    let size = measure_meaning(room);
    let is_right = list.right + size.cx <= work.right;
    let fits = size.cy > 0 && (is_right || list.left - size.cx >= work.left);
    if fits {
        if is_right {
            window.right += size.cx;
        } else {
            window.left -= size.cx;
        }
        if is_above {
            window.top = window.top.min(list.bottom - size.cy);
        } else {
            window.bottom = window.bottom.max(list.top + size.cy);
        }
    }
    let inside = |area: RECT| RECT {
        left: area.left - window.left,
        top: area.top - window.top,
        right: area.right - window.left,
        bottom: area.bottom - window.top,
    };
    let meaning = RECT {
        left: if is_right { list.right } else { window.left },
        right: if is_right { window.right } else { list.left },
        ..window
    };
    let layout = Layout {
        list: inside(list),
        meaning: fits.then(|| inside(meaning)),
    };
    (window, layout)
}

// 長さは、拡大率100%でのピクセル数。
/// 入力の文字と窓の間。
const GAP: i32 = 4;
/// 窓の縁と行の間。
const MARGIN: i32 = 4;
/// 行の左右の端と、番号や文字の間。
const PADDING: i32 = 12;
const ROW_HEIGHT: i32 = 32;
const SMALL_ROW_HEIGHT: i32 = 26;
const NUMBER_GAP: i32 = 14;
/// 候補と、その種類の間。
const NOTE_GAP: i32 = 24;
const MIN_LIST_WIDTH: i32 = 160;
const ROW_CORNER: i32 = 8;
const BAR_WIDTH: i32 = 3;
const BAR_HEIGHT: i32 = 16;
const MEANING_WIDTH: i32 = 284;
/// 意味と意味の間。
const SENSE_GAP: i32 = 8;

/// 空白のない長い語も、窓の幅で折り返す。
const WRAPPED: DRAW_TEXT_FORMAT =
    DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_WORDBREAK.0 | DT_EDITCONTROL.0 | DT_NOPREFIX.0);

pub struct Painter {
    dc: HDC,
    look: Look,
    text: Font,
    small: Font,
    old_font: HGDIOBJ,
}

struct Font {
    handle: HFONT,
    height: i32,
}

impl Painter {
    pub fn new(dc: HDC, look: Look) -> Result<Self> {
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        unsafe {
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some(ptr::from_mut(&mut metrics).cast()),
                0,
                look.dpi,
            )?;
            let small = metrics.lfMessageFont;
            let text = LOGFONTW {
                lfHeight: small.lfHeight * 5 / 4,
                ..small
            };
            let old_font = GetCurrentObject(dc, OBJ_FONT);
            SetBkMode(dc, TRANSPARENT);
            Ok(Self {
                dc,
                look,
                text: Font::new(dc, &text),
                small: Font::new(dc, &small),
                old_font,
            })
        }
    }

    fn scale(&self, length: i32) -> i32 {
        scale(length, self.look.dpi)
    }

    fn row_height(&self) -> i32 {
        self.scale(ROW_HEIGHT).max(self.text.height)
    }

    fn small_row_height(&self) -> i32 {
        self.scale(SMALL_ROW_HEIGHT).max(self.small.height)
    }

    fn text_start(&self) -> i32 {
        self.scale(PADDING + NUMBER_GAP) + self.width("0", &self.small)
    }

    fn width(&self, text: &str, font: &Font) -> i32 {
        text_size(self.dc, text, font.handle).cx
    }

    /// `phrase`の近くに出す窓の、画面での場所と、中の配置。
    pub fn place(&self, content: &Content, phrase: RECT, work: RECT) -> (RECT, Layout) {
        let mut size = self.measure(content);
        size.cx = size.cx.min(work.right - work.left);
        lay_out(phrase, size, work, |room| match content {
            Content::List(list) => self.measure_meaning(&list.meaning, room),
            Content::Typing(_) => SIZE::default(),
        })
    }

    fn measure(&self, content: &Content) -> SIZE {
        let sides = 2 * self.scale(PADDING);
        let list = match content {
            Content::List(list) => list,
            Content::Typing(typing) => return self.measure_typing(typing),
        };
        let rows = list.rows();
        let texts = list.texts[rows.clone()].iter();
        let widest = (texts.zip(&list.notes[rows.clone()]))
            .map(|(text, note)| {
                let text = self.text_start() + self.width(text, &self.text);
                text + self.note_width(note) + self.scale(PADDING)
            })
            .chain([
                self.width(&end_of(&list.keys), &self.small) + sides,
                self.scale(MIN_LIST_WIDTH),
            ])
            .max()
            .unwrap_or_default();
        let has_pages = i32::from(list.page_count() > 1);
        SIZE {
            cx: widest + 2 * self.scale(MARGIN),
            cy: self.row_height() * rows.len() as i32
                + self.small_row_height() * (1 + has_pages)
                + 2 * self.scale(MARGIN),
        }
    }

    /// 候補との間を含む幅。
    fn note_width(&self, note: &str) -> i32 {
        if note.is_empty() {
            return 0;
        }
        self.scale(NOTE_GAP) + self.width(note, &self.small)
    }

    fn measure_typing(&self, typing: &Typing) -> SIZE {
        let sides = 2 * self.scale(PADDING);
        let keys = self.width(&typing.keys, &self.small) + sides;
        if typing.completions.is_empty() {
            return SIZE {
                cx: keys,
                cy: self.small_row_height() + self.scale(2),
            };
        }
        let texts = typing.completions.iter();
        let widest = texts
            .map(|text| self.width(text, &self.text) + sides)
            .chain([keys, self.scale(MIN_LIST_WIDTH)])
            .max()
            .unwrap_or_default();
        SIZE {
            cx: widest + 2 * self.scale(MARGIN),
            cy: self.row_height() * typing.completions.len() as i32
                + 2 * self.small_row_height()
                + 2 * self.scale(MARGIN),
        }
    }

    /// 選ぶ候補を変えるたびに幅が変わらないように、幅は決めておく。
    fn measure_meaning(&self, senses: &[String], height: i32) -> SIZE {
        let area = RECT {
            right: self.scale(MEANING_WIDTH),
            bottom: height,
            ..RECT::default()
        };
        let mut size = SIZE::default();
        self.each_sense(senses, area, |_, text, _| {
            size = SIZE {
                cx: area.right,
                cy: text.bottom + self.scale(PADDING),
            };
        });
        size
    }

    fn each_sense(&self, senses: &[String], area: RECT, mut each: impl FnMut(char, RECT, &str)) {
        let mut text = self.inside(area);
        text.top += self.scale(PADDING);
        if senses.len() > 1 {
            text.left += self.sense_number_width();
        }
        for (number, sense) in ('①'..).zip(senses) {
            text.bottom = text.top + self.wrapped_height(sense, text);
            if text.bottom + self.scale(PADDING) > area.bottom {
                break;
            }
            each(number, text, sense);
            text.top = text.bottom + self.scale(SENSE_GAP);
        }
    }

    fn sense_number_width(&self) -> i32 {
        self.width("①", &self.small) + self.scale(MARGIN)
    }

    fn wrapped_height(&self, text: &str, mut area: RECT) -> i32 {
        let top = area.top;
        self.draw(text, &mut area, &self.small, WRAPPED | DT_CALCRECT);
        area.bottom - top
    }

    pub fn paint(&self, content: &Content, area: RECT, layout: Layout) {
        let theme = self.look.theme;
        self.fill(area, theme.background);
        match content {
            Content::List(list) => {
                self.paint_list(list, layout.list);
                if let Some(area) = layout.meaning {
                    self.paint_meaning(&list.meaning, area, layout.list);
                }
            }
            Content::Typing(typing) => self.paint_typing(typing, layout.list),
        }
    }

    fn paint_typing(&self, typing: &Typing, area: RECT) {
        let theme = self.look.theme;
        let keys = |area| {
            let row = self.inside(area);
            self.write(
                &typing.keys,
                row,
                &self.small,
                DT_LEFT,
                theme.selected_faint,
            );
        };
        if typing.completions.is_empty() {
            keys(area);
            return;
        }
        let mut row = self.first_row(area);
        keys(row);
        for text in &typing.completions {
            row.top = row.bottom;
            row.bottom += self.row_height();
            self.write(text, self.inside(row), &self.text, DT_LEFT, theme.text);
        }
        row.top = row.bottom;
        row.bottom += self.small_row_height();
        let hint = self.inside(row);
        self.write(COMPLETION_HINT, hint, &self.small, DT_LEFT, theme.faint);
    }

    /// 打鍵を出す、いちばん上の行。
    fn first_row(&self, area: RECT) -> RECT {
        let margin = self.scale(MARGIN);
        RECT {
            left: area.left + margin,
            top: area.top + margin,
            right: area.right - margin,
            bottom: area.top + margin + self.small_row_height(),
        }
    }

    fn paint_list(&self, list: &List, area: RECT) {
        let theme = self.look.theme;
        let mut row = self.first_row(area);
        let keys = end_of(&list.keys);
        self.write(&keys, self.inside(row), &self.small, DT_LEFT, theme.faint);
        for (number, at) in list.rows().enumerate() {
            row.top = row.bottom;
            row.bottom += self.row_height();
            let is_selected = at == list.selected;
            let (text, faint) = if is_selected {
                self.paint_selection(row);
                (theme.selected_text, theme.selected_faint)
            } else {
                (theme.text, theme.faint)
            };
            let number = (number + 1).to_string();
            self.write(&number, self.inside(row), &self.small, DT_LEFT, faint);
            let text_area = RECT {
                left: row.left + self.text_start(),
                ..self.inside(row)
            };
            let note = &list.notes[at];
            if !note.is_empty() {
                self.write(note, text_area, &self.small, DT_RIGHT, faint);
            }
            let text_area = RECT {
                right: text_area.right - self.note_width(note),
                ..text_area
            };
            self.write(&list.texts[at], text_area, &self.text, DT_LEFT, text);
        }
        if list.page_count() > 1 {
            row.top = row.bottom;
            row.bottom += self.small_row_height();
            let page = format!("{} / {}", list.page() + 1, list.page_count());
            self.write(&page, self.inside(row), &self.small, DT_RIGHT, theme.faint);
        }
    }

    fn paint_meaning(&self, senses: &[String], area: RECT, list: RECT) {
        let theme = self.look.theme;
        let line = area.left.max(list.left);
        let line = RECT {
            left: line,
            right: line + self.scale(1),
            top: area.top + self.scale(PADDING),
            bottom: area.bottom - self.scale(PADDING),
        };
        self.fill(line, theme.border);
        self.each_sense(senses, area, |number, mut text, sense| {
            if senses.len() > 1 {
                let mut area = RECT {
                    left: text.left - self.sense_number_width(),
                    ..text
                };
                unsafe { SetTextColor(self.dc, theme.faint) };
                self.draw(&number.to_string(), &mut area, &self.small, WRAPPED);
            }
            unsafe { SetTextColor(self.dc, theme.text) };
            self.draw(sense, &mut text, &self.small, WRAPPED);
        });
    }

    fn paint_selection(&self, row: RECT) {
        let theme = self.look.theme;
        self.fill_rounded(row, self.scale(ROW_CORNER), theme.selection);
        let height = self.scale(BAR_HEIGHT);
        let top = row.top + (row.bottom - row.top - height) / 2;
        let bar = RECT {
            left: row.left,
            top,
            right: row.left + self.scale(BAR_WIDTH),
            bottom: top + height,
        };
        self.fill_rounded(bar, self.scale(BAR_WIDTH), theme.accent);
    }

    pub fn frame(&self, area: RECT) {
        self.with_brush(self.look.theme.border, |brush| unsafe {
            FrameRect(self.dc, &area, brush);
        });
    }

    fn inside(&self, row: RECT) -> RECT {
        RECT {
            left: row.left + self.scale(PADDING),
            right: row.right - self.scale(PADDING),
            ..row
        }
    }

    fn fill(&self, area: RECT, color: COLORREF) {
        self.with_brush(color, |brush| unsafe {
            FillRect(self.dc, &area, brush);
        });
    }

    fn fill_rounded(&self, area: RECT, corner: i32, color: COLORREF) {
        self.with_brush(color, |brush| unsafe {
            let region = CreateRoundRectRgn(
                area.left,
                area.top,
                area.right + 1,
                area.bottom + 1,
                corner,
                corner,
            );
            let _ = FillRgn(self.dc, region, brush);
            let _ = DeleteObject(region.into());
        });
    }

    fn with_brush(&self, color: COLORREF, draw: impl FnOnce(HBRUSH)) {
        unsafe {
            let brush = CreateSolidBrush(color);
            draw(brush);
            let _ = DeleteObject(brush.into());
        }
    }

    fn write(
        &self,
        text: &str,
        mut area: RECT,
        font: &Font,
        align: DRAW_TEXT_FORMAT,
        color: COLORREF,
    ) {
        let format = align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        unsafe { SetTextColor(self.dc, color) };
        self.draw(text, &mut area, font, format);
    }

    fn draw(&self, text: &str, area: &mut RECT, font: &Font, format: DRAW_TEXT_FORMAT) {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            SelectObject(self.dc, font.handle.into());
            DrawTextW(self.dc, &mut units, area, format);
        }
    }
}

impl Font {
    fn new(dc: HDC, font: &LOGFONTW) -> Self {
        let handle = unsafe { CreateFontIndirectW(font) };
        let height = text_size(dc, "0", handle).cy;
        Self { handle, height }
    }
}

fn text_size(dc: HDC, text: &str, font: HFONT) -> SIZE {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    unsafe {
        SelectObject(dc, font.into());
        let _ = GetTextExtentPoint32W(dc, &units, &mut size);
    }
    size
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_font);
            let _ = DeleteObject(self.text.handle.into());
            let _ = DeleteObject(self.small.handle.into());
        }
    }
}

#[implement(ITfCandidateListUIElement, Agile = false)]
struct CandidateElement(Bound<Rc<Contents>>);

#[implement(ITfReadingInformationUIElement, Agile = false)]
struct KeysElement(Bound<Rc<Contents>>);

fn enter<R>(
    contents: &Bound<Rc<Contents>>,
    run: impl FnOnce(&Rc<Contents>) -> Result<R>,
) -> Result<R> {
    let failed = || Err(E_FAIL.into());
    catch(failed(), || {
        let contents = &**contents;
        contents.guard.enter(failed(), || run(contents))
    })
}

fn set_shown(contents: &Rc<Contents>, show: BOOL) -> Result<()> {
    contents.is_drawn_by_us.set(show.as_bool());
    contents.refresh();
    Ok(())
}

fn is_shown(contents: &Rc<Contents>) -> Result<BOOL> {
    let window = contents.window.get();
    Ok(window.map_or(false.into(), |window| unsafe { IsWindowVisible(window) }))
}

impl ITfUIElement_Impl for CandidateElement_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        Ok("aun 候補".into())
    }

    fn GetGUID(&self) -> Result<GUID> {
        Ok(LIST_ELEMENT)
    }

    fn Show(&self, show: BOOL) -> Result<()> {
        enter(&self.0, |contents| set_shown(contents, show))
    }

    fn IsShown(&self) -> Result<BOOL> {
        enter(&self.0, is_shown)
    }
}

impl ITfUIElement_Impl for KeysElement_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        Ok("aun 打鍵".into())
    }

    fn GetGUID(&self) -> Result<GUID> {
        Ok(KEYS_ELEMENT)
    }

    fn Show(&self, show: BOOL) -> Result<()> {
        enter(&self.0, |contents| set_shown(contents, show))
    }

    fn IsShown(&self) -> Result<BOOL> {
        enter(&self.0, is_shown)
    }
}

impl ITfReadingInformationUIElement_Impl for KeysElement_Impl {
    fn GetUpdatedFlags(&self) -> Result<u32> {
        Ok(TF_RIUIE_CONTEXT | TF_RIUIE_STRING | TF_RIUIE_MAXREADINGSTRINGLENGTH)
    }

    fn GetContext(&self) -> Result<ITfContext> {
        enter(&self.0, |contents| Ok(contents.context.clone()))
    }

    fn GetString(&self) -> Result<BSTR> {
        enter(&self.0, |contents| match &*contents.content.borrow() {
            Content::Typing(typing) => Ok(BSTR::from(typing.keys.as_str())),
            Content::List(_) => Err(E_UNEXPECTED.into()),
        })
    }

    fn GetMaxReadingStringLength(&self) -> Result<u32> {
        Ok(SHOWN_KEYS as u32 + 1)
    }

    fn GetErrorIndex(&self) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn IsVerticalOrderPreferred(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl CandidateElement_Impl {
    fn list<R>(&self, read: impl FnOnce(&List) -> Result<R>) -> Result<R> {
        enter(&self.0, |contents| match &*contents.content.borrow() {
            Content::List(list) => read(list),
            Content::Typing(_) => Err(E_UNEXPECTED.into()),
        })
    }
}

impl ITfCandidateListUIElement_Impl for CandidateElement_Impl {
    fn GetUpdatedFlags(&self) -> Result<u32> {
        Ok(TF_CLUIE_DOCUMENTMGR
            | TF_CLUIE_COUNT
            | TF_CLUIE_SELECTION
            | TF_CLUIE_STRING
            | TF_CLUIE_PAGEINDEX
            | TF_CLUIE_CURRENTPAGE)
    }

    fn GetDocumentMgr(&self) -> Result<ITfDocumentMgr> {
        enter(&self.0, |contents| unsafe {
            contents.context.GetDocumentMgr()
        })
    }

    fn GetCount(&self) -> Result<u32> {
        self.list(|list| Ok(list.texts.len() as u32))
    }

    fn GetSelection(&self) -> Result<u32> {
        self.list(|list| Ok(list.selected as u32))
    }

    fn GetString(&self, index: u32) -> Result<BSTR> {
        self.list(|list| {
            let text = list.texts.get(index as usize);
            text.map(|text| BSTR::from(text.as_str()))
                .ok_or_else(|| E_INVALIDARG.into())
        })
    }

    fn GetPageIndex(&self, starts: *mut u32, size: u32, count: *mut u32) -> Result<()> {
        self.list(|list| {
            let pages = list.page_count();
            if !starts.is_null() {
                for page in 0..pages.min(size as usize) {
                    // SAFETY: nullでなければ、`size`個分の書き込める場所。
                    unsafe { starts.add(page).write((page * CANDIDATES_PER_PAGE) as u32) };
                }
            }
            if !count.is_null() {
                // SAFETY: nullでなければ、書き込める場所。
                unsafe { count.write(pages as u32) };
            }
            Ok(())
        })
    }

    fn SetPageIndex(&self, _: *const u32, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetCurrentPage(&self) -> Result<u32> {
        self.list(|list| Ok(list.page() as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RECT = RECT {
        left: 100,
        top: 0,
        right: 1100,
        bottom: 700,
    };

    fn phrase_at(left: i32, top: i32) -> RECT {
        rect(left, top, left + 50, top + 20)
    }

    fn placed(left: i32, top: i32) -> (i32, i32) {
        let at = position(phrase_at(left, top), SIZE { cx: 200, cy: 300 }, WORK);
        (at.x, at.y)
    }

    #[test]
    fn the_window_goes_below_the_phrase() {
        assert_eq!(placed(400, 100), (400, 120));
        assert_eq!(placed(400, 380), (400, 400));
    }

    #[test]
    fn the_window_goes_above_when_there_is_no_room_below() {
        assert_eq!(placed(400, 381), (400, 81));
        assert_eq!(placed(400, 650), (400, 350));
    }

    #[test]
    fn the_window_stays_inside_the_work_area() {
        assert_eq!(placed(1000, 100), (900, 120));
        assert_eq!(placed(-50, 100), (100, 120));
        assert_eq!(placed(400, -500), (400, 0));
        assert_eq!(placed(400, 2000), (400, 400));
    }

    fn laid_out(left: i32, top: i32, meaning: SIZE) -> (RECT, (i32, i32), Option<(i32, i32)>) {
        let list = SIZE { cx: 200, cy: 300 };
        let (window, layout) = lay_out(phrase_at(left, top), list, WORK, |room| SIZE {
            cy: meaning.cy.min(room),
            ..meaning
        });
        let meaning = layout.meaning.map(|area| (area.left, area.right));
        (window, (layout.list.left, layout.list.top), meaning)
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn the_meaning_goes_beside_the_list_without_moving_it() {
        let small = SIZE { cx: 250, cy: 80 };
        let tall = SIZE { cx: 250, cy: 900 };
        let wide = SIZE { cx: 850, cy: 80 };
        for (left, top, meaning, window, list, shown) in [
            (
                400,
                100,
                small,
                rect(400, 120, 850, 420),
                (0, 0),
                Some((200, 450)),
            ),
            (
                400,
                100,
                tall,
                rect(400, 120, 850, 700),
                (0, 0),
                Some((200, 450)),
            ),
            (
                800,
                100,
                small,
                rect(550, 120, 1000, 420),
                (250, 0),
                Some((0, 250)),
            ),
            (
                400,
                650,
                small,
                rect(400, 350, 850, 650),
                (0, 0),
                Some((200, 450)),
            ),
            (
                400,
                650,
                tall,
                rect(400, 0, 850, 650),
                (0, 350),
                Some((200, 450)),
            ),
            (400, 100, wide, rect(400, 120, 600, 420), (0, 0), None),
            (
                400,
                100,
                SIZE::default(),
                rect(400, 120, 600, 420),
                (0, 0),
                None,
            ),
        ] {
            assert_eq!(laid_out(left, top, meaning), (window, list, shown));
        }
    }

    #[test]
    fn long_keys_keep_their_end() {
        let shown = |count| end_of(&"a".repeat(count)).chars().count();
        assert_eq!([1, 60, 61, 300].map(shown), [1, 60, 61, 61]);
        assert_eq!(
            end_of(&format!("{}kyou", "a".repeat(99))),
            format!("…{}kyou", "a".repeat(56))
        );
    }

    fn list(count: usize, selected: usize) -> List {
        List {
            texts: (0..count).map(|at| at.to_string()).collect(),
            selected,
            ..List::default()
        }
    }

    #[test]
    fn a_page_holds_nine_candidates() {
        for (count, selected, page, pages, rows) in [
            (1, 0, 0, 1, 0..1),
            (9, 8, 0, 1, 0..9),
            (10, 8, 0, 2, 0..9),
            (10, 9, 1, 2, 9..10),
            (27, 20, 2, 3, 18..27),
        ] {
            let list = list(count, selected);
            assert_eq!(
                (list.page(), list.page_count(), list.rows()),
                (page, pages, rows)
            );
        }
    }
}
