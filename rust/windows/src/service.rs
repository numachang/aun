//! TSFを呼ぶと、その途中でどの入り口も呼ばれることがある。`RefCell`を借りたまま、TSFを呼ばない。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::mem;
use std::rc::{Rc, Weak};
use std::time::Duration;

use aun::{Composer, Converter, Key, Response};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HWND, LPARAM, WPARAM};
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use windows_core::{BOOL, GUID, IUnknown, Interface, Ref, Result, implement};

use crate::advisor::{Advisor, Asked};
use crate::attributes::{self, Attributes};
use crate::document::{Document, FieldKind, compartment, edit, edit_now, is_disabled, is_set, set};
use crate::guard::{Bound, Guard, catch};
use crate::keys::{Switch, pressed, switch};
use crate::lessons::LessonFile;
use crate::mode::ModeIcon;
use crate::model::Notice;
use crate::popup::{Anchor, Content, List, Popup};
use crate::retyping::Strokes;
use crate::trace::trace;

/// 打つ手がこれだけ止まったら、モデルに聞く。
const PAUSE: Duration = Duration::from_millis(80);
/// 答えが来たかを見に行く間隔。
const POLL: Duration = Duration::from_millis(15);
/// 確定するキーや候補を開くキーで、答えを待つ時間。過ぎたら、表示のまま進む。
const LIMIT: Duration = Duration::from_millis(150);

struct Service {
    guard: Rc<Guard>,
    converter: Option<&'static Converter>,
    advisor: Option<&'static Advisor>,
    lessons: Option<&'static LessonFile>,
    asked: RefCell<Option<Asked>>,
    /// 今の入力で、モデルに先に渡した直前の文章。
    prepared: RefCell<Option<String>>,
    timer: RefCell<Option<Timer>>,
    activation: RefCell<Option<Rc<Activation>>>,
    composer: RefCell<Composer>,
    strokes: RefCell<Strokes>,
    /// 最後に打った欄が、打ったものを覚えない欄だった。
    is_private: Cell<bool>,
    /// 文書に出ている入力。`composer`が空でない間だけある。
    shown: RefCell<Option<Shown>>,
    focus: RefCell<Option<ITfRange>>,
    popup: RefCell<Option<Rc<OpenPopup>>>,
    is_in_front: Cell<bool>,
}

enum Action {
    Press(Key, FieldKind),
    Switch(Switch),
    /// 入力の途中で、入力を受けない欄に変わった。確定してから、キーを渡す。
    Leave,
}

struct Activation {
    manager: ITfThreadMgr,
    client: u32,
    open_close: ITfCompartment,
    attributes: Attributes,
    /// 出せなくても、入力はできる。
    icon: Option<ModeIcon>,
    _sinks: [Sink; 3],
}

#[derive(Clone)]
struct Shown {
    context: ITfContext,
    composition: ITfComposition,
    _edits: Option<Rc<Sink>>,
}

struct OpenPopup {
    popup: Popup,
    context: ITfContext,
    _layout: Option<Sink>,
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

/// 1回だけ鳴る。鳴る前に捨てると、止まる。
struct Timer(usize);

thread_local! {
    static TIMERS: RefCell<BTreeMap<usize, Weak<Service>>> = const { RefCell::new(BTreeMap::new()) };
}

impl Timer {
    fn start(service: &Rc<Service>, after: Duration) -> Option<Self> {
        let id = unsafe { SetTimer(None, 0, after.as_millis() as u32, Some(timer_fired)) };
        (id != 0).then(|| {
            TIMERS.with_borrow_mut(|timers| timers.insert(id, Rc::downgrade(service)));
            Self(id)
        })
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        TIMERS.with_borrow_mut(|timers| timers.remove(&self.0));
        let _ = unsafe { KillTimer(None, self.0) };
    }
}

unsafe extern "system" fn timer_fired(_: HWND, _: u32, timer: usize, _: u32) {
    catch((), || {
        let service = TIMERS.with_borrow(|timers| timers.get(&timer).and_then(Weak::upgrade));
        if let Some(service) = service {
            service.guard.enter((), || service.consult());
        }
    });
}

impl Service {
    fn activate(self: &Rc<Self>, manager: &ITfThreadMgr, client: u32) -> Result<()> {
        self.deactivate();
        self.is_in_front.set(true);
        let object = TextService(Bound::new(self.clone()));
        let sinks: ITfThreadMgrEventSink = object.into();
        let open_close = compartment(manager, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?;
        set(&open_close, client, true)?;
        let activation = Activation {
            manager: manager.clone(),
            client,
            attributes: Attributes::new()?,
            icon: ModeIcon::add(manager, &open_close, client).ok(),
            _sinks: [
                Sink::new(manager, &sinks)?,
                Sink::new(manager, &sinks.cast::<ITfThreadFocusSink>()?)?,
                Sink::new(&open_close, &sinks.cast::<ITfCompartmentEventSink>()?)?,
            ],
            open_close,
        };
        let advised = unsafe {
            manager.cast::<ITfKeystrokeMgr>()?.AdviseKeyEventSink(
                client,
                &sinks.cast::<ITfKeyEventSink>()?,
                true,
            )
        };
        // 登録していないIMEは、`E_INVALIDARG`で断られる。登録しないテストのために、ほかは動かす。
        advised.or_else(|error| match error.code() {
            E_INVALIDARG => Ok(()),
            _ => Err(error),
        })?;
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

    fn active(&self) -> Option<(Rc<Activation>, &'static Converter)> {
        if self.guard.is_stopped() {
            trace(|| "stopped after a panic".into());
            return None;
        }
        if self.converter.is_none() {
            trace(|| "no dictionary".into());
        }
        Some((self.activation()?, self.converter?))
    }

    fn activation(&self) -> Option<Rc<Activation>> {
        self.activation.borrow().clone()
    }

    fn is_shown_in(&self, composition: &ITfComposition) -> bool {
        (self.shown.borrow().as_ref()).is_some_and(|shown| shown.composition == *composition)
    }

    fn action(&self, context: &ITfContext, wparam: WPARAM, lparam: LPARAM) -> Option<Action> {
        let (activation, _) = self.active()?;
        let is_composing = self.shown.borrow().is_some();
        if is_disabled(context) {
            trace(|| "the app disabled the keyboard".into());
            return is_composing.then_some(Action::Leave);
        }
        let key = if let Some(switch) = switch(wparam) {
            Err(switch)
        } else if is_set(&activation.open_close) {
            let key = match pressed(wparam, lparam)? {
                // 英単語の候補が見えていなければ、Tabで選ばせない。
                Key::Tab if !self.shows_words() => Key::Other,
                key => key,
            };
            Ok(self.composer.borrow().accepts(key).then_some(key)?)
        } else {
            trace(|| "turned off".into());
            return None;
        };
        // 許可をもらえなければ、キーを渡し、入力はそのまま残す。
        let kind = edit_now(
            &self.guard,
            activation.client,
            context,
            TF_ES_READ,
            |document| document.field_kind(),
        );
        if kind.is_none() {
            trace(|| "the app refused the edit".into());
        }
        match (kind?, key) {
            (FieldKind::Secret, _) => is_composing.then_some(Action::Leave),
            (_, Err(switch)) => Some(Action::Switch(switch)),
            (kind, Ok(key)) => Some(Action::Press(key, kind)),
        }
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
        let (key, kind) = match self.action(context, wparam, lparam) {
            None => return false,
            Some(Action::Leave) => {
                self.leave_document();
                return false;
            }
            Some(Action::Switch(switch)) => return self.switch(&activation, switch).is_ok(),
            Some(Action::Press(key, kind)) => (key, kind),
        };
        self.is_private.set(kind == FieldKind::Private);
        if self.composer.borrow().waits_for_answer(key) {
            self.wait_for_answer(converter);
        }
        let service = self.clone();
        let attributes = activation.attributes;
        let is_used = edit_now(
            &self.guard,
            activation.client,
            context,
            TF_ES_READWRITE,
            move |document| service.press(&document, converter, attributes, key),
        );
        self.forget_if_private();
        self.show_popup(&activation, context);
        self.asked.take();
        self.prepare();
        self.wake_after(PAUSE);
        is_used.unwrap_or(false)
    }

    fn prepare(&self) {
        let context = self.composer.borrow().question().map(|asked| asked.context);
        if *self.prepared.borrow() == context {
            return;
        }
        if let (Some(advisor), Some(context)) = (self.advisor, &context) {
            advisor.prepare(context.clone());
        }
        self.prepared.replace(context);
    }

    fn forget_if_private(&self) {
        if self.is_private.get() {
            self.composer.borrow_mut().forget();
        }
    }

    /// 表示中の文字を、確定したことにする。
    fn terminated(&self) {
        self.composer.borrow_mut().terminated();
        self.strokes.borrow_mut().discard();
        self.forget_if_private();
    }

    fn wake_after(self: &Rc<Self>, after: Duration) {
        let is_needed = self.advisor.is_some() && self.composer.borrow().question().is_some();
        let timer = is_needed.then(|| Timer::start(self, after)).flatten();
        self.timer.replace(timer);
    }

    fn ask(&self, converter: &'static Converter) -> Option<Asked> {
        let question = self.composer.borrow().question()?;
        let asked = self.asked.take();
        (asked.filter(|asked| asked.question == question))
            .or_else(|| Some(self.advisor?.ask(converter, question)))
    }

    fn wait_for_answer(&self, converter: &'static Converter) {
        if let Some(asked) = self.ask(converter) {
            let answer = asked.wait(LIMIT);
            (self.composer.borrow_mut()).answer(converter, &asked.question, answer.as_ref());
        }
    }

    fn consult(self: &Rc<Self>) {
        self.timer.take();
        let Some((activation, converter)) = self.active() else {
            return;
        };
        let Some(asked) = self.ask(converter) else {
            return;
        };
        let Some(answer) = asked.answer() else {
            self.asked.replace(Some(asked));
            self.wake_after(POLL);
            return;
        };
        let is_changed =
            (self.composer.borrow_mut()).answer(converter, &asked.question, answer.as_ref());
        let shown = self.shown.borrow().clone();
        let Some(shown) = shown.filter(|_| is_changed) else {
            return;
        };
        let service = Rc::downgrade(self);
        let attributes = activation.attributes;
        let composition = shown.composition;
        // 断られたら、次のキーで直る。
        let _ = edit(
            &self.guard,
            activation.client,
            &shown.context,
            TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
            move |document| {
                let Some(service) = Weak::upgrade(&service) else {
                    return;
                };
                // 許しが遅れて来る間に、別の入力が始まっていることがある。
                if service.is_shown_in(&composition) {
                    let is_shown = service.show(&document, None, attributes);
                    if !is_shown {
                        service.popup.take();
                    }
                }
            },
        );
    }

    fn switch(&self, activation: &Activation, switch: Switch) -> Result<()> {
        let was_open = is_set(&activation.open_close);
        let is_open = match switch {
            Switch::On => true,
            Switch::Off => false,
            Switch::Toggle => !was_open,
        };
        if is_open == was_open {
            return Ok(());
        }
        set(&activation.open_close, activation.client, is_open)
    }

    fn press(
        self: &Rc<Self>,
        document: &Document,
        converter: &Converter,
        attributes: Attributes,
        key: Key,
    ) -> bool {
        let is_start = self.composer.borrow().is_empty();
        let context = is_start.then(|| document.preceding_text()).flatten();
        if is_start && let Some(lessons) = self.lessons {
            lessons.catch_up(converter);
        }
        let mut response = (self.composer.borrow_mut()).press(converter, || context, key);
        if !response.lessons.is_empty() && !self.is_private.get() {
            match self.lessons {
                Some(lessons) => lessons.learn(converter, &response.lessons),
                None => converter.learn(response.lessons.iter().cloned()),
            }
            if let Some(advisor) = self.advisor {
                advisor.notify(Notice::Learn(mem::take(&mut response.lessons)));
            }
        }
        let is_written = self.show(document, Some(&response), attributes);
        if is_written {
            self.record(key, response.commit.as_deref());
        }
        is_written && !response.pass_key
    }

    fn record(&self, key: Key, commit: Option<&str>) {
        let mut strokes = self.strokes.borrow_mut();
        if self.is_private.get() {
            strokes.discard();
            return;
        }
        let retyped = commit.and_then(|text| strokes.commit(text));
        if let (Some(advisor), Some(retyped)) = (self.advisor, retyped) {
            advisor.notify(Notice::Record(retyped));
        }
        let composer = self.composer.borrow();
        let is_erased = key == Key::Backspace && commit.is_none();
        if is_erased || !composer.is_empty() {
            strokes.push(key, composer.view().keys);
        } else {
            strokes.discard();
        }
    }

    /// 文書に書けなければ、入力をやめて`false`を返す。
    fn show(
        self: &Rc<Self>,
        document: &Document,
        response: Option<&Response>,
        attributes: Attributes,
    ) -> bool {
        let is_written = self.write(document, response, attributes).is_ok();
        if !is_written {
            self.composer.take();
            self.strokes.borrow_mut().discard();
            self.focus.take();
            if let Some(shown) = self.shown.take() {
                let _ = document.end(&shown.composition);
            }
        }
        is_written
    }

    fn write(
        self: &Rc<Self>,
        document: &Document,
        response: Option<&Response>,
        attributes: Attributes,
    ) -> Result<()> {
        if let Some(response) = response
            && let Some(text) = &response.commit
        {
            let composition = self.composition(document)?;
            self.shown.take();
            document.commit(&composition, text, response.caret_inside)?;
        }
        let phrases: Vec<_> = (self.composer.borrow().view().phrases.iter())
            .map(|phrase| (phrase.text.to_owned(), phrase.focused))
            .collect();
        if phrases.is_empty() {
            self.focus.take();
            return match self.shown.take() {
                Some(shown) => document.commit(&shown.composition, "", false),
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

    fn composition(self: &Rc<Self>, document: &Document) -> Result<ITfComposition> {
        if let Some(shown) = &*self.shown.borrow() {
            return Ok(shown.composition.clone());
        }
        let sink: ITfCompositionSink = TextService(Bound::new(self.clone())).into();
        let composition = document.start(&sink)?;
        let edits = (sink.cast::<ITfTextEditSink>())
            .and_then(|sink| Sink::new(document.context(), &sink))
            .ok();
        self.shown.replace(Some(Shown {
            context: document.context().clone(),
            composition: composition.clone(),
            _edits: edits.map(Rc::new),
        }));
        Ok(composition)
    }

    fn end_input(&self) {
        self.terminated();
        self.focus.take();
        self.popup.take();
        let shown = self.shown.take();
        if let (Some(shown), Some(activation)) = (shown, self.activation()) {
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

    fn leave_document(&self) {
        self.end_input();
        self.composer.take();
    }

    fn show_popup(self: &Rc<Self>, activation: &Activation, context: &ITfContext) {
        let current = |service: &Self| {
            let composer = service.composer.borrow();
            let view = composer.view();
            match view.candidates {
                Some(candidates) => Some(Content::List(List {
                    keys: candidates.keys.to_owned(),
                    texts: candidates.texts.into_iter().map(str::to_owned).collect(),
                    notes: candidates.notes.into_iter().map(str::to_owned).collect(),
                    selected: candidates.selected,
                    meaning: candidates.meaning.to_vec(),
                })),
                None => {
                    (!view.keys.is_empty()).then(|| Content::typing(view.keys, &view.completions))
                }
            }
        };
        let Some(content) = current(self) else {
            self.popup.take();
            return;
        };
        let open = self.popup.borrow().clone();
        match open.filter(|open| open.popup.is_list() == content.is_list()) {
            Some(open) => open.popup.update(content),
            None => {
                self.popup.take();
                match self.open_popup(activation, context, content) {
                    Ok(open) => drop(self.popup.replace(Some(Rc::new(open)))),
                    Err(_) => return,
                }
            }
        }
        if current(self).is_none() {
            // 開いている途中で、アプリが入力を打ち切った。
            self.popup.take();
            return;
        }
        self.place_popup(activation.client);
    }

    /// 一覧を開いた後は、アプリが描くときにも中身が渡っている。
    fn shows_words(&self) -> bool {
        let open = self.popup.borrow();
        open.as_ref()
            .is_some_and(|open| open.popup.is_list() || open.popup.is_drawn_by_us())
    }

    fn open_popup(
        self: &Rc<Self>,
        activation: &Activation,
        context: &ITfContext,
        content: Content,
    ) -> Result<OpenPopup> {
        let popup = Popup::open(
            self.guard.clone(),
            activation.manager.cast()?,
            context.clone(),
            content,
        )?;
        let sink: ITfTextLayoutSink = TextService(Bound::new(self.clone())).into();
        Ok(OpenPopup {
            popup,
            context: context.clone(),
            _layout: Sink::new(context, &sink).ok(),
        })
    }

    fn focus_changed(self: &Rc<Self>, is_in_front: bool) {
        self.is_in_front.set(is_in_front);
        if let Some(activation) = self.activation() {
            if is_in_front && let Some(icon) = &activation.icon {
                icon.refresh();
            }
            self.place_popup(activation.client);
        }
    }

    fn place_popup(self: &Rc<Self>, client: u32) {
        let Some(open) = self.popup.borrow().clone() else {
            return;
        };
        if !self.is_in_front.get() {
            open.popup.place(None);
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
                let Some(open) = service.popup.borrow().clone() else {
                    return;
                };
                let range = if open.popup.is_list() {
                    service.focus.borrow().clone()
                } else {
                    let shown = service.shown.borrow().clone();
                    shown.and_then(|shown| unsafe { shown.composition.GetRange() }.ok())
                };
                let phrase = range.and_then(|range| document.position(&range));
                let owner = document.window();
                let phrase = phrase.filter(|_| service.is_in_front.get());
                open.popup
                    .place(phrase.map(|phrase| Anchor { phrase, owner }));
            },
        );
        if asked.is_err() {
            open.popup.place(None);
        }
    }
}

#[implement(
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfThreadMgrEventSink,
    ITfThreadFocusSink,
    ITfCompartmentEventSink,
    ITfCompositionSink,
    ITfTextEditSink,
    ITfTextLayoutSink,
    ITfDisplayAttributeProvider,
    Agile = false
)]
pub struct TextService(Bound<Rc<Service>>);

impl TextService {
    pub fn new(
        converter: Option<&'static Converter>,
        advisor: Option<&'static Advisor>,
        lessons: Option<&'static LessonFile>,
    ) -> Self {
        Self(Bound::new(Rc::new_cyclic(|service: &Weak<Service>| {
            let service = service.clone();
            Service {
                guard: Rc::new(Guard::new(move || {
                    if let Some(service) = service.upgrade() {
                        service.leave_document();
                    }
                })),
                converter,
                advisor,
                lessons,
                asked: RefCell::default(),
                prepared: RefCell::default(),
                timer: RefCell::default(),
                activation: RefCell::default(),
                composer: RefCell::default(),
                strokes: RefCell::default(),
                is_private: Cell::default(),
                shown: RefCell::default(),
                focus: RefCell::default(),
                popup: RefCell::default(),
                is_in_front: Cell::new(true),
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
    /// キーで切り替えたときのほかに、アプリが切り替えたときにも来る。
    fn OnChange(&self, _: *const GUID) -> Result<()> {
        self.notified(|service| {
            let Some(activation) = service.activation() else {
                return;
            };
            if !is_set(&activation.open_close) {
                service.end_input();
            }
            if let Some(icon) = &activation.icon {
                icon.refresh();
            }
        })
    }
}

impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(&self, cookie: u32, composition: Ref<ITfComposition>) -> Result<()> {
        self.notified(|service| {
            let is_ours = composition
                .as_ref()
                .is_some_and(|composition| service.is_shown_in(composition));
            if !is_ours {
                return;
            }
            service.terminated();
            service.focus.take();
            if let Some(shown) = service.shown.take()
                && let Ok(range) = unsafe { shown.composition.GetRange() }
            {
                Document::with_cookie(shown.context, cookie).clear_attributes(&range);
            }
            service.popup.take();
        })
    }
}

impl ITfTextEditSink_Impl for TextService_Impl {
    fn OnEndEdit(
        &self,
        context: Ref<ITfContext>,
        cookie: u32,
        _: Ref<ITfEditRecord>,
    ) -> Result<()> {
        self.notified(|service| {
            let shown = service.shown.borrow().clone();
            let (Some(shown), Some(context)) = (shown, context.as_ref()) else {
                return;
            };
            let document = Document::with_cookie(context.clone(), cookie);
            if shown.context == *context
                && document
                    .is_selection_within(&shown.composition)
                    .is_ok_and(|is_within| !is_within)
            {
                service.leave_document();
            }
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
                if let Some(open) = service.popup.borrow().clone() {
                    open.popup.place(None);
                }
                return;
            }
            if let Some(activation) = service.activation() {
                service.place_popup(activation.client);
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
