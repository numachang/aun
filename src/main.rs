use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use aun::{Connections, Converter, English, Japanese, WordSequences};
use serde::Deserialize;

const USAGE: &str = "使い方:
  aun convert <打鍵>...    変換して、結果と区切りを表示する
  aun eval [--summary] <文例.jsonl>
                           文例を変換して、正解率と時間を表示する
                           --summaryを付けると、間違えた文を表示しない

辞書は、カレントディレクトリのdata/から読む。先にscripts/fetch-data.shで取得する。";

const SCOWL_LISTS: &[&str] = &[
    "english-words",
    "american-words",
    "english-upper",
    "english-abbreviations",
    "english-proper-names",
];

const MAX_SCOWL_LEVEL: u8 = 60;

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    keys: String,
    context: String,
    expected: String,
    tags: Vec<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["convert", ref keys @ ..] if !keys.is_empty() => convert(keys),
        ["eval", "--summary", file] => eval(Path::new(file), Mistakes::Hide),
        ["eval", file] => eval(Path::new(file), Mistakes::Show),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn convert(inputs: &[&str]) -> Result<(), Error> {
    let converter = load(Path::new("data"))?;
    for keys in inputs {
        let conversion = converter.convert(keys)?;
        println!("{}", conversion.text());
        for segment in &conversion.segments {
            println!(
                "  {:?}\t{}\t{}",
                segment.kind, segment.keys, segment.surface
            );
        }
    }
    Ok(())
}

#[derive(PartialEq)]
enum Mistakes {
    Show,
    Hide,
}

fn eval(file: &Path, mistakes: Mistakes) -> Result<(), Error> {
    let cases = read(file)?
        .lines()
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str(line)
                .map_err(|error| format!("{}:{}: {error}", file.display(), index + 1).into())
        })
        .collect::<Result<Vec<Case>, Error>>()?;

    let started = Instant::now();
    let converter = load(Path::new("data"))?;
    println!("辞書の読み込み: {}", millis(&started.elapsed()));

    let mut scores: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut times = Vec::new();
    for case in &cases {
        let started = Instant::now();
        let actual = converter.convert(&case.keys)?.text();
        times.push(started.elapsed());

        let correct = actual == case.expected;
        if !correct && mistakes == Mistakes::Show {
            println!(
                "× {}{}\n  正解 {}",
                bracket(&case.context),
                actual,
                case.expected
            );
        }
        for tag in case.tags.iter().map(String::as_str).chain(["全体"]) {
            let (hits, total) = scores.entry(tag).or_default();
            *hits += usize::from(correct);
            *total += 1;
        }
    }
    for (tag, (hits, total)) in scores {
        println!("{tag}: {hits}/{total}");
    }
    times.sort();
    if let (Some(median), Some(max)) = (times.get(times.len() / 2), times.last()) {
        println!("1文の変換: 中央値 {}、最大 {}", millis(median), millis(max));
    }
    Ok(())
}

fn bracket(context: &str) -> String {
    if context.is_empty() {
        String::new()
    } else {
        format!("［{context}］")
    }
}

fn millis(time: &Duration) -> String {
    format!("{:.2}ms", time.as_secs_f64() * 1000.0)
}

fn load(data: &Path) -> Result<Converter, Error> {
    thread::scope(|scope| {
        let japanese = scope.spawn(|| -> Result<_, Error> {
            let mut text = String::new();
            for index in 0..10 {
                text += &read(&data.join(format!("mozc/dictionary{index:02}.txt")))?;
            }
            Ok(Japanese::parse(text)?)
        });
        let connections = scope.spawn(|| -> Result<_, Error> {
            let text = read(&data.join("mozc/connection_single_column.txt"))?;
            Ok(Connections::parse(&text)?)
        });
        let sequences = scope.spawn(|| -> Result<_, Error> {
            let pairs = read(&data.join("nwc/2gm-0000"))?;
            let triples = read(&data.join("nwc/3gm-0000"))?;
            Ok(WordSequences::parse(&pairs, &triples)?)
        });
        let english = load_english(&data.join("scowl/final"));
        let join = "辞書を読むスレッドが異常終了した";
        Ok(Converter::new(
            japanese.join().expect(join)?,
            connections.join().expect(join)?,
            english?,
            sequences.join().expect(join)?,
        ))
    })
}

/// `english-words.10`のような、`一覧.段階`の名前のファイルを読む。
fn load_english(directory: &Path) -> Result<English, Error> {
    let mut english = English::default();
    for file in fs::read_dir(directory).map_err(|error| missing(directory, &error))? {
        let file = file?.path();
        let name = file.file_name().and_then(|name| name.to_str());
        let Some((list, level)) = name.and_then(|name| name.rsplit_once('.')) else {
            continue;
        };
        let level = level.parse()?;
        if SCOWL_LISTS.contains(&list) && level <= MAX_SCOWL_LEVEL {
            // SCOWLはLatin-1なので、ASCIIに収まらない単語は文字化けするが、打鍵とは一致しない。
            let words = fs::read(&file).map_err(|error| missing(&file, &error))?;
            english.add(level, &String::from_utf8_lossy(&words));
        }
    }
    Ok(english)
}

fn read(file: &Path) -> Result<String, Error> {
    fs::read_to_string(file).map_err(|error| missing(file, &error))
}

fn missing(file: &Path, error: &std::io::Error) -> Error {
    format!("{}を読めない: {error}", file.display()).into()
}
