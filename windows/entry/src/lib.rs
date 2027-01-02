//! Windowsに登録する、入口だけのDLL。
//!
//! アプリは、読み込んだDLLを終わるまで放さない。変換や表示を持つ本体（`aun_windows.dll`）を
//! 別のDLLにして、アプリを開いたまま新しい版に替える。このDLLを変えたときだけは、
//! アプリを開き直さないと替わらないので、ここには替える仕組みのほかを置かない。
//!
//! `unsafe`の前提は、`aun_windows`と同じ。

#[path = "../../src/guard.rs"]
#[allow(dead_code, reason = "本体と同じファイルを使い、ここでは一部だけが要る")]
mod guard;
mod identity;
mod installed;
mod register;
mod service;

use std::ffi::c_void;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, S_FALSE,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows_core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

use guard::catch;
use identity::TEXT_SERVICE;
use installed::Installed;
use service::Entry;

#[cfg(not(target_feature = "crt-static"))]
compile_error!("Visual C++のランタイムがないPCでも読み込めるように、crt-staticを付けてビルドする");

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

/// タイマーの処理を使い続けるので、アプリが終わるまで外さない。
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

/// PCの設定を変える。`regsvr32`が、管理者の権限で呼ぶ。
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    catch(E_FAIL, || {
        installed::module_path()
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
            let entry = IUnknown::from(Entry::new(Installed::beside_this_dll()?));
            // SAFETY: 上でnullでないと確かめた。
            unsafe { entry.query(interface, object).ok() }
        })
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}
