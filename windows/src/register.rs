//! WindowsへのIMEの登録と解除。管理者の権限が要り、PCの設定を変える。
//!
//! 登録しないと確かめられないので、テストからは呼ばない。

use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::TextServices::*;
use windows_core::{GUID, HSTRING, Interface, PCWSTR, Result, w};

pub const TEXT_SERVICE: GUID = GUID::from_u128(0x3e3c8ae6_dd5d_4203_8d95_453a4c290ea2);
const PROFILE: GUID = GUID::from_u128(0x0820f844_5803_4c97_b824_ddb49d7f77c4);
const JAPANESE: u16 = 0x0411;
const NAME: &str = "aun";

/// サインインの画面で使う`GUID_TFCAT_TIPCAP_SECUREMODE`は、入れない。
const CATEGORIES: [GUID; 6] = [
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
];

/// 途中で失敗したら、そこまでの登録を取り消す。
pub fn register(dll: &Path) -> Result<()> {
    register_all(dll).inspect_err(|_| {
        let _ = unregister();
    })
}

fn register_all(dll: &Path) -> Result<()> {
    register_class(dll)?;
    let name: Vec<u16> = NAME.encode_utf16().collect();
    unsafe {
        profiles()?.RegisterProfile(
            &TEXT_SERVICE,
            JAPANESE,
            &PROFILE,
            &name,
            &[],
            0,
            HKL::default(),
            0,
            true,
            0,
        )?;
        let categories = categories()?;
        for category in &CATEGORIES {
            categories.RegisterCategory(&TEXT_SERVICE, category, &TEXT_SERVICE)?;
        }
    }
    Ok(())
}

/// 残っているものをすべて消す。もうないものは、消せたことにする。
pub fn unregister() -> Result<()> {
    let categories = categories()?;
    let profiles = profiles()?;
    let mut profile = TF_INPUTPROCESSORPROFILE::default();
    // もうないのか消せなかったのかは、結果からは分からない。プロファイルが残っていないかで確かめる。
    let removed = unsafe {
        for category in &CATEGORIES {
            let _ = categories.UnregisterCategory(&TEXT_SERVICE, category, &TEXT_SERVICE);
        }
        let removed = profiles.UnregisterProfile(&TEXT_SERVICE, JAPANESE, &PROFILE, 0);
        let _ = (profiles.cast::<ITfInputProcessorProfiles>()?).Unregister(&TEXT_SERVICE);
        let is_left = profiles
            .GetProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                JAPANESE,
                &TEXT_SERVICE,
                &PROFILE,
                HKL::default(),
                &mut profile,
            )
            .is_ok();
        if is_left { removed } else { Ok(()) }
    };
    // 消せないものがあっても、残りは消す。
    let class = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(class_key())) };
    removed?;
    match class {
        ERROR_FILE_NOT_FOUND => Ok(()),
        result => result.ok(),
    }
}

fn profiles() -> Result<ITfInputProcessorProfileMgr> {
    unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }
}

fn categories() -> Result<ITfCategoryMgr> {
    unsafe { CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER) }
}

fn class_key() -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{{{TEXT_SERVICE:?}}}")
}

fn register_class(dll: &Path) -> Result<()> {
    let key = class_key();
    set_value(&key, PCWSTR::null(), &HSTRING::from(NAME))?;
    let server = format!("{key}\\InprocServer32");
    set_value(&server, PCWSTR::null(), &HSTRING::from(dll))?;
    set_value(&server, w!("ThreadingModel"), &HSTRING::from("Apartment"))
}

fn set_value(key: &str, name: PCWSTR, value: &HSTRING) -> Result<()> {
    let bytes: Vec<u8> = value
        .iter()
        .chain(&[0])
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let mut opened = HKEY::default();
    let result: WIN32_ERROR = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(key),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut opened,
            None,
        )
    };
    result.ok()?;
    unsafe {
        let result = RegSetValueExW(opened, name, None, REG_SZ, Some(&bytes));
        let _ = RegCloseKey(opened);
        result.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_key_is_written_the_way_com_reads_it() {
        assert_eq!(
            class_key(),
            "SOFTWARE\\Classes\\CLSID\\{3E3C8AE6-DD5D-4203-8D95-453A4C290EA2}"
        );
    }

    #[test]
    fn the_sign_in_screen_does_not_load_aun() {
        assert!(!CATEGORIES.contains(&GUID_TFCAT_TIPCAP_SECUREMODE));
    }
}
