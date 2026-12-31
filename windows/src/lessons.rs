//! 直した操作から覚えたことの記録。書くのはモデルのプロセスだけで、アプリは読む。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::{env, io};

use aun::{Converter, Learned, Lesson};

/// 使う人のフォルダーにある。ストアアプリなどの制限の強いアプリでは、別の場所になり、見つからない。
pub fn path() -> Option<PathBuf> {
    let folder = env::var_os("LOCALAPPDATA")?;
    Some(Path::new(&folder).join("aun").join("learned.jsonl"))
}

pub fn append(path: &Path, lessons: &[Lesson]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = File::options()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    let mut lines = Vec::new();
    // 使う人が書き換えて、最後の改行がなくなっていることがある。
    if !ends_with_line_break(&mut file)? {
        lines.push(b'\n');
    }
    for lesson in lessons {
        serde_json::to_writer(&mut lines, lesson)?;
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
    /// `Converter`に伝え終えたところ。
    read: Mutex<u64>,
}

impl LessonFile {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            read: Mutex::new(0),
        }
    }

    /// ほかのアプリで増えた分を足す。短くなっていれば、使う人が消したので、初めから読み直す。
    pub fn catch_up(&self, converter: &Converter) {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        let length = fs::metadata(&self.path).map_or(0, |file| file.len());
        if length == *read {
            return;
        }
        if length < *read {
            *read = 0;
            converter.set_learned(Learned::default());
        }
        let Ok(added) = read_from(&self.path, *read) else {
            return;
        };
        // 書きかけの行は、次に読む。
        let complete = added.iter().rposition(|&byte| byte == b'\n');
        let added = &added[..complete.map_or(0, |at| at + 1)];
        let lines = added.split(|&byte| byte == b'\n');
        let lessons: Vec<_> = lines
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect();
        converter.learn(lessons);
        *read += added.len() as u64;
    }
}

fn read_from(path: &Path, start: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}
