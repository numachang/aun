//! 小型AIモデルを読み込み、開いているすべてのアプリのaunに答える。サインインしたときに起動する。
#![windows_subsystem = "windows"]

use std::env;
use std::error::Error;
#[cfg(any(not(feature = "blood"), test))]
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

#[cfg(not(feature = "blood"))]
use aun::Rescorer;
use aun_windows::model::{Notice, pipe_name, serve};
use aun_windows::{lessons, retyping, settings};
use serde::Serialize;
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
    /// 使う人が選んだモデル。選んだものが変わっていれば読み替える。
    /// 読めなければ、選び直すまで前のものを使う。
    fn follow<E>(&mut self, load: impl FnOnce(&str) -> Result<M, E>) -> &M {
        let chosen = chosen();
        if self.file != chosen {
            self.file = chosen;
            if let Ok(model) = load(chosen) {
                self.model = model;
            }
        }
        &self.model
    }
}

/// `setup.ps1`が書く。決めた2つのファイルから選ぶだけで、ほかの値なら標準にする。
fn chosen() -> &'static str {
    let is_light = settings::is("Model", "xsmall");
    if is_light { LIGHT } else { STANDARD }
}

fn append(file: &Option<Mutex<PathBuf>>, records: &[impl Serialize]) {
    if let Some(file) = file {
        let file = file.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = lessons::append(&file, records);
    }
}

/// 通知を、種類ごとに決めたファイルに残す。
fn keep() -> impl Fn(Notice) + Sync {
    let lesson_file = lessons::path().map(Mutex::new);
    let retyped_file = retyping::path().map(Mutex::new);
    move |notice| match notice {
        Notice::Learn(lessons) => append(&lesson_file, &lessons),
        Notice::Record(retyped) => append(&retyped_file, &[retyped]),
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    // 確定のキーは答えを待つ。裏のアプリがCPUを使い切っていても、先に計算する。
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
    let program = env::current_exe()?;
    #[cfg(feature = "blood")]
    let load = |file: &str| {
        aun::blood::Model::open(
            &program.with_file_name("aun_score.exe"),
            &program.with_file_name(file),
        )
    };
    #[cfg(not(feature = "blood"))]
    let load = |file: &str| -> Result<Rescorer, Box<dyn Error>> {
        Ok(Rescorer::parse(&fs::read(program.with_file_name(file))?)?)
    };
    let mut loaded = Loaded {
        file: STANDARD,
        model: load(STANDARD)?,
    };
    loaded.follow(load);
    // 計算は、もともと複数のスレッドに分ける。問い合わせは1つずつ処理する。
    let loaded = Mutex::new(loaded);
    let choose = |comparison| {
        let mut loaded = loaded.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = loaded.follow(load).compare(&comparison);
        #[cfg(feature = "blood")]
        let answer = answer.unwrap_or_else(|_| {
            // 子プロセスを失った。次の問い合わせで読み直す。
            loaded.file = "";
            None
        });
        answer
    };
    serve(&pipe_name()?, choose, keep())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process;
    use std::sync::MutexGuard;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use aun_windows::advisor::{InstalledModel, Model};
    use aun_windows::retyping::{Record, Retyped};
    use windows::Win32::System::Registry::*;
    use windows_core::HSTRING;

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
                    settings::KEY,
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
        let server = thread::spawn(move || {
            let receive = move |notice| sender.send(notice).unwrap();
            serve(&served, |_| None, receive)
        });
        while !Path::new(&pipe).exists() {
            assert!(!server.is_finished());
            thread::sleep(Duration::from_millis(1));
        }
        let folder = env::current_exe().unwrap().parent().unwrap().to_owned();
        let model = InstalledModel { pipe, folder };
        // 相手の返事を待つので、戻ったときには届いている。
        let sent = || {
            model.notify(Notice::Record(Retyped {
                strokes: Vec::new(),
                committed: "公園".to_owned(),
                clean_strokes: 0,
            }));
            received.try_iter().count()
        };
        assert_eq!(sent(), 0);
        settings.set("Record", "");
        assert_eq!(sent(), 0);
        for (value, record, count) in [
            ("everything", Record::Off, 0),
            ("nothing", Record::Off, 0),
            ("retyping", Record::Retyping, 1),
            ("all", Record::All, 1),
        ] {
            settings.set("Record", value);
            assert_eq!((model.record(), sent()), (record, count), "{value}");
        }
        settings.set("Record", "");
        model.notify(Notice::Learn(Vec::new()));
        assert_eq!(received.try_iter().count(), 1);
    }

    #[test]
    fn each_kind_of_notice_is_kept_in_its_own_file() {
        let folder = env::temp_dir().join(format!("aun-test-{}-kept", process::id()));
        // 前に失敗したテストが、同じ番号で残していることがある。
        let _ = fs::remove_dir_all(&folder);
        // SAFETY: Windowsでは、ほかのスレッドが環境変数を読んでいても変えられる。
        unsafe { env::set_var("LOCALAPPDATA", &folder) };
        let lesson = r#"{"learn":{"word":{"kind":"japanese","reading":"きく","surface":"聞く"},"sites":[]}}"#;
        let retyped = r#"{"strokes":[{"key":"l","after":90},{"key":"Backspace","after":90,"erased":"l"}],"committed":"か","clean_strokes":3}"#;
        let keep = keep();
        for sent in [
            format!(r#"{{"Learn":[{lesson},{lesson}]}}"#),
            format!(r#"{{"Record":{retyped}}}"#),
        ] {
            keep(serde_json::from_str(&sent).unwrap());
        }
        for (file, kept) in [
            ("learned.jsonl", format!("{lesson}\n{lesson}\n")),
            ("retyped.jsonl", format!("{retyped}\n")),
        ] {
            let written = fs::read_to_string(folder.join(settings::FOLDER).join(file)).unwrap();
            assert_eq!(written, kept, "{file}");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_new_choice_is_loaded_once_and_a_broken_one_keeps_the_last() {
        let settings = Settings::replace();
        let mut loaded = Loaded {
            file: STANDARD,
            model: STANDARD.to_owned(),
        };
        let unused = |_: &str| -> Result<String, ()> { panic!("読み直した") };
        let load = |file: &str| Ok::<_, ()>(file.to_owned());
        assert_eq!(loaded.follow(unused), STANDARD);
        settings.set("Model", "xsmall");
        assert_eq!(loaded.follow(load), LIGHT);
        assert_eq!(loaded.follow(unused), LIGHT);
        settings.set("Model", "small");
        assert_eq!(loaded.follow(|_| Err(())), LIGHT);
        assert_eq!(loaded.follow(unused), LIGHT);
    }
}
