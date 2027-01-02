mod extra_words;
mod meaning_sources;

use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use std::{env, fs, process};

use aun::{
    Comparison, Composer, Conversion, Converter, Dictionary, Key, Meanings, Rescorer, Sources,
};
use memmap2::Mmap;
use serde::Deserialize;

const USAGE: &str = "使い方:
  aun convert [--context <直前の文章>] [--model <モデル>] <打鍵>...
                           変換して、結果と区切りを表示する
  aun prepare              取得したデータから、変換で使う辞書を作る
  aun eval [--summary] [--model <モデル>] [--answers <出力.jsonl>] <文例.jsonl>
                           文例を変換して、正解率と時間を表示する
                           --summaryを付けると、間違えた文を表示しない
                           --answersを付けると、文例の順に変換結果を1行ずつ書く
  aun bench [--model <モデル>] <文例.jsonl>
                           文例を1打鍵ずつ打ち、キーを押してから表示が決まるまでの時間を、
                           タブ区切りで表示する（項目、中央値、95%、最大。単位はマイクロ秒）

--modelにzenz-v3のGGUFファイルを指定すると、コストが僅差の候補をモデルで選び直す。

辞書は、カレントディレクトリのdata/から読む。先にscripts/fetch-data.shで取得し、
aun prepareを1回実行する。";

const SCOWL_LISTS: &[&str] = &[
    "english-words",
    "american-words",
    "english-upper",
    "english-abbreviations",
    "english-proper-names",
];

const MAX_SCOWL_LEVEL: u8 = 60;

const TECHNICAL_WORDS: &str = include_str!("technical-words.txt");

const BENCH_ROUNDS: usize = 3;

const VECTOR_TEXT: &str = "chive/chive-1.3-mc90.txt";
// Mozcの`id.def`の番号。
const NOUN: u16 = 1851;
const PROPER_NOUN: u16 = 1920;
const DICTIONARY_FILE: &str = "aun.dict";
const MEANINGS_FILE: &str = "meanings.tsv";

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
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Options<'a> {
    context: Option<&'a str>,
    model: Option<&'a str>,
    summary: bool,
    answers: Option<&'a str>,
}

fn options<'a, 'b>(mut args: &'b [&'a str]) -> (Options<'a>, &'b [&'a str]) {
    let mut options = Options::default();
    loop {
        match *args {
            ["--context", context, ..] if options.context.is_none() => {
                options.context = Some(context);
                args = &args[2..];
            }
            ["--model", model, ..] if options.model.is_none() => {
                options.model = Some(model);
                args = &args[2..];
            }
            ["--answers", answers, ..] if options.answers.is_none() => {
                options.answers = Some(answers);
                args = &args[2..];
            }
            ["--summary", ..] if !options.summary => {
                options.summary = true;
                args = &args[1..];
            }
            _ => return (options, args),
        }
    }
}

fn run(args: &[&str]) -> Result<(), Error> {
    let [command, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let (options, rest) = options(rest);
    let is_option =
        |arg: &&str| matches!(*arg, "--context" | "--model" | "--summary" | "--answers");
    if rest.first().is_some_and(is_option) {
        return Err(USAGE.into());
    }
    match (*command, options, rest) {
        (
            "convert",
            Options {
                context,
                model,
                summary: false,
                answers: None,
            },
            keys @ [_, ..],
        ) => convert(context.unwrap_or_default(), model.map(Path::new), keys),
        (
            "eval",
            Options {
                context: None,
                model,
                summary,
                answers,
            },
            [file],
        ) => {
            let mistakes = if summary {
                Mistakes::Hide
            } else {
                Mistakes::Show
            };
            eval(
                Path::new(file),
                model.map(Path::new),
                mistakes,
                answers.map(Path::new),
            )
        }
        (
            "bench",
            Options {
                context: None,
                model,
                summary: false,
                answers: None,
            },
            [file],
        ) => bench(Path::new(file), model.map(Path::new)),
        (
            "prepare",
            Options {
                context: None,
                model: None,
                summary: false,
                answers: None,
            },
            [],
        ) => prepare(Path::new("data")),
        _ => Err(USAGE.into()),
    }
}

fn convert(context: &str, model: Option<&Path>, inputs: &[&str]) -> Result<(), Error> {
    let rescorer = model.map(load_model).transpose()?;
    let converter = load(Path::new("data"))?;
    for keys in inputs {
        let conversion = match &rescorer {
            None => converter.convert(context, keys)?,
            Some(rescorer) => {
                let mut candidates = converter.candidates(context, keys)?;
                let chosen = rescorer.choose(context, &candidates).unwrap_or(0);
                candidates.swap_remove(chosen)
            }
        };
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

#[derive(Default)]
struct ModelTimes {
    candidates: Vec<Duration>,
    scoring: Vec<Duration>,
}

fn eval(
    file: &Path,
    model: Option<&Path>,
    mistakes: Mistakes,
    answers: Option<&Path>,
) -> Result<(), Error> {
    let cases = read_cases(file)?;
    let started = Instant::now();
    let converter = load(Path::new("data"))?;
    println!("辞書の読み込み: {}", millis(&started.elapsed()));
    let started = Instant::now();
    let rescorer = model.map(load_model).transpose()?;
    if rescorer.is_some() {
        println!("モデルの読み込み: {}", millis(&started.elapsed()));
    }

    let mut scores: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut times = Vec::new();
    let mut model_times = ModelTimes::default();
    let mut answer_lines = String::new();
    for case in &cases {
        let started = Instant::now();
        let conversion = match &rescorer {
            None => converter.convert(&case.context, &case.keys)?,
            Some(rescorer) => rescore(&converter, rescorer, case, &mut model_times)?,
        };
        let actual = conversion.text();
        times.push(started.elapsed());
        answer_lines += &format!("{}\n", serde_json::json!({ "actual": actual }));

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
    if let Some(target) = answers {
        fs::write(target, answer_lines)
            .map_err(|error| format!("{}に書けない: {error}", target.display()))?;
    }
    for (tag, (hits, total)) in scores {
        println!("{tag}: {hits}/{total}");
    }
    if let Some([median, _, max]) = spread(times) {
        println!(
            "1文の変換: 中央値 {}、最大 {}",
            millis(&median),
            millis(&max)
        );
    }
    if rescorer.is_some() {
        println!(
            "モデルを呼んだ文: {}/{}",
            model_times.scoring.len(),
            cases.len()
        );
        print_spread("候補の生成", model_times.candidates);
        print_spread("採点", model_times.scoring);
    }
    Ok(())
}

fn read_cases(file: &Path) -> Result<Vec<Case>, Error> {
    (read(file)?.lines().enumerate())
        .map(|(index, line)| {
            serde_json::from_str(line)
                .map_err(|error| format!("{}:{}: {error}", file.display(), index + 1).into())
        })
        .collect()
}

#[derive(Default)]
struct KeyTimes {
    typing: Vec<Duration>,
    opening: Vec<Duration>,
    scoring: Vec<Duration>,
}

fn bench(file: &Path, model: Option<&Path>) -> Result<(), Error> {
    let cases = read_cases(file)?;
    let converter = load(Path::new("data"))?;
    let rescorer = model.map(load_model).transpose()?;
    // 辞書のファイルを読み込む時間が混ざらないように、1周目は捨てる。
    type_all(&converter, rescorer.as_ref(), &cases);
    // ほかの処理に割り込まれた分を除くため、同じ打鍵の一番速い回を使う。
    let mut best = type_all(&converter, rescorer.as_ref(), &cases);
    for _ in 1..BENCH_ROUNDS {
        let times = type_all(&converter, rescorer.as_ref(), &cases);
        for (best, times) in [
            (&mut best.typing, times.typing),
            (&mut best.opening, times.opening),
            (&mut best.scoring, times.scoring),
        ] {
            for (best, time) in best.iter_mut().zip(times) {
                *best = time.min(*best);
            }
        }
    }
    for (name, times) in [
        ("1打鍵", best.typing),
        ("候補を開く", best.opening),
        ("モデルの採点", best.scoring),
    ] {
        if let Some(spread) = spread(times) {
            let [median, most, max] = spread.map(|time| time.as_micros());
            println!("{name}\t{median}\t{most}\t{max}");
        }
    }
    Ok(())
}

fn type_all(converter: &Converter, rescorer: Option<&Rescorer>, cases: &[Case]) -> KeyTimes {
    let mut times = KeyTimes::default();
    for case in cases {
        let mut composer = Composer::default();
        let mut press = |key| {
            let context = || Some(case.context.clone());
            let started = Instant::now();
            composer.press(converter, context, key);
            started.elapsed()
        };
        for key in case.keys.chars() {
            let key = if key == ' ' {
                Key::Space
            } else {
                Key::Char(key)
            };
            times.typing.push(press(key));
        }
        times.opening.push(press(Key::Down));
        if let Some(rescorer) = rescorer
            && let Ok(candidates) = converter.candidates(&case.context, &case.keys)
            && let Some((comparison, _)) = Comparison::new(&case.context, &candidates)
        {
            let started = Instant::now();
            rescorer.compare(&comparison);
            times.scoring.push(started.elapsed());
        }
    }
    times
}

fn rescore(
    converter: &Converter,
    rescorer: &Rescorer,
    case: &Case,
    times: &mut ModelTimes,
) -> Result<Conversion, Error> {
    let started = Instant::now();
    let mut candidates = converter.candidates(&case.context, &case.keys)?;
    times.candidates.push(started.elapsed());
    let started = Instant::now();
    let chosen = rescorer.choose(&case.context, &candidates);
    if chosen.is_some() {
        times.scoring.push(started.elapsed());
    }
    Ok(candidates.swap_remove(chosen.unwrap_or(0)))
}

/// 中央値、95%、最大。`times`が空なら`None`。
fn spread(mut times: Vec<Duration>) -> Option<[Duration; 3]> {
    times.sort();
    let max = *times.last()?;
    Some([times[times.len() / 2], times[times.len() * 95 / 100], max])
}

fn print_spread(label: &str, times: Vec<Duration>) {
    if let Some(spread) = spread(times) {
        let [median, most, max] = spread.map(|time| millis(&time));
        println!("{label}: 中央値 {median}、95% {most}、最大 {max}");
    }
}

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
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

fn prepare(data: &Path) -> Result<(), Error> {
    let mut words = String::new();
    for index in 0..10 {
        words += &read(&data.join(format!("mozc/dictionary{index:02}.txt")))?;
    }
    let names = read(&data.join("names/personal-names.txt"))?;
    let sudachi = read(&data.join("names/sudachidict.txt"))?;
    let extra = extra_words::missing_from(
        &words,
        &[
            extra_words::List {
                text: &names,
                assigned_part_of_speech: PROPER_NOUN,
                cost_penalty: 0,
                min_reading_chars: 3,
            },
            extra_words::List {
                text: &sudachi,
                assigned_part_of_speech: NOUN,
                cost_penalty: 1000,
                min_reading_chars: 4,
            },
        ],
    );
    let all_words = format!("{words}{extra}");
    let connections = read(&data.join("mozc/connection_single_column.txt"))?;
    let english = read_english(&data.join("scowl/final"))?;
    let pairs = read(&data.join("nwc/2gm"))?;
    let triples = read(&data.join("nwc/3gm"))?;
    let symbols = read(&data.join("mozc/symbol.tsv"))?;
    let source = data.join(VECTOR_TEXT);
    let vectors =
        BufReader::new(fs::File::open(&source).map_err(|error| missing(&source, &error))?);

    let sources = Sources {
        words: &all_words,
        connections: &connections,
        english: &english,
        names: TECHNICAL_WORDS,
        pairs: &pairs,
        triples: &triples,
        symbols: &symbols,
    };
    let bytes = Dictionary::build(sources, vectors)?;
    let target = data.join(DICTIONARY_FILE);
    replace(&target, &bytes)?;
    println!("{}を書いた（{}バイト）", target.display(), bytes.len());
    prepare_meanings(data, &words, &all_words)
}

/// `all_words`は、`words`にほかの辞書の語を足したもの。
fn prepare_meanings(data: &Path, words: &str, all_words: &str) -> Result<(), Error> {
    let usage = read(&data.join("usage/usage_dict.txt"))?;
    let source = data.join("wiktionary/ja.jsonl");
    let articles =
        BufReader::new(fs::File::open(&source).map_err(|error| missing(&source, &error))?);
    let readings = meaning_sources::readings(words);
    let wiktionary = meaning_sources::from_wiktionary(articles, &readings)?;
    // 使い分けのために書かれた説明を優先する。
    let meanings = meaning_sources::from_usage(&usage).chain(wiktionary);
    let known = meaning_sources::pairs(all_words);
    let source = data.join("jmdict/jmdict-eng-3.6.2.json");
    let jmdict = BufReader::new(fs::File::open(&source).map_err(|error| missing(&source, &error))?);
    let translations = meaning_sources::from_jmdict(jmdict, &known)?;
    let emoji = meaning_sources::from_emoji(&read(&data.join("mozc/emoji_data.tsv"))?, &known);
    let entries = meanings.chain(translations).chain(emoji);
    let license = read(&data.join("usage/LICENSE"))?;
    let credits: Vec<&str> = (meaning_sources::CREDITS.iter().copied())
        .chain(license.lines())
        .collect();
    let text = Meanings::build(&credits, entries);
    let target = data.join(MEANINGS_FILE);
    replace(&target, text.as_bytes())?;
    let words = text.lines().count() - credits.len();
    println!("{}を書いた（{words}語）", target.display());
    Ok(())
}

fn replace(target: &Path, bytes: &[u8]) -> Result<(), Error> {
    let unfinished = target.with_extension(format!("{}.tmp", process::id()));
    let written = fs::write(&unfinished, bytes)
        .map_err(|error| format!("{}に書けない: {error}", unfinished.display()))
        .and_then(|()| {
            fs::rename(&unfinished, target).map_err(|error| {
                format!(
                    "{}を置き換えられない。ほかのaunが開いていれば、終了してからやり直す: {error}",
                    target.display()
                )
            })
        });
    if written.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    Ok(written?)
}

fn load_model(file: &Path) -> Result<Rescorer, Error> {
    let bytes = fs::read(file).map_err(|error| missing(file, &error))?;
    Rescorer::parse(&bytes).map_err(|error| format!("{}: {error}", file.display()).into())
}

fn load(data: &Path) -> Result<Converter, Error> {
    let file = data.join(DICTIONARY_FILE);
    let prepare = "scripts/fetch-data.shの後に、aun prepareを実行する";
    let map = map(&file).map_err(|error| format!("{}。{prepare}", missing(&file, &error)))?;
    let dictionary =
        Dictionary::open(map).map_err(|error| format!("{}: {error}。{prepare}", file.display()))?;
    Ok(Converter::new(dictionary))
}

fn map(file: &Path) -> std::io::Result<Mmap> {
    let file = fs::File::open(file)?;
    // SAFETY: 対応付けた中身はほかから変わらないことが前提。aun prepareは別名のファイルに書いてから
    // 名前を変えて置き換え、できた辞書を書き換えない。
    unsafe { Mmap::map(&file) }
}

/// `english-words.10`のような、`一覧.段階`の名前のファイルを読む。
fn read_english(directory: &Path) -> Result<Vec<(u8, String)>, Error> {
    let mut english = Vec::new();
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
            english.push((level, String::from_utf8_lossy(&words).into_owned()));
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
