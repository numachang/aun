//! 本物の入口と本体のDLLを置き、アプリを開いたまま版を替える。登録に使うアイコンも確かめる。

use std::ffi::c_void;
use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::*;

const TEXT_SERVICE: GUID = GUID::from_u128(0x3e3c8ae6_dd5d_4203_8d95_453a4c290ea2);

#[cfg(target_pointer_width = "64")]
const TARGET: &str = "x86_64-pc-windows-msvc";
#[cfg(target_pointer_width = "32")]
const TARGET: &str = "i686-pc-windows-msvc";

#[cfg(target_pointer_width = "64")]
const SERVICE_DLL: &str = "aun_windows.dll";
#[cfg(target_pointer_width = "32")]
const SERVICE_DLL: &str = "aun_windows32.dll";

/// `cargo test`は、DLLを決まった場所に置かない。
fn build() -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap();
    let built = Command::new(env!("CARGO"))
        .args([
            "build",
            "-p",
            "aun-windows",
            "-p",
            "aun-entry",
            "--target",
            TARGET,
            "--target-dir",
        ])
        .arg(target)
        .status()
        .unwrap();
    assert!(built.success());
    target.join(TARGET).join("debug")
}

fn is_loaded(dll: &Path) -> bool {
    unsafe { GetModuleHandleW(&HSTRING::from(dll)) }.is_ok()
}

fn create(entry: &Path) -> ITfTextInputProcessorEx {
    type GetClassObject =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
    unsafe {
        let module = LoadLibraryW(&HSTRING::from(entry)).unwrap();
        let address = GetProcAddress(module, s!("DllGetClassObject")).unwrap();
        let get_class_object: GetClassObject = mem::transmute(address);
        let mut factory = ptr::null_mut();
        get_class_object(&TEXT_SERVICE, &IClassFactory::IID, &mut factory).unwrap();
        (IClassFactory::from_raw(factory).CreateInstance(None::<&IUnknown>)).unwrap()
    }
}

#[test]
fn an_open_app_moves_to_the_version_written_in_the_file() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("installed");
    let _ = fs::remove_dir_all(&root);
    let built = build();
    let place = |folder: &str, name: &str, built_name: &str| {
        let file = root.join(folder).join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::copy(built.join(built_name), &file).unwrap();
        file
    };
    let entry = place("entry-1", "aun_entry.dll", "aun_entry.dll");
    let old = place("1.0-old", SERVICE_DLL, "aun_windows.dll");
    let new = place("1.0-new", SERVICE_DLL, "aun_windows.dll");
    let publish = |version| fs::write(root.join("current.txt"), version).unwrap();

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
        let manager: ITfThreadMgr =
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
        let mut client = 0;
        (manager.cast::<ITfThreadMgrEx>().unwrap())
            .ActivateEx(&mut client, TF_TMAE_NOACTIVATETIP)
            .unwrap();

        publish("1.0-old");
        let service = create(&entry);
        service.ActivateEx(&manager, client, 0).unwrap();
        assert!(is_loaded(&old) && !is_loaded(&new));

        publish("1.0-new");
        let focus: ITfThreadFocusSink = service.cast().unwrap();
        focus.OnSetThreadFocus().unwrap();
        let started = Instant::now();
        while !is_loaded(&new) && started.elapsed() < Duration::from_secs(5) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(is_loaded(&new));

        let attributes: ITfDisplayAttributeProvider = service.cast().unwrap();
        let mut infos = [None, None];
        let mut found = 0;
        (attributes.EnumDisplayAttributeInfo().unwrap())
            .Next(&mut infos, &mut found)
            .unwrap();
        assert_eq!(found, 2);
        service.Deactivate().unwrap();
        manager.Deactivate().unwrap();
    }
}

#[test]
fn the_entry_carries_the_one_icon_that_is_registered() {
    let entry = HSTRING::from(&*build().join("aun_entry.dll"));
    assert_eq!(unsafe { ExtractIconExW(&entry, -1, None, None, 0) }, 1);
}
