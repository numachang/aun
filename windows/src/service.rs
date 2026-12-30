//! 起動と終了、キーの受け取り。入力の状態は`Composer`が持ち、ここは文書と候補の一覧に映すだけ。
//!
//! TSFを呼ぶと、その途中でどの入り口も呼ばれることがある。`RefCell`を借りたまま、TSFを呼ばない。

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use aun::{Composer, Converter, Key};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, LPARAM, WPARAM};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::TextServices::*;
use windows_core::{BOOL, GUID, IUnknown, Interface, Ref, Result, implement};

use crate::attributes::{self, Attributes};
use crate::candidates::{Anchor, Candidates, List};
use crate::document::{Document, compartment, edit, edit_now, is_disabled, is_set};
use crate::guard::{Bound, Guard, catch};
use crate::keys::{is_toggle, pressed};

struct Service {
    guard: Rc<Guard>,
    /// 辞書を開けなければ`None`で、すべてのキーをアプリに渡す。
    converter: Option<&'static Converter>,
    activation: RefCell<Option<Rc<Activation>>>,
    composer: RefCell<Composer>,
    /// 文書に出ている入力。`composer`が空でない間だけある。
    shown: RefCell<Option<Shown>>,
    /// 選んでいる文節の範囲。
    focus: RefCell<Option<ITfRange>>,
    list: RefCell<Option<Rc<OpenList>>>,
    /// アプリが前面にあるか。ない間は、候補の窓を隠す。
    has_focus: Cell<bool>,
}

enum Action {
    Press(Key),
    /// 半角/全角キー。
    Toggle,
    /// 入力の途中でアプリが入力を断った。確定してから、キーを渡す。
    Leave,
}

struct Activation {
    manager: ITfThreadMgr,
    client: u32,
    open_close: ITfCompartment,
    attributes: Attributes,
    _sinks: [Sink; 3],
}

#[derive(Clone)]
struct Shown {
    context: ITfContext,
    composition: ITfComposition,
}

struct OpenList {
    candidates: Candidates,
    context: ITfContext,
    _layout: Option<Sink>,
}

/// 通知の登録。捨てると解除する。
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

impl Service {
    fn activate(self: &Rc<Self>, manager: &ITfThreadMgr, client: u32) -> Result<()> {
        self.deactivate();
        self.has_focus.set(true);
        let object = TextService(Bound::new(self.clone()));
        let sinks: ITfThreadMgrEventSink = object.into();
        let open_close = compartment(manager, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?;
        unsafe { open_close.SetValue(client, &VARIANT::from(1))? };
        let activation = Activation {
            manager: manager.clone(),
            client,
            attributes: Attributes::new()?,
            _sinks: [
                Sink::new(manager, &sinks)?,
                Sink::new(manager, &sinks.cast::<ITfThreadFocusSink>()?)?,
                Sink::new(&open_close, &sinks.cast::<ITfCompartmentEventSink>()?)?,
            ],
            open_close,
        };
        // 登録していないIMEは断られる。キーが来ないだけなので、ほかは動かす。
        let _ = unsafe {
            manager.cast::<ITfKeystrokeMgr>()?.AdviseKeyEventSink(
                client,
                &sinks.cast::<ITfKeyEventSink>()?,
                true,
            )
        };
        self.activation.replace(Some(Rc::new(activation)));
        Ok(())
    }

    fn deactivate(&self) {
        self.leave_document();
        let Some(activation) = self.activation.take() else {
            return;
        };
        if let Ok(keys) = activation.manager.cast::<ITfKeystrokeMgr>() {
            let _ = unsafe { keys.UnadviseKeyEventSink(activation.client) };
        }
    }

    /// 動いていれば、使うものを返す。
    fn active(&self) -> Option<(Rc<Activation>, &'static Converter)> {
        if self.guard.is_stopped() {
            return None;
        }
        Some((self.activation.borrow().clone()?, self.converter?))
    }

    /// このキーですること。アプリに渡すなら`None`。何も変えない。
    fn action(&self, context: &ITfContext, wparam: WPARAM, lparam: LPARAM) -> Option<Action> {
        let (activation, _) = self.active()?;
        let is_composing = self.shown.borrow().is_some();
        if is_disabled(context) {
            return is_composing.then_some(Action::Leave);
        }
        let action = if is_toggle(VIRTUAL_KEY(wparam.0 as u16)) {
            Action::Toggle
        } else if is_set(&activation.open_close) {
            let key = pressed(wparam, lparam)?;
            self.composer
                .borrow()
                .accepts(key)
                .then_some(Action::Press(key))?
        } else {
            return None;
        };
        let is_secret = || {
            edit_now(
                &self.guard,
                activation.client,
                context,
                TF_ES_READ,
                |document| document.is_secret(),
            )
            .unwrap_or(true)
        };
        (is_composing || !is_secret()).then_some(action)
    }

    /// キーを使ったら`true`。
    fn key_down(self: &Rc<Self>, context: &ITfContext, wparam: WPARAM, lparam: LPARAM) -> bool {
        let is_elsewhere =
            (self.shown.borrow().as_ref()).is_some_and(|shown| shown.context != *context);
        if is_elsewhere {
            self.leave_document();
        }
        let Some((activation, converter)) = self.active() else {
            return false;
        };
        let key = match self.action(context, wparam, lparam) {
            None => return false,
            Some(Action::Leave) => {
                self.leave_document();
                return false;
            }
            Some(Action::Toggle) => return self.toggle(&activation).is_ok(),
            Some(Action::Press(key)) => key,
        };
        let service = self.clone();
        let attributes = activation.attributes;
        let is_used = edit_now(
            &self.guard,
            activation.client,
            context,
            TF_ES_READWRITE,
            move |document| service.press(&document, converter, attributes, key),
        );
        self.show_list(&activation, context);
        is_used.unwrap_or(false)
    }

    fn toggle(&self, activation: &Activation) -> Result<()> {
        let is_open = is_set(&activation.open_close);
        let value = VARIANT::from(i32::from(!is_open));
        unsafe { activation.open_close.SetValue(activation.client, &value) }
    }

    /// キーを使ったら`true`。
    fn press(
        self: &Rc<Self>,
        document: &Document,
        converter: &Converter,
        attributes: Attributes,
        key: Key,
    ) -> bool {
        let is_start = self.composer.borrow().is_empty();
        let context = is_start.then(|| document.preceding_text()).flatten();
        let response = (self.composer.borrow_mut()).press(converter, || context, key);
        match self.write(document, response.commit, attributes) {
            Ok(()) => !response.pass_key,
            Err(_) => {
                // 文書に出せない入力を、続けない。
                self.composer.take();
                self.focus.take();
                if let Some(shown) = self.shown.take() {
                    let _ = document.end(&shown.composition);
                }
                false
            }
        }
    }

    /// 確定した文字を書いてから、残りの入力を表示する。
    fn write(
        self: &Rc<Self>,
        document: &Document,
        commit: Option<String>,
        attributes: Attributes,
    ) -> Result<()> {
        if let Some(text) = commit {
            let composition = self.composition(document)?;
            self.shown.take();
            document.commit(&composition, &text)?;
        }
        let phrases: Vec<_> = (self.composer.borrow().view().phrases.iter())
            .map(|phrase| (phrase.text.to_owned(), phrase.focused))
            .collect();
        if phrases.is_empty() {
            self.focus.take();
            return match self.shown.take() {
                Some(shown) => document.commit(&shown.composition, ""),
                None => Ok(()),
            };
        }
        let composition = self.composition(document)?;
        let range = unsafe { composition.GetRange()? };
        let focus = document.show(&range, &phrases, attributes)?;
        if self.shown.borrow().is_none() {
            // 表示している途中で、アプリが打ち切った。
            document.clear_attributes(&range);
            return Ok(());
        }
        self.focus.replace(focus);
        Ok(())
    }

    /// 文書に出ている入力。なければ始める。
    fn composition(self: &Rc<Self>, document: &Document) -> Result<ITfComposition> {
        if let Some(shown) = &*self.shown.borrow() {
            return Ok(shown.composition.clone());
        }
        let sink: ITfCompositionSink = TextService(Bound::new(self.clone())).into();
        let composition = document.start(&sink)?;
        self.shown.replace(Some(Shown {
            context: document.context().clone(),
            composition: composition.clone(),
        }));
        Ok(composition)
    }

    /// 表示中の文字を確定して、入力を終える。
    fn end_input(&self) {
        self.composer.borrow_mut().terminated();
        self.focus.take();
        self.list.take();
        let shown = self.shown.take();
        let activation = self.activation.borrow().clone();
        if let (Some(shown), Some(activation)) = (shown, activation) {
            // 入力欄がもうなければ、終えるものもない。
            let _ = edit(
                &self.guard,
                activation.client,
                &shown.context,
                TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                move |document| {
                    let _ = document.end(&shown.composition);
                },
            );
        }
    }

    /// 入力を終え、打ったものを忘れる。次の入力欄に持ち越さない。
    fn leave_document(&self) {
        self.end_input();
        self.composer.take();
    }

    /// 候補の一覧を、`composer`に合わせて開閉する。
    fn show_list(self: &Rc<Self>, activation: &Activation, context: &ITfContext) {
        let current = |service: &Self| {
            let composer = service.composer.borrow();
            composer.view().candidates.map(|candidates| List {
                texts: candidates.texts.into_iter().map(str::to_owned).collect(),
                selected: candidates.selected,
            })
        };
        let Some(list) = current(self) else {
            self.list.take();
            return;
        };
        let open = self.list.borrow().clone();
        match open {
            Some(open) => open.candidates.update(list),
            None => match self.open_list(activation, context, list) {
                Ok(open) => drop(self.list.replace(Some(Rc::new(open)))),
                // 一覧を出せなくても、変換は続けられる。
                Err(_) => return,
            },
        }
        if current(self).is_none() {
            // 開いている途中で、アプリが入力を打ち切った。
            self.list.take();
            return;
        }
        self.place_list(activation.client);
    }

    fn open_list(
        self: &Rc<Self>,
        activation: &Activation,
        context: &ITfContext,
        list: List,
    ) -> Result<OpenList> {
        let candidates = Candidates::open(
            self.guard.clone(),
            activation.manager.cast()?,
            unsafe { context.GetDocumentMgr()? },
            list,
        )?;
        let sink: ITfTextLayoutSink = TextService(Bound::new(self.clone())).into();
        Ok(OpenList {
            candidates,
            context: context.clone(),
            _layout: Sink::new(context, &sink).ok(),
        })
    }

    fn focus_changed(self: &Rc<Self>, has_focus: bool) {
        self.has_focus.set(has_focus);
        let activation = self.activation.borrow().clone();
        if let Some(activation) = activation {
            self.place_list(activation.client);
        }
    }

    /// 一覧を、選んでいる文節の位置に置く。アプリが位置を決めていなければ、決まったときに呼ばれる。
    fn place_list(self: &Rc<Self>, client: u32) {
        let Some(open) = self.list.borrow().clone() else {
            return;
        };
        if !self.has_focus.get() {
            open.candidates.place(None);
            return;
        }
        let service = Rc::downgrade(self);
        let asked = edit(
            &self.guard,
            client,
            &open.context,
            TF_ES_ASYNCDONTCARE | TF_ES_READ,
            move |document| {
                let Some(service) = Weak::upgrade(&service) else {
                    return;
                };
                let focus = service.focus.borrow().clone();
                let Some(open) = service.list.borrow().clone() else {
                    return;
                };
                let phrase = focus.and_then(|focus| document.position(&focus));
                let owner = document.window();
                let phrase = phrase.filter(|_| service.has_focus.get());
                open.candidates
                    .place(phrase.map(|phrase| Anchor { phrase, owner }));
            },
        );
        if asked.is_err() {
            open.candidates.place(None);
        }
    }
}

/// 同じ入力を、TSFに複数のオブジェクトとして渡すことがある。
#[implement(
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfThreadMgrEventSink,
    ITfThreadFocusSink,
    ITfCompartmentEventSink,
    ITfCompositionSink,
    ITfTextLayoutSink,
    ITfDisplayAttributeProvider,
    Agile = false
)]
pub struct TextService(Bound<Rc<Service>>);

impl TextService {
    /// `converter`がなければ、すべてのキーをアプリに渡す。
    pub fn new(converter: Option<&'static Converter>) -> Self {
        Self(Bound::new(Rc::new_cyclic(|service: &Weak<Service>| {
            let service = service.clone();
            Service {
                guard: Rc::new(Guard::new(move || {
                    if let Some(service) = service.upgrade() {
                        service.leave_document();
                    }
                })),
                converter,
                activation: RefCell::default(),
                composer: RefCell::default(),
                shown: RefCell::default(),
                focus: RefCell::default(),
                list: RefCell::default(),
                has_focus: Cell::new(true),
            }
        })))
    }
}

impl TextService_Impl {
    fn enter<R>(&self, fallback: impl Fn() -> R, run: impl FnOnce(&Rc<Service>) -> R) -> R {
        catch(fallback(), || {
            let service = &*self.0;
            service.guard.enter(fallback(), || run(service))
        })
    }

    /// 後始末や通知。失敗しても、アプリに伝えることはない。
    fn notified(&self, run: impl FnOnce(&Rc<Service>)) -> Result<()> {
        self.enter(|| (), run);
        Ok(())
    }
}

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, manager: Ref<ITfThreadMgr>, client: u32) -> Result<()> {
        self.ActivateEx(manager, client, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        self.notified(|service| service.deactivate())
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, manager: Ref<ITfThreadMgr>, client: u32, _: u32) -> Result<()> {
        let manager = manager.ok()?;
        self.enter(
            || Err(E_FAIL.into()),
            |service| service.activate(manager, client),
        )
    }
}

impl ITfKeyEventSink_Impl for TextService_Impl {
    fn OnSetFocus(&self, _: BOOL) -> Result<()> {
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        context: Ref<ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let Some(context) = context.as_ref() else {
            return Ok(false.into());
        };
        let takes = self.enter(
            || false,
            |service| service.action(context, wparam, lparam).is_some(),
        );
        Ok(takes.into())
    }

    fn OnTestKeyUp(&self, _: Ref<ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(false.into())
    }

    fn OnKeyDown(&self, context: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        let Some(context) = context.as_ref() else {
            return Ok(false.into());
        };
        let is_used = self.enter(
            || false,
            |service| service.key_down(context, wparam, lparam),
        );
        Ok(is_used.into())
    }

    fn OnKeyUp(&self, _: Ref<ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(false.into())
    }

    fn OnPreservedKey(&self, _: Ref<ITfContext>, _: *const GUID) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl ITfThreadMgrEventSink_Impl for TextService_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(&self, to: Ref<ITfDocumentMgr>, from: Ref<ITfDocumentMgr>) -> Result<()> {
        if to.as_ref() == from.as_ref() {
            return Ok(());
        }
        self.notified(|service| service.leave_document())
    }

    fn OnPushContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }

    fn OnPopContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }
}

impl ITfThreadFocusSink_Impl for TextService_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        self.notified(|service| service.focus_changed(true))
    }

    fn OnKillThreadFocus(&self) -> Result<()> {
        self.notified(|service| service.focus_changed(false))
    }
}

impl ITfCompartmentEventSink_Impl for TextService_Impl {
    /// 半角/全角キーのほかに、アプリが切り替えたときにも来る。
    fn OnChange(&self, _: *const GUID) -> Result<()> {
        self.notified(|service| {
            let activation = service.activation.borrow().clone();
            if activation.is_some_and(|activation| !is_set(&activation.open_close)) {
                service.end_input();
            }
        })
    }
}

impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(&self, cookie: u32, composition: Ref<ITfComposition>) -> Result<()> {
        self.notified(|service| {
            let is_ours = service
                .shown
                .borrow()
                .as_ref()
                .is_some_and(|shown| Some(&shown.composition) == composition.as_ref());
            if !is_ours {
                return;
            }
            service.composer.borrow_mut().terminated();
            service.focus.take();
            if let Some(shown) = service.shown.take()
                && let Ok(range) = unsafe { shown.composition.GetRange() }
            {
                Document::with_cookie(shown.context, cookie).clear_attributes(&range);
            }
            service.list.take();
        })
    }
}

impl ITfTextLayoutSink_Impl for TextService_Impl {
    fn OnLayoutChange(
        &self,
        _: Ref<ITfContext>,
        change: TfLayoutCode,
        _: Ref<ITfContextView>,
    ) -> Result<()> {
        self.notified(|service| {
            if change == TF_LC_DESTROY {
                if let Some(open) = service.list.borrow().clone() {
                    open.candidates.place(None);
                }
                return;
            }
            let activation = service.activation.borrow().clone();
            if let Some(activation) = activation {
                service.place_list(activation.client);
            }
        })
    }
}

impl ITfDisplayAttributeProvider_Impl for TextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        self.enter(|| Err(E_FAIL.into()), |_| Ok(attributes::all()))
    }

    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "引数の型は、windowsクレートのトレイトが決めている"
    )]
    fn GetDisplayAttributeInfo(&self, id: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        // SAFETY: nullでなければ、呼び出し側が有効なGUIDを渡す。
        let id = unsafe { id.as_ref() }.ok_or(E_INVALIDARG)?;
        self.enter(|| Err(E_FAIL.into()), |_| attributes::info(id))
    }
}
