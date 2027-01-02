//! 直した操作から覚えたことの記録。モデルのプロセスが書き足し、設定の窓が消し、アプリが読む。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use std::{env, io};

use aun::{Converter, Learned, Lesson};
use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};

/// 使う人のフォルダー。ストアアプリなどの制限の強いアプリでは、別の場所を指す。
pub(crate) fn folder() -> Option<PathBuf> {
    Some(Path::new(&env::var_os("LOCALAPPDATA")?).join(crate::settings::FOLDER))
}

pub fn path() -> Option<PathBuf> {
    Some(folder()?.join("learned.jsonl"))
}

pub fn append(path: &Path, records: &[impl Serialize]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = File::options()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    let mut lines = Vec::new();
    if !ends_with_line_break(&mut file)? {
        lines.push(b'\n');
    }
    for record in records {
        serde_json::to_writer(&mut lines, record)?;
        lines.push(b'\n');
    }
    file.write_all(&lines)
}

fn ends_with_line_break(file: &mut File) -> io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// 語を消したことを、読んでいるアプリに伝える行。ファイルの初めにだけあり、消すたびに番号が増える。
#[derive(Deserialize, Serialize)]
struct Edited {
    edited: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub reading: String,
    pub surface: String,
}

impl Word {
    fn of(lesson: &Lesson) -> Self {
        let (reading, surface) = lesson.word();
        Self {
            reading: reading.to_owned(),
            surface: surface.to_owned(),
        }
    }
}

/// 記録に残っている語。新しく覚えたものから並べる。
pub fn words(path: &Path) -> io::Result<Vec<Word>> {
    let mut words = Vec::new();
    for line in read(path)?.split(|&byte| byte == b'\n') {
        let Ok(lesson) = serde_json::from_slice::<Lesson>(line) else {
            continue;
        };
        let word = Word::of(&lesson);
        words.retain(|known| *known != word);
        if !lesson.is_forgetting() {
            words.push(word);
        }
    }
    words.reverse();
    Ok(words)
}

/// `words`についての行を、すべて消す。
pub fn forget(path: &Path, words: &[Word]) -> io::Result<()> {
    rewrite(path, |line| {
        serde_json::from_slice(line).is_ok_and(|lesson| words.contains(&Word::of(&lesson)))
    })
}

pub fn forget_all(path: &Path) -> io::Result<()> {
    rewrite(path, |_| true)
}

fn rewrite(path: &Path, removes: impl Fn(&[u8]) -> bool) -> io::Result<()> {
    // 読んでから置き換えるまで、モデルのプロセスに書き足させない。書き足した行が消えてしまう。
    let locked = File::options()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0)
        .open(path);
    let mut locked = match locked {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        locked => locked?,
    };
    let mut old = Vec::new();
    locked.read_to_end(&mut old)?;
    let mut edited = 0;
    let mut kept = Vec::new();
    for line in old.split_inclusive(|&byte| byte == b'\n') {
        if let Ok(line) = serde_json::from_slice::<Edited>(line) {
            edited = line.edited;
        } else if !removes(line) {
            kept.extend_from_slice(line);
        }
    }
    let edited = edited.wrapping_add(1);
    let mut new = serde_json::to_vec(&Edited { edited })?;
    new.push(b'\n');
    new.append(&mut kept);
    // 途中で止まっても、前の記録か新しい記録のどちらかが残る。
    let replacement = path.with_extension("jsonl.new");
    fs::write(&replacement, new)?;
    fs::rename(&replacement, path)
}

/// ファイルがなければ、空とみなす。
fn read(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

pub struct LessonFile {
    path: PathBuf,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    /// 最後に読んだときの、大きさと書き込まれた時刻。
    stamp: Option<(u64, SystemTime)>,
    read: Vec<u8>,
    saved: Learned,
    not_read_back: Vec<Lesson>,
}

impl LessonFile {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            progress: Mutex::default(),
        }
    }

    /// ファイルに書かれるのを待たずに、このアプリで効かせる。
    pub fn learn(&self, converter: &Converter, lessons: &[Lesson]) {
        let mut progress = self.progress();
        progress.not_read_back.extend_from_slice(lessons);
        converter.learn(lessons.iter().cloned());
    }

    /// 増えた分を読む。前に読んだところが変わっていれば、使う人が消したので、初めから読み直す。
    pub fn catch_up(&self, converter: &Converter) {
        let mut progress = self.progress();
        let file = fs::metadata(&self.path).ok();
        let stamp = file.and_then(|file| Some((file.len(), file.modified().ok()?)));
        if stamp == progress.stamp {
            return;
        }
        let Ok(bytes) = read(&self.path) else {
            return;
        };
        if !bytes.starts_with(&progress.read) {
            *progress = Progress::default();
        }
        progress.stamp = stamp;
        let added = &bytes[progress.read.len()..];
        let complete = added.iter().rposition(|&byte| byte == b'\n');
        let added = &added[..complete.map_or(0, |at| at + 1)];
        progress.read.extend_from_slice(added);
        for line in added.split(|&byte| byte == b'\n') {
            if serde_json::from_slice::<Edited>(line).is_ok() {
                // 直したばかりで、まだ読み戻していない語も、消されている。
                progress.not_read_back.clear();
            }
            let Ok(lesson) = serde_json::from_slice(line) else {
                continue;
            };
            if let Some(at) = progress.not_read_back.iter().position(|own| *own == lesson) {
                progress.not_read_back.remove(at);
            }
            progress.saved.apply(lesson);
        }
        converter.set_learned(progress.saved.clone());
        converter.learn(progress.not_read_back.iter().cloned());
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
