//! タスクバーに出す「あ」と「A」。aunが動いているか止まっているかを示し、クリックで切り替える。

use std::cell::RefCell;
use std::rc::Rc;

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HINSTANCE, POINT, RECT};
use windows::Win32::System::Ole::{
    CONNECT_E_ADVISELIMIT, CONNECT_E_CANNOTCONNECT, CONNECT_E_NOCONNECTION,
};
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXSMICON, SM_CYSMICON,
};
use windows_core::{BOOL, BSTR, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement};

use crate::document::{is_set, set};
use crate::guard::{Bound, catch};
use crate::theme::taskbar_is_dark;
use crate::{TEXT_SERVICE, module};

/// 知らせる相手は、タスクバーだけ。
const COOKIE: u32 = 1;

/// 捨てると、タスクバーから消える。
pub struct ModeIcon {
    items: ITfLangBarItemMgr,
    item: ITfLangBarItemButton,
    mode: Rc<Mode>,
}

struct Mode {
    open_close: ITfCompartment,
    client: u32,
    taskbar: RefCell<Option<ITfLangBarItemSink>>,
}

impl ModeIcon {
    pub fn add(manager: &ITfThreadMgr, open_close: &ITfCompartment, client: u32) -> Result<Self> {
        let mode = Rc::new(Mode {
            open_close: open_close.clone(),
            client,
            taskbar: RefCell::default(),
        });
        let items: ITfLangBarItemMgr = manager.cast()?;
        let item: ITfLangBarItemButton = Button(Bound::new(mode.clone())).into();
        unsafe { items.AddItem(&item)? };
        Ok(Self { items, item, mode })
    }

    /// 動く、止まるが変わったときと、タスクバーの色が変わったかもしれないときに呼ぶ。
    pub fn refresh(&self) {
        let taskbar = self.mode.taskbar.borrow().clone();
        if let Some(taskbar) = taskbar {
            let _ = unsafe { taskbar.OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP) };
        }
    }
}

impl Drop for ModeIcon {
    fn drop(&mut self) {
        let _ = unsafe { self.items.RemoveItem(&self.item) };
    }
}

impl Mode {
    fn icon(&self) -> Result<HICON> {
        // icons.rcの番号。
        let id = match (is_set(&self.open_close), taskbar_is_dark()) {
            (true, false) => 2,
            (true, true) => 3,
            (false, false) => 4,
            (false, true) => 5,
        };
        // SAFETY: 名前の代わりに番号を渡すときの、Windowsの決まりの形。
        let icon = unsafe {
            LoadImageW(
                Some(HINSTANCE::from(module()?)),
                PCWSTR(id as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )?
        };
        Ok(HICON(icon.0))
    }
}

#[implement(ITfLangBarItemButton, ITfSource, Agile = false)]
struct Button(Bound<Rc<Mode>>);

impl Button_Impl {
    fn enter<R>(&self, run: impl FnOnce(&Mode) -> Result<R>) -> Result<R> {
        catch(Err(E_FAIL.into()), || run(&self.0))
    }
}

impl ITfLangBarItem_Impl for Button_Impl {
    fn GetInfo(&self, info: *mut TF_LANGBARITEMINFO) -> Result<()> {
        if info.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let mut description = [0; 32];
        for (to, unit) in description.iter_mut().zip("入力モード".encode_utf16()) {
            *to = unit;
        }
        // SAFETY: nullでなければ、呼び出し側が書き込める場所を渡す。
        unsafe {
            info.write(TF_LANGBARITEMINFO {
                clsidService: TEXT_SERVICE,
                guidItem: GUID_LBI_INPUTMODE,
                dwStyle: TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY,
                ulSort: 0,
                szDescription: description,
            });
        }
        Ok(())
    }

    fn GetStatus(&self) -> Result<u32> {
        Ok(0)
    }

    fn Show(&self, _: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetTooltipString(&self) -> Result<BSTR> {
        self.enter(|mode| {
            Ok(BSTR::from(if is_set(&mode.open_close) {
                "aun: 日本語入力"
            } else {
                "aun: 直接入力"
            }))
        })
    }
}

impl ITfLangBarItemButton_Impl for Button_Impl {
    fn OnClick(&self, click: TfLBIClick, _: &POINT, _: *const RECT) -> Result<()> {
        if click != TF_LBI_CLK_LEFT {
            return Ok(());
        }
        self.enter(|mode| set(&mode.open_close, mode.client, !is_set(&mode.open_close)))
    }

    fn InitMenu(&self, _: Ref<ITfMenu>) -> Result<()> {
        Ok(())
    }

    fn OnMenuSelect(&self, _: u32) -> Result<()> {
        Ok(())
    }

    /// 受け取った側が、アイコンを捨てる。
    fn GetIcon(&self) -> Result<HICON> {
        self.enter(Mode::icon)
    }

    fn GetText(&self) -> Result<BSTR> {
        self.enter(|mode| {
            Ok(BSTR::from(if is_set(&mode.open_close) {
                "あ"
            } else {
                "A"
            }))
        })
    }
}

impl ITfSource_Impl for Button_Impl {
    fn AdviseSink(&self, interface: *const GUID, sink: Ref<IUnknown>) -> Result<u32> {
        // SAFETY: nullでなければ、呼び出し側が有効なGUIDを渡す。
        if unsafe { interface.as_ref() } != Some(&ITfLangBarItemSink::IID) {
            return Err(CONNECT_E_CANNOTCONNECT.into());
        }
        let sink = sink.ok()?.cast()?;
        self.enter(|mode| {
            let mut taskbar = mode.taskbar.borrow_mut();
            if taskbar.is_some() {
                return Err(CONNECT_E_ADVISELIMIT.into());
            }
            *taskbar = Some(sink);
            Ok(COOKIE)
        })
    }

    fn UnadviseSink(&self, cookie: u32) -> Result<()> {
        self.enter(|mode| {
            let sink = (cookie == COOKIE).then(|| mode.taskbar.take()).flatten();
            sink.map(drop).ok_or(CONNECT_E_NOCONNECTION.into())
        })
    }
}
