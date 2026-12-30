//! WindowsのTSF（Text Services Framework）から使う、aunのDLL。
//!
//! # `unsafe`の前提
//!
//! TSFのオブジェクトは、作ったスレッド（STA）で、参照を持っている間だけ呼ぶ。これを
//! [`guard::Bound`]と`windows`クレートの参照カウントが守る。この前提だけで足りる`unsafe`には、
//! 理由を書かない。ほかの前提が要るところには、`SAFETY`を書く。

mod attributes;
pub mod candidates;
mod document;
pub mod guard;
mod keys;
pub mod service;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW,
};
use windows_core::{PCWSTR, Result};

/// このDLL。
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
