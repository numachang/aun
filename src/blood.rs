//! Blood の試験版。実行ファイルはインストールした版のフォルダーからだけ起動する。
//! 入力欄ごとの編集、モデルに渡す候補の生成、モデルの採点は別々に動かす。
mod process;
mod session;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::convert::Fixed;
use crate::{Comparison, Conversion, Converter, Learned, Segment};
use process::Worker;
pub(crate) use session::Remote;

const CORE_LIMIT: Duration = Duration::from_millis(150);

pub(crate) struct Engine {
    folder: PathBuf,
    queries: Mutex<Option<Core>>,
    failed: AtomicBool,
}

impl Engine {
    fn start(&self) -> io::Result<Core> {
        let mut worker = Worker::start(
            &self.folder.join("aun_core.exe"),
            &[
                &self.folder.join("aun.dict"),
                &self.folder.join("meanings.tsv"),
            ],
        )?;
        if worker.exchange(Vec::new(), CORE_LIMIT)? != b"aun-core-1" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Core {
            worker,
            learned: None,
        })
    }
    fn disable(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }
}

struct Core {
    worker: Worker,
    learned: Option<Arc<Learned>>,
}

impl Core {
    fn send<T: DeserializeOwned>(
        &mut self,
        converter: &Converter,
        command: &[u8],
        arg: &impl Serialize,
    ) -> io::Result<T> {
        let learned = converter.learned();
        if !self
            .learned
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &learned))
        {
            let ok: bool = self
                .worker
                .request(b"L", &learned.preferences(), CORE_LIMIT)?;
            if !ok {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.learned = Some(learned);
        }
        self.worker.request(command, arg, CORE_LIMIT)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Boundary {
    start: usize,
    end: usize,
    words: Vec<Segment>,
}
impl From<&Fixed> for Boundary {
    fn from(f: &Fixed) -> Self {
        Self {
            start: f.keys.start,
            end: f.keys.end,
            words: f.words.clone().unwrap_or_default(),
        }
    }
}
impl From<Boundary> for Fixed {
    fn from(f: Boundary) -> Self {
        Self {
            keys: f.start..f.end,
            words: (!f.words.is_empty()).then_some(f.words),
        }
    }
}

#[derive(Deserialize, Debug, PartialEq)]
pub struct Ranking {
    pub items: Vec<Conversion>,
    pub comparison: Option<Comparison>,
    pub close: Vec<usize>,
}

impl crate::Question {
    pub fn rank(&self, converter: &Converter) -> Ranking {
        converter.rank_fixed(&self.context, &self.keys, &self.fixed)
    }
}

impl Converter {
    /// folder にはこの辞書と同じ aun.dict と meanings.tsv を置く。
    pub fn with_blood(mut self, folder: &Path) -> Self {
        self.blood = Some(Engine {
            folder: folder.to_owned(),
            queries: Mutex::new(None),
            failed: AtomicBool::new(false),
        });
        self
    }
    /// 比較試験では、1度でもRustに戻った結果を採用しない。
    pub fn blood_active(&self) -> bool {
        self.blood
            .as_ref()
            .is_some_and(|b| !b.failed.load(Ordering::Relaxed))
    }

    pub fn rank(&self, context: &str, keys: &str) -> Ranking {
        self.rank_fixed(context, keys, &[])
    }

    fn rank_fixed(&self, context: &str, keys: &str, fixed: &[Fixed]) -> Ranking {
        if let Some(ranked) = self.blood_query(context, keys, fixed, b"Q") {
            return ranked;
        }
        let items = self
            .candidates_fixed(context, keys, fixed)
            .unwrap_or_default();
        let (comparison, close) = Comparison::new(context, &items)
            .map_or_else(|| (None, Vec::new()), |(c, indices)| (Some(c), indices));
        Ranking {
            items,
            comparison,
            close,
        }
    }

    pub(crate) fn blood_convert(
        &self,
        context: &str,
        keys: &str,
        fixed: &[Fixed],
        all: bool,
    ) -> Option<Vec<Conversion>> {
        self.blood_query(context, keys, fixed, if all { b"A" } else { b"C" })
            .map(|r| r.items)
    }

    fn blood_query(
        &self,
        context: &str,
        keys: &str,
        fixed: &[Fixed],
        command: &[u8],
    ) -> Option<Ranking> {
        if !self.blood_active()
            || keys.is_empty()
            || keys.len() > 300
            || !keys.bytes().all(|c| (32..=126).contains(&c))
        {
            return None;
        }
        let engine = self.blood.as_ref()?;
        #[derive(Serialize)]
        struct Query<'a> {
            context: &'a str,
            keys: &'a str,
            fixed: Vec<Boundary>,
        }
        let from = context.char_indices().rev().nth(199).map_or(0, |(i, _)| i);
        let query = Query {
            context: &context[from..],
            keys,
            fixed: fixed.iter().map(Boundary::from).collect(),
        };
        let mut worker = engine.queries.lock().unwrap_or_else(|e| e.into_inner());
        if worker.is_none() {
            *worker = engine.start().ok();
        }
        let result = worker
            .as_mut()
            .and_then(|core| core.send::<Ranking>(self, command, &query).ok());
        if let Some(r) = result
            && !r.items.is_empty()
            && r.close.len() == r.comparison.as_ref().map_or(0, Comparison::len)
            && r.close.iter().all(|&i| i < r.items.len())
            && r.items.iter().all(|c| {
                c.segments.iter().all(|s| !s.keys.is_empty())
                    && c.segments
                        .iter()
                        .flat_map(|s| s.keys.bytes())
                        .eq(keys.bytes())
            })
        {
            return Some(r);
        }
        engine.disable();
        *worker = None;
        None
    }
}

/// 名前付きパイプの認証、モデル選択、応答待ちの上限はWindows側に残す。
pub struct Model(Mutex<Option<Worker>>);

impl Model {
    pub fn open(exe: &Path, gguf: &Path) -> io::Result<Self> {
        let mut worker = Worker::start(exe, &[gguf])?;
        let ready: i32 = worker.request(
            b"",
            &Comparison::without_candidates(""),
            Duration::from_secs(30),
        )?;
        if ready != -1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(Mutex::new(Some(worker))))
    }

    pub fn compare(&self, comparison: &Comparison) -> io::Result<Option<usize>> {
        let mut running = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let worker = running.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        let answer = worker.request::<i32>(b"", comparison, Duration::from_secs(10));
        match answer {
            Ok(-1) => Ok(None),
            Ok(n) if n >= 0 && (n as usize) < comparison.len() => Ok(Some(n as usize)),
            other => {
                *running = None;
                Err(other
                    .err()
                    .unwrap_or_else(|| io::ErrorKind::InvalidData.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::tests::{EMPTY, NO_VECTORS, open};
    use crate::{Composer, Key};

    #[test]
    fn missing_worker_keeps_the_first_key_and_disables_blood() {
        // 実行ファイルの下にはフォルダーを作れない。
        let missing = std::env::current_exe().unwrap();
        let engine = Converter::new(open(EMPTY, NO_VECTORS)).with_blood(&missing);
        let mut editor = Composer::default();
        editor.press(&engine, || None, Key::Char('k'));
        assert!(!engine.blood_active());
        editor.press(&engine, || None, Key::Char('a'));
        assert_eq!(editor.view().keys, "ka");
        let response = editor.press(&engine, || None, Key::Enter);
        assert_eq!(
            response.commit,
            Some(engine.convert("", "ka").unwrap().text())
        );
    }
}
