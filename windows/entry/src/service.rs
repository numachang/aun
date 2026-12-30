//! TSFから受けた起動と終了を、今の版の本体に渡す。新しい版が置かれたら、本体を替える。
//!
//! 本体を呼ぶと、その途中でここの入り口も呼ばれることがある。`RefCell`を借りたまま、本体を呼ばない。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use windows::Win32::Foundation::{E_FAIL, HWND};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use windows_core::{GUID, IUnknown, Interface, Ref, Result, implement};

use crate::guard::{Bound, catch};

pub trait Versions {
    /// 使うべき版の名前。
    fn newest(&self) -> Option<String>;
    fn load(&self, version: &str) -> Result<ITfTextInputProcessorEx>;
}

struct State {
    versions: Box<dyn Versions>,
    loaded: RefCell<Option<Loaded>>,
    /// 動かなかった版。替えるのを何度も試さない。
    rejected: RefCell<Option<String>>,
    activation: RefCell<Option<Activation>>,
    is_waiting: Cell<bool>,
}

#[derive(Clone)]
struct Loaded {
    version: String,
    service: ITfTextInputProcessorEx,
}

#[derive(Clone)]
struct Activation {
    manager: ITfThreadMgr,
    client: u32,
    flags: u32,
    _sinks: Rc<[Sink; 2]>,
}

struct Sink {
    source: ITfSource,
    cookie: u32,
}

impl Sink {
    fn new<I: Interface>(source: &impl Interface, sink: &I) -> Result<Self> {
        let source: ITfSource = source.cast()?;
        let cookie = unsafe { source.AdviseSink(&I::IID, &sink.cast::<IUnknown>()?)? };
        Ok(Self { source, cookie })
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        let _ = unsafe { self.source.UnadviseSink(self.cookie) };
    }
}

impl State {
    fn loaded(&self) -> Option<Loaded> {
        self.loaded.borrow().clone()
    }

    /// 今と違う版を使うべきなら、その名前。
    fn newer(&self) -> Option<String> {
        let version = self.versions.newest()?;
        let is_rejected = self.rejected.borrow().as_ref() == Some(&version);
        let is_loaded = (self.loaded.borrow().as_ref()).is_some_and(|old| old.version == version);
        (!is_rejected && !is_loaded).then_some(version)
    }

    fn load_newer(&self) -> Option<Loaded> {
        let version = self.newer()?;
        let service = self.versions.load(&version).ok()?;
        Some(Loaded { version, service })
    }

    /// 起動していない間に使う本体。
    fn latest(&self) -> Result<ITfTextInputProcessorEx> {
        if let Some(newer) = self.load_newer() {
            self.loaded.replace(Some(newer));
        }
        let loaded = self.loaded().ok_or(E_FAIL)?;
        Ok(loaded.service)
    }

    fn activate(self: &Rc<Self>, manager: &ITfThreadMgr, client: u32, flags: u32) -> Result<()> {
        self.deactivate();
        let service = self.latest()?;
        unsafe { service.ActivateEx(manager, client, flags)? };
        let sink: ITfThreadFocusSink = Entry(Bound::new(self.clone())).into();
        let sinks = Sink::new(manager, &sink).and_then(|focus| {
            let documents = Sink::new(manager, &sink.cast::<ITfThreadMgrEventSink>()?)?;
            Ok([focus, documents])
        });
        let sinks = sinks.inspect_err(|_| {
            let _ = unsafe { service.Deactivate() };
        })?;
        self.activation.replace(Some(Activation {
            manager: manager.clone(),
            client,
            flags,
            _sinks: Rc::new(sinks),
        }));
        Ok(())
    }

    fn deactivate(&self) {
        let activation = self.activation.take();
        if activation.is_some()
            && let Some(loaded) = self.loaded()
        {
            let _ = unsafe { loaded.service.Deactivate() };
        }
    }

    /// TSFが通知を配っている途中で本体を替えないように、次にアプリがメッセージを待つときまで延ばす。
    fn update_later(self: &Rc<Self>) {
        if self.is_waiting.get() || self.newer().is_none() {
            return;
        }
        let timer = unsafe { SetTimer(None, 0, 0, Some(timer_fired)) };
        if timer != 0 {
            self.is_waiting.set(true);
            WAITING.with_borrow_mut(|waiting| waiting.insert(timer, Rc::downgrade(self)));
        }
    }

    fn update(&self) {
        let current = self.activation.borrow().clone();
        let (Some(activation), Some(old)) = (current, self.loaded()) else {
            return;
        };
        let Some(newer) = self.load_newer() else {
            return;
        };
        let is_open = open_close(&activation.manager);
        let start = |loaded: &Loaded| unsafe {
            let Activation {
                manager,
                client,
                flags,
                ..
            } = &activation;
            loaded.service.ActivateEx(manager, *client, *flags)
        };
        let _ = unsafe { old.service.Deactivate() };
        // 新しい版が動かなければ、前の版に戻す。
        let running = if start(&newer).is_ok() {
            newer
        } else {
            self.rejected.replace(Some(newer.version));
            let _ = start(&old);
            old
        };
        if self.activation.borrow().is_none() {
            // 替えている途中で、TSFが終わらせた。
            let _ = unsafe { running.service.Deactivate() };
        }
        self.loaded.replace(Some(running));
        // 本体は、動いている状態で始まる。止めてあったら、止めたままにする。
        if let Some((compartment, false)) = is_open {
            let _ = unsafe { compartment.SetValue(activation.client, &VARIANT::from(0)) };
        }
    }
}

fn open_close(manager: &ITfThreadMgr) -> Option<(ITfCompartment, bool)> {
    unsafe {
        let compartments: ITfCompartmentMgr = manager.cast().ok()?;
        let compartment = compartments
            .GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)
            .ok()?;
        let value = i32::try_from(&compartment.GetValue().ok()?).ok()?;
        Some((compartment, value != 0))
    }
}

thread_local! {
    static WAITING: RefCell<BTreeMap<usize, Weak<State>>> = const { RefCell::new(BTreeMap::new()) };
}

unsafe extern "system" fn timer_fired(_: HWND, _: u32, timer: usize, _: u32) {
    catch((), || {
        let _ = unsafe { KillTimer(None, timer) };
        let state = WAITING.with_borrow_mut(|waiting| waiting.remove(&timer));
        if let Some(state) = state.and_then(|state| state.upgrade()) {
            state.is_waiting.set(false);
            state.update();
        }
    });
}

#[implement(
    ITfTextInputProcessorEx,
    ITfDisplayAttributeProvider,
    ITfThreadMgrEventSink,
    ITfThreadFocusSink,
    Agile = false
)]
pub struct Entry(Bound<Rc<State>>);

impl Entry {
    pub fn new(versions: impl Versions + 'static) -> Self {
        Self(Bound::new(Rc::new(State {
            versions: Box::new(versions),
            loaded: RefCell::default(),
            rejected: RefCell::default(),
            activation: RefCell::default(),
            is_waiting: Cell::default(),
        })))
    }
}

impl Entry_Impl {
    fn enter<R>(&self, run: impl FnOnce(&Rc<State>) -> Result<R>) -> Result<R> {
        catch(Err(E_FAIL.into()), || run(&self.0))
    }

    fn attributes(&self) -> Result<ITfDisplayAttributeProvider> {
        self.enter(|state| match state.loaded() {
            Some(loaded) => loaded.service.cast(),
            None => state.latest()?.cast(),
        })
    }

    fn may_have_moved(&self) -> Result<()> {
        self.enter(|state| {
            state.update_later();
            Ok(())
        })
    }
}

impl ITfTextInputProcessor_Impl for Entry_Impl {
    fn Activate(&self, manager: Ref<ITfThreadMgr>, client: u32) -> Result<()> {
        self.ActivateEx(manager, client, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        self.enter(|state| {
            state.deactivate();
            Ok(())
        })
    }
}

impl ITfTextInputProcessorEx_Impl for Entry_Impl {
    fn ActivateEx(&self, manager: Ref<ITfThreadMgr>, client: u32, flags: u32) -> Result<()> {
        let manager = manager.ok()?;
        self.enter(|state| state.activate(manager, client, flags))
    }
}

impl ITfDisplayAttributeProvider_Impl for Entry_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        let attributes = self.attributes()?;
        unsafe { attributes.EnumDisplayAttributeInfo() }
    }

    fn GetDisplayAttributeInfo(&self, id: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        let attributes = self.attributes()?;
        unsafe { attributes.GetDisplayAttributeInfo(id) }
    }
}

impl ITfThreadFocusSink_Impl for Entry_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        self.may_have_moved()
    }

    fn OnKillThreadFocus(&self) -> Result<()> {
        Ok(())
    }
}

impl ITfThreadMgrEventSink_Impl for Entry_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(&self, _: Ref<ITfDocumentMgr>, _: Ref<ITfDocumentMgr>) -> Result<()> {
        self.may_have_moved()
    }

    fn OnPushContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }

    fn OnPopContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
