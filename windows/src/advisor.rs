//! モデルに聞いている間も、アプリを止めない。聞くのは、プロセスに1つの別のスレッドで行う。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock, Weak};
use std::thread;
use std::time::Duration;

use aun::{Comparison, Conversion, Converter, Question};

use crate::guard::catch;
use crate::model::Connection;

pub trait Model: Send + Sync {
    /// `None`なら、辞書の変換のままにする。
    fn choose(&self, converter: &Converter, question: &Question) -> Option<Conversion>;
}

pub struct InstalledModel {
    pub pipe: String,
    /// モデルを動かすプログラムがあるフォルダー。
    pub folder: PathBuf,
}

impl Model for InstalledModel {
    fn choose(&self, converter: &Converter, question: &Question) -> Option<Conversion> {
        // 候補を作るのには時間がかかるので、先につなぐ。
        let connection = Connection::open(&self.pipe, &self.folder)?;
        let mut candidates = question.candidates(converter);
        let (comparison, close) = Comparison::new(&question.context, &candidates)?;
        let chosen = *close.get(connection.ask(&comparison)?)?;
        Some(candidates.swap_remove(chosen))
    }
}

/// モデルと、モデルに聞くスレッド。スレッドは、最初に聞くときに作る。
pub struct Advisor {
    model: Arc<dyn Model>,
    jobs: OnceLock<Sender<Job>>,
}

struct Job {
    converter: &'static Converter,
    question: Question,
    reply: Sender<Option<Conversion>>,
    /// 聞いた側が待つのをやめたら、なくなる。
    is_wanted: Weak<()>,
}

/// 聞いている途中の問い合わせ。捨てると、答えを待つのをやめる。
pub struct Asked {
    pub question: Question,
    answer: Receiver<Option<Conversion>>,
    _wanted: Arc<()>,
}

impl Advisor {
    pub fn new(model: impl Model + 'static) -> Self {
        Self {
            model: Arc::new(model),
            jobs: OnceLock::new(),
        }
    }

    pub fn ask(&self, converter: &'static Converter, question: Question) -> Asked {
        let (reply, answer) = channel();
        let wanted = Arc::new(());
        let job = Job {
            converter,
            question: question.clone(),
            reply,
            is_wanted: Arc::downgrade(&wanted),
        };
        // 送れなければ`reply`も捨てられ、答えなしになる。
        let _ = self.jobs.get_or_init(|| self.start()).send(job);
        Asked {
            question,
            answer,
            _wanted: wanted,
        }
    }

    fn start(&self) -> Sender<Job> {
        let (sender, jobs) = channel::<Job>();
        let model = self.model.clone();
        // スレッドを作れなければ`jobs`が捨てられ、どの問い合わせも答えなしになる。
        let _ = thread::Builder::new().spawn(move || {
            for job in jobs {
                if job.is_wanted.strong_count() > 0 {
                    let answer = catch(None, || model.choose(job.converter, &job.question));
                    let _ = job.reply.send(answer);
                }
            }
        });
        sender
    }
}

impl Asked {
    /// まだ答えがなければ`None`。
    pub fn answer(&self) -> Option<Option<Conversion>> {
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Disconnected) => Some(None),
            Err(TryRecvError::Empty) => None,
        }
    }

    pub fn wait(&self, limit: Duration) -> Option<Conversion> {
        self.answer.recv_timeout(limit).ok().flatten()
    }
}
