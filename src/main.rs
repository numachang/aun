use std::collections::{BTreeMap, HashSet};
use std::io::{BufReader, BufWriter};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use aun::{
    Connections, Conversion, Converter, English, Japanese, Rescorer, WordSequences, WordVectors,
};
use serde::Deserialize;

const USAGE: &str = "使い方:
  aun convert [--context <直前の文章>] [--model <モデル>] <打鍵>...
                           変換して、結果と区切りを表示する
  aun prepare              単語ベクトルを、変換で使う小さなファイルにする
  aun eval [--summary] [--model <モデル>] <文例.jsonl>
                           文例を変換して、正解率と時間を表示する
                           --summaryを付けると、間違えた文を表示しない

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

const VECTOR_TEXT: &str = "chive/chive-1.3-mc90.txt";
const VECTOR_FILE: &str = "chive/vectors.bin";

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
    let is_option = |arg: &&str| matches!(*arg, "--context" | "--model" | "--summary");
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
            },
            keys @ [_, ..],
        ) => convert(context.unwrap_or_default(), model.map(Path::new), keys),
        (
            "eval",
            Options {
                context: None,
                model,
                summary,
            },
            [file],
        ) => {
            let mistakes = if summary {
                Mistakes::Hide
            } else {
                Mistakes::Show
            };
            eval(Path::new(file), model.map(Path::new), mistakes)
        }
        (
            "prepare",
            Options {
                context: None,
                model: None,
                summary: false,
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

fn eval(file: &Path, model: Option<&Path>, mistakes: Mistakes) -> Result<(), Error> {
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
    let started = Instant::now();
    let rescorer = model.map(load_model).transpose()?;
    if rescorer.is_some() {
        println!("モデルの読み込み: {}", millis(&started.elapsed()));
    }

    let mut scores: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut times = Vec::new();
    let mut model_times = ModelTimes::default();
    for case in &cases {
        let started = Instant::now();
        let conversion = match &rescorer {
            None => converter.convert(&case.context, &case.keys)?,
            Some(rescorer) => rescore(&converter, rescorer, case, &mut model_times)?,
        };
        let actual = conversion.text();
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

fn print_spread(label: &str, mut times: Vec<Duration>) {
    times.sort();
    if let Some(max) = times.last() {
        println!(
            "{label}: 中央値 {}、95% {}、最大 {}",
            millis(&times[times.len() / 2]),
            millis(&times[times.len() * 95 / 100]),
            millis(max)
        );
    }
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
    let japanese = load_japanese(data)?;
    let english = load_english(&data.join("scowl/final"))?;
    let surfaces: HashSet<&str> = japanese.surfaces().collect();

    let source = data.join(VECTOR_TEXT);
    let text = BufReader::new(fs::File::open(&source).map_err(|error| missing(&source, &error))?);
    let target = data.join(VECTOR_FILE);
    let unfinished = target.with_extension("tmp");
    let out = BufWriter::new(fs::File::create(&unfinished)?);
    let keep = |word: &str| surfaces.contains(word) || english.contains(word);
    let count = WordVectors::compact(text, keep, out)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    fs::rename(&unfinished, &target)?;
    println!("{}に{count}語を書いた", target.display());
    Ok(())
}

fn load_japanese(data: &Path) -> Result<Japanese, Error> {
    let mut text = String::new();
    for index in 0..10 {
        text += &read(&data.join(format!("mozc/dictionary{index:02}.txt")))?;
    }
    Ok(Japanese::parse(text)?)
}

fn load_vectors(data: &Path) -> Result<WordVectors, Error> {
    let file = data.join(VECTOR_FILE);
    let prepare = "scripts/fetch-data.shの後に、aun prepareを実行する";
    let bytes =
        fs::read(&file).map_err(|error| format!("{}。{prepare}", missing(&file, &error)))?;
    WordVectors::parse(bytes)
        .map_err(|error| format!("{}: {error}。{prepare}", file.display()).into())
}

fn load_model(file: &Path) -> Result<Rescorer, Error> {
    let bytes = fs::read(file).map_err(|error| missing(file, &error))?;
    Rescorer::parse(&bytes).map_err(|error| format!("{}: {error}", file.display()).into())
}

fn load(data: &Path) -> Result<Converter, Error> {
    thread::scope(|scope| {
        let japanese = scope.spawn(|| load_japanese(data));
        let vectors = scope.spawn(|| load_vectors(data));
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
            vectors.join().expect(join)?,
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
