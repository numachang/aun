//! 小型AIモデルを読み込み、開いているすべてのアプリのaunに答える。サインインしたときに起動する。
#![windows_subsystem = "windows"]

use std::error::Error;
use std::sync::{Mutex, PoisonError};
use std::{env, fs, ptr};

use aun::Rescorer;
use aun_windows::lessons;
use aun_windows::model::{Request, pipe_name, serve};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
};
use windows_core::{PCWSTR, w};

const STANDARD: &str = "model-small.gguf";
const LIGHT: &str = "model.gguf";

struct Loaded<M> {
    file: &'static str,
    model: M,
}

impl<M> Loaded<M> {
    /// 選んだものが変わっていれば読み替える。読めなければ、選び直すまで前のものを使う。
    fn follow<E>(&mut self, chosen: &'static str, load: impl FnOnce(&str) -> Result<M, E>) {
        if self.file == chosen {
            return;
        }
        self.file = chosen;
        if let Ok(model) = load(chosen) {
            self.model = model;
        }
    }
}

/// `setup.ps1`が書く。決めた2つのファイルから選ぶだけで、ほかの値なら標準にする。
fn chosen() -> &'static str {
    let mut name = [0u16; 16];
    let mut size = size_of_val(&name) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\aun"),
            w!("Model"),
            RRF_RT_REG_SZ,
            None,
            Some(ptr::from_mut(&mut name).cast()),
            Some(&mut size),
        )
    };
    // SAFETY: 読めたときは、必ず0で終わる。
    let is_light =
        read.is_ok() && unsafe { PCWSTR(name.as_ptr()).as_wide() == w!("xsmall").as_wide() };
    if is_light { LIGHT } else { STANDARD }
}

fn main() -> Result<(), Box<dyn Error>> {
    // 確定のキーは答えを待つ。裏のアプリがCPUを使い切っていても、先に計算する。
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
    let program = env::current_exe()?;
    let load = |file: &str| -> Result<Rescorer, Box<dyn Error>> {
        Ok(Rescorer::parse(&fs::read(program.with_file_name(file))?)?)
    };
    let mut loaded = Loaded {
        file: STANDARD,
        model: load(STANDARD)?,
    };
    loaded.follow(chosen(), load);
    // 計算は、もともと複数のスレッドに分ける。問い合わせは1つずつ処理する。
    let loaded = Mutex::new(loaded);
    let lesson_file = lessons::path().map(Mutex::new);
    serve(&pipe_name()?, |request| match request {
        Request::Choose(comparison) => {
            let mut loaded = loaded.lock().unwrap_or_else(PoisonError::into_inner);
            loaded.follow(chosen(), load);
            loaded.model.compare(&comparison)
        }
        Request::Learn(lessons) => {
            let file = lesson_file.as_ref()?;
            let file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = lessons::append(&file, &lessons);
            None
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Registry::*;
    use windows_core::HSTRING;

    use super::*;

    /// PCの設定に触れないように、`HKEY_CURRENT_USER`を一時ファイルのレジストリに替える。
    #[test]
    fn only_xsmall_chooses_the_light_model() {
        let file = env::temp_dir().join(format!("aun-test-{}.hiv", std::process::id()));
        let mut settings = HKEY::default();
        let path = HSTRING::from(file.as_path());
        let access = KEY_ALL_ACCESS.0;
        unsafe {
            RegLoadAppKeyW(&path, &mut settings, access, REG_PROCESS_APPKEY, None)
                .ok()
                .unwrap();
            RegOverridePredefKey(HKEY_CURRENT_USER, Some(settings))
                .ok()
                .unwrap();
        }
        assert_eq!(chosen(), STANDARD);
        for (name, expected) in [
            ("xsmall", LIGHT),
            ("small", STANDARD),
            ("", STANDARD),
            ("xsmall-but-much-longer-than-the-buffer", STANDARD),
        ] {
            let value: Vec<u16> = name.encode_utf16().chain([0]).collect();
            unsafe {
                RegSetKeyValueW(
                    settings,
                    w!("Software\\aun"),
                    w!("Model"),
                    REG_SZ.0,
                    Some(value.as_ptr().cast()),
                    size_of_val(&value[..]) as u32,
                )
                .ok()
                .unwrap();
            }
            assert_eq!(chosen(), expected, "{name}");
        }
        unsafe {
            RegOverridePredefKey(HKEY_CURRENT_USER, None).ok().unwrap();
            RegCloseKey(settings).ok().unwrap();
        }
        for suffix in ["", ".LOG1", ".LOG2"] {
            let _ = fs::remove_file(format!("{}{suffix}", file.display()));
        }
    }

    #[test]
    fn a_new_choice_is_loaded_once_and_a_broken_one_keeps_the_last() {
        let mut loaded = Loaded {
            file: STANDARD,
            model: STANDARD.to_owned(),
        };
        let unused = |_: &str| -> Result<String, ()> { panic!("読み直した") };
        let load = |file: &str| Ok::<_, ()>(file.to_owned());
        loaded.follow(STANDARD, unused);
        loaded.follow(LIGHT, load);
        assert_eq!(loaded.model, LIGHT);
        loaded.follow(LIGHT, unused);
        loaded.follow(STANDARD, |_| Err(()));
        assert_eq!(loaded.model, LIGHT);
        loaded.follow(STANDARD, unused);
    }
}
