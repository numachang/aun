//! WindowsのTSF（Text Services Framework）から使う、aunのDLL。
//!
//! # `unsafe`の前提
//!
//! TSFのオブジェクトは、作ったスレッド（STA）で、参照を持っている間だけ呼ぶ。これを
//! [`guard::Bound`]と`windows`クレートの参照カウントが守る。この前提だけで足りる`unsafe`には、
//! 理由を書かない。ほかの前提が要るところには、`SAFETY`を書く。

mod attributes;
mod document;
pub mod guard;
mod keys;
pub mod popup;
mod register;
pub mod service;
pub mod theme;
mod trace;

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use aun::{Converter, Dictionary};
use memmap2::Mmap;
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HMODULE, S_FALSE,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::UI::TextServices::ITfTextInputProcessorEx;
use windows_core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement,
};

pub use register::TEXT_SERVICE;

use guard::catch;
use service::TextService;

#[cfg(not(target_feature = "crt-static"))]
compile_error!("Visual C++のランタイムがないPCでも読み込めるように、crt-staticを付けてビルドする");

const DICTIONARY_FILE: &str = "aun.dict";
const MAX_PATH_UNITS: usize = 32_768;

/// # Safety
///
/// COMの決まりのとおり、`class`と`interface`は有効なGUIDを、`object`は書き込める場所を指す。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    interface: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if class.is_null() || interface.is_null() || object.is_null() {
        return E_POINTER;
    }
    catch(E_FAIL, || {
        // SAFETY: 上でnullでないと確かめた。ほかは、呼び出し側が約束する。
        unsafe {
            object.write(std::ptr::null_mut());
            if *class != TEXT_SERVICE {
                return CLASS_E_CLASSNOTAVAILABLE;
            }
            IUnknown::from(Factory).query(interface, object)
        }
    })
}

/// 窓の処理や辞書を使い続けるので、アプリが終わるまで外さない。
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

/// PCの設定を変える。`regsvr32`が、管理者の権限で呼ぶ。
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    catch(E_FAIL, || {
        module_path()
            .and_then(|path| register::register(&path))
            .into()
    })
}

/// PCの設定を変える。`regsvr32 /u`が、管理者の権限で呼ぶ。
#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    catch(E_FAIL, || register::unregister().into())
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if interface.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: nullでなければ、呼び出し側が書き込める場所を渡す。
        unsafe { object.write(std::ptr::null_mut()) };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        catch(Err(E_FAIL.into()), || {
            let service: ITfTextInputProcessorEx = TextService::new(installed_converter()).into();
            // SAFETY: 上でnullでないと確かめた。
            unsafe { service.query(interface, object).ok() }
        })
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

fn installed_converter() -> Option<&'static Converter> {
    static CONVERTER: OnceLock<Option<Converter>> = OnceLock::new();
    CONVERTER
        .get_or_init(|| {
            let path = module_path().ok()?.with_file_name(DICTIONARY_FILE);
            let file = File::open(path).ok()?;
            // SAFETY: 辞書は版ごとのフォルダーに置き、書き換えない。
            let bytes = unsafe { Mmap::map(&file) }.ok()?;
            Some(Converter::new(Dictionary::open(bytes).ok()?))
        })
        .as_ref()
}

fn module_path() -> Result<PathBuf> {
    let mut units = vec![0; MAX_PATH_UNITS];
    let length = unsafe { GetModuleFileNameW(Some(module()?), &mut units) } as usize;
    if length == 0 || length == units.len() {
        return Err(Error::from_thread());
    }
    Ok(OsString::from_wide(&units[..length]).into())
}

fn module() -> Result<HMODULE> {
    let mut module = HMODULE::default();
    // SAFETY: アドレスは、このDLLの中を指していればよい。
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(module_address as *const () as *const u16),
            &mut module,
        )?;
    }
    Ok(module)
}

fn module_address() {}
