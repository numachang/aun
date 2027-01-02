//! 直した操作から覚えたことの記録。書くのはモデルのプロセスだけで、アプリは読む。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{env, io};

use aun::{Converter, Learned, Lesson};
use serde::Serialize;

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

pub struct LessonFile {
    path: PathBuf,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    read_bytes: u64,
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

    /// 増えた分を読む。短くなっていれば、使う人が消したので、初めから読み直す。
    pub fn catch_up(&self, converter: &Converter) {
        let mut progress = self.progress();
        let length = fs::metadata(&self.path).map_or(0, |file| file.len());
        if length == progress.read_bytes {
            return;
        }
        if length < progress.read_bytes {
            *progress = Progress::default();
            converter.set_learned(Learned::default());
        }
        let Ok(added) = read_from(&self.path, progress.read_bytes) else {
            return;
        };
        let complete = added.iter().rposition(|&byte| byte == b'\n');
        let added = &added[..complete.map_or(0, |at| at + 1)];
        progress.read_bytes += added.len() as u64;
        let lines = added.split(|&byte| byte == b'\n');
        for lesson in lines.filter_map(|line| serde_json::from_slice(line).ok()) {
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

fn read_from(path: &Path, start: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}
