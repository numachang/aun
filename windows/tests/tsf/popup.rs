use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aun_windows::guard::Bound;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PW_CLIENTONLY, PrintWindow};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::*;

use crate::app::{App, run};

#[derive(Default)]
struct Screen {
    draws: Cell<bool>,
    element: Cell<Option<u32>>,
    updates: Cell<u32>,
}

#[implement(ITfUIElementSink, Agile = false)]
struct ScreenSink(Bound<Rc<Screen>>);

impl ITfUIElementSink_Impl for ScreenSink_Impl {
    fn BeginUIElement(&self, id: u32, show: *mut BOOL) -> Result<()> {
        assert_eq!(self.0.element.replace(Some(id)), None);
        unsafe { show.write((!self.0.draws.get()).into()) };
        Ok(())
    }

    fn UpdateUIElement(&self, id: u32) -> Result<()> {
        assert_eq!(self.0.element.get(), Some(id));
        self.0.updates.set(self.0.updates.get() + 1);
        Ok(())
    }

    fn EndUIElement(&self, id: u32) -> Result<()> {
        assert_eq!(self.0.element.take(), Some(id));
        Ok(())
    }
}

fn screen(app: &App, draws: bool) -> Rc<Screen> {
    let screen = Rc::new(Screen::default());
    screen.draws.set(draws);
    let sink: ITfUIElementSink = ScreenSink(Bound::new(screen.clone())).into();
    let source: ITfSource = app.manager.cast().unwrap();
    unsafe { source.AdviseSink(&ITfUIElementSink::IID, &sink) }.unwrap();
    screen
}

fn element<I: Interface>(app: &App, screen: &Screen) -> I {
    let elements: ITfUIElementMgr = app.manager.cast().unwrap();
    unsafe { elements.GetUIElement(screen.element.get().unwrap()) }
        .unwrap()
        .cast()
        .unwrap()
}

fn shown_keys(app: &App, screen: &Screen) -> Option<String> {
    let elements: ITfUIElementMgr = app.manager.cast().unwrap();
    let element = unsafe { elements.GetUIElement(screen.element.get()?) }.unwrap();
    let keys: ITfReadingInformationUIElement = element.cast().ok()?;
    Some(unsafe { keys.GetString() }.unwrap().try_into().unwrap())
}

fn texts(element: &ITfCandidateListUIElement) -> Vec<String> {
    unsafe {
        (0..element.GetCount().unwrap())
            .map(|at| element.GetString(at).unwrap().try_into().unwrap())
            .collect()
    }
}

fn window() -> Option<HWND> {
    unsafe extern "system" fn find(window: HWND, found: LPARAM) -> BOOL {
        let mut name = [0; 32];
        let length = unsafe { GetClassNameW(window, &mut name) } as usize;
        if String::from_utf16_lossy(&name[..length]) == "aun.popup" {
            unsafe { *(found.0 as *mut Option<HWND>) = Some(window) };
        }
        true.into()
    }
    let mut found: Option<HWND> = None;
    unsafe {
        let thread = windows::Win32::System::Threading::GetCurrentThreadId();
        let _ = EnumThreadWindows(thread, Some(find), LPARAM(&raw mut found as isize));
    }
    found
}

fn visible_at() -> Option<(i32, i32)> {
    let window = window().filter(|&window| unsafe { IsWindowVisible(window) }.as_bool())?;
    let mut rect = RECT::default();
    unsafe { GetWindowRect(window, &mut rect) }.unwrap();
    Some((rect.left, rect.top))
}

fn at(left: i32, top: i32) -> Option<RECT> {
    Some(RECT {
        left,
        top,
        right: left + 60,
        bottom: top + 20,
    })
}

#[test]
fn an_app_that_draws_the_list_itself_gets_its_contents_and_no_window() {
    run(|app| unsafe {
        let screen = screen(app, true);
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        let element: ITfCandidateListUIElement = element(app, &screen);
        assert_eq!(texts(&element)[..2], ["公園", "講演"]);
        assert_eq!(element.GetSelection().unwrap(), 0);
        assert_eq!(element.GetDocumentMgr().unwrap(), app.field.document);
        assert!(!element.IsShown().unwrap().as_bool());

        screen.updates.set(0);
        app.press(VK_SPACE);
        assert_eq!(screen.updates.get(), 1);
        assert_eq!(element.GetSelection().unwrap(), 1);
        let mut starts = [u32::MAX; 4];
        let mut pages = 0;
        (element.GetPageIndex(&mut starts, &mut pages)).unwrap();
        assert_eq!(pages, element.GetCount().unwrap().div_ceil(9));
        assert_eq!(starts[..2], [0, 9]);
        assert_eq!(element.GetCurrentPage().unwrap(), 0);
        assert!(element.GetString(100).is_err());
        assert_eq!(window(), None);

        app.press(VK_RETURN);
        assert_eq!(screen.element.get(), None);
    });
}

#[test]
fn the_keys_are_shown_below_the_input_until_the_list_opens() {
    run(|app| unsafe {
        let screen = screen(app, false);
        app.field.owner.position.set(at(200, 100));
        for (key, keys) in [('m', "m"), ('a', "ma"), ('k', "mak"), ('e', "make")] {
            app.press_character(key);
            assert_eq!(shown_keys(app, &screen).as_deref(), Some(keys));
            assert_eq!(visible_at(), Some((200, 124)));
        }
        app.press(VK_BACK);
        assert_eq!(shown_keys(app, &screen).as_deref(), Some("mak"));
        assert_ne!(GetFocus(), window().unwrap());

        app.field.move_to(at(300, 200));
        app.settle();
        assert_eq!(visible_at(), Some((300, 224)));

        app.press_character('e');
        app.press(VK_SPACE);
        assert_eq!(shown_keys(app, &screen), None);
        let _: ITfCandidateListUIElement = element(app, &screen);
        app.press(VK_ESCAPE);
        assert_eq!(shown_keys(app, &screen).as_deref(), Some("make"));
        assert!(visible_at().is_some());
        app.press(VK_LEFT);
        assert_eq!(shown_keys(app, &screen).as_deref(), Some("make"));
    });
}

#[test]
fn an_app_that_draws_the_keys_itself_gets_them_and_no_window() {
    run(|app| unsafe {
        let screen = screen(app, true);
        app.field.owner.position.set(at(200, 100));
        app.enter("kou");
        assert_eq!(shown_keys(app, &screen).as_deref(), Some("kou"));
        let element: ITfReadingInformationUIElement = element(app, &screen);
        assert_eq!(
            element.GetContext().unwrap(),
            app.field.document.GetTop().unwrap()
        );
        assert!(!element.IsShown().unwrap().as_bool());
        assert_eq!(window(), None);
    });
}

#[test]
fn the_window_follows_the_phrase_without_taking_the_focus() {
    run(|app| unsafe {
        let screen = screen(app, false);
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        assert_eq!(visible_at(), Some((200, 124)));
        let element: ITfCandidateListUIElement = element(app, &screen);
        assert!(element.IsShown().unwrap().as_bool());
        let window = window().unwrap();
        let style = WINDOW_EX_STYLE(GetWindowLongPtrW(window, GWL_EXSTYLE) as u32);
        assert!(style.contains(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST));
        assert_ne!(GetFocus(), window);
        assert_ne!(GetActiveWindow(), window);

        app.field.move_to(at(300, 200));
        app.settle();
        assert_eq!(visible_at(), Some((300, 224)));
        app.field.move_to(None);
        app.settle();
        assert_eq!(visible_at(), None);
        app.field.move_to(at(300, 200));
        app.settle();
        assert_eq!(visible_at(), Some((300, 224)));

        app.press(VK_RETURN);
        assert!(!IsWindow(Some(window)).as_bool());
    });
}

#[test]
fn the_window_goes_above_a_phrase_at_the_bottom_of_the_screen() {
    run(|app| unsafe {
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut work).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .unwrap();
        let top = work.bottom - 30;
        app.field.owner.position.set(at(work.left, top));
        app.enter("kouen");
        app.press(VK_SPACE);
        let mut rect = RECT::default();
        GetWindowRect(window().unwrap(), &mut rect).unwrap();
        assert_eq!(rect.bottom, top - 4);
    });
}

#[test]
fn the_window_stays_hidden_while_the_position_is_unknown() {
    run(|app| {
        app.enter("kouen");
        app.press(VK_SPACE);
        app.press(VK_SPACE);
        assert_eq!(app.shown(), "[講演]");
        assert_eq!(visible_at(), None);
    });
}

#[test]
fn the_window_closes_when_the_input_ends_in_any_way() {
    let ends: [fn(&mut App); 6] = [
        |app| assert!(app.press(VK_RETURN)),
        |app| {
            app.press(VK_ESCAPE);
            app.press(VK_ESCAPE);
        },
        |app| assert!(app.press(VK_KANJI)),
        |app| app.field.terminate_composition(),
        |app| app.focus(&app.new_field()),
        |app| app.deactivate(),
    ];
    for end in ends {
        for keys_before in [&[][..], &[VK_SPACE]] {
            run(move |app| {
                let screen = screen(app, false);
                app.field.owner.position.set(at(200, 100));
                app.enter("kouen");
                for &key in keys_before {
                    app.press(key);
                }
                assert!(visible_at().is_some());
                end(app);
                assert_eq!(window(), None);
                assert_eq!(screen.element.get(), None);
            });
        }
    }
}

#[test]
fn the_app_can_destroy_its_window_with_the_list_open() {
    run(|app| unsafe {
        let owner = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        app.field.owner.window.set(owner);
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        assert_eq!(GetWindow(window().unwrap(), GW_OWNER).unwrap(), owner);
        DestroyWindow(owner).unwrap();
        assert_eq!(window(), None);
        app.field.owner.window.set(HWND::default());
        assert!(app.press(VK_SPACE));
        assert_eq!(app.shown(), "[講演]");
        assert!(visible_at().is_some());
    });
}

#[test]
fn screen_readers_hear_the_window_open_change_and_close() {
    thread_local!(static EVENTS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) });
    unsafe extern "system" fn hear(
        _: HWINEVENTHOOK,
        event: u32,
        _: HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        EVENTS.with_borrow_mut(|events| events.push(event));
    }
    run(|app| unsafe {
        let hook = SetWinEventHook(
            EVENT_OBJECT_IME_SHOW,
            EVENT_OBJECT_IME_CHANGE,
            None,
            Some(hear),
            std::process::id(),
            windows::Win32::System::Threading::GetCurrentThreadId(),
            WINEVENT_OUTOFCONTEXT,
        );
        app.enter("kouen");
        app.field.owner.position.set(at(200, 100));
        app.press(VK_SPACE);
        app.press(VK_SPACE);
        app.press(VK_RETURN);
        app.settle();
        let _ = UnhookWinEvent(hook);
        let mut events = EVENTS.take();
        events.dedup();
        let expected = [
            EVENT_OBJECT_IME_SHOW,
            EVENT_OBJECT_IME_CHANGE,
            EVENT_OBJECT_IME_HIDE,
        ];
        assert_eq!(events, expected);
    });
}

#[test]
fn the_window_marks_only_the_selected_row() {
    run(|app| unsafe {
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        app.settle();
        let window = window().unwrap();
        let mut size = RECT::default();
        GetClientRect(window, &mut size).unwrap();
        let list_width = size.right;
        app.press(VK_SPACE);
        app.settle();
        GetClientRect(window, &mut size).unwrap();
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, size.right, size.bottom);
        let old = SelectObject(dc, bitmap.into());
        PrintWindow(window, dc, PW_CLIENTONLY).unwrap();
        let theme = aun_windows::theme::Theme::current();
        let mut marks = 0;
        let mut marked = Vec::new();
        for y in 0..size.bottom {
            // 一覧の右端より左で、候補の文字より右。
            let color = GetPixel(dc, list_width - 8, y);
            assert!(color == theme.background || color == theme.selection);
            if color == theme.selection {
                marks += i32::from(marked.last() != Some(&(y - 1)));
                marked.push(y);
            }
        }
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        assert_eq!(marks, 1);
        // 上に打鍵の行があり、その下に候補が並ぶ。
        let rows = marked[0]..marked[0] + marked.len() as i32;
        assert!(
            rows.start > rows.end - rows.start,
            "{rows:?} {}",
            size.bottom
        );
    });
}

#[test]
fn the_window_widens_beside_a_candidate_with_a_meaning() {
    run(|app| {
        let area = || {
            let mut area = RECT::default();
            unsafe { GetWindowRect(window().unwrap(), &mut area) }.unwrap();
            area
        };
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        app.settle();
        let without = area();
        app.press(VK_SPACE);
        app.settle();
        assert_eq!(app.shown(), "[講演]");
        let with = area();
        assert_eq!((with.left, with.top), (without.left, without.top));
        assert!(with.right > without.right + 50);
        app.press(VK_UP);
        app.settle();
        assert_eq!(area(), without);
    });
}

#[test]
fn the_window_hides_while_another_app_is_in_front() {
    run(|app| unsafe {
        app.field.owner.position.set(at(200, 100));
        app.enter("kouen");
        app.press(VK_SPACE);
        assert!(visible_at().is_some());
        let focus: ITfThreadFocusSink = app.service.cast().unwrap();
        focus.OnKillThreadFocus().unwrap();
        assert_eq!(visible_at(), None);
        app.field.move_to(at(300, 200));
        assert_eq!(visible_at(), None);
        focus.OnSetThreadFocus().unwrap();
        assert_eq!(visible_at(), Some((300, 224)));
        assert_eq!(app.shown(), "[公園]");
    });
}

#[test]
fn the_window_appears_after_the_service_restarts_behind_another_app() {
    run(|app| unsafe {
        app.field.owner.position.set(at(200, 100));
        let focus: ITfThreadFocusSink = app.service.cast().unwrap();
        focus.OnKillThreadFocus().unwrap();
        app.deactivate();
        app.activate();
        app.enter("kouen");
        app.press(VK_SPACE);
        assert!(visible_at().is_some());
    });
}
