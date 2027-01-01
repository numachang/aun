use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use aun::{Comparison, Conversion, Converter, Question};
use aun_windows::advisor::{InstalledModel, Model};
use aun_windows::model::{Connection, Notice, serve};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    GetLengthSid, PSID, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
    TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
};
use windows::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows_core::w;

use crate::app::{App, run_with_model};

struct Lecture;

impl Model for Lecture {
    fn choose(&self, converter: &Converter, question: &Question) -> Option<Conversion> {
        let candidates = question.candidates(converter).into_iter();
        candidates.into_iter().find(|c| c.text().contains("講演"))
    }
}

struct Held(Mutex<Receiver<()>>);

impl Held {
    fn new() -> (Self, Sender<()>) {
        let (release, held) = channel();
        (Self(Mutex::new(held)), release)
    }
}

impl Model for Held {
    fn choose(&self, converter: &Converter, question: &Question) -> Option<Conversion> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.recv().ok()?;
        Lecture.choose(converter, question)
    }
}

struct Broken;

impl Model for Broken {
    fn choose(&self, _: &Converter, _: &Question) -> Option<Conversion> {
        panic!("試験のパニック")
    }
}

fn wait_until_shown(app: &App, expected: &str) {
    let limit = Instant::now() + Duration::from_secs(10);
    while app.shown() != expected {
        assert!(Instant::now() < limit, "{}", app.shown());
        app.settle();
        thread::sleep(Duration::from_millis(5));
    }
}

fn pass_time(app: &App, time: Duration) {
    let end = Instant::now() + time;
    while Instant::now() < end {
        app.settle();
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_pause_lets_the_model_correct_what_is_shown() {
    run_with_model(Lecture, |app| {
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
        wait_until_shown(app, "<講演>");
        app.enter("wo");
        assert_eq!(app.shown(), "<講演を>");
        app.press(VK_RETURN);
        assert_eq!(app.shown(), "講演を");
    });
}

#[test]
fn the_model_prepares_once_for_each_input() {
    let (sender, prepared) = channel();
    let choose = move |asked| {
        let asked = serde_json::to_string(&asked).unwrap();
        if asked.ends_with(r#","candidates":[]}"#) {
            let _ = sender.send(asked);
        }
        None
    };
    let pipe = start("prepares", choose, |_| {});
    let folder = this_folder();
    run_with_model(InstalledModel { pipe, folder }, move |app| {
        let next = || prepared.recv_timeout(Duration::from_secs(10)).unwrap();
        app.enter("kouen");
        assert_eq!(next(), r#"{"context":"","candidates":[]}"#);
        app.press(VK_RETURN);
        app.enter("kouen");
        assert_eq!(next(), r#"{"context":"公園","candidates":[]}"#);
        app.press(VK_RETURN);
        assert!(prepared.try_recv().is_err());
    });
}

#[test]
fn a_key_that_ends_or_chooses_waits_for_the_model() {
    run_with_model(Lecture, |app| {
        app.enter("kouen");
        assert!(app.press(VK_RETURN));
        assert_eq!(app.shown(), "講演");
        app.enter("kouen");
        app.press(VK_SPACE);
        assert_eq!(app.shown(), "講演[講演]");
        app.press(VK_SPACE);
        assert_eq!(app.shown(), "講演[公園]");
    });
}

#[test]
fn a_model_that_does_not_answer_stops_nothing() {
    let (held, release) = Held::new();
    run_with_model(held, move |app| {
        app.enter("kouen");
        pass_time(app, Duration::from_millis(200));
        assert_eq!(app.shown(), "<公園>");
        let started = Instant::now();
        assert!(app.press(VK_RETURN));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(app.shown(), "公園");
        // 遅れて来た答えは、次の入力に使わない。
        app.enter("kouen");
        for _ in 0..2 {
            release.send(()).unwrap();
        }
        wait_until_shown(app, "公園<講演>");
    });
}

#[test]
fn a_model_that_panics_leaves_the_dictionary() {
    run_with_model(Broken, |app| {
        app.enter("kouen");
        pass_time(app, Duration::from_millis(200));
        assert!(app.press(VK_RETURN));
        assert_eq!(app.shown(), "公園");
        app.enter("kouen");
        assert_eq!(app.shown(), "公園<公園>");
    });
}

#[test]
fn the_input_can_end_while_the_model_is_asked() {
    let ends: [fn(&mut App); 4] = [
        |app| app.focus(&app.new_field()),
        |app| app.field.terminate_composition(),
        |app| assert!(app.press(VK_NONCONVERT)),
        |app| app.deactivate(),
    ];
    for end in ends {
        let (held, release) = Held::new();
        run_with_model(held, move |app| {
            app.enter("kouen");
            pass_time(app, Duration::from_millis(120));
            end(app);
            let ended = app.shown();
            release.send(()).unwrap();
            pass_time(app, Duration::from_millis(60));
            assert_eq!(app.shown(), ended);
        });
    }
}

pub fn pipe(name: &str) -> String {
    format!(r"\\.\pipe\aun-test-{}-{name}", std::process::id())
}

pub fn this_folder() -> std::path::PathBuf {
    (std::env::current_exe().unwrap().parent().unwrap()).to_owned()
}

pub fn start(
    name: &str,
    choose: impl Fn(Comparison) -> Option<usize> + Send + Sync + 'static,
    receive: impl Fn(Notice) + Send + Sync + 'static,
) -> String {
    let name = pipe(name);
    let served = name.clone();
    let server = thread::spawn(move || serve(&served, choose, receive).unwrap());
    while !Path::new(&name).exists() {
        assert!(!server.is_finished());
        thread::sleep(Duration::from_millis(1));
    }
    name
}

#[test]
fn the_model_answers_through_the_pipe() {
    let pipe = start("answers", |_| Some(1), |_| {});
    let folder = this_folder();
    run_with_model(InstalledModel { pipe, folder }, |app| {
        app.enter("kouen");
        wait_until_shown(app, "<講演>");
        app.press(VK_RETURN);
        app.enter("kouen");
        app.press(VK_RETURN);
        assert_eq!(app.shown(), "講演講演");
    });
}

#[test]
fn an_answer_out_of_range_is_ignored() {
    let pipe = start("range", |_| Some(200), |_| {});
    let folder = this_folder();
    run_with_model(InstalledModel { pipe, folder }, |app| {
        app.enter("kouen");
        app.press(VK_RETURN);
        assert_eq!(app.shown(), "公園");
    });
}

#[test]
fn nothing_is_sent_to_a_program_outside_the_folder() {
    let name = start("stranger", |_| Some(1), |_| {});
    let folder = this_folder();
    assert!(Connection::open(&name, &folder).is_some());
    let elsewhere = folder.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert!(Connection::open(&name, &elsewhere).is_none());
    assert!(Connection::open(&pipe("missing"), &folder).is_none());
}

const LOW_PIPE: &str = "AUN_TEST_LOW_PIPE";

/// 次のテストが、別のプロセスとして動かす。
#[test]
#[ignore]
fn serve_with_low_integrity() {
    let name = std::env::var(LOW_PIPE).unwrap();
    lower_integrity().unwrap();
    serve(&name, |_| Some(1), |_| {}).unwrap();
}

fn lower_integrity() -> windows_core::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT, &mut token)?;
        let mut sid = PSID::default();
        ConvertStringSidToSidW(w!("S-1-16-4096"), &mut sid)?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let size = size_of_val(&label) as u32 + GetLengthSid(sid);
        SetTokenInformation(token, TokenIntegrityLevel, (&raw const label).cast(), size)
    }
}

#[test]
fn nothing_is_sent_to_a_program_with_lower_integrity() {
    let name = pipe("low");
    let mut server = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "model::serve_with_low_integrity"])
        .env(LOW_PIPE, &name)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    while !Path::new(&name).exists() {
        assert!(server.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(1));
    }
    let is_open = Connection::open(&name, &this_folder()).is_some();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(!is_open);
}

#[test]
fn only_one_model_runs_under_a_name() {
    let name = start("single", |_| None, |_| {});
    assert!(serve(&name, |_| None, |_| {}).is_err());
}

#[test]
fn a_client_that_leaves_or_sends_garbage_does_not_stop_the_model() {
    use std::io::{Read, Write};
    let name = start("garbage", |_| Some(1), |_| {});
    for _ in 0..20 {
        drop(Connection::open(&name, &this_folder()));
        let open = || std::fs::File::options().read(true).write(true).open(&name);
        let Ok(mut pipe) = open() else { continue };
        pipe.write_all(b"garbage").unwrap();
        let mut answer = [0];
        pipe.read_exact(&mut answer).unwrap();
        assert_eq!(answer, [u8::MAX]);
    }
}
