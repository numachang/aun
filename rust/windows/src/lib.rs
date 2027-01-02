//! WindowsのTSF（Text Services Framework）から使う、aunの本体のDLL。入口のDLL（`aun_entry.dll`）が読み込む。
//!
//! # `unsafe`の前提
//!
//! TSFのオブジェクトは、作ったスレッド（STA）で、参照を持っている間だけ呼ぶ。これを
//! [`guard::Bound`]と`windows`クレートの参照カウントが守る。この前提だけで足りる`unsafe`には、
//! 理由を書かない。ほかの前提が要るところには、`SAFETY`を書く。

pub mod advisor;
mod attributes;
mod document;
#[path = "../../../windows/entry/src/guard.rs"]
pub mod guard;
mod keys;
pub mod lessons;
mod mode;
pub mod model;
pub mod popup;
pub mod retyping;
pub mod service;
pub mod settings;
pub mod theme;
mod trace;

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use aun::{Converter, Dictionary, Meanings};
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

use advisor::{Advisor, InstalledModel};
use guard::catch;
use lessons::LessonFile;
use model::{is_elevated, pipe_name};
use service::TextService;

#[cfg(not(target_feature = "crt-static"))]
compile_error!("Visual C++のランタイムがないPCでも読み込めるように、crt-staticを付けてビルドする");

// 呼ぶときだけシステムDLLを開く。各呼び出し元がアドレスを一度だけ取得し、
// 本体と同じくプロセスが終わるまでDLLを読み込んだままにする。
fn system_proc(
    library: &'static str,
    name: &'static std::ffi::CStr,
) -> windows::Win32::Foundation::FARPROC {
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    // SAFETY: DLL名と関数名はともにNUL終端で、呼び出し中は有効。
    unsafe {
        let module = LoadLibraryExW(
            &windows_core::HSTRING::from(library),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .ok()?;
        GetProcAddress(module, windows_core::PCSTR(name.as_ptr().cast()))
    }
}

#[path = "../../../windows/entry/src/identity.rs"]
mod identity;
pub use identity::TEXT_SERVICE;
const DICTIONARY_FILE: &str = "aun.dict";
const MEANINGS_FILE: &str = "meanings.tsv";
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
            let service: ITfTextInputProcessorEx = TextService::new(
                installed_converter(),
                installed_advisor(),
                installed_lessons(),
            )
            .into();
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
            let converter = Converter::new(Dictionary::open(installed(DICTIONARY_FILE)?).ok()?);
            #[cfg(feature = "blood")]
            let converter = converter.with_blood(module_path().ok()?.parent()?);
            Some(match installed(MEANINGS_FILE) {
                Some(bytes) => converter.with_meanings(Meanings::open(bytes)),
                None => converter,
            })
        })
        .as_ref()
}

fn installed_advisor() -> Option<&'static Advisor> {
    static ADVISOR: OnceLock<Option<Advisor>> = OnceLock::new();
    ADVISOR
        .get_or_init(|| {
            // 版のフォルダーが並ぶ場所。入れ替えの間は、別の版のモデルが動いていることがある。
            let folder = module_path().ok()?.parent()?.parent()?.to_owned();
            let pipe = pipe_name().ok()?;
            Some(Advisor::new(InstalledModel { pipe, folder }))
        })
        .as_ref()
}

/// 管理者として動くアプリでは読まない。ふだんの権限のプログラムが、中身を書き換えられるため。
fn installed_lessons() -> Option<&'static LessonFile> {
    static LESSONS: OnceLock<Option<LessonFile>> = OnceLock::new();
    LESSONS
        .get_or_init(|| {
            let path = (!is_elevated()).then(lessons::path).flatten();
            path.map(LessonFile::new)
        })
        .as_ref()
}

fn installed(name: &str) -> Option<Mmap> {
    let file = File::open(module_path().ok()?.with_file_name(name)).ok()?;
    // SAFETY: 辞書は版ごとのフォルダーに置き、書き換えない。
    unsafe { Mmap::map(&file) }.ok()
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
