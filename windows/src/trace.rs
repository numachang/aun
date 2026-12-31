//! キーを素通しにした理由を、デバッグ出力に書く。打った文字は書かない。

use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_core::HSTRING;

/// `trace`を付けてビルドしたときだけ書く。`windows/setup/trace.ps1`で読む。
pub fn trace(message: impl FnOnce() -> String) {
    if cfg!(feature = "trace") {
        unsafe { OutputDebugStringW(&HSTRING::from(format!("aun: {}", message()))) };
    }
}
