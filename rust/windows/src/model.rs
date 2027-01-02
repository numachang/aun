//! 小型AIモデルを、別のプロセスで動かす。アプリとは、名前付きパイプで1回ずつやり取りする。
//!
//! 打った文章が通るので、どちらも相手を確かめる。サーバーは同じ人のプロセスだけを受け入れ、
//! アプリは、aunのフォルダーにあり、自分より権限の低くないプログラムだけに送る。

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::{ptr, thread};

use aun::{Comparison, Lesson};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
    TokenIntegrityLevel, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_core::{Error, HSTRING, PCWSTR, PWSTR, Result};

use crate::retyping::Retyped;

/// 同時に受け付ける数。1つが返事を待っている間も、ほかのアプリを受け付ける。
const LISTENERS: u32 = 8;
const MAX_MESSAGE: usize = 64 * 1024;
/// ほかのアプリの問い合わせで埋まっているときに待つ時間（ミリ秒）。
const BUSY_WAIT: u32 = 100;
const NO_CHOICE: u8 = u8::MAX;
/// これ以上の整合性レベルは、管理者として動くプロセス。
const HIGH_INTEGRITY: u32 = 0x3000;

/// 答えの要らない通知。
#[derive(Debug, Deserialize, Serialize)]
pub enum Notice {
    /// 使う人が直したこと。ほかのアプリにも伝わるように残す。
    Learn(Vec<Lesson>),
    /// 打ち直した入力。使う人が選んだときだけ残す。
    Record(Retyped),
}

#[derive(Deserialize, Serialize)]
enum Request {
    Choose(Comparison),
    #[serde(untagged)]
    Notice(Notice),
}

/// サインインしている人ごとに別のパイプにする。やり取りの形を変えたら、番号も変える。
pub fn pipe_name() -> Result<String> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session)? };
    Ok(format!(
        r"\\.\pipe\{}-model-3-{session}",
        crate::settings::FOLDER
    ))
}

/// アプリからの問い合わせに、終わるまで答え続ける。同じ名前で動いているものがあれば、エラーを返す。
/// `choose`と`receive`は、同時に呼ばれることがある。`choose`は、選んだ候補の番号を返す。
pub fn serve(
    name: &str,
    choose: impl Fn(Comparison) -> Option<usize> + Sync,
    receive: impl Fn(Notice) + Sync,
) -> Result<()> {
    let security = Security::only_this_user()?;
    let first = listen(name, &security, true)?;
    let others = (1..LISTENERS).map(|_| listen(name, &security, false));
    let pipes = std::iter::once(Ok(first)).chain(others);
    let pipes: Vec<File> = pipes.collect::<Result<_>>()?;
    thread::scope(|scope| {
        for pipe in pipes {
            scope.spawn(|| answer_all(pipe, &choose, &receive));
        }
    });
    Ok(())
}

fn listen(name: &str, security: &Security, is_first: bool) -> Result<File> {
    let mut access = PIPE_ACCESS_DUPLEX;
    if is_first {
        // ほかのプログラムが先に同じ名前で待っていたら、失敗する。
        access |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0.0,
        bInheritHandle: false.into(),
    };
    let pipe = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            access,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            LISTENERS,
            MAX_MESSAGE as u32,
            MAX_MESSAGE as u32,
            0,
            Some(&attributes),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(Error::from_thread());
    }
    // SAFETY: 今作ったハンドルで、ほかに持ち主はいない。
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe.0) }.into())
}

fn answer_all(
    mut pipe: File,
    choose: &impl Fn(Comparison) -> Option<usize>,
    receive: &impl Fn(Notice),
) {
    let handle = HANDLE(pipe.as_raw_handle());
    let mut message = vec![0; MAX_MESSAGE];
    loop {
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let is_connected = match connected {
            Ok(()) => true,
            Err(error) => error.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };
        if is_connected && let Ok(length) = pipe.read(&mut message) {
            let choice = match serde_json::from_slice(&message[..length]) {
                Ok(Request::Choose(comparison)) => choose(comparison),
                Ok(Request::Notice(notice)) => {
                    receive(notice);
                    None
                }
                Err(_) => None,
            };
            let choice = choice.and_then(|at| u8::try_from(at).ok());
            if pipe.write_all(&[choice.unwrap_or(NO_CHOICE)]).is_ok() {
                // 読む前に切ると、返事が消える。
                let _ = unsafe { FlushFileBuffers(handle) };
            }
        }
        let _ = unsafe { DisconnectNamedPipe(handle) };
    }
}

pub struct Connection(File);

impl Connection {
    /// モデルが動いていないか、`folder`の下のプログラムでなければ、つながない。
    /// 相手の整合性レベルがこのプロセスより低いときも、つながない。このプロセスには手を出せない
    /// プログラムでも、相手の中身なら書き換えられるため。
    pub fn open(name: &str, folder: &Path) -> Option<Self> {
        let open = || {
            File::options()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION.0)
                .open(name)
        };
        let pipe = open().or_else(|error| {
            let is_busy = error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32);
            if is_busy && unsafe { WaitNamedPipeW(&HSTRING::from(name), BUSY_WAIT) }.as_bool() {
                open()
            } else {
                Err(error)
            }
        });
        let pipe = pipe.ok()?;
        let mut process = 0;
        unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut process).ok()? };
        // SAFETY: 今開いたハンドルで、ほかに持ち主はいない。
        let opened = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
            OwnedHandle::from_raw_handle(process.0)
        };
        let process = HANDLE(opened.as_raw_handle());
        let program = fs::canonicalize(program_of(process)?).ok()?;
        let is_installed = program.starts_with(fs::canonicalize(folder).ok()?);
        let own_integrity = integrity_of(unsafe { GetCurrentProcess() }).ok()?;
        let is_protected = integrity_of(process).ok()? >= own_integrity;
        (is_installed && is_protected).then_some(Self(pipe))
    }

    /// 選んだ候補の、`Comparison`の中での番号。
    pub fn choose(self, comparison: Comparison) -> Option<usize> {
        self.send(&Request::Choose(comparison))
    }

    /// 相手が受け取るまで待つ。
    pub fn notify(self, notice: Notice) {
        self.send(&Request::Notice(notice));
    }

    fn send(mut self, request: &Request) -> Option<usize> {
        let message = serde_json::to_vec(request).ok()?;
        if message.len() > MAX_MESSAGE {
            return None;
        }
        self.0.write_all(&message).ok()?;
        let mut choice = [NO_CHOICE];
        self.0.read_exact(&mut choice).ok()?;
        (choice[0] != NO_CHOICE).then_some(choice[0].into())
    }
}

fn program_of(process: HANDLE) -> Option<PathBuf> {
    let mut path = vec![0; crate::MAX_PATH_UNITS];
    let mut length = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )
        .ok()?;
    }
    Some(OsString::from_wide(&path[..length as usize]).into())
}

pub(crate) fn is_elevated() -> bool {
    let integrity = integrity_of(unsafe { GetCurrentProcess() });
    integrity.map_or(true, |integrity| integrity >= HIGH_INTEGRITY)
}

/// 整合性レベル。大きいほど、権限が高い。
fn integrity_of(process: HANDLE) -> Result<u32> {
    let label = token_information(process, TokenIntegrityLevel)?;
    // SAFETY: 成功したので、先頭は`TOKEN_MANDATORY_LABEL`。レベルは、SIDの最後の数。
    unsafe {
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)) - 1;
        Ok(*GetSidSubAuthority(sid, last))
    }
}

/// 構造体の後ろに、それが指すSIDが続く。返すときに動くと指す先がずれるので、ヒープに置く。
/// `u64`の配列なので、構造体の境界も合う。
fn token_information(process: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<Box<[u64; 32]>> {
    let mut token = HANDLE::default();
    let mut information = Box::new([0; 32]);
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let size = size_of_val(&*information) as u32;
        let buffer = Some(information.as_mut_ptr().cast());
        let read = GetTokenInformation(token, class, buffer, size, &mut 0);
        let _ = CloseHandle(token);
        read?;
    }
    Ok(information)
}

struct Security(PSECURITY_DESCRIPTOR);

impl Security {
    fn only_this_user() -> Result<Self> {
        let mut security = PSECURITY_DESCRIPTOR::default();
        unsafe {
            let user = token_information(GetCurrentProcess(), TokenUser)?;
            // SAFETY: 成功したので、先頭は`TOKEN_USER`。
            let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut name = PWSTR::null();
            ConvertSidToStringSidW(sid, &mut name)?;
            let rule = format!("D:P(A;;FA;;;{})", name.display());
            let _ = LocalFree(Some(HLOCAL(name.0.cast())));
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(HSTRING::from(rule).as_ptr()),
                SDDL_REVISION_1,
                &mut security,
                Some(ptr::null_mut()),
            )?;
        }
        Ok(Self(security))
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 入れ替えの間は、アプリとモデルの版が違うことがある。形を変えるなら、パイプの番号も変える。
    #[test]
    fn requests_keep_their_form_on_the_pipe() {
        for sent in [
            r#"{"Choose":{"context":"話を","candidates":[{"reading":"きく","surface":"聞く","cost":1}]}}"#,
            r#"{"Learn":[{"learn":{"word":{"kind":"japanese","reading":"きく","surface":"聞く"},"sites":[]}}]}"#,
            r#"{"Record":{"strokes":[{"key":"k","after":90}],"committed":"聞く","clean_strokes":3}}"#,
        ] {
            let request: Request = serde_json::from_str(sent).unwrap();
            assert_eq!(serde_json::to_string(&request).unwrap(), sent);
        }
    }
}
