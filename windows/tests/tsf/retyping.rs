use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use aun::{Conversion, Converter, Question};
use aun_windows::advisor::Model;
use aun_windows::lessons::append;
use aun_windows::model::{Connection, Notice};
use aun_windows::retyping::{Retyped, Stroke};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::{IS_PASSWORD, IS_PRIVATE};

use crate::app::{App, ScopeAnswer, run_with_model};
use crate::model::{start, this_folder};

struct Recorder(Sender<Retyped>);

impl Model for Recorder {
    fn choose(&self, _: &Converter, _: &Question) -> Option<Conversion> {
        None
    }

    fn notify(&self, notice: Notice) {
        if let Notice::Record(retyped) = notice {
            self.0.send(retyped).unwrap();
        }
    }
}

/// `type_keys`で打ったあとに記録されたもの。最後に、目印として「kl」を「k」に直して確定する。
fn recorded(type_keys: impl FnOnce(&App) + Send + 'static) -> Vec<Retyped> {
    let (sender, records) = channel();
    run_with_model(Recorder(sender), move |app| {
        type_keys(app);
        app.field.owner.scope.set(ScopeAnswer::Nothing);
        app.enter("kl");
        app.press(VK_BACK);
        app.press(VK_RETURN);
    });
    let next = || records.recv_timeout(Duration::from_secs(10)).unwrap();
    let is_mark = |record: &Retyped| record.committed == "k";
    std::iter::from_fn(|| Some(next()).filter(|record| !is_mark(record))).collect()
}

fn keys(record: &Retyped) -> String {
    let keys = record.strokes.iter().map(|stroke| match &*stroke.key {
        "Backspace" => format!("<{}>", stroke.erased),
        key => key.to_owned(),
    });
    keys.collect()
}

#[test]
fn only_input_with_an_erased_key_is_recorded() {
    let records = recorded(|app| {
        app.enter("kouen");
        app.press(VK_SPACE);
        app.press(VK_BACK);
        app.press(VK_RETURN);
        app.enter("koum");
        app.press(VK_BACK);
        app.enter("en");
        app.press(VK_SPACE);
        app.press(VK_RETURN);
    });
    assert_eq!(records.len(), 1);
    assert_eq!(keys(&records[0]), "koum<m>enSpace");
    assert_eq!(records[0].committed, "公園");
    assert_eq!(records[0].clean_strokes, 7);
}

#[test]
fn typing_again_after_erasing_everything_is_one_record() {
    let records = recorded(|app| {
        app.enter("g");
        app.press(VK_BACK);
        app.enter("kouen");
        app.press(VK_RETURN);
    });
    assert_eq!(records.len(), 1);
    assert_eq!(keys(&records[0]), "g<g>kouen");
}

#[test]
fn secret_and_private_and_abandoned_input_is_not_recorded() {
    let records = recorded(|app| {
        for scope in [IS_PRIVATE, IS_PASSWORD] {
            app.field.owner.scope.set(ScopeAnswer::Nothing);
            app.enter("koum");
            app.press(VK_BACK);
            app.field.owner.scope.set(ScopeAnswer::Scope(scope));
            app.press_character('e');
            app.press(VK_BACK);
            app.press(VK_RETURN);
            app.field.clear();
        }
        app.field.owner.scope.set(ScopeAnswer::Nothing);
        app.enter("koum");
        app.press(VK_BACK);
        app.field.terminate_composition();
        app.field.clear();
        app.enter("koum");
        app.press(VK_BACK);
        app.press(VK_ESCAPE);
        app.enter("kouen");
        app.press(VK_RETURN);
    });
    assert_eq!(records, []);
}

#[test]
fn a_record_is_written_as_one_line() {
    let file = std::env::temp_dir().join(format!("aun-test-{}-retyped.jsonl", std::process::id()));
    let written = file.clone();
    let receive = move |notice| {
        if let Notice::Record(retyped) = notice {
            append(&written, &[retyped]).unwrap();
        }
    };
    let pipe = start("retyped", |_| None, receive);
    let stroke = |key: &str, erased: &str| Stroke {
        key: key.to_owned(),
        after: 90,
        erased: erased.to_owned(),
    };
    let retyped = Retyped {
        strokes: vec![stroke("l", ""), stroke("Backspace", "l")],
        committed: "か".to_owned(),
        clean_strokes: 3,
    };
    let connection = Connection::open(&pipe, &this_folder()).unwrap();
    connection.notify(Notice::Record(retyped));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        concat!(
            r#"{"strokes":[{"key":"l","after":90},{"key":"Backspace","after":90,"erased":"l"}],"#,
            r#""committed":"か","clean_strokes":3}"#,
            "\n"
        )
    );
    std::fs::remove_file(file).unwrap();
}
