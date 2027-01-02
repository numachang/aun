//! 試用版と同じ辞書とモデルで、全候補と打鍵を照合してから時間を測る。
use std::env;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};

use aun::{Composer, Converter, Dictionary, Key, Meanings, Rescorer, blood::Model};
use memmap2::Mmap;
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    context: String,
    keys: String,
    expected: String,
}

fn open(folder: &Path) -> Converter {
    let map = |name: &str| {
        let file = File::open(folder.join(name)).unwrap();
        // 試用版のファイルは計測中に書き換えない。
        unsafe { Mmap::map(&file).unwrap() }
    };
    Converter::new(Dictionary::open(map("aun.dict")).unwrap())
        .with_meanings(Meanings::open(map("meanings.tsv")))
}

fn key(c: char) -> Key {
    if c == ' ' { Key::Space } else { Key::Char(c) }
}

fn verify(cases: &[Case], engines: [&Converter; 2]) {
    let [rust, blood] = engines;
    let [mut a, mut b] = [Composer::default(), Composer::default()];
    let mut count = 0;
    for case in cases {
        let ctx = || Some(case.context.clone());
        for end in 1..=case.keys.len() {
            let keys = &case.keys[..end];
            let left = rust.candidates(&case.context, keys).unwrap();
            let right = blood.candidates(&case.context, keys).unwrap();
            assert_eq!(left, right, "{keys}");
            count += left.len();
            let k = key(keys.as_bytes()[end - 1] as char);
            assert_eq!(a.press(rust, ctx, k), b.press(blood, ctx, k), "{keys}");
            assert_eq!(a.view(), b.view(), "{keys}");
            assert_eq!(a.question(), b.question(), "{keys}");
        }
        assert_eq!(
            rust.rank(&case.context, &case.keys),
            blood.rank(&case.context, &case.keys)
        );
        if let Some(q) = a.question() {
            let choices = q.candidates(rust);
            assert_eq!(choices, q.candidates(blood));
            let answer = choices.get(1);
            assert_eq!(a.answer(rust, &q, answer), b.answer(blood, &q, answer));
            assert_eq!(a.view(), b.view());
            assert_eq!(a.question(), b.question());
        }
        for k in [
            Key::Down,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Enter,
            Key::Enter,
        ] {
            assert_eq!(a.waits_for_answer(k), b.waits_for_answer(k));
            assert_eq!(
                a.press(rust, ctx, k),
                b.press(blood, ctx, k),
                "{k:?} {}",
                case.keys
            );
            assert_eq!(a.view(), b.view(), "{k:?} {}", case.keys);
        }
        for c in [&mut a, &mut b] {
            c.terminated();
            c.forget();
        }
        assert!(blood.blood_active(), "Blood stopped at {}", case.keys);
    }
    println!("verified {} cases, {count} candidates", cases.len());
}

/// 空の括弧を閉じたときの確定を照合する。
fn empty_brackets(engines: [&Converter; 2]) {
    let mut closed = 0;
    for context in ["", "東京で", "abc", "公園（", "「", "公園("] {
        for keys in [
            "[]",
            "()",
            "{}",
            "<>",
            ")",
            "]",
            "kouen()",
            "kouen[]",
            "kouen{}",
            "kouen<>",
            "made()",
            "print()",
            "kouen(]",
            "kouen(())",
            "kouen(a)",
        ] {
            let mut composers = [Composer::default(), Composer::default()];
            for k in keys.chars().map(key).chain([Key::Enter]) {
                let name = format!("{context} {keys} {k:?}");
                let [a, b] = [0, 1].map(|i| {
                    let waits = composers[i].waits_for_answer(k);
                    (
                        waits,
                        composers[i].press(engines[i], || Some(context.to_owned()), k),
                    )
                });
                assert_eq!(a, b, "{name}");
                assert_eq!(composers[0].view(), composers[1].view(), "{name}");
                closed += usize::from(a.1.caret_inside);
            }
        }
    }
    assert!(closed > 0 && engines[1].blood_active());
    println!("verified {closed} empty brackets");
}

/// 入力がないところで打つ記号を、直前の文章があるアプリとないアプリで照合する。
fn symbols_alone(engines: [&Converter; 2]) {
    let mut committed = 0;
    for context in ["", "そうですか", "OK", "明日（金曜", "明日(金曜", "はい\n"] {
        for shown in [Some(context.to_owned()), None] {
            for symbol in (' '..='~').filter(char::is_ascii_punctuation) {
                let mut composers = [Composer::default(), Composer::default()];
                for k in [
                    Key::Char('k'),
                    Key::Char('a'),
                    Key::Enter,
                    Key::Char(symbol),
                ] {
                    let [a, b] = [0, 1].map(|i| {
                        let context = || shown.clone();
                        composers[i].press(engines[i], context, k)
                    });
                    assert_eq!(a, b, "{shown:?} {symbol}");
                    assert_eq!(composers[0].view(), composers[1].view(), "{symbol}");
                    committed += usize::from(k == Key::Char(symbol) && a.commit.is_some());
                }
            }
        }
    }
    assert!(committed > 0 && engines[1].blood_active());
    println!("verified {committed} symbols committed alone");
}

/// 書きかけや打ち間違いの英単語を、Tabで選ぶところまで照合する。
fn complete(engines: [&Converter; 2]) {
    let mut composers = [Composer::default(), Composer::default()];
    let mut offered = 0;
    let mut learned = 0;
    for keys in [
        "aest",
        "Aest",
        "AEST",
        "aestetics",
        "aestetics",
        "recieve",
        "kyounoaest",
        "aestheticcs",
        "environmnet",
        "databr",
        "snowf",
        "snowf",
        "snowflke",
        "Slackd",
        "statusde",
        "cd docum",
        "kyouha",
        "tanaka@example.com",
        "tanaka@example.com.au",
        "tanaka@example.com.arigatou",
        "kyousrc/tanaka/main.rs",
        "tanaka@|make.com",
        "/|make",
    ] {
        let (context, keys) = keys.split_once('|').unwrap_or(("", keys));
        for ending in [
            &[Key::Tab, Key::Enter, Key::Enter][..],
            &[Key::Tab, Key::Tab, Key::Down, Key::Up, Key::Enter],
            &[Key::Tab, Key::Escape, Key::Tab, Key::Char('2'), Key::Enter],
            &[Key::Tab, Key::Backspace, Key::Backspace, Key::Enter],
            &[Key::Tab, Key::Left, Key::Tab, Key::Other],
            &[Key::Tab, Key::Char('n'), Key::Char('o'), Key::Enter],
            &[Key::Space, Key::Tab, Key::Other],
            &[Key::Backspace, Key::Tab, Key::Other],
            &[
                Key::Left,
                Key::ShiftLeft,
                Key::ShiftLeft,
                Key::Backspace,
                Key::Backspace,
                Key::Other,
            ],
        ] {
            for k in keys.chars().map(key).chain(ending.iter().copied()) {
                let name = format!("{keys} {ending:?} {k:?}");
                let [a, b] = [0, 1].map(|i| {
                    let waits = composers[i].waits_for_answer(k);
                    let response = composers[i].press(engines[i], || Some(context.to_owned()), k);
                    (waits, response)
                });
                assert_eq!(a, b, "{name}");
                assert_eq!(composers[0].view(), composers[1].view(), "{name}");
                assert_eq!(composers[0].question(), composers[1].question(), "{name}");
                offered += usize::from(!composers[0].view().completions.is_empty());
                learned += a.1.lessons.len();
                for (engine, (_, response)) in engines.iter().zip([a, b]) {
                    engine.learn(response.lessons);
                }
            }
            for composer in &mut composers {
                composer.terminated();
                composer.forget();
            }
        }
    }
    assert!(offered > 0 && learned > 0 && engines[1].blood_active());
    println!("verified {offered} English completions, {learned} lessons");
}

/// 一覧の末尾に並ぶ、英訳、絵文字、半角と全角を選んで確定する。
fn choose_last(engines: [&Converter; 2]) {
    let mut composers = [Composer::default(), Composer::default()];
    let mut noted = 0;
    for keys in [
        "kakusinn",
        "kakusinnwo",
        "sa-ba",
        "purlrikuesuto",
        "ha-toga",
        "sutereo",
        "inu",
        "taberu",
        "make",
        "12",
        "gitHub",
    ] {
        for ups in 1..=16 {
            let ending = [Key::ShiftSpace].into_iter().chain([Key::Up; 16]);
            let ending = ending.take(1 + ups).chain([Key::Enter]);
            for k in keys.chars().map(key).chain(ending) {
                let name = format!("{keys} {ups} {k:?}");
                let [a, b] =
                    [0, 1].map(|i| composers[i].press(engines[i], || Some(String::new()), k));
                assert_eq!(a, b, "{name}");
                assert_eq!(composers[0].view(), composers[1].view(), "{name}");
                let candidates = composers[0].view().candidates;
                noted += candidates.map_or(0, |list| {
                    usize::from(list.notes[list.selected].ends_with("英訳"))
                });
            }
            for composer in &mut composers {
                composer.terminated();
                composer.forget();
            }
        }
    }
    assert!(noted > 0 && engines[1].blood_active());
    println!("verified {noted} chosen translations");
}

fn learn(engines: [&Converter; 2]) {
    let mut composers = [Composer::default(), Composer::default()];
    let mut changes = 0;
    let cases = [
        ("", "kouen"),
        ("", "kouen"),
        ("", "kyounokouen"),
        ("", "ame"),
        ("", "ame"),
        ("昼食に", "hashi"),
        ("公園に", "hashi"),
        ("食べた。昼食に、", "hashiwotukau"),
        ("文の終わり。", "hashi"),
        ("口座の1234に", "hashi"),
        ("", "chuushokunihashi"),
        ("", "kouennihashiwokakeru"),
        ("gitの", "henkougo"),
        ("変更", "go"),
        ("箸を", "toru"),
        ("写真を", "toru"),
        ("", "chuushokunihashiwotoru"),
        ("次はgitで", "kanri"),
        ("新しいサーバーの", "kousei"),
    ];
    for (context, keys) in cases {
        for k in keys
            .chars()
            .map(key)
            .chain([Key::Down, Key::Down, Key::Enter, Key::Enter])
        {
            let response =
                [0, 1].map(|i| composers[i].press(engines[i], || Some(context.to_owned()), k));
            assert_eq!(composers[0].view(), composers[1].view(), "{context}{keys}");
            assert_eq!(response[0], response[1]);
            changes += response[0].lessons.len();
            for (engine, r) in engines.iter().zip(response) {
                engine.learn(r.lessons);
            }
        }
        for (context, keys) in cases {
            let [rust, blood] = engines.map(|engine| engine.candidates(context, keys));
            assert_eq!(rust, blood, "{context}{keys}");
        }
    }
    assert!(changes > 0 && engines[1].blood_active());
    println!("verified {changes} lessons");
}

fn report(round: usize, i: usize, label: &str, mut times: Vec<Duration>) {
    if round == 0 || times.is_empty() {
        return;
    }
    times.sort_unstable();
    let us = |pct: usize| times[(times.len() * pct).div_ceil(100) - 1].as_secs_f64() * 1e6;
    let slow = times
        .iter()
        .filter(|&&t| t > Duration::from_millis(150))
        .count();
    println!(
        "{round}\t{}\t{label}\t{}\t{:.1}\t{:.1}\t{:.1}\t{slow}",
        ["rust", "blood", "previous"][i],
        times.len(),
        us(50usize),
        us(95),
        us(100)
    );
}

fn measure_keys(cases: &[Case], engines: [&Converter; 2], rounds: usize) {
    let mut editors = [Composer::default(), Composer::default()];
    for round in 0..=rounds {
        for i in [round % 2, 1 - round % 2] {
            let mut typing = Vec::new();
            let mut opening = Vec::new();
            let mut first = Vec::new();
            for case in cases.iter().take(16) {
                let mut fresh = Composer::default();
                let k = key(case.keys.chars().next().unwrap());
                let start = Instant::now();
                fresh.press(engines[i], || Some(case.context.clone()), k);
                first.push(start.elapsed());
            }
            let editor = &mut editors[i];
            for case in cases {
                let mut press = |k| {
                    let start = Instant::now();
                    let response = editor.press(engines[i], || Some(case.context.clone()), k);
                    let elapsed = start.elapsed();
                    std::hint::black_box(response);
                    elapsed
                };
                for k in case.keys.chars().map(key) {
                    typing.push(press(k));
                }
                opening.push(press(Key::Down));
                editor.terminated();
                editor.forget();
            }
            assert!(engines[1].blood_active());
            report(round, i, "new-editor", first);
            report(round, i, "key", typing);
            report(round, i, "open", opening);
        }
    }
}

fn measure_model(
    cases: &[Case],
    engines: [&Converter; 2],
    rounds: usize,
    folder: &Path,
    size: &str,
    file: &str,
) {
    let gguf = folder.join(file);
    let native = Rescorer::parse(&fs::read(&gguf).unwrap()).unwrap();
    let scorer = folder.join("aun_score.exe");
    let program = if scorer.exists() {
        scorer
    } else {
        folder.join("aun_model.exe")
    };
    let child = Model::open(&program, &gguf).unwrap();
    let previous =
        env::var_os("AUN_PREVIOUS_SCORE").map(|exe| Model::open(Path::new(&exe), &gguf).unwrap());
    let count = if previous.is_some() { 3 } else { 2 };
    let mut baseline = Vec::new();
    for round in 0..=rounds {
        for i in (0..count).map(|j| (j + round) % count) {
            let mut times = Vec::new();
            let mut total = Vec::new();
            let mut correct = 0;
            for (n, case) in cases.iter().enumerate() {
                let start = Instant::now();
                let aun::blood::Ranking {
                    items: candidates,
                    comparison,
                    close,
                } = engines[i.min(1)].rank(&case.context, &case.keys);
                let at = comparison.and_then(|q| {
                    let started = Instant::now();
                    let chosen = match i {
                        0 => native.compare(&q),
                        1 => child.compare(&q).unwrap(),
                        _ => previous.as_ref().unwrap().compare(&q).unwrap(),
                    };
                    let elapsed = started.elapsed();
                    if chosen.is_some() {
                        times.push(elapsed);
                    }
                    chosen.map(|j| close[j])
                });
                total.push(start.elapsed());
                if round == 0 && i == 0 {
                    baseline.push(at);
                } else {
                    assert_eq!(baseline[n], at, "{size} {}", case.keys);
                }
                correct += usize::from(candidates[at.unwrap_or(0)].text() == case.expected);
            }
            assert!(engines[1].blood_active());
            if round == 0 && i == 1 {
                println!(
                    "verified {size} {correct}/{} exact, {} scored",
                    cases.len(),
                    times.len()
                );
            }
            report(round, i, size, times);
            report(round, i, &format!("{size}-total"), total);
        }
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let dir = args
        .next()
        .expect("compare_blood <package/aun/version> [rounds] [cases.jsonl]");
    let folder = Path::new(&dir);
    let rounds = args.next().map_or(6, |v| v.parse().unwrap());
    let path = args.next().unwrap_or_else(|| "eval/public.jsonl".into());
    let cases: Vec<Case> = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert!(!cases.is_empty() && cases.iter().all(|c| c.keys.is_ascii()));
    let rust = open(folder);
    let blood = open(folder).with_blood(folder);
    let engines = [&rust, &blood];
    verify(&cases, engines);
    println!("round\tengine\tstage\tn\tp50_us\tp95_us\tmax_us\tover_150ms");
    measure_keys(&cases, engines, rounds);
    let models = [("xsmall", "model.gguf"), ("small", "model-small.gguf")];
    let found = models.map(|(name, file)| {
        let exists = folder.join(file).exists();
        if exists {
            measure_model(&cases, engines, rounds, folder, name, file);
        } else {
            println!("skipped {name}: {file} がない");
        }
        exists
    });
    assert!(found.contains(&true), "モデルがない");
    learn(engines);
    symbols_alone(engines);
    empty_brackets(engines);
    complete(engines);
    choose_last(engines);
}
