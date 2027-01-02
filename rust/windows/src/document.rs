use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr;
use std::rc::Rc;

use windows::Win32::Foundation::{E_FAIL, HWND, RECT};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VARIANT, VT_EMPTY, VT_I4};
use windows::Win32::UI::TextServices::*;
use windows_core::{BOOL, GUID, IUnknown, Interface, Result, implement};

use crate::attributes::Attributes;
use crate::guard::{Bound, Guard, catch};
use crate::trace::trace;

const PRECEDING_UNITS: usize = 200;

/// `flags`に`TF_ES_SYNC`がなければ、`action`は後で実行されることもある。
pub fn edit(
    guard: &Rc<Guard>,
    client: u32,
    context: &ITfContext,
    flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    action: impl FnOnce(Document) + 'static,
) -> Result<()> {
    let run = {
        let context = context.clone();
        Box::new(move |cookie| action(Document { context, cookie }))
    };
    let session: ITfEditSession = EditSession(Bound::new(Edit {
        guard: guard.clone(),
        run: Cell::new(Some(run)),
    }))
    .into();
    unsafe { context.RequestEditSession(client, &session, flags)?.ok() }
}

pub fn edit_now<R: 'static>(
    guard: &Rc<Guard>,
    client: u32,
    context: &ITfContext,
    flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    action: impl FnOnce(Document) -> R + 'static,
) -> Option<R> {
    let result = Rc::new(Cell::new(None));
    let slot = result.clone();
    edit(
        guard,
        client,
        context,
        TF_ES_SYNC | flags,
        move |document| {
            slot.set(Some(action(document)));
        },
    )
    .ok()?;
    result.take()
}

type Run = Box<dyn FnOnce(u32)>;

struct Edit {
    guard: Rc<Guard>,
    run: Cell<Option<Run>>,
}

#[implement(ITfEditSession, Agile = false)]
struct EditSession(Bound<Edit>);

impl ITfEditSession_Impl for EditSession_Impl {
    fn DoEditSession(&self, cookie: u32) -> Result<()> {
        let failed = || Err(E_FAIL.into());
        catch(failed(), || {
            let edit = &*self.0;
            edit.guard.enter(failed(), || {
                if let Some(run) = edit.run.take() {
                    run(cookie);
                }
                Ok(())
            })
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Ordinary,
    /// 変換はするが、打ったものを覚えない。種類が分からない欄も、これにする。
    Private,
    /// キーをそのままアプリに渡す。
    Secret,
}

pub struct Document {
    context: ITfContext,
    cookie: u32,
}

impl Document {
    /// TSFが許可をくれた呼び出しの中で使う。
    pub fn with_cookie(context: ITfContext, cookie: u32) -> Self {
        Self { context, cookie }
    }

    pub fn context(&self) -> &ITfContext {
        &self.context
    }

    pub fn preceding_text(&self) -> Option<String> {
        let text = self.read_before_selection().ok()?;
        let is_transitory = || {
            unsafe { self.context.GetStatus() }
                .is_ok_and(|status| status.dwStaticFlags & TS_SS_TRANSITORY != 0)
        };
        // TSFに対応していないアプリでは、文章があっても、空に見える。
        (!text.is_empty() || !is_transitory()).then_some(text)
    }

    fn read_before_selection(&self) -> Result<String> {
        let range = self.selection()?;
        let mut units = [0; PRECEDING_UNITS];
        let mut length = 0;
        let mut moved = 0;
        unsafe {
            range.Collapse(self.cookie, TF_ANCHOR_START)?;
            range.ShiftStart(
                self.cookie,
                -(PRECEDING_UNITS as i32),
                &mut moved,
                ptr::null(),
            )?;
            range.GetText(self.cookie, 0, &mut units, &mut length)?;
        }
        // サロゲートペアの途中から始まることがある。
        Ok(char::decode_utf16(units[..length as usize].iter().copied())
            .filter_map(|unit| unit.ok())
            .collect())
    }

    fn selection(&self) -> Result<ITfRange> {
        let mut selections = [TF_SELECTION::default()];
        let mut count = 0;
        unsafe {
            self.context.GetSelection(
                self.cookie,
                TF_DEFAULT_SELECTION,
                &mut selections,
                &mut count,
            )?;
        }
        let [selection] = selections;
        ManuallyDrop::into_inner(selection.range).ok_or_else(|| TF_E_NOSELECTION.into())
    }

    pub fn is_selection_within(&self, composition: &ITfComposition) -> Result<bool> {
        let selection = self.selection()?;
        unsafe {
            let range = composition.GetRange()?;
            Ok(
                selection.CompareStart(self.cookie, &range, TF_ANCHOR_START)? >= 0
                    && selection.CompareEnd(self.cookie, &range, TF_ANCHOR_END)? <= 0,
            )
        }
    }

    pub fn field_kind(&self) -> FieldKind {
        let scopes = self.input_scopes();
        trace(|| {
            let scopes = scopes.as_ref().map_err(|error| error.code());
            format!("input scopes {scopes:?}")
        });
        let is_secret = |scope: &InputScope| {
            matches!(
                *scope,
                IS_PASSWORD
                    | IS_NUMERIC_PASSWORD
                    | IS_NUMERIC_PIN
                    | IS_ALPHANUMERIC_PIN
                    | IS_ALPHANUMERIC_PIN_SET
            )
        };
        match scopes {
            Err(_) => FieldKind::Secret,
            Ok(Some(scopes)) if scopes.iter().any(is_secret) => FieldKind::Secret,
            Ok(Some(scopes)) if !scopes.contains(&IS_PRIVATE) => FieldKind::Ordinary,
            Ok(_) => FieldKind::Private,
        }
    }

    /// アプリが答えなければ`None`。エクスプローラーのアドレスバーなどで起きる。
    fn input_scopes(&self) -> Result<Option<Vec<InputScope>>> {
        let selection = self.selection()?;
        let value = unsafe {
            self.context
                .GetAppProperty(&GUID_PROP_INPUTSCOPE)?
                .GetValue(self.cookie, &selection)
        };
        let Ok(value) = value else {
            return Ok(None);
        };
        // 入力欄の種類を伝えないアプリでは、値が空になる。
        if value.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let scope: ITfInputScope = IUnknown::try_from(&value)?.cast()?;
        let mut scopes = ptr::null_mut();
        let mut count = 0;
        // SAFETY: 成功すれば、`scopes`は`count`個の配列で、受け取った側が解放する。
        unsafe {
            scope.GetInputScopes(&mut scopes, &mut count)?;
            if scopes.is_null() {
                return if count == 0 {
                    Ok(Some(Vec::new()))
                } else {
                    Err(E_FAIL.into())
                };
            }
            let list = std::slice::from_raw_parts(scopes, count as usize).to_vec();
            CoTaskMemFree(Some(scopes.cast()));
            Ok(Some(list))
        }
    }

    pub fn start(&self, sink: &ITfCompositionSink) -> Result<ITfComposition> {
        let insert: ITfInsertAtSelection = self.context.cast()?;
        let compositions: ITfContextComposition = self.context.cast()?;
        unsafe {
            let range = insert.InsertTextAtSelection(self.cookie, TF_IAS_QUERYONLY, &[])?;
            compositions.StartComposition(self.cookie, &range, sink)
        }
    }

    /// 文字を書けなかったときだけ失敗する。下線やカーソルが付かなくても、キーは使った。
    pub fn show(
        &self,
        whole: &ITfRange,
        phrases: &[(String, bool)],
        attributes: Attributes,
    ) -> Result<Option<ITfRange>> {
        let text: String = phrases.iter().map(|(text, _)| text.as_str()).collect();
        unsafe { whole.SetText(self.cookie, 0, &to_units(&text))? };
        let focused = self.underline(whole, phrases, attributes);
        let _ = self.put_caret_after(whole);
        Ok(focused.unwrap_or_default())
    }

    fn underline(
        &self,
        whole: &ITfRange,
        phrases: &[(String, bool)],
        attributes: Attributes,
    ) -> Result<Option<ITfRange>> {
        let mut focused = None;
        unsafe {
            let property = self.context.GetProperty(&GUID_PROP_ATTRIBUTE)?;
            let rest = whole.Clone()?;
            rest.Collapse(self.cookie, TF_ANCHOR_START)?;
            for (text, is_focused) in phrases {
                let mut moved = 0;
                let length = to_units(text).len() as i32;
                rest.ShiftEnd(self.cookie, length, &mut moved, ptr::null())?;
                let attribute = VARIANT::from(attributes.of(*is_focused));
                property.SetValue(self.cookie, &rest, &attribute)?;
                if *is_focused {
                    focused = Some(rest.Clone()?);
                }
                rest.Collapse(self.cookie, TF_ANCHOR_END)?;
            }
        }
        Ok(focused)
    }

    /// 文字を書けなかったときだけ失敗する。そのときも、入力は終える。
    /// `caret_inside`なら、カーソルを最後の1文字の前に置く。
    pub fn commit(
        &self,
        composition: &ITfComposition,
        text: &str,
        caret_inside: bool,
    ) -> Result<()> {
        let written = unsafe {
            composition.GetRange().and_then(|range| {
                range.SetText(self.cookie, 0, &to_units(text))?;
                if caret_inside {
                    let _ = range.ShiftEnd(self.cookie, -1, &mut 0, ptr::null());
                }
                let _ = self.put_caret_after(&range);
                Ok(())
            })
        };
        let _ = self.end(composition);
        written
    }

    /// 表示中の文字を残して、入力を終える。
    pub fn end(&self, composition: &ITfComposition) -> Result<()> {
        if let Ok(range) = unsafe { composition.GetRange() } {
            self.clear_attributes(&range);
        }
        unsafe { composition.EndComposition(self.cookie) }
    }

    pub fn clear_attributes(&self, range: &ITfRange) {
        let _ = unsafe {
            (self.context.GetProperty(&GUID_PROP_ATTRIBUTE))
                .and_then(|property| property.Clear(self.cookie, range))
        };
    }

    fn put_caret_after(&self, range: &ITfRange) -> Result<()> {
        unsafe {
            let caret = range.Clone()?;
            caret.Collapse(self.cookie, TF_ANCHOR_END)?;
            let mut selections = [TF_SELECTION {
                range: ManuallyDrop::new(Some(caret)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_NONE,
                    fInterimChar: false.into(),
                },
            }];
            let result = self.context.SetSelection(self.cookie, &selections);
            ManuallyDrop::drop(&mut selections[0].range);
            result
        }
    }

    /// 画面での範囲の位置。アプリがまだ決めていなければ`None`。
    pub fn position(&self, range: &ITfRange) -> Option<RECT> {
        let mut rect = RECT::default();
        let mut clipped = BOOL::default();
        unsafe {
            let view = self.context.GetActiveView().ok()?;
            view.GetTextExt(self.cookie, range, &mut rect, &mut clipped)
                .ok()?;
        }
        Some(rect)
    }

    pub fn window(&self) -> Option<HWND> {
        let window = unsafe { self.context.GetActiveView().ok()?.GetWnd() };
        window.ok().filter(|window| !window.is_invalid())
    }
}

pub fn is_disabled(context: &ITfContext) -> bool {
    [
        GUID_COMPARTMENT_KEYBOARD_DISABLED,
        GUID_COMPARTMENT_EMPTYCONTEXT,
    ]
    .iter()
    .any(|id| compartment(context, id).is_ok_and(|value| is_set(&value)))
}

pub fn compartment(owner: &impl Interface, id: &GUID) -> Result<ITfCompartment> {
    unsafe { owner.cast::<ITfCompartmentMgr>()?.GetCompartment(id) }
}

pub fn is_set(compartment: &ITfCompartment) -> bool {
    unsafe { compartment.GetValue() }.is_ok_and(|value| compartment_flag(&value))
}

fn compartment_flag(value: &VARIANT) -> bool {
    match value.vt() {
        VT_EMPTY => false,
        // SAFETY: VT_I4 の値は lVal に入る。
        VT_I4 => unsafe { value.Anonymous.Anonymous.Anonymous.lVal != 0 },
        _ => {
            // 他の型を返すアプリに限り、従来と同じ変換を使う。
            use windows_core::HRESULT;
            type Convert = unsafe extern "system" fn(*const VARIANT, *mut i32) -> HRESULT;
            static CONVERT: std::sync::OnceLock<Option<Convert>> = std::sync::OnceLock::new();
            let convert = CONVERT.get_or_init(|| {
                let address = crate::system_proc("propsys.dll", c"VariantToInt32")?;
                // SAFETY: Convert は VariantToInt32 の型と一致する。
                Some(unsafe {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, Convert>(address)
                })
            });
            let mut flag = 0;
            // SAFETY: 読み取り可能なVARIANTと書き込み先のi32を渡す。
            convert.is_some_and(|f| unsafe { f(value, &mut flag) }.is_ok() && flag != 0)
        }
    }
}

pub fn set(compartment: &ITfCompartment, client: u32, is_set: bool) -> Result<()> {
    unsafe { compartment.SetValue(client, &VARIANT::from(i32::from(is_set))) }
}

fn to_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[test]
fn compartment_flags_match_windows_conversion() {
    for value in [
        VARIANT::default(),
        VARIANT::from(0i32),
        VARIANT::from(1i32),
        VARIANT::from(-1i32),
        VARIANT::from(false),
        VARIANT::from(true),
        VARIANT::from("1"),
        VARIANT::from("invalid"),
    ] {
        let expected = i32::try_from(&value).is_ok_and(|flag| flag != 0);
        assert_eq!(compartment_flag(&value), expected);
    }
}
