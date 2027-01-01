use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aun_windows::advisor::InstalledModel;
use aun_windows::lessons::append;
use aun_windows::model::Notice;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::IS_PRIVATE;

use crate::app::{App, ScopeAnswer, run_with_lessons};
use crate::model::{start, this_folder};

const LECTURE: &str =
    r#"{"learn":{"word":{"kind":"japanese","reading":"こうえん","surface":"講演"},"sites":[]}}"#;

fn writer(name: &str) -> (InstalledModel, PathBuf) {
    let file = format!("aun-test-{}-{name}.jsonl", std::process::id());
    let file = std::env::temp_dir().join(file);
    // 前に失敗したテストが、同じ番号で残していることがある。
    let _ = fs::remove_file(&file);
    let written = file.clone();
    let receive = move |notice| {
        if let Notice::Learn(lessons) = notice {
            append(&written, &lessons).unwrap();
        }
    };
    let pipe = start(name, |_| None, receive);
    let folder = this_folder();
    (InstalledModel { pipe, folder }, file)
}

/// `typed`を打ち、2番目の候補に直して確定する。
fn choose_second(app: &App, typed: &str, expected: &str) {
    app.enter(typed);
    app.press(VK_SPACE);
    app.press(VK_SPACE);
    app.press(VK_RETURN);
    assert_eq!(app.shown(), expected);
    app.field.clear();
}

fn choose_lecture(app: &App) {
    choose_second(app, "kouen", "講演");
}

fn expect(app: &App, shown: &str) {
    app.enter("kouen");
    assert_eq!(app.shown(), format!("<{shown}>"));
    app.press(VK_ESCAPE);
}

fn wait_for(file: &Path) {
    let started = Instant::now();
    while !fs::read_to_string(file).is_ok_and(|written| written.ends_with('\n')) {
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_correction_in_one_app_reaches_another() {
    let (model, file) = writer("lessons");
    let (pipe, folder) = (model.pipe.clone(), model.folder.clone());
    let written = file.clone();
    run_with_lessons(model, file.clone(), move |app| {
        expect(app, "公園");
        choose_lecture(app);
        expect(app, "講演");
        wait_for(&written);
    });
    run_with_lessons(InstalledModel { pipe, folder }, file.clone(), |app| {
        expect(app, "講演");
    });
    fs::remove_file(file).unwrap();
}

#[test]
fn one_correction_counts_once_even_after_it_is_read_back() {
    let (model, file) = writer("once");
    let written = file.clone();
    run_with_lessons(model, file.clone(), move |app| {
        let elsewhere = |shown: &str| {
            app.enter("watashihakyouju");
            assert_eq!(app.shown(), format!("<{shown}>"));
            app.press(VK_ESCAPE);
        };
        choose_second(app, "kyouju", "享受");
        elsewhere("私は教授");
        wait_for(&written);
        elsewhere("私は教授");
    });
    fs::remove_file(file).unwrap();
}

#[test]
fn nothing_is_learned_in_a_private_field() {
    let (model, file) = writer("private");
    let written = file.clone();
    run_with_lessons(model, file.clone(), move |app| {
        app.field.owner.scope.set(ScopeAnswer::Scope(IS_PRIVATE));
        choose_lecture(app);
        app.field.owner.scope.set(ScopeAnswer::Nothing);
        expect(app, "公園");
        choose_lecture(app);
        wait_for(&written);
        assert_eq!(fs::read_to_string(&written).unwrap().lines().count(), 1);
    });
    fs::remove_file(file).unwrap();
}

#[test]
fn the_record_is_read_as_it_grows_and_forgotten_when_it_is_deleted() {
    let (model, file) = writer("record");
    let record = file.clone();
    run_with_lessons(model, file, move |app| {
        let add = |text: &str| {
            let mut file = fs::File::options().append(true).create(true).open(&record);
            file.as_mut().unwrap().write_all(text.as_bytes()).unwrap();
        };
        expect(app, "公園");
        let (first, rest) = LECTURE.split_at(LECTURE.find("講演").unwrap());
        add("壊れた行\n");
        add(first);
        expect(app, "公園");
        add(rest);
        add("\n");
        expect(app, "講演");
        fs::remove_file(&record).unwrap();
        expect(app, "公園");
    });
}

#[test]
fn a_record_edited_without_a_final_line_break_still_grows() {
    let (model, file) = writer("edited");
    fs::write(&file, "使う人が書き換えた行").unwrap();
    let record = file.clone();
    run_with_lessons(model, file, move |app| {
        choose_lecture(app);
        wait_for(&record);
        assert_eq!(fs::read_to_string(&record).unwrap().lines().count(), 2);
        fs::remove_file(&record).unwrap();
    });
}
