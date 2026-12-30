//! 入力中の文字の下線。アプリは、ここから見た目を読んで描く。

use std::cell::Cell;

use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, S_FALSE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::TextServices::*;
use windows_core::{BSTR, Error, GUID, Result, implement};

use crate::guard::{Bound, catch};

const PHRASE: GUID = GUID::from_u128(0xf1f4ea6b_a54b_4937_83e1_b8963949b5c4);
const FOCUSED_PHRASE: GUID = GUID::from_u128(0x68860d41_7b40_4113_b71c_3800888ad9be);
const ALL: [GUID; 2] = [PHRASE, FOCUSED_PHRASE];

/// 文書に書く番号。TSFが、このプロセスの中でGUIDに割り当てる。
#[derive(Clone, Copy)]
pub struct Attributes {
    phrase: i32,
    focused: i32,
}

impl Attributes {
    pub fn new() -> Result<Self> {
        unsafe {
            let categories: ITfCategoryMgr =
                CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
            Ok(Self {
                phrase: categories.RegisterGUID(&PHRASE)? as i32,
                focused: categories.RegisterGUID(&FOCUSED_PHRASE)? as i32,
            })
        }
    }

    pub fn of(self, is_focused: bool) -> i32 {
        if is_focused {
            self.focused
        } else {
            self.phrase
        }
    }
}

pub fn info(id: &GUID) -> Result<ITfDisplayAttributeInfo> {
    ALL.contains(id)
        .then(|| AttributeInfo(*id).into())
        .ok_or_else(|| E_INVALIDARG.into())
}

pub fn all() -> IEnumTfDisplayAttributeInfo {
    AttributeInfos(Bound::new(Cell::new(0))).into()
}

#[implement(ITfDisplayAttributeInfo, Agile = false)]
struct AttributeInfo(GUID);

impl ITfDisplayAttributeInfo_Impl for AttributeInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(self.0)
    }

    fn GetDescription(&self) -> Result<BSTR> {
        catch(Err(E_NOTIMPL.into()), || {
            Ok(BSTR::from(if self.0 == FOCUSED_PHRASE {
                "aun 選んでいる文節"
            } else {
                "aun 文節"
            }))
        })
    }

    fn GetAttributeInfo(&self, attribute: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        if attribute.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let is_focused = self.0 == FOCUSED_PHRASE;
        let value = TF_DISPLAYATTRIBUTE {
            lsStyle: TF_LS_SOLID,
            fBoldLine: is_focused.into(),
            bAttr: if is_focused {
                TF_ATTR_TARGET_CONVERTED
            } else {
                TF_ATTR_INPUT
            },
            ..Default::default()
        };
        // SAFETY: nullでなければ、呼び出し側が書き込める場所を渡す。
        unsafe { attribute.write(value) };
        Ok(())
    }

    fn SetAttributeInfo(&self, _: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Reset(&self) -> Result<()> {
        Ok(())
    }
}

/// 次に返すものの番号。
#[implement(IEnumTfDisplayAttributeInfo, Agile = false)]
struct AttributeInfos(Bound<Cell<usize>>);

impl IEnumTfDisplayAttributeInfo_Impl for AttributeInfos_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        catch(Err(E_NOTIMPL.into()), || {
            Ok(AttributeInfos(Bound::new(Cell::new(self.0.get()))).into())
        })
    }

    fn Next(
        &self,
        count: u32,
        infos: *mut Option<ITfDisplayAttributeInfo>,
        fetched: *mut u32,
    ) -> Result<()> {
        if infos.is_null() {
            return Err(E_INVALIDARG.into());
        }
        catch(Err(E_NOTIMPL.into()), || {
            let start = self.0.get();
            let rest = ALL.iter().skip(start).take(count as usize);
            let found = rest.len();
            for (at, id) in rest.enumerate() {
                let info = Some(AttributeInfo(*id).into());
                // SAFETY: 呼び出し側は、`count`個分の書き込める場所を渡す。
                unsafe { infos.add(at).write(info) };
            }
            self.0.set(start + found);
            if !fetched.is_null() {
                // SAFETY: nullでなければ、書き込める場所。
                unsafe { fetched.write(found as u32) };
            }
            all_found(found == count as usize)
        })
    }

    fn Reset(&self) -> Result<()> {
        catch(Err(E_NOTIMPL.into()), || {
            self.0.set(0);
            Ok(())
        })
    }

    fn Skip(&self, count: u32) -> Result<()> {
        catch(Err(E_NOTIMPL.into()), || {
            let end = self.0.get().saturating_add(count as usize);
            self.0.set(end.min(ALL.len()));
            all_found(end <= ALL.len())
        })
    }
}

/// 足りなければ、成功のまま`S_FALSE`を返す。
fn all_found(is_enough: bool) -> Result<()> {
    if is_enough {
        Ok(())
    } else {
        Err(Error::from_hresult(S_FALSE))
    }
}
