//! インストーラーをダウンロードし、中身を確かめてから、管理者の権限で動かす。

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::SystemTime;
use std::{env, process};

use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_core::{HSTRING, PCWSTR, w};

use crate::release::Installer;

#[derive(Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub is_cancelled: AtomicBool,
}

/// 消えるときに、中のファイルも消すフォルダー。
struct Folder(PathBuf);

impl Folder {
    fn new(parent: &Path) -> io::Result<Self> {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let name = format!("{}-{}", process::id(), now.unwrap_or_default().as_nanos());
        let folder = parent.join(name);
        fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn downloads() -> PathBuf {
    env::temp_dir().join("aun-update")
}

/// 入れ替えの途中でこのプログラムは止まるので、前のインストーラーが残っている。使用中なら、次のときに消す。
pub fn clean() {
    let _ = fs::remove_dir_all(downloads());
}

/// 中身を確かめたインストーラー。持っている間は、ほかのプログラムが書き換えも差し替えもできない。
pub struct Verified {
    // フォルダーを消すより先に、閉じる。
    _locked: File,
    path: PathBuf,
    _folder: Folder,
}

impl Verified {
    /// `parent`の中に新しいフォルダーを作り、そこに置く。
    pub fn save(
        from: impl Read,
        installer: &Installer,
        progress: &Progress,
        parent: &Path,
    ) -> io::Result<Self> {
        let folder = Folder::new(parent)?;
        let path = folder.0.join(&installer.name);
        write(from, &path, installer.size, progress)?;
        // 書き込めるように開いたままでは、起動できない。閉じた間に変えられてもよいように、開き直してから確かめる。
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&path)?;
        if sha256(&locked)? != installer.sha256 {
            return Err(io::Error::other(
                "ファイルの中身が、公開されたものと違います。",
            ));
        }
        Ok(Self {
            path: real_path(&locked)?,
            _locked: locked,
            _folder: folder,
        })
    }

    /// 終わるまで待つ。登録まで進むと、`setup.ps1`がこのプログラムを止めて、新しい版のものを起動する。
    pub fn run(&self) -> io::Result<()> {
        let path = HSTRING::from(self.path.as_path());
        let mut execution = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(path.as_ptr()),
            // 進み具合とエラーだけを見せる。
            lpParameters: w!("/SILENT /NORESTART"),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe {
            if let Err(error) = ShellExecuteExW(&mut execution) {
                let is_refused = error.code() == ERROR_CANCELLED.to_hresult();
                return if is_refused {
                    Ok(())
                } else {
                    Err(error.into())
                };
            }
            let process = execution.hProcess;
            if !process.is_invalid() {
                WaitForSingleObject(process, INFINITE);
                let _ = CloseHandle(process);
            }
        }
        Ok(())
    }
}

/// 途中のフォルダーがリンクなら、開いた後に別の場所へ向けられる。リンクをたどり終えた場所を返す。
/// そこまでのフォルダーは、ファイルを開いている間は動かせない。
fn real_path(file: &File) -> io::Result<PathBuf> {
    let file = HANDLE(file.as_raw_handle());
    let mut units = vec![0; 1 << 15];
    let length = unsafe { GetFinalPathNameByHandleW(file, &mut units, VOLUME_NAME_DOS) } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let path = units.get(..length).ok_or(io::ErrorKind::InvalidFilename)?;
    // `\\?\C:\`の形では、受け取れないプログラムがある。
    let verbatim: Vec<_> = r"\\?\".encode_utf16().collect();
    let plain = path.strip_prefix(&verbatim[..]);
    let plain = plain.filter(|plain| plain.get(1) == Some(&u16::from(b':')));
    Ok(OsString::from_wide(plain.unwrap_or(path)).into())
}

fn write(mut from: impl Read, path: &Path, size: u64, progress: &Progress) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)?;
    let mut buffer = vec![0; 1 << 16];
    let mut received = 0;
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if progress.is_cancelled.load(Relaxed) || received > size {
            break;
        }
        file.write_all(&buffer[..read])?;
        progress.received.store(received, Relaxed);
    }
    if received == size {
        Ok(())
    } else {
        Err(io::Error::other(
            "ファイルの大きさが、公開されたものと違います。",
        ))
    }
}

fn sha256(mut from: impl Read) -> io::Result<[u8; 32]> {
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            let _ = unsafe { BCryptDestroyHash(self.0) };
        }
    }
    let mut hash = Hash(BCRYPT_HASH_HANDLE::default());
    let mut buffer = vec![0; 1 << 16];
    let mut digest = [0; 32];
    unsafe {
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut hash.0, None, None, 0).ok()?;
        loop {
            let read = from.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            BCryptHashData(hash.0, &buffer[..read], 0).ok()?;
        }
        BCryptFinishHash(hash.0, &mut digest, 0).ok()?;
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::Version;

    fn installer(size: u64) -> Installer {
        Installer {
            version: Version::parse("0.2.0").unwrap(),
            name: "aun-0.2.0-abc1234-setup.exe".to_owned(),
            size,
            // `abc`のSHA-256。
            sha256: [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ],
        }
    }

    #[test]
    fn a_verified_installer_cannot_be_replaced_and_is_removed_afterwards() {
        let progress = Progress::default();
        let verified = Verified::save(&b"abc"[..], &installer(3), &progress, &downloads()).unwrap();
        let path = verified.path.clone();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        assert_eq!(progress.received.load(Relaxed), 3);
        assert!(fs::write(&path, "xyz").is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, path.with_extension("old")).is_err());
        let folder = path.parent().unwrap();
        assert!(fs::rename(folder, folder.with_extension("old")).is_err());
        drop(verified);
        assert!(!folder.exists());
    }

    #[test]
    fn repointing_a_linked_folder_does_not_change_what_is_run() {
        let base = env::temp_dir().join(format!("aun-tray-linked-{}", process::id()));
        let [link, real, fake] = ["link", "real", "fake"].map(|name| base.join(name));
        let point = |to: &Path| {
            let _ = fs::remove_dir(&link);
            let mut command = process::Command::new("cmd");
            let command = command.args(["/c", "mklink", "/J"]).arg(&link).arg(to);
            assert!(command.output().unwrap().status.success());
        };
        fs::create_dir_all(&real).unwrap();
        point(&real);
        let (installer, progress) = (installer(3), Progress::default());
        let verified = Verified::save(&b"abc"[..], &installer, &progress, &link).unwrap();
        let folder = fs::read_dir(&real).unwrap().next().unwrap().unwrap();
        let fake = fake.join(folder.file_name());
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join(&installer.name), "xyz").unwrap();
        point(fake.parent().unwrap());
        assert_eq!(fs::read(&verified.path).unwrap(), b"abc");
        assert!(fs::rename(&real, base.join("moved")).is_err());
        drop(verified);
        let _ = fs::remove_dir(&link);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn files_that_differ_from_the_release_are_refused() {
        for (content, size) in [(&b"abd"[..], 3), (b"ab", 3), (b"abcd", 3)] {
            let saved = Verified::save(
                content,
                &installer(size),
                &Progress::default(),
                &downloads(),
            );
            assert!(saved.is_err(), "{content:?}");
        }
    }

    #[test]
    fn cancelling_stops_the_download() {
        let progress = Progress::default();
        progress.is_cancelled.store(true, Relaxed);
        // 止めなければ、終わらない。
        let saved = Verified::save(io::repeat(0), &installer(u64::MAX), &progress, &downloads());
        assert!(saved.is_err());
    }
}
