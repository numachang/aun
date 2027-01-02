//! `setup.ps1`がレジストリに書く、使う人の設定。

use std::ptr;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_core::{HSTRING, PCWSTR, w};

pub const FOLDER: &str = if cfg!(feature = "blood-edition") {
    "aun-blood"
} else {
    "aun"
};
pub const KEY: PCWSTR = if cfg!(feature = "blood-edition") {
    w!("Software\\aun-blood")
} else {
    w!("Software\\aun")
};

/// 設定`name`が`value`か。なければ`false`。`value`は15文字まで。
pub fn is(name: &str, value: &str) -> bool {
    let mut read = [0u16; 16];
    let mut size = size_of_val(&read) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(ptr::from_mut(&mut read).cast()),
            Some(&mut size),
        )
    };
    let value = HSTRING::from(value);
    // SAFETY: 読めたときは、必ず0で終わる。
    result.is_ok() && unsafe { PCWSTR(read.as_ptr()).as_wide() == &*value }
}
