//! 画面に出ない専用のデスクトップで動かすので、使っている人の画面とフォーカスには触れない。
//! aunをIMEとして登録せず、フォーカスも取らないので、キーと入力欄の切り替えはTSFから届かない。
//! その2つの入り口は、直接呼ぶ。

use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use aun::{Converter, Dictionary, MeaningEntry, Meanings, Sources};
use aun_windows::advisor::{Advisor, Model};
use aun_windows::guard::Bound;
use aun_windows::lessons::LessonFile;
use aun_windows::service::TextService;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Variant::{VARIANT, VT_EMPTY, VT_I4};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::*;

const WORDS: &str = "こうえん 1 1 3000 公園\nこうえん 1 1 3200 講演\nはなす 1 1 3000 話す\n\
                     まけ 1 1 3000 負け\nわたし 1 1 3000 私\nきょうじゅ 1 1 3000 教授\nきょうじゅ 1 1 4500 享受\n\
                     で 1 1 0 で\nの 1 1 0 の\nを 1 1 0 を\nは 1 1 0 は\nゐ 1 1 0 雨";
const ENGLISH: &str = "make\ngit\nstatus\nmerge\nPR\ncd\nrelease\nreleased";
const VECTORS: &str = "3 3\n教授 1 0 0\n講演 1 0.5 0\n公園 0 1 0\n";

struct Bytes {
    bytes: Vec<u8>,
    is_broken: Arc<AtomicBool>,
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        assert!(!self.is_broken.load(Ordering::Relaxed), "試験のパニック");
        &self.bytes
    }
}

fn converter(is_broken: Arc<AtomicBool>) -> &'static Converter {
    let words = WORDS.replace(' ', "\t");
    let sources = Sources {
        words: &words,
        connections: "0",
        english: &[(10, ENGLISH.to_owned())],
        names: "",
        pairs: "",
        triples: "",
        symbols: "",
    };
    let bytes = Dictionary::build(sources, VECTORS.as_bytes()).unwrap();
    let dictionary = Dictionary::open(Bytes { bytes, is_broken }).unwrap();
    let meaning = MeaningEntry {
        surface: "講演".to_owned(),
        reading: "こうえん".to_owned(),
        is_inflected: false,
        senses: vec!["大勢の前で話すこと。".to_owned()],
    };
    let meanings = Meanings::open(Meanings::build(&[], [meaning]));
    Box::leak(Box::new(Converter::new(dictionary).with_meanings(meanings)))
}

pub fn run(test: impl FnOnce(&mut App) + Send + 'static) {
    run_with(true, None, None, test);
}

#[cfg(all(feature = "blood", target_arch = "x86_64"))]
mod native;

#[test]
#[ignore = "WindowsサンドボックスでRust版とBlood版を両方登録して実行"]
fn installed_pair() {
    thread::spawn(|| {
        enter_desktop();
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
            let mut client = 0;
            manager
                .cast::<ITfThreadMgrEx>()
                .unwrap()
                .ActivateEx(&mut client, TF_TMAE_NOACTIVATETIP)
                .unwrap();
            let rust = GUID::from_u128(0x3e3c8ae6_dd5d_4203_8d95_453a4c290ea2);
            let blood = GUID::from_u128(0x00c9dd11_cdda_4c03_b167_5f622f6a54e9);
            for id in [rust, blood, rust] {
                let service: ITfTextInputProcessorEx =
                    CoCreateInstance(&id, None, CLSCTX_INPROC_SERVER).unwrap();
                service.ActivateEx(&manager, client, 0).unwrap();
                let provider: ITfDisplayAttributeProvider = service.cast().unwrap();
                let mut items = [None, None];
                let mut count = 0;
                provider
                    .EnumDisplayAttributeInfo()
                    .unwrap()
                    .Next(&mut items, &mut count)
                    .unwrap();
                assert_eq!(count, 2);
                service.Deactivate().unwrap();
            }
            manager.Deactivate().unwrap();
        }
    })
    .join()
    .unwrap();
}

#[cfg(feature = "blood")]
#[test]
#[ignore = "AUN_BLOOD_DIR に試用版の版別フォルダーが必要"]
fn blood_commits_the_selected_word_in_a_tsf_document() {
    let folder = PathBuf::from(std::env::var_os("AUN_BLOOD_DIR").unwrap());
    thread::spawn(move || {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let file = std::fs::File::open(folder.join("aun.dict")).unwrap();
        // SAFETY: 試験中はパッケージの辞書を書き換えない。
        let bytes = unsafe { memmap2::Mmap::map(&file).unwrap() };
        let engine = Converter::new(Dictionary::open(bytes).unwrap()).with_blood(&folder);
        let engine = Box::leak(Box::new(engine));
        let app = App::new(Some(engine), None, None, Arc::new(AtomicBool::new(false)));
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
        assert!(app.press(VK_SPACE));
        assert!(app.press_character('3'));
        assert!(app.press(VK_RETURN));
        app.assert_ended("講演");
        assert!(engine.blood_active());
    })
    .join()
    .unwrap();
}

pub fn run_with_lessons(
    model: impl Model + 'static,
    file: PathBuf,
    test: impl FnOnce(&mut App) + Send + 'static,
) {
    let lessons = Box::leak(Box::new(LessonFile::new(file)));
    run_with(true, Some(advisor(model)), Some(lessons), test);
}

pub fn run_with_model(model: impl Model + 'static, test: impl FnOnce(&mut App) + Send + 'static) {
    run_with(true, Some(advisor(model)), None, test);
}

pub fn run_without_dictionary(test: impl FnOnce(&mut App) + Send + 'static) {
    run_with(false, None, None, test);
}

fn advisor(model: impl Model + 'static) -> &'static Advisor {
    Box::leak(Box::new(Advisor::new(model)))
}

fn run_with(
    has_dictionary: bool,
    advisor: Option<&'static Advisor>,
    lessons: Option<&'static LessonFile>,
    test: impl FnOnce(&mut App) + Send + 'static,
) {
    let result = thread::spawn(move || {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let is_broken = Arc::new(AtomicBool::new(false));
        let converter = has_dictionary.then(|| converter(is_broken.clone()));
        test(&mut App::new(converter, advisor, lessons, is_broken));
    })
    .join();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn enter_desktop() {
    static DESKTOP: OnceLock<Mutex<isize>> = OnceLock::new();
    let desktop = DESKTOP.get_or_init(|| {
        let name = HSTRING::from(format!("aun-test-{}", std::process::id()));
        let access = GENERIC_ALL.0;
        let desktop = unsafe {
            CreateDesktopW(
                &name,
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                access,
                None,
            )
        };
        Mutex::new(desktop.unwrap().0 as isize)
    });
    let desktop = HDESK(*desktop.lock().unwrap() as *mut _);
    unsafe { SetThreadDesktop(desktop).unwrap() };
}

pub struct App {
    pub manager: ITfThreadMgr,
    client: u32,
    pub service: ITfTextInputProcessorEx,
    pub keys: ITfKeyEventSink,
    pub field: Field,
    is_broken: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct Field {
    client: u32,
    pub document: ITfDocumentMgr,
    pub context: ITfContext,
    pub owner: Rc<Owner>,
}

impl App {
    fn new(
        converter: Option<&'static Converter>,
        advisor: Option<&'static Advisor>,
        lessons: Option<&'static LessonFile>,
        is_broken: Arc<AtomicBool>,
    ) -> Self {
        Self::with_service(
            TextService::new(converter, advisor, lessons).into(),
            is_broken,
        )
    }

    fn with_service(service: ITfTextInputProcessorEx, is_broken: Arc<AtomicBool>) -> Self {
        unsafe {
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
            let mut client = 0;
            (manager.cast::<ITfThreadMgrEx>().unwrap())
                .ActivateEx(&mut client, TF_TMAE_NOACTIVATETIP)
                .unwrap();
            let field = Field::new(&manager, client);
            manager.SetFocus(&field.document).unwrap();
            let app = Self {
                keys: service.cast().unwrap(),
                manager,
                client,
                service,
                field,
                is_broken,
            };
            app.activate();
            app
        }
    }

    pub fn activate(&self) {
        unsafe { self.service.ActivateEx(&self.manager, self.client, 0) }.unwrap();
    }

    pub fn deactivate(&self) {
        unsafe { self.service.Deactivate() }.unwrap();
    }

    pub fn new_field(&self) -> Field {
        Field::new(&self.manager, self.client)
    }

    pub fn focus(&mut self, field: &Field) {
        let from = std::mem::replace(&mut self.field, field.clone());
        let sink: ITfThreadMgrEventSink = self.service.cast().unwrap();
        unsafe {
            self.manager.SetFocus(&field.document).unwrap();
            sink.OnSetFocus(&field.document, &from.document).unwrap();
        }
    }

    pub fn break_converter(&self) {
        self.is_broken.store(true, Ordering::Relaxed);
    }

    pub fn repair_converter(&self) {
        self.is_broken.store(false, Ordering::Relaxed);
    }

    pub fn press_from_another_thread(&self, key: VIRTUAL_KEY) -> bool {
        struct Shared<T>(T);
        // SAFETY: 決まりを破った呼び出しを試す。`Bound`が、中の値に触る前に止める。
        unsafe impl<T> Sync for Shared<T> {}
        let (wparam, lparam) = self.hold(key, &[]);
        let shared = Shared((&self.keys, &self.field.context));
        let shared = &shared;
        thread::scope(|scope| {
            let call = move || unsafe {
                let (keys, context) = shared.0;
                keys.OnKeyDown(context, wparam, lparam).unwrap().as_bool()
            };
            scope.spawn(call).join().unwrap()
        })
    }

    /// アプリと同じ順に、2つの入り口を呼ぶ。
    pub fn press_with(&self, key: VIRTUAL_KEY, held: &[VIRTUAL_KEY]) -> bool {
        let (wparam, lparam) = self.hold(key, held);
        unsafe {
            let context = &self.field.context;
            self.keys
                .OnTestKeyDown(context, wparam, lparam)
                .unwrap()
                .as_bool()
                && self
                    .keys
                    .OnKeyDown(context, wparam, lparam)
                    .unwrap()
                    .as_bool()
        }
    }

    pub fn test_key(&self, key: VIRTUAL_KEY) -> bool {
        let (wparam, lparam) = self.hold(key, &[]);
        let context = &self.field.context;
        unsafe { self.keys.OnTestKeyDown(context, wparam, lparam) }
            .unwrap()
            .as_bool()
    }

    pub fn press(&self, key: VIRTUAL_KEY) -> bool {
        self.press_with(key, &[])
    }

    fn hold(&self, key: VIRTUAL_KEY, held: &[VIRTUAL_KEY]) -> (WPARAM, LPARAM) {
        let mut state = [0; 256];
        for key in held {
            state[key.0 as usize] = 0x80;
        }
        unsafe {
            // このスレッドの状態だけを変える。
            SetKeyboardState(&state).unwrap();
            let scan_code = MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC);
            (WPARAM(key.0.into()), LPARAM((scan_code as isize) << 16 | 1))
        }
    }

    pub fn enter(&self, text: &str) {
        for character in text.chars() {
            assert!(self.press_character(character), "{character}");
        }
    }

    pub fn press_character(&self, character: char) -> bool {
        let code = unsafe { VkKeyScanW(character as u16) };
        let key = VIRTUAL_KEY(code as u16 & 0xff);
        if code >> 8 & 1 != 0 {
            self.press_with(key, &[VK_SHIFT])
        } else {
            self.press(key)
        }
    }

    pub fn settle(&self) {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }

    /// 文書の内容。下線の文字を`<>`、太い下線の文字を`[]`で囲む。
    pub fn shown(&self) -> String {
        self.shown_in(&self.field)
    }

    /// `text`が下線なしで文書に残り、入力が終わっている。
    #[track_caller]
    pub fn assert_ended(&self, text: &str) {
        assert_eq!(self.shown(), text);
        assert_eq!(self.field.composing(), None);
    }

    pub fn shown_in(&self, field: &Field) -> String {
        let provider: ITfDisplayAttributeProvider = self.service.cast().unwrap();
        let styles: Vec<_> = field.characters();
        let mut shown = String::new();
        let mut current = None;
        // 最後に何もない1文字を足して、開いた括弧を閉じる。
        let end = (None, None);
        let characters = styles
            .into_iter()
            .map(|(c, attribute)| (Some(c), attribute));
        for (character, attribute) in characters.chain([end]) {
            let is_bold = attribute.map(|id| unsafe {
                let mut attribute = TF_DISPLAYATTRIBUTE::default();
                (provider.GetDisplayAttributeInfo(&id).unwrap())
                    .GetAttributeInfo(&mut attribute)
                    .unwrap();
                assert_ne!(attribute.lsStyle, TF_LS_NONE);
                attribute.fBoldLine.as_bool()
            });
            if is_bold != current {
                shown.push_str(match current {
                    Some(true) => "]",
                    Some(false) => ">",
                    None => "",
                });
                shown.push_str(match is_bold {
                    Some(true) => "[",
                    Some(false) => "<",
                    None => "",
                });
                current = is_bold;
            }
            shown.extend(character);
        }
        shown
    }
}

impl Field {
    fn new(manager: &ITfThreadMgr, client: u32) -> Self {
        unsafe {
            let document = manager.CreateDocumentMgr().unwrap();
            let owner = Rc::new(Owner::default());
            let sink: ITfContextOwner = OwnerSink(Bound::new(owner.clone())).into();
            let mut context = None;
            document
                .CreateContext(client, 0, &sink, &mut context, &mut 0)
                .unwrap();
            let context: ITfContext = context.unwrap();
            (context.cast::<ITfSource>().unwrap())
                .AdviseSink(&ITfContextOwner::IID, &sink)
                .unwrap();
            document.Push(&context).unwrap();
            Self {
                client,
                document,
                context,
                owner,
            }
        }
    }

    pub fn edit<R: 'static>(&self, action: impl FnOnce(&ITfContext, u32) -> R + 'static) -> R {
        let result = Rc::new(Cell::new(None));
        let slot = result.clone();
        let context = self.context.clone();
        let session: ITfEditSession =
            Session(Bound::new(Cell::new(Some(Box::new(move |cookie| {
                slot.set(Some(action(&context, cookie)));
            })))))
            .into();
        unsafe {
            (self.context)
                .RequestEditSession(self.client, &session, TF_ES_SYNC | TF_ES_READWRITE)
                .unwrap()
                .unwrap();
        }
        result.take().unwrap()
    }

    pub fn write(&self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.edit(move |context, cookie| unsafe {
            let insert: ITfInsertAtSelection = context.cast().unwrap();
            let range = insert
                .InsertTextAtSelection(cookie, INSERT_TEXT_AT_SELECTION_FLAGS(0), &units)
                .unwrap();
            range.Collapse(cookie, TF_ANCHOR_END).unwrap();
            select(context, cookie, range);
        });
    }

    pub fn select_back(&self, count: i32) {
        self.edit(move |context, cookie| unsafe {
            let range = selection(context, cookie);
            range
                .ShiftStart(cookie, -count, &mut 0, std::ptr::null())
                .unwrap();
            select(context, cookie, range);
        });
    }

    pub fn around_caret(&self) -> (String, String) {
        self.edit(|context, cookie| unsafe {
            let caret = selection(context, cookie);
            let before = context.GetStart(cookie).unwrap();
            before
                .ShiftEndToRange(cookie, &caret, TF_ANCHOR_START)
                .unwrap();
            let after = context.GetEnd(cookie).unwrap();
            after
                .ShiftStartToRange(cookie, &caret, TF_ANCHOR_END)
                .unwrap();
            (read(&before, cookie), read(&after, cookie))
        })
    }

    pub fn clear(&self) {
        self.edit(|context, cookie| unsafe {
            let all = context.GetStart(cookie).unwrap();
            (all.ShiftEndToRange(cookie, &context.GetEnd(cookie).unwrap(), TF_ANCHOR_END)).unwrap();
            all.SetText(cookie, 0, &[]).unwrap();
        });
    }

    pub fn move_to(&self, position: Option<RECT>) {
        self.owner.position.set(position);
        let services: ITfContextOwnerServices = self.context.cast().unwrap();
        unsafe { services.OnLayoutChange().unwrap() };
    }

    fn characters(&self) -> Vec<(char, Option<GUID>)> {
        self.edit(|context, cookie| unsafe {
            let categories: ITfCategoryMgr =
                CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER).unwrap();
            let property = context.GetProperty(&GUID_PROP_ATTRIBUTE).unwrap();
            let end = context.GetEnd(cookie).unwrap();
            let range = context.GetStart(cookie).unwrap();
            let mut characters = Vec::new();
            loop {
                let mut moved = 0;
                range
                    .ShiftEnd(cookie, 1, &mut moved, std::ptr::null())
                    .unwrap();
                if moved == 0 {
                    break;
                }
                let value = property.GetValue(cookie, &range).unwrap();
                let attribute = tsf_integer(&value).filter(|&atom| atom != 0);
                characters.push((
                    read(&range, cookie).chars().next().unwrap(),
                    attribute.map(|atom| categories.GetGUID(atom as u32).unwrap()),
                ));
                range.Collapse(cookie, TF_ANCHOR_END).unwrap();
            }
            assert!(
                range
                    .IsEqualEnd(cookie, &end, TF_ANCHOR_END)
                    .unwrap()
                    .as_bool()
            );
            characters
        })
    }

    pub fn composing(&self) -> Option<String> {
        self.edit(|context, cookie| unsafe {
            composition(context).map(|view| read(&view.GetRange().unwrap(), cookie))
        })
    }

    pub fn caret_to_start(&self) {
        self.edit(|context, cookie| unsafe {
            select(context, cookie, context.GetStart(cookie).unwrap());
        });
    }

    pub fn close(&self) {
        unsafe { self.document.Pop(TF_POPF_ALL) }.unwrap();
    }

    pub fn terminate_composition(&self) {
        let services: ITfContextOwnerCompositionServices = self.context.cast().unwrap();
        unsafe { services.TerminateComposition(&composition(&self.context).unwrap()) }.unwrap();
    }

    pub fn set_compartment(&self, id: &GUID, value: i32) {
        set_compartment(&self.context, self.client, id, value);
    }
}

// 試験用の属性とコンパートメントは整数か未設定。汎用変換を使うと
// 試験側が先にpropsys.dllを読み込み、初回の計測条件が変わる。
fn tsf_integer(value: &VARIANT) -> Option<i32> {
    match value.vt() {
        VT_EMPTY => None,
        // SAFETY: VT_I4 の値は lVal に入る。
        VT_I4 => Some(unsafe { value.Anonymous.Anonymous.Anonymous.lVal }),
        other => panic!("unexpected TSF type {other:?}"),
    }
}

fn set_compartment(owner: &impl Interface, client: u32, id: &GUID, value: i32) {
    let compartments: ITfCompartmentMgr = owner.cast().unwrap();
    unsafe {
        (compartments.GetCompartment(id).unwrap())
            .SetValue(client, &VARIANT::from(value))
            .unwrap();
    }
}

impl App {
    pub fn set_open(&self, is_open: bool) {
        set_compartment(
            &self.manager,
            self.client,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            is_open.into(),
        );
    }

    pub fn is_open(&self) -> bool {
        let compartments: ITfCompartmentMgr = self.manager.cast().unwrap();
        let value = unsafe {
            (compartments.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE))
                .unwrap()
                .GetValue()
                .unwrap()
        };
        tsf_integer(&value).unwrap_or(0) != 0
    }
}

fn composition(context: &ITfContext) -> Option<ITfCompositionView> {
    let compositions: ITfContextComposition = context.cast().unwrap();
    let mut found = [None];
    unsafe {
        let views = compositions.EnumCompositions().unwrap();
        let _ = views.Next(&mut found, &mut 0);
    }
    found[0].take()
}

fn selection(context: &ITfContext, cookie: u32) -> ITfRange {
    let mut selections = [TF_SELECTION::default()];
    unsafe {
        context
            .GetSelection(cookie, TF_DEFAULT_SELECTION, &mut selections, &mut 0)
            .unwrap();
    }
    let [selection] = selections;
    ManuallyDrop::into_inner(selection.range).unwrap()
}

fn select(context: &ITfContext, cookie: u32, range: ITfRange) {
    let mut selections = [TF_SELECTION {
        range: ManuallyDrop::new(Some(range)),
        style: TF_SELECTIONSTYLE::default(),
    }];
    unsafe {
        context.SetSelection(cookie, &selections).unwrap();
        ManuallyDrop::drop(&mut selections[0].range);
    }
}

fn read(range: &ITfRange, cookie: u32) -> String {
    let mut units = [0; 1024];
    let mut length = 0;
    unsafe {
        range.GetText(cookie, 0, &mut units, &mut length).unwrap();
    }
    String::from_utf16(&units[..length as usize]).unwrap()
}

type Action = Box<dyn FnOnce(u32)>;

#[implement(ITfEditSession, Agile = false)]
struct Session(Bound<Cell<Option<Action>>>);

impl ITfEditSession_Impl for Session_Impl {
    fn DoEditSession(&self, cookie: u32) -> Result<()> {
        self.0.take().unwrap()(cookie);
        Ok(())
    }
}

/// 入力欄の種類を聞かれたときの、アプリの答え。
#[derive(Clone, Copy, Debug, Default)]
pub enum ScopeAnswer {
    #[default]
    Nothing,
    Refused,
    WrongType,
    NotAScope,
    Unreadable,
    MissingList,
    Scope(InputScope),
}

#[derive(Default)]
pub struct Owner {
    pub is_read_only: Cell<bool>,
    pub refuses_composition: Cell<bool>,
    pub is_transitory: Cell<bool>,
    pub scope: Cell<ScopeAnswer>,
    pub position: Cell<Option<RECT>>,
    pub window: Cell<HWND>,
    /// この回数だけ書けるか聞かれたら、書けなくなる。
    pub checks_left: Cell<Option<u32>>,
    pub on_update: RefCell<Option<Box<dyn Fn()>>>,
}

#[implement(ITfContextOwner, ITfContextOwnerCompositionSink, Agile = false)]
struct OwnerSink(Bound<Rc<Owner>>);

impl ITfContextOwner_Impl for OwnerSink_Impl {
    fn GetACPFromPoint(&self, _: *const POINT, _: u32) -> Result<i32> {
        Err(E_NOTIMPL.into())
    }

    fn GetTextExt(&self, _: i32, _: i32, position: *mut RECT, clipped: *mut BOOL) -> Result<()> {
        let rect = self.0.position.get().ok_or(TF_E_NOLAYOUT)?;
        unsafe {
            position.write(rect);
            clipped.write(false.into());
        }
        Ok(())
    }

    fn GetScreenExt(&self) -> Result<RECT> {
        self.0.position.get().ok_or_else(|| TF_E_NOLAYOUT.into())
    }

    fn GetStatus(&self) -> Result<TS_STATUS> {
        match self.0.checks_left.get() {
            Some(0) => self.0.is_read_only.set(true),
            left => self.0.checks_left.set(left.map(|left| left - 1)),
        }
        Ok(TS_STATUS {
            dwDynamicFlags: if self.0.is_read_only.get() {
                TS_SD_READONLY
            } else {
                0
            },
            dwStaticFlags: if self.0.is_transitory.get() {
                TS_SS_TRANSITORY
            } else {
                0
            },
        })
    }

    fn GetWnd(&self) -> Result<HWND> {
        Ok(self.0.window.get())
    }

    fn GetAttribute(&self, id: *const GUID) -> Result<VARIANT> {
        if unsafe { *id } != GUID_PROP_INPUTSCOPE {
            return Ok(VARIANT::default());
        }
        match self.0.scope.get() {
            ScopeAnswer::Nothing => Ok(VARIANT::default()),
            ScopeAnswer::Refused => Err(E_NOTIMPL.into()),
            ScopeAnswer::WrongType => Ok(VARIANT::from(1)),
            ScopeAnswer::NotAScope => Ok(VARIANT::from(self.to_interface::<IUnknown>())),
            answer => {
                let scope: ITfInputScope = Scope(answer).into();
                Ok(VARIANT::from(scope.cast::<IUnknown>()?))
            }
        }
    }
}

impl ITfContextOwnerCompositionSink_Impl for OwnerSink_Impl {
    fn OnStartComposition(&self, _: Ref<ITfCompositionView>) -> Result<BOOL> {
        Ok((!self.0.refuses_composition.get()).into())
    }

    fn OnUpdateComposition(&self, _: Ref<ITfCompositionView>, _: Ref<ITfRange>) -> Result<()> {
        if let Some(on_update) = self.0.on_update.take() {
            on_update();
        }
        Ok(())
    }

    fn OnEndComposition(&self, _: Ref<ITfCompositionView>) -> Result<()> {
        Ok(())
    }
}

#[implement(ITfInputScope, Agile = false)]
struct Scope(ScopeAnswer);

impl ITfInputScope_Impl for Scope_Impl {
    fn GetInputScopes(&self, scopes: *mut *mut InputScope, count: *mut u32) -> Result<()> {
        let scope = match self.0 {
            ScopeAnswer::Scope(scope) => scope,
            ScopeAnswer::MissingList => {
                unsafe { count.write(1) };
                return Ok(());
            }
            _ => return Err(E_FAIL.into()),
        };
        unsafe {
            let list = CoTaskMemAlloc(size_of::<InputScope>()).cast::<InputScope>();
            list.write(scope);
            scopes.write(list);
            count.write(1);
        }
        Ok(())
    }

    fn GetPhrase(&self, _: *mut *mut BSTR, _: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetRegularExpression(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetSRGS(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetXML(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
}
