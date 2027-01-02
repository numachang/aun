//! タスクトレイに置き、設定の窓を開く。両方の版を入れても、1つだけ動く。
#![windows_subsystem = "windows"]

mod download;
mod edition;
mod frame;
mod release;
mod update;
mod web;
mod window;
mod words;

use std::cell::RefCell;
use std::env;
use std::path::{Path, PathBuf};
use std::ptr;

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, Result, w};

use edition::Edition;
use update::{Trigger, Updater};
use window::Settings;

const ICON_ID: u32 = 1;
const WM_ICON: u32 = WM_APP;
/// アイコンをキーで選んだときの通知。
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const OPEN: usize = 1;
const UPDATE: usize = 2;
const QUIT: usize = 3;
const UPDATE_TIMER: usize = 1;
const HOUR: u32 = 60 * 60 * 1000;

thread_local! {
    static UPDATER: RefCell<Updater> = RefCell::default();
}

fn main() -> Result<()> {
    // 持ち続けて、終わるまで次の1つを起動させない。
    let _only = unsafe { CreateMutexW(None, false, w!("Local\\aun-tray"))? };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }
    let owner = create_owner()?;
    add_icon(owner);
    check_daily(owner);
    // スリープの間はタイマーが進まない。短い間隔で、1日たったかを見る。
    unsafe { SetTimer(Some(owner), UPDATE_TIMER, HOUR, None) };
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let top = GetAncestor(message.hwnd, GA_ROOT);
            // Tabで部品を移り、Escで閉じる。
            if top != owner && !top.is_invalid() && IsDialogMessageW(top, &message).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_of(owner)) };
    Ok(())
}

/// `C:\Program Files\aun\<版>\aun_tray.exe`から、Program Filesを返す。
fn programs() -> Option<PathBuf> {
    let program = env::current_exe().ok()?;
    program.ancestors().nth(3).map(Path::to_owned)
}

fn editions() -> Vec<Edition> {
    let local = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let found = programs().zip(local);
    found.map_or_else(Vec::new, |(programs, local)| {
        Edition::installed(&programs, &local)
    })
}

/// アイコンの通知を受け取る、見えない窓。
fn create_owner() -> Result<HWND> {
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let class = WNDCLASSW {
        lpfnWndProc: Some(owner_proc),
        hInstance: instance,
        lpszClassName: w!("aun-tray"),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("aun"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }
}

fn icon_of(owner: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: owner,
        uID: ICON_ID,
        ..Default::default()
    }
}

/// サインインした直後でタスクバーがまだなければ、できたときの通知でもう一度足す。
fn add_icon(owner: HWND) {
    let mut icon = icon_of(owner);
    icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    icon.uCallbackMessage = WM_ICON;
    icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    let mut name = [0; 128];
    for (to, from) in name.iter_mut().zip("aunの設定".encode_utf16()) {
        *to = from;
    }
    icon.szTip = name;
    unsafe {
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        let image = LoadIconMetric(instance, PCWSTR(ptr::without_provenance(1)), LIM_SMALL);
        icon.hIcon = image.unwrap_or_default();
        let _ = Shell_NotifyIconW(NIM_ADD, &icon);
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &icon);
        let _ = DestroyIcon(icon.hIcon);
    }
}

fn open_settings() {
    // 開けなければ、アイコンを押し直してもらう。
    let _ = Settings::open(editions);
}

fn check_daily(owner: HWND) {
    UPDATER.with_borrow_mut(|updater| updater.check_daily(owner, editions()));
}

fn start_update(trigger: Trigger, owner: HWND) {
    UPDATER.with_borrow_mut(|updater| updater.start(trigger, owner, editions()));
}

fn show_menu(owner: HWND, x: i32, y: i32) -> Result<()> {
    unsafe {
        let menu = CreatePopupMenu()?;
        AppendMenuW(menu, MF_STRING, OPEN, w!("設定を開く(&S)"))?;
        let is_busy = UPDATER.with_borrow(Updater::is_busy);
        let update = if is_busy { MF_GRAYED } else { MF_STRING };
        AppendMenuW(menu, update, UPDATE, w!("更新を確認(&U)"))?;
        AppendMenuW(menu, MF_STRING, QUIT, w!("このアイコンを消す(&X)"))?;
        SetMenuDefaultItem(menu, OPEN as u32, 0)?;
        // 前に出しておかないと、ほかの場所を押してもメニューが閉じない。
        let _ = SetForegroundWindow(owner);
        let flags = TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY;
        let chosen = TrackPopupMenu(menu, flags, x, y, None, owner, None).0 as usize;
        DestroyMenu(menu)?;
        match chosen {
            OPEN => open_settings(),
            UPDATE => start_update(Trigger::Menu, owner),
            QUIT => PostQuitMessage(0),
            _ => {}
        }
    }
    Ok(())
}

extern "system" fn owner_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ICON => match (lparam.0 & 0xffff) as u32 {
            NIN_SELECT | NIN_KEYSELECT => open_settings(),
            NIN_BALLOONUSERCLICK => start_update(Trigger::Notice, window),
            WM_CONTEXTMENU => {
                let at = |shift: usize| i32::from((wparam.0 >> shift) as u16 as i16);
                let _ = show_menu(window, at(0), at(16));
            }
            _ => {}
        },
        WM_TIMER => check_daily(window),
        WM_CLOSE | WM_ENDSESSION => unsafe { PostQuitMessage(0) },
        // エクスプローラーが起動し直すと、アイコンが消える。
        _ if message == unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) } => {
            add_icon(window);
        }
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}
