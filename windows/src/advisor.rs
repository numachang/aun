//! モデルに聞いている間も、アプリを止めない。聞くのは、プロセスに1つの別のスレッドで行う。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock, Weak};
use std::thread;
use std::time::Duration;

use aun::{Comparison, Conversion, Converter, Lesson, Question};

use crate::guard::catch;
use crate::model::{Connection, Request};
use crate::retyping::{self, Retyped};

pub trait Model: Send + Sync {
    /// `None`なら、辞書の変換のままにする。
    fn choose(&self, converter: &Converter, question: &Question) -> Option<Conversion>;

    /// 入力が始まったときに呼ぶ。直前の文章が`context`の問いに、あとで速く答えられるようにする。
    fn prepare(&self, _context: &str) {}

    /// 使う人が直したことを、ほかのアプリにも伝わるように残す。
    fn learn(&self, _lessons: Vec<Lesson>) {}

    /// 使う人が選んでいれば、打ち直した入力を残す。
    fn record(&self, _retyped: Retyped) {}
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
        let chosen = *close.get(connection.ask(&Request::Choose(comparison))?)?;
        Some(candidates.swap_remove(chosen))
    }

    fn prepare(&self, context: &str) {
        if let Some(connection) = Connection::open(&self.pipe, &self.folder) {
            connection.ask(&Request::Choose(Comparison::without_candidates(context)));
        }
    }

    fn learn(&self, lessons: Vec<Lesson>) {
        if let Some(connection) = Connection::open(&self.pipe, &self.folder) {
            connection.ask(&Request::Learn(lessons));
        }
    }

    fn record(&self, retyped: Retyped) {
        if retyping::is_on()
            && let Some(connection) = Connection::open(&self.pipe, &self.folder)
        {
            connection.ask(&Request::Record(retyped));
        }
    }
}

pub struct Advisor {
    model: Arc<dyn Model>,
    jobs: OnceLock<Sender<Job>>,
}

enum Job {
    Prepare(String),
    Learn(Vec<Lesson>),
    Record(Retyped),
    Answer {
        converter: &'static Converter,
        question: Question,
        reply: Sender<Option<Conversion>>,
        /// 聞いた側が待つのをやめたら、なくなる。
        is_wanted: Weak<()>,
    },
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
        let job = Job::Answer {
            converter,
            question: question.clone(),
            reply,
            is_wanted: Arc::downgrade(&wanted),
        };
        // 送れなければ`reply`も捨てられ、答えなしになる。
        self.send(job);
        Asked {
            question,
            answer,
            _wanted: wanted,
        }
    }

    pub fn prepare(&self, context: String) {
        self.send(Job::Prepare(context));
    }

    pub fn learn(&self, lessons: Vec<Lesson>) {
        self.send(Job::Learn(lessons));
    }

    pub fn record(&self, retyped: Retyped) {
        self.send(Job::Record(retyped));
    }

    fn send(&self, job: Job) {
        let _ = self.jobs.get_or_init(|| self.start()).send(job);
    }

    fn start(&self) -> Sender<Job> {
        let (sender, jobs) = channel::<Job>();
        let model = self.model.clone();
        // スレッドを作れなければ`jobs`が捨てられ、どの問い合わせも答えなしになる。
        let _ = thread::Builder::new().spawn(move || {
            for job in jobs {
                match job {
                    Job::Prepare(context) => catch((), || model.prepare(&context)),
                    Job::Learn(lessons) => catch((), || model.learn(lessons)),
                    Job::Record(retyped) => catch((), || model.record(retyped)),
                    Job::Answer {
                        converter,
                        question,
                        reply,
                        is_wanted,
                    } => {
                        if is_wanted.strong_count() > 0 {
                            let answer = catch(None, || model.choose(converter, &question));
                            let _ = reply.send(answer);
                        }
                    }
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
