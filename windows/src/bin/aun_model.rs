//! 小型AIモデルを読み込み、開いているすべてのアプリのaunに答える。サインインしたときに起動する。
#![windows_subsystem = "windows"]

use std::error::Error;
use std::sync::{Mutex, PoisonError};
use std::{env, fs};

use aun::Rescorer;
use aun_windows::model::{Request, pipe_name, serve};
use aun_windows::{lessons, retyping, settings};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
};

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
    let is_light = settings::is("Model", "xsmall");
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
    let retyped_file = retyping::path().map(Mutex::new);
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
        Request::Record(retyped) => {
            let file = retyped_file.as_ref()?;
            let file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = lessons::append(&file, &[retyped]);
            None
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process;
    use std::sync::MutexGuard;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use aun_windows::advisor::{InstalledModel, Model};
    use aun_windows::retyping::Retyped;
    use windows::Win32::System::Registry::*;
    use windows_core::{HSTRING, w};

    use super::*;

    /// PCの設定に触れないように、`HKEY_CURRENT_USER`を一時ファイルのレジストリに替える。
    /// プロセス全体で替わるので、使うテストは1つずつ動かす。
    struct Settings {
        key: HKEY,
        file: PathBuf,
        _turn: MutexGuard<'static, ()>,
    }

    impl Settings {
        fn replace() -> Self {
            static TURN: Mutex<()> = Mutex::new(());
            let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
            let file = env::temp_dir().join(format!("aun-test-{}.hiv", process::id()));
            let mut key = HKEY::default();
            let path = HSTRING::from(file.as_path());
            unsafe {
                RegLoadAppKeyW(&path, &mut key, KEY_ALL_ACCESS.0, REG_PROCESS_APPKEY, None)
                    .ok()
                    .unwrap();
                RegOverridePredefKey(HKEY_CURRENT_USER, Some(key))
                    .ok()
                    .unwrap();
            }
            Self {
                key,
                file,
                _turn: turn,
            }
        }

        fn set(&self, name: &str, value: &str) {
            let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
            unsafe {
                RegSetKeyValueW(
                    self.key,
                    w!("Software\\aun"),
                    &HSTRING::from(name),
                    REG_SZ.0,
                    Some(value.as_ptr().cast()),
                    size_of_val(&value[..]) as u32,
                )
                .ok()
                .unwrap();
            }
        }
    }

    impl Drop for Settings {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_CURRENT_USER, None);
                let _ = RegCloseKey(self.key);
            }
            for suffix in ["", ".LOG1", ".LOG2"] {
                let _ = fs::remove_file(format!("{}{suffix}", self.file.display()));
            }
        }
    }

    #[test]
    fn only_xsmall_chooses_the_light_model() {
        let settings = Settings::replace();
        assert_eq!(chosen(), STANDARD);
        for (name, expected) in [
            ("xsmall", LIGHT),
            ("small", STANDARD),
            ("", STANDARD),
            ("xsmall-but-much-longer-than-the-buffer", STANDARD),
        ] {
            settings.set("Model", name);
            assert_eq!(chosen(), expected, "{name}");
        }
    }

    #[test]
    fn retyped_input_is_sent_only_when_recording_is_chosen() {
        let settings = Settings::replace();
        let pipe = format!(r"\\.\pipe\aun-test-{}-recording", process::id());
        let (sender, received) = channel();
        let served = pipe.clone();
        thread::spawn(move || {
            serve(&served, move |request| {
                sender.send(request).unwrap();
                None
            })
        });
        while !Path::new(&pipe).exists() {
            thread::sleep(Duration::from_millis(1));
        }
        let folder = env::current_exe().unwrap().parent().unwrap().to_owned();
        let model = InstalledModel { pipe, folder };
        // 相手の返事を待つので、戻ったときには届いている。
        let sent = || {
            model.record(Retyped {
                strokes: Vec::new(),
                committed: "公園".to_owned(),
                clean_strokes: 0,
            });
            received.try_iter().count()
        };
        assert_eq!(sent(), 0);
        settings.set("Record", "");
        assert_eq!(sent(), 0);
        settings.set("Record", "retyping");
        assert_eq!(sent(), 1);
        settings.set("Record", "");
        model.learn(Vec::new());
        assert_eq!(received.try_iter().count(), 1);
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
