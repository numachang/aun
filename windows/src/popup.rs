use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::ptr;
use std::rc::Rc;
use std::sync::OnceLock;

use aun::CANDIDATES_PER_PAGE;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, BSTR, Error, GUID, Result, implement, w};

use crate::guard::{Bound, Guard, catch};

const LIST_ELEMENT: GUID = GUID::from_u128(0x5956a107_aa7a_4a53_b0ad_c6f6d80dfd84);
const KEYS_ELEMENT: GUID = GUID::from_u128(0x1c0f8a52_6b7e_4d39_9e14_7ad25b3c60f1);
/// 打鍵の表示に出す最後の文字数。窓が画面の幅を超えないようにする。
const SHOWN_KEYS: usize = 60;

/// 入力の下に出す小さな窓の中身。
#[derive(Clone, PartialEq)]
pub enum Content {
    /// 確定していない打鍵。
    Keys(String),
    List(List),
}

impl Content {
    pub fn keys(keys: &str) -> Self {
        // 打鍵はASCIIだけ。
        match keys.len().checked_sub(SHOWN_KEYS) {
            Some(hidden @ 1..) => Self::Keys(format!("…{}", &keys[hidden..])),
            _ => Self::Keys(keys.to_owned()),
        }
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Self::List(_))
    }

    fn list(&self) -> Result<&List> {
        match self {
            Self::List(list) => Ok(list),
            Self::Keys(_) => Err(E_UNEXPECTED.into()),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct List {
    pub texts: Vec<String>,
    pub selected: usize,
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
            dpi: Cell::new(USER_DEFAULT_SCREEN_DPI),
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
    dpi: Cell<u32>,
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
        self.dpi.set(dpi);
        let work = work_area(anchor.phrase)?;
        let content = self.content.borrow().clone();
        let screen = unsafe { GetDC(None) };
        let size = Painter::new(screen, dpi).map(|painter| painter.measure(&content));
        unsafe { ReleaseDC(None, screen) };
        let mut size = size?;
        size.cx = size.cx.min(work.right - work.left);
        let at = position(anchor.phrase, size, work);
        let was_visible = unsafe { IsWindowVisible(window) }.as_bool();
        unsafe {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                at.x,
                at.y,
                size.cx,
                size.cy,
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
            SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(self.clone()) as isize);
            self.window.set(Some(window));
            Ok(window)
        }
    }

    fn paint(&self, window: HWND) {
        let mut info = PAINTSTRUCT::default();
        let mut area = RECT::default();
        unsafe {
            let dc = BeginPaint(window, &mut info);
            let _ = GetClientRect(window, &mut area);
            if let Ok(painter) = Painter::new(dc, self.dpi.get()) {
                painter.paint(&self.content.borrow(), area);
            }
            let _ = EndPaint(window, &info);
        }
    }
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

pub struct Painter {
    dc: HDC,
    font: HFONT,
    old_font: HGDIOBJ,
    dpi: u32,
    line_height: i32,
    number_width: i32,
}

impl Painter {
    pub fn new(dc: HDC, dpi: u32) -> Result<Self> {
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
                dpi,
            )?;
            let font = CreateFontIndirectW(&metrics.lfMessageFont);
            let mut painter = Self {
                dc,
                font,
                old_font: SelectObject(dc, font.into()),
                dpi,
                line_height: 0,
                number_width: 0,
            };
            let digit = painter.text_size("0");
            painter.line_height = digit.cy + 2 * painter.scale(3);
            painter.number_width = digit.cx;
            SetBkMode(dc, TRANSPARENT);
            Ok(painter)
        }
    }

    fn scale(&self, length: i32) -> i32 {
        length * self.dpi as i32 / USER_DEFAULT_SCREEN_DPI as i32
    }

    fn padding(&self) -> i32 {
        self.scale(8)
    }

    fn text_start(&self) -> i32 {
        2 * self.padding() + self.number_width
    }

    fn text_size(&self, text: &str) -> SIZE {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = unsafe { GetTextExtentPoint32W(self.dc, &units, &mut size) };
        size
    }

    pub fn measure(&self, content: &Content) -> SIZE {
        let list = match content {
            Content::List(list) => list,
            Content::Keys(keys) => {
                return SIZE {
                    cx: self.text_size(keys).cx + 2 * self.padding(),
                    cy: self.line_height + 2,
                };
            }
        };
        let rows = list.rows();
        let widest = list.texts[rows.clone()]
            .iter()
            .map(|text| self.text_size(text).cx)
            .max()
            .unwrap_or_default();
        SIZE {
            cx: self.text_start() + widest + 2 * self.padding(),
            cy: self.line_height * (rows.len() as i32 + 1) + 2,
        }
    }

    pub fn paint(&self, content: &Content, area: RECT) {
        self.fill(area, COLOR_WINDOW);
        match content {
            Content::List(list) => self.paint_list(list, area),
            Content::Keys(keys) => {
                let text_area = RECT {
                    left: area.left + self.padding(),
                    ..area
                };
                self.write(keys, text_area, DT_LEFT, COLOR_GRAYTEXT);
            }
        }
        unsafe { FrameRect(self.dc, &area, GetSysColorBrush(COLOR_GRAYTEXT)) };
    }

    fn paint_list(&self, list: &List, area: RECT) {
        let mut row = RECT {
            left: area.left + 1,
            top: area.top + 1,
            right: area.right - 1,
            bottom: area.top + 1 + self.line_height,
        };
        for (number, at) in list.rows().enumerate() {
            let is_selected = at == list.selected;
            if is_selected {
                self.fill(row, COLOR_HIGHLIGHT);
            }
            let color = |usual| {
                if is_selected {
                    COLOR_HIGHLIGHTTEXT
                } else {
                    usual
                }
            };
            let number_area = RECT {
                left: row.left + self.padding(),
                ..row
            };
            self.write(
                &(number + 1).to_string(),
                number_area,
                DT_LEFT,
                color(COLOR_GRAYTEXT),
            );
            let text_area = RECT {
                left: row.left + self.text_start(),
                right: row.right - self.padding(),
                ..row
            };
            self.write(&list.texts[at], text_area, DT_LEFT, color(COLOR_WINDOWTEXT));
            row.top += self.line_height;
            row.bottom += self.line_height;
        }
        let page = format!("{}/{}", list.page() + 1, list.page_count());
        row.right -= self.padding();
        self.write(&page, row, DT_RIGHT, COLOR_GRAYTEXT);
    }

    fn fill(&self, area: RECT, color: SYS_COLOR_INDEX) {
        unsafe { FillRect(self.dc, &area, GetSysColorBrush(color)) };
    }

    fn write(&self, text: &str, mut area: RECT, align: DRAW_TEXT_FORMAT, color: SYS_COLOR_INDEX) {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let format = align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        unsafe {
            SetTextColor(self.dc, COLORREF(GetSysColor(color)));
            DrawTextW(self.dc, &mut units, &mut area, format);
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_font);
            let _ = DeleteObject(self.font.into());
        }
    }
}

#[implement(ITfCandidateListUIElement, Agile = false)]
struct CandidateElement(Bound<Rc<Contents>>);

/// 自分で描くアプリに、打鍵を渡す。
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
            Content::Keys(keys) => Ok(BSTR::from(keys.as_str())),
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
        enter(&self.0, |contents| {
            Ok(contents.content.borrow().list()?.texts.len() as u32)
        })
    }

    fn GetSelection(&self) -> Result<u32> {
        enter(&self.0, |contents| {
            Ok(contents.content.borrow().list()?.selected as u32)
        })
    }

    fn GetString(&self, index: u32) -> Result<BSTR> {
        enter(&self.0, |contents| {
            let content = contents.content.borrow();
            let text = content.list()?.texts.get(index as usize);
            text.map(|text| BSTR::from(text.as_str()))
                .ok_or_else(|| E_INVALIDARG.into())
        })
    }

    fn GetPageIndex(&self, starts: *mut u32, size: u32, count: *mut u32) -> Result<()> {
        enter(&self.0, |contents| {
            let pages = contents.content.borrow().list()?.page_count();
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
        enter(&self.0, |contents| {
            Ok(contents.content.borrow().list()?.page() as u32)
        })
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

    fn placed(left: i32, top: i32) -> (i32, i32) {
        let phrase = RECT {
            left,
            top,
            right: left + 50,
            bottom: top + 20,
        };
        let at = position(phrase, SIZE { cx: 200, cy: 300 }, WORK);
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

    #[test]
    fn long_keys_keep_their_end() {
        let shown = |count| match Content::keys(&"a".repeat(count)) {
            Content::Keys(keys) => keys.chars().count(),
            Content::List(_) => unreachable!(),
        };
        assert_eq!([1, 60, 61, 300].map(shown), [1, 60, 61, 61]);
        assert!(
            Content::keys(&format!("{}kyou", "a".repeat(99)))
                == Content::Keys(format!("…{}kyou", "a".repeat(56)))
        );
    }

    fn list(count: usize, selected: usize) -> List {
        List {
            texts: (0..count).map(|at| at.to_string()).collect(),
            selected,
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
