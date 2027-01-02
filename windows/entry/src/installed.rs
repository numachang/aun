//! 置いてある本体の版を選んで、読み込む。

use std::ffi::{OsString, c_void};
use std::fs;
use std::mem;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::TextServices::ITfTextInputProcessorEx;
use windows_core::{Error, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Result, s};

use crate::identity::TEXT_SERVICE;
use crate::service::Versions;

/// 使う版のフォルダー名を書いたファイル。`setup.ps1`が書く。
const CURRENT_FILE: &str = "current.txt";
/// 32ビットのアプリには、同じフォルダーの32ビットの本体を読み込む。
const SERVICE_DLL: &str = if cfg!(target_pointer_width = "64") {
    "aun_windows.dll"
} else {
    "aun_windows32.dll"
};
const MAX_PATH_UNITS: usize = 32_768;

type GetClassObject =
    unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

/// 版のフォルダーと`current.txt`が並ぶフォルダー。管理者だけが書ける場所に置く。
pub struct Installed(PathBuf);

impl Installed {
    pub fn at(folder: &Path) -> Self {
        Self(folder.to_owned())
    }

    pub fn beside_this_dll() -> Result<Self> {
        let path = module_path()?;
        let folder = path.ancestors().nth(2).ok_or(E_FAIL)?;
        Ok(Self::at(folder))
    }
}

impl Versions for Installed {
    fn newest(&self) -> Option<String> {
        let text = fs::read_to_string(self.0.join(CURRENT_FILE)).ok()?;
        let name = text.trim_start_matches('\u{feff}').trim();
        is_folder_name(name).then(|| name.to_owned())
    }

    fn load(&self, version: &str) -> Result<ITfTextInputProcessorEx> {
        let dll = self.0.join(version).join(SERVICE_DLL);
        // SAFETY: 本体の`DllGetClassObject`は、COMの決まりの型を持つ。本体は、外さない。
        unsafe {
            let module = LoadLibraryExW(
                &HSTRING::from(dll.as_path()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?;
            let address =
                GetProcAddress(module, s!("DllGetClassObject")).ok_or_else(Error::from_thread)?;
            let get_class_object: GetClassObject = mem::transmute(address);
            let mut factory = std::ptr::null_mut();
            get_class_object(&TEXT_SERVICE, &IClassFactory::IID, &mut factory).ok()?;
            IClassFactory::from_raw(factory).CreateInstance(None::<&IUnknown>)
        }
    }
}

fn is_folder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn module_path() -> Result<PathBuf> {
    let mut module = HMODULE::default();
    let mut units = vec![0; MAX_PATH_UNITS];
    // SAFETY: アドレスは、このDLLの中を指していればよい。
    let length = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(module_path as *const () as *const u16),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut units) as usize
    };
    if length == 0 || length == units.len() {
        return Err(Error::from_thread());
    }
    Ok(OsString::from_wide(&units[..length]).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_a_plain_folder_name() {
        for name in ["0.1.0-9107538-trace", "1", "a_b"] {
            assert!(is_folder_name(name), "{name}");
        }
        for name in ["", ".", "..", "..\\evil", "a/b", "C:", "a b", "版"] {
            assert!(!is_folder_name(name), "{name}");
        }
    }

    #[test]
    fn the_newest_version_is_read_from_the_file_every_time() {
        let folder = std::env::temp_dir().join(format!("aun-entry-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let installed = Installed::at(&folder);
        assert_eq!(installed.newest(), None);
        for (text, version) in [
            ("1.0-a\r\n", Some("1.0-a")),
            ("\u{feff}1.0-b", Some("1.0-b")),
            ("..", None),
        ] {
            fs::write(folder.join(CURRENT_FILE), text).unwrap();
            assert_eq!(installed.newest().as_deref(), version);
        }
        assert!(installed.load("missing").is_err());
        fs::remove_dir_all(&folder).unwrap();
    }
}
