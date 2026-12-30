//! 候補の一覧。アプリが自分で描くなら中身だけを渡し、描かないなら窓を出す。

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

const ELEMENT: GUID = GUID::from_u128(0x5956a107_aa7a_4a53_b0ad_c6f6d80dfd84);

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

/// 開いている一覧。捨てると閉じる。
pub struct Candidates {
    contents: Rc<Contents>,
    manager: ITfUIElementMgr,
    id: u32,
}

impl Candidates {
    pub fn open(
        guard: Rc<Guard>,
        manager: ITfUIElementMgr,
        document: ITfDocumentMgr,
        list: List,
    ) -> Result<Self> {
        let contents = Rc::new(Contents {
            guard,
            document,
            list: RefCell::new(list),
            anchor: Cell::new(None),
            is_drawn_by_us: Cell::new(true),
            window: Cell::new(None),
            dpi: Cell::new(USER_DEFAULT_SCREEN_DPI),
        });
        let element: ITfCandidateListUIElement =
            CandidateElement(Bound::new(contents.clone())).into();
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

    pub fn update(&self, list: List) {
        self.contents.list.replace(list);
        // 描かないアプリは、更新を受け取らないだけ。
        let _ = unsafe { self.manager.UpdateUIElement(self.id) };
    }

    /// 選んでいる文節の位置に合わせる。位置が分からなければ、窓を隠す。
    pub fn place(&self, anchor: Option<Anchor>) {
        self.contents.anchor.set(anchor);
        self.contents.refresh();
    }
}

impl Drop for Candidates {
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
    /// 選んでいる文節の、画面での位置。
    pub phrase: RECT,
    /// 文書を表示している窓。
    pub owner: Option<HWND>,
}

struct Contents {
    guard: Rc<Guard>,
    document: ITfDocumentMgr,
    list: RefCell<List>,
    anchor: Cell<Option<Anchor>>,
    is_drawn_by_us: Cell<bool>,
    /// 窓が壊されたら`None`に戻る。
    window: Cell<Option<HWND>>,
    dpi: Cell<u32>,
}

impl Contents {
    fn refresh(self: &Rc<Self>) {
        match self.anchor.get().filter(|_| self.is_drawn_by_us.get()) {
            // 窓を出せなくても、変換は続けられる。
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
        let list = self.list.borrow().clone();
        let screen = unsafe { GetDC(None) };
        let size = Painter::new(screen, dpi).map(|painter| painter.measure(&list));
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
                painter.paint(&self.list.borrow(), area);
            }
            let _ = EndPaint(window, &info);
        }
    }
}

fn notify(window: HWND, event: u32) {
    unsafe { NotifyWinEvent(event, window, OBJID_WINDOW.0, CHILDID_SELF as i32) };
}

fn window_class() -> Result<windows_core::PCWSTR> {
    const NAME: windows_core::PCWSTR = w!("aun.candidates");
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

/// 文節の下に置く。入らなければ上に置く。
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

/// 一覧を描く。画面と同じ文字の大きさを使う。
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

    /// 番号の列の幅。
    fn text_start(&self) -> i32 {
        2 * self.padding() + self.number_width
    }

    fn text_size(&self, text: &str) -> SIZE {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = unsafe { GetTextExtentPoint32W(self.dc, &units, &mut size) };
        size
    }

    pub fn measure(&self, list: &List) -> SIZE {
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

    pub fn paint(&self, list: &List, area: RECT) {
        self.fill(area, COLOR_WINDOW);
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
        unsafe { FrameRect(self.dc, &area, GetSysColorBrush(COLOR_GRAYTEXT)) };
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

/// アプリから見える一覧。
#[implement(ITfCandidateListUIElement, Agile = false)]
struct CandidateElement(Bound<Rc<Contents>>);

impl CandidateElement_Impl {
    fn enter<R>(&self, run: impl FnOnce(&Rc<Contents>) -> Result<R>) -> Result<R> {
        let failed = || Err(E_FAIL.into());
        catch(failed(), || {
            let contents = &*self.0;
            contents.guard.enter(failed(), || run(contents))
        })
    }
}

impl ITfUIElement_Impl for CandidateElement_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        self.enter(|_| Ok("aun 候補".into()))
    }

    fn GetGUID(&self) -> Result<GUID> {
        Ok(ELEMENT)
    }

    fn Show(&self, show: BOOL) -> Result<()> {
        self.enter(|contents| {
            contents.is_drawn_by_us.set(show.as_bool());
            contents.refresh();
            Ok(())
        })
    }

    fn IsShown(&self) -> Result<BOOL> {
        self.enter(|contents| {
            let window = contents.window.get();
            Ok(window.map_or(false.into(), |window| unsafe { IsWindowVisible(window) }))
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
        self.enter(|contents| Ok(contents.document.clone()))
    }

    fn GetCount(&self) -> Result<u32> {
        self.enter(|contents| Ok(contents.list.borrow().texts.len() as u32))
    }

    fn GetSelection(&self) -> Result<u32> {
        self.enter(|contents| Ok(contents.list.borrow().selected as u32))
    }

    fn GetString(&self, index: u32) -> Result<BSTR> {
        self.enter(|contents| {
            let list = contents.list.borrow();
            let text = list.texts.get(index as usize);
            text.map(|text| BSTR::from(text.as_str()))
                .ok_or_else(|| E_INVALIDARG.into())
        })
    }

    fn GetPageIndex(&self, starts: *mut u32, size: u32, count: *mut u32) -> Result<()> {
        self.enter(|contents| {
            let pages = contents.list.borrow().page_count();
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

    /// 1ページの行数は変えられない。
    fn SetPageIndex(&self, _: *const u32, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetCurrentPage(&self) -> Result<u32> {
        self.enter(|contents| Ok(contents.list.borrow().page() as u32))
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
