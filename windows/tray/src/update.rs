//! 新しい版を探し、使っている人に確かめてから入れ替える。

use std::cell::Cell;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};
use std::{array, ptr};

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HRESULT, HSTRING, PCWSTR, w};

use crate::download::{Progress, Verified, clean, downloads};
use crate::edition::Edition;
use crate::release::{Installer, Release, Version};
use crate::{icon_of, web};

const TITLE: PCWSTR = w!("aunの更新");
const REPOSITORY: &str = "numachang/aun";
const INTERVAL: Duration = Duration::from_hours(24);
/// リリースの情報は、大きくても数十KB。
const LONGEST_ANSWER: u64 = 1 << 20;

#[derive(Clone, Copy, PartialEq)]
pub enum Trigger {
    Timer,
    /// 新しい版の知らせを押した。
    Notice,
    Menu,
}

/// 通信も確認の窓も別のスレッドで動かし、アイコンと設定の窓を止めない。
#[derive(Default)]
pub struct Updater {
    /// 終わると、GitHubの答えを受け取れたかを返す。
    work: Option<JoinHandle<bool>>,
    checked: Option<SystemTime>,
}

impl Updater {
    pub fn is_busy(&self) -> bool {
        self.work.as_ref().is_some_and(|work| !work.is_finished())
    }

    /// つながらなかったときは、次に呼ばれたときに確かめ直す。
    pub fn check_daily(&mut self, owner: HWND, editions: Vec<Edition>) {
        if self.is_busy() {
            return;
        }
        if let Some(work) = self.work.take()
            && work.join().unwrap_or(false)
        {
            self.checked = Some(SystemTime::now());
        }
        clean();
        let elapsed = self.checked.and_then(|checked| checked.elapsed().ok());
        if elapsed.is_none_or(|elapsed| elapsed >= INTERVAL) {
            self.start(Trigger::Timer, owner, editions);
        }
    }

    pub fn start(&mut self, trigger: Trigger, owner: HWND, mut editions: Vec<Edition>) {
        if self.is_busy() {
            return;
        }
        if trigger != Trigger::Menu {
            editions.retain(Edition::checks_updates);
            if editions.is_empty() {
                return;
            }
        }
        let owner = owner.0 as usize;
        self.work = Some(thread::spawn(move || {
            let _ =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            check(trigger, HWND(owner as *mut _), editions)
        }));
    }
}

struct Update {
    edition: Edition,
    from: Version,
    installer: Installer,
}

impl Update {
    fn title(&self) -> String {
        format!("{} {}", self.edition.name, self.installer.version)
    }
}

fn check(trigger: Trigger, owner: HWND, editions: Vec<Edition>) -> bool {
    let release = match latest() {
        Ok(release) => release,
        Err(error) => {
            if trigger != Trigger::Timer {
                let text = "新しい版があるか、確かめられませんでした。ネットワークにつながっているか、確かめてください。";
                tell(&format!("{text}\n\n{error}"), MB_ICONERROR);
            }
            return false;
        }
    };
    let mut updates = release.map_or_else(Vec::new, |release| updates(&release, editions));
    if trigger != Trigger::Menu {
        updates.retain(|update| !update.edition.has_declined(update.installer.version));
    }
    match trigger {
        Trigger::Timer => {
            if let Some(update) = updates.first() {
                notify(owner, update);
            }
        }
        Trigger::Notice | Trigger::Menu => offer(updates),
    }
    true
}

/// 最新のリリース。まだ1つもなければ、`None`。
fn latest() -> io::Result<Option<Release>> {
    let path = format!("/repos/{REPOSITORY}/releases/latest");
    let response = web::get("api.github.com", &path)?;
    match response.status {
        200 => {}
        404 => return Ok(None),
        status => return Err(refused(status)),
    }
    let mut answer = Vec::new();
    response.take(LONGEST_ANSWER).read_to_end(&mut answer)?;
    let release = Release::parse(&answer);
    release
        .map(Some)
        .ok_or_else(|| io::Error::other("リリースの情報を読めません。"))
}

fn refused(status: u32) -> io::Error {
    io::Error::other(format!("GitHubが{status}を返しました。"))
}

fn updates(release: &Release, editions: Vec<Edition>) -> Vec<Update> {
    let newer = editions.into_iter().filter_map(|edition| {
        let installer = release.installer(edition.product)?.clone();
        let from = edition.release()?;
        (installer.version > from).then_some(Update {
            edition,
            from,
            installer,
        })
    });
    newer.collect()
}

/// 打っている途中に窓を出すと、キーがその窓に届く。押すまでは、知らせるだけにする。
fn notify(owner: HWND, update: &Update) {
    let mut icon = icon_of(owner);
    icon.uFlags = NIF_INFO;
    icon.dwInfoFlags = NIIF_USER | NIIF_RESPECT_QUIET_TIME;
    icon.szInfoTitle = units(&format!("{}が出ています", update.title()));
    icon.szInfo = units("ここを押すと、更新できます。");
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &icon) };
}

fn units<const N: usize>(text: &str) -> [u16; N] {
    let mut units = text.encode_utf16();
    array::from_fn(|at| units.next().filter(|_| at + 1 < N).unwrap_or(0))
}

fn offer(updates: Vec<Update>) {
    if updates.is_empty() {
        tell("新しい版はありません。", MB_ICONINFORMATION);
    }
    for update in updates {
        if !confirms(&update) {
            // 書けなければ、次の日にもう一度知らせる。
            let _ = update.edition.decline(update.installer.version);
            continue;
        }
        let done = match download(&update) {
            Ok(Some(installer)) => installer.run(),
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = done {
            let text = format!(
                "{}に更新できませんでした。今の版は、そのまま使えます。",
                update.title()
            );
            tell(&format!("{text}\n\n{error}"), MB_ICONERROR);
        }
        // もう一方の版は、起動し直したアイコンが知らせる。
        break;
    }
}

fn confirms(update: &Update) -> bool {
    let question = format!(
        "{}が出ています（今は{}）。更新しますか？\n\n\
         約{}MBをダウンロードします。入れる前に、Windowsが管理者の許可を求めます。覚えた語と設定は残ります。\n\n\
         「いいえ」を選ぶと、この版はもう知らせません。あとから入れるときは、アイコンを右クリックして「更新を確認」を選んでください。",
        update.title(),
        update.from,
        megabytes(update.installer.size),
    );
    tell(&question, MB_ICONQUESTION | MB_YESNO) == IDYES
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1 << 20)
}

fn tell(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(None, &HSTRING::from(text), TITLE, style | MB_SETFOREGROUND) }
}

fn fetch(installer: &Installer, progress: &Progress) -> io::Result<Verified> {
    let Installer { version, name, .. } = installer;
    let path = format!("/{REPOSITORY}/releases/download/v{version}/{name}");
    let response = web::get("github.com", &path)?;
    if response.status != 200 {
        return Err(refused(response.status));
    }
    Verified::save(response, installer, progress, &downloads())
}

struct Download {
    work: JoinHandle<io::Result<Verified>>,
    progress: Arc<Progress>,
    size: u64,
    /// 終わったので、窓を閉じた。使っている人が閉じたときは、終わっていても入れない。
    is_done: Cell<bool>,
}

/// 進み具合を見せる。やめたときは、`None`。
fn download(update: &Update) -> io::Result<Option<Verified>> {
    let progress = Arc::new(Progress::default());
    let download = Download {
        size: update.installer.size,
        is_done: Cell::new(false),
        progress: progress.clone(),
        work: thread::spawn({
            let installer = update.installer.clone();
            move || fetch(&installer, &progress)
        }),
    };
    let heading = HSTRING::from(format!("{}をダウンロードしています", update.title()));
    let text = download.text();
    let dialog = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_CALLBACK_TIMER
            | TDF_SHOW_PROGRESS_BAR
            | TDF_ALLOW_DIALOG_CANCELLATION
            | TDF_CAN_BE_MINIMIZED,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: TITLE,
        pszMainInstruction: PCWSTR(heading.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        pfCallback: Some(show_progress),
        lpCallbackData: ptr::from_ref(&download) as isize,
        ..Default::default()
    };
    let shown = unsafe { TaskDialogIndirect(&dialog, None, None, None) };
    if download.is_done.get() {
        let result = download.work.join();
        return result.expect("ダウンロードがパニックした").map(Some);
    }
    download.progress.is_cancelled.store(true, Relaxed);
    Ok(shown.map(|()| None)?)
}

impl Download {
    fn text(&self) -> HSTRING {
        let received = megabytes(self.progress.received.load(Relaxed));
        format!("{received} / {} MB", megabytes(self.size)).into()
    }
}

extern "system" fn show_progress(
    dialog: HWND,
    notification: u32,
    _: WPARAM,
    _: LPARAM,
    download: isize,
) -> HRESULT {
    if notification == TDN_TIMER.0 as u32 {
        // SAFETY: `download`が、窓を閉じるまで持っている。
        let download = unsafe { &*(download as *const Download) };
        let received = download.progress.received.load(Relaxed);
        let percent = received * 100 / download.size.max(1);
        let text = download.text();
        let send = |message: TASKDIALOG_MESSAGES, wparam: usize, lparam: isize| unsafe {
            let (wparam, lparam) = (Some(WPARAM(wparam)), Some(LPARAM(lparam)));
            SendMessageW(dialog, message.0 as u32, wparam, lparam);
        };
        send(TDM_SET_PROGRESS_BAR_POS, percent as usize, 0);
        let content = TDE_CONTENT.0 as usize;
        send(TDM_SET_ELEMENT_TEXT, content, text.as_ptr() as isize);
        if download.work.is_finished() {
            download.is_done.set(true);
            send(TDM_CLICK_BUTTON, IDCANCEL.0 as usize, 0);
        }
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::edition::tests::Installed;

    fn release(version: &str) -> Release {
        let asset = |product: &str| {
            json!({
                "name": format!("{product}-{version}-abc1234-setup.exe"),
                "size": 1,
                "digest": format!("sha256:{}", "00".repeat(32)),
            })
        };
        let release = json!({
            "tag_name": format!("v{version}"),
            "assets": [asset("aun"), asset("aun-blood")],
        });
        Release::parse(release.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn only_newer_releases_are_offered_to_installed_editions() {
        let installed = Installed::new("newer", &["aun-blood"]);
        let titles = |version: &str| -> Vec<_> {
            let updates = updates(&release(version), installed.editions());
            updates.iter().map(Update::title).collect()
        };
        assert_eq!(titles("0.2.0"), ["aun Blood 0.2.0"]);
        assert_eq!(titles("0.1.0"), [""; 0]);
        assert_eq!(titles("0.0.9"), [""; 0]);
    }

    #[test]
    fn notices_are_cut_to_fit() {
        assert_eq!(units::<4>("ab"), [97, 98, 0, 0]);
        assert_eq!(units::<3>("abcd"), [97, 98, 0]);
    }
}
