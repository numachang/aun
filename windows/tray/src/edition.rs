//! 入っている版と、その設定。設定は、IMEとモデルのプロセスが読む。

use std::path::{Path, PathBuf};
use std::{fs, io, ptr};

use aun_windows::lessons::{self, Word};
use aun_windows::retyping::Record;
use windows::Win32::System::Registry::*;
use windows_core::{HSTRING, Result};

use crate::release::Version;

/// `windows/setup/edition.psd1`と`blood.psd1`の、`Product`と`Name`。
const EDITIONS: [(&str, &str); 2] = [("aun", "aun Rust"), ("aun-blood", "aun Blood")];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Model {
    Standard,
    Light,
}

#[derive(Clone, Debug)]
pub struct Edition {
    /// インストール先のフォルダーと、インストーラーの名前に使う。
    pub product: &'static str,
    pub name: &'static str,
    pub version: String,
    key: String,
    /// 学習と打鍵の記録を置くフォルダー。
    pub records: PathBuf,
}

impl Edition {
    /// `programs`（Program Files）に入っている版。`local`は、LOCALAPPDATA。
    pub fn installed(programs: &Path, local: &Path) -> Vec<Self> {
        let found = EDITIONS.iter().filter_map(|&(product, name)| {
            let current = fs::read_to_string(programs.join(product).join("current.txt")).ok()?;
            Some(Self {
                product,
                name,
                version: current.trim_start_matches('\u{feff}').trim().to_owned(),
                key: format!("Software\\{product}"),
                records: local.join(product),
            })
        });
        found.collect()
    }

    /// 入っている版の、リリースとしての番号。
    pub fn release(&self) -> Option<Version> {
        Version::parse(self.version.split('-').next()?)
    }

    pub fn checks_updates(&self) -> bool {
        self.read("Update").as_deref() != Some("nothing")
    }

    pub fn check_updates(&self, on: bool) -> Result<()> {
        self.write("Update", if on { "check" } else { "nothing" })
    }

    /// 更新しないと決めた版か。
    pub fn has_declined(&self, version: Version) -> bool {
        self.read("DeclinedUpdate") == Some(version.to_string())
    }

    pub fn decline(&self, version: Version) -> Result<()> {
        self.write("DeclinedUpdate", &version.to_string())
    }

    pub fn model(&self) -> Model {
        match self.read("Model").as_deref() {
            Some("xsmall") => Model::Light,
            _ => Model::Standard,
        }
    }

    /// 次の問い合わせから切り替わる。
    pub fn set_model(&self, model: Model) -> Result<()> {
        let value = match model {
            Model::Standard => "small",
            Model::Light => "xsmall",
        };
        self.write("Model", value)
    }

    pub fn record(&self) -> Record {
        let value = self.read("Record");
        Record::chosen(|it| value.as_deref() == Some(it))
    }

    pub fn set_record(&self, record: Record) -> Result<()> {
        self.write("Record", record.value())
    }

    pub fn has_strokes(&self) -> bool {
        self.strokes().exists()
    }

    /// 打鍵の記録を消す。覚えた語は残す。
    /// 書き足している途中でも消せて、次の記録は新しいファイルに入る。
    pub fn forget_strokes(&self) -> io::Result<()> {
        match fs::remove_file(self.strokes()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    fn strokes(&self) -> PathBuf {
        self.records.join("retyped.jsonl")
    }

    pub fn words(&self) -> io::Result<Vec<Word>> {
        lessons::words(&self.lessons())
    }

    /// 開いているアプリも、次に打ち始めたときに忘れる。
    pub fn forget(&self, words: &[Word]) -> io::Result<()> {
        lessons::forget(&self.lessons(), words)
    }

    pub fn forget_all(&self) -> io::Result<()> {
        lessons::forget_all(&self.lessons())
    }

    fn lessons(&self) -> PathBuf {
        self.records.join("learned.jsonl")
    }

    fn read(&self, name: &str) -> Option<String> {
        let mut units = [0u16; 16];
        let mut size = size_of_val(&units) as u32;
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.key.as_str()),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(ptr::from_mut(&mut units).cast()),
                Some(&mut size),
            )
        };
        read.ok().ok()?;
        let length = units.iter().position(|&unit| unit == 0)?;
        String::from_utf16(&units[..length]).ok()
    }

    fn write(&self, name: &str, value: &str) -> Result<()> {
        let value = HSTRING::from(value);
        // `HSTRING`は、終わりの0も続けて持つ。
        let size = (value.len() as u32 + 1) * 2;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.key.as_str()),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                size,
            )
            .ok()
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;
    use std::process;

    use super::*;

    pub(crate) struct Installed {
        pub folder: PathBuf,
        key: String,
    }

    /// 「こうえん」を`surface`に直した記録。
    pub(crate) fn lesson(surface: &str) -> String {
        let word = format!(r#"{{"kind":"japanese","reading":"こうえん","surface":"{surface}"}}"#);
        format!(r#"{{"learn":{{"word":{word},"sites":[]}}}}"#) + "\n"
    }

    impl Edition {
        pub(crate) fn write_lessons(&self, surfaces: &[&str]) {
            fs::create_dir_all(&self.records).unwrap();
            let lines: String = surfaces.iter().map(|surface| lesson(surface)).collect();
            fs::write(self.lessons(), lines).unwrap();
        }
    }

    impl Installed {
        /// 本物の設定に触れないように、`HKEY_CURRENT_USER`をテスト用のキーに替えて使う。
        pub(crate) fn new(name: &str, products: &[&str]) -> Self {
            let name = format!("aun-tray-{name}-{}", process::id());
            let folder = std::env::temp_dir().join(&name);
            for product in products {
                fs::create_dir_all(folder.join("programs").join(product)).unwrap();
                let current = folder.join("programs").join(product).join("current.txt");
                fs::write(current, "\u{feff}0.1.0-abc\r\n").unwrap();
            }
            Self {
                folder,
                key: format!("Software\\{name}"),
            }
        }

        pub(crate) fn editions(&self) -> Vec<Edition> {
            let editions =
                Edition::installed(&self.folder.join("programs"), &self.folder.join("local"));
            let isolated = editions.into_iter().map(|edition| Edition {
                key: format!("{}\\{}", self.key, edition.key),
                ..edition
            });
            isolated.collect()
        }
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.key.as_str())) };
        }
    }

    #[test]
    fn only_installed_editions_are_listed_with_their_versions() {
        let names = |products: &[&str]| -> Vec<_> {
            let installed = Installed::new(&format!("listed-{}", products.len()), products);
            let editions = installed.editions().into_iter();
            editions.map(|e| (e.name, e.version)).collect()
        };
        let version = || "0.1.0-abc".to_owned();
        assert_eq!(names(&[]), []);
        assert_eq!(names(&["aun-blood"]), [("aun Blood", version())]);
        assert_eq!(
            names(&["aun", "aun-blood"]),
            [("aun Rust", version()), ("aun Blood", version())]
        );
    }

    #[test]
    fn settings_are_kept_for_each_edition() {
        let installed = Installed::new("kept", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        assert_eq!(rust.model(), Model::Standard);
        assert!(rust.record() == Record::Off && rust.checks_updates());
        rust.check_updates(false).unwrap();
        assert!(!rust.checks_updates() && blood.checks_updates());
        rust.check_updates(true).unwrap();
        assert!(rust.checks_updates());
        rust.set_model(Model::Light).unwrap();
        blood.set_record(Record::All).unwrap();
        assert_eq!(
            (rust.model(), blood.model()),
            (Model::Light, Model::Standard)
        );
        assert_eq!((rust.record(), blood.record()), (Record::Off, Record::All));
        rust.set_model(Model::Standard).unwrap();
        blood.set_record(Record::Retyping).unwrap();
        assert_eq!(rust.model(), Model::Standard);
        assert_eq!(blood.record(), Record::Retyping);
        blood.set_record(Record::Off).unwrap();
        assert_eq!(blood.record(), Record::Off);
    }

    #[test]
    fn a_declined_version_does_not_hide_the_next_one() {
        let installed = Installed::new("declined", &["aun", "aun-blood"]);
        let [rust, blood] = installed.editions().try_into().unwrap();
        let [next, later] = ["0.2.0", "0.2.1"].map(|text| Version::parse(text).unwrap());
        assert!(rust.release().unwrap() < next && !rust.has_declined(next));
        rust.decline(next).unwrap();
        assert!(rust.has_declined(next) && !rust.has_declined(later));
        assert!(!blood.has_declined(next));
    }

    #[test]
    fn forgetting_all_keeps_the_other_edition_and_the_other_records() {
        let installed = Installed::new("forgetting", &["aun", "aun-blood"]);
        let editions = installed.editions();
        let count = |at: usize| editions[at].words().unwrap().len();
        for edition in &editions {
            assert!(edition.words().unwrap().is_empty());
            edition.forget_all().unwrap();
            edition.write_lessons(&["講演", "公演"]);
            fs::write(edition.records.join("retyped.jsonl"), "{}\n").unwrap();
        }
        editions[0].forget_all().unwrap();
        assert_eq!((count(0), count(1)), (0, 2));
        assert!(editions[0].records.join("retyped.jsonl").exists());
    }

    #[test]
    fn the_strokes_can_be_erased_while_the_model_process_writes_them() {
        let installed = Installed::new("erasing", &["aun"]);
        let [rust] = installed.editions().try_into().unwrap();
        assert!(!rust.has_strokes());
        rust.forget_strokes().unwrap();
        rust.write_lessons(&["講演"]);
        let file = rust.records.join("retyped.jsonl");
        lessons::append(&file, &["前"]).unwrap();
        // `lessons::append`と同じ開き方で、書いている途中にする。
        let mut open = fs::File::options();
        let mut writing = open.read(true).append(true).open(&file).unwrap();
        rust.forget_strokes().unwrap();
        writing.write_all(b"{}\n").unwrap();
        assert!(!rust.has_strokes());
        lessons::append(&file, &["後"]).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "\"後\"\n");
        assert_eq!(rust.words().unwrap().len(), 1);
    }
}
