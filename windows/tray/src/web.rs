//! HTTPSでの取得。通信とプロキシーの設定は、Windowsに任せる。

use std::ffi::c_void;
use std::{io, ptr};

use windows::Win32::Networking::WinHttp::*;
use windows_core::{Error, HSTRING, PCWSTR, w};

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(Error::from_thread().into())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub struct Response {
    pub status: u32,
    // 作ったのと逆の順に閉じる。
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

pub fn get(host: &str, path: &str) -> io::Result<Response> {
    let none = PCWSTR::null();
    unsafe {
        let proxy = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        let session = Handle::new(WinHttpOpen(w!("aun"), proxy, none, none, 0))?;
        let connection = Handle::new(WinHttpConnect(
            session.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            none,
            none,
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, ptr::null_mut())?;
        let mut status = 0u32;
        let mut size = size_of_val(&status) as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            none,
            Some(ptr::from_mut(&mut status).cast()),
            &mut size,
            ptr::null_mut(),
        )?;
        Ok(Response {
            status,
            request,
            _connection: connection,
            _session: session,
        })
    }
}

impl io::Read for Response {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let mut read = 0;
        unsafe {
            WinHttpReadData(
                self.request.0,
                to.as_mut_ptr().cast(),
                to.len() as u32,
                &mut read,
            )?;
        }
        Ok(read as usize)
    }
}
