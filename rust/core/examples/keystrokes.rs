//! 打鍵ごとの状態を書き出し、2つの版で比べる。ふだんは`scripts/keystrokes.sh`から使う。
//!
//! 変更前の版でもビルドして使うので、このファイルだけで完結させ、`aun`の公開APIだけを使う。

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use aun::Key::*;
use aun::{Comparison, Composer, Conversion, Converter, Dictionary, Form, Key, Meanings};
use rayon::prelude::*;
use serde_json::{Value, json};

type Error = Box<dyn std::error::Error + Send + Sync>;

const USAGE: &str = "使い方:
  keystrokes record <data> <文例.jsonl> <出力.jsonl>
  keystrokes diff <変更前.jsonl> <変更後.jsonl>   差がなければ0、あれば1、比べられなければ2で終わる";

/// 文例にない、記号、数字、名前、綴りの途中など。`|`で区切る。
const KEYS: &str = "->|--|x->y|a=>b|[a]wo(b)|(a|{x}|<b>|\"a\"|hai!|ok?|?|!|()|kouen()|[]|made()|a-b|k|ka|kka|nn|xtu|migi|kigou|\
    henkougo|kouen|12|3gatsu12nichi|made|GitHub|githubni|Visual Studio wotukau|kafka-redis|\
    sa-ba-kafka|git commit --amend suru|main.pywohiraku.|src/tanaka/main.rs|tanaka@example.com|\
    @tanaka desu|dhisuku|vu|ltu|a\\b|*a*|Cargo.toml";
const CONTEXTS: [&str; 5] = ["", "東京で", "abc", "a\n", "("];
/// 打ち終えた後の操作。
const ENDINGS: &[&[Key]] = &[
    &[Space, Space, Enter],
    &[Left, ShiftLeft, Space, Enter],
    &[Left, Left, ShiftRight, Space, Down, Escape, Enter],
    &[KATAKANA, Enter],
    &[LETTERS, LETTERS, WIDE, HIRAGANA, Enter],
    &[Space, HALF, Other],
    &[Backspace; 12],
];
const HIRAGANA: Key = Key::To(Form::Hiragana);
const KATAKANA: Key = Key::To(Form::Katakana);
const HALF: Key = Key::To(Form::HalfKatakana);
const WIDE: Key = Key::To(Form::WideLetters);
const LETTERS: Key = Key::To(Form::Letters);
/// 乱数で選ぶ操作。
const EDITS: [Key; 20] = [
    Space,
    ShiftSpace,
    Enter,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    ShiftLeft,
    ShiftRight,
    HIRAGANA,
    KATAKANA,
    HALF,
    WIDE,
    LETTERS,
    Other,
    Char('1'),
    Char('2'),
];
/// 何度も直して覚えさせる語と、その前に打つ綴り。
const LEARNED_WORDS: [&str; 4] = ["kouen", "kikai", "hashi", "seikaku"];
const BEFORE_LEARNED_WORD: [&str; 6] = [
    "ookii",
    "chiisai",
    "atarashii",
    "furui",
    "internationalizationnado",
    "ekino",
];
const RANDOM_SESSIONS: u64 = 1500;
/// 同じ変換器を使い続ける数。スレッドの数が違っても、同じ結果になるように決めておく。
const SESSIONS_PER_CONVERTER: usize = 50;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["record", data, cases, output] => {
            record(Path::new(data), Path::new(cases), Path::new(output)).map(|()| true)
        }
        ["diff", before, after] => read_lines(before).and_then(|before| {
            let report = compare(before, read_lines(after)?)?;
            print!("{}", report.text);
            Ok(report.is_same)
        }),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

#[derive(Clone, Copy)]
enum Operation {
    /// 数は、モデルの代わりに答えにする候補の番号。その番号の候補がなければ、答えなしにする。
    Press(Key, Option<usize>),
    Terminate,
    Forget,
}

/// 何も覚えていない状態から始める、1つの入力欄での操作。
struct Session {
    context: Option<String>,
    operations: Vec<Operation>,
    /// この番号の操作から、状態を書き出す。
    recorded_from: usize,
}

fn key(typed: char) -> Key {
    match typed {
        ' ' => Key::Space,
        _ => Key::Char(typed),
    }
}

/// 同じ種からは、いつも同じ列になる。
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) % limit as u64) as usize
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

fn sessions(cases: &str) -> Result<Vec<Session>, Error> {
    let mut inputs = Vec::new();
    for line in cases.lines() {
        let case: Value = serde_json::from_str(line)?;
        let text = |name: &str| case[name].as_str().map(str::to_owned);
        inputs.push((text("context"), text("keys").ok_or("文例にkeysがない")?));
    }
    for keys in KEYS.split('|') {
        let contexts = CONTEXTS.iter().map(|&context| Some(context.to_owned()));
        inputs.extend(contexts.map(|context| (context, keys.to_owned())));
    }
    // 直前の文章を覚える長さや、モデルに渡す長さの境目を超える。
    inputs.push((Some("長い文章。".repeat(50)), "kouen".to_owned()));
    let mut sessions = Vec::new();
    for (context, keys) in &inputs {
        let mut add = |answer, ending: &[Key], recorded_from| {
            sessions.push(Session {
                context: context.clone(),
                operations: presses(keys, answer, ending).collect(),
                recorded_from,
            });
        };
        add(None, &[Enter], 0);
        add(Some(1), &[Enter], 0);
        for ending in ENDINGS {
            add(None, ending, keys.len());
        }
    }
    // 確定しないまま打てる長さの境目を超える。
    sessions.push(Session {
        context: None,
        operations: presses(&"1".repeat(310), None, &[Enter]).collect(),
        recorded_from: 290,
    });
    sessions.extend(LEARNED_WORDS.map(learning_session));
    sessions.extend((0..RANDOM_SESSIONS).map(|seed| random_session(seed, &inputs)));
    Ok(sessions)
}

fn presses(keys: &str, answer: Option<usize>, ending: &[Key]) -> impl Iterator<Item = Operation> {
    let typed = (keys.chars()).map(move |typed| Operation::Press(key(typed), answer));
    typed.chain(ending.iter().map(|&key| Operation::Press(key, None)))
}

/// 違う語の後ろで同じ直し方を繰り返し、そのあと別の候補に直す。最後は、両方の場所に当てはまる。
fn learning_session(word: &str) -> Session {
    let mut operations = Vec::new();
    for before in BEFORE_LEARNED_WORD {
        let ending = [Left, KATAKANA, Enter];
        operations.extend(presses(&format!("{before}{word}"), None, &ending));
    }
    let ending = [Left, Left, HIRAGANA, Enter];
    operations.extend(presses(&format!("{word}noeki"), None, &ending));
    for keys in [format!("ekino{word}noeki"), word.to_owned()] {
        operations.extend(presses(&keys, None, &[Enter]));
    }
    Session {
        context: None,
        operations,
        recorded_from: 0,
    }
}

/// 同じ綴りを3回打ち、途中で直す。2回目からは、覚えたことが効く。
fn random_session(seed: u64, inputs: &[(Option<String>, String)]) -> Session {
    let mut random = Random(seed);
    let (context, _) = &inputs[random.below(inputs.len())];
    let (_, keys) = &inputs[random.below(inputs.len())];
    let from = random.below(keys.len());
    let typed: Vec<char> = (keys.chars().skip(from))
        .take(1 + random.below(14))
        .collect();
    let mut operations = Vec::new();
    for _ in 0..3 {
        for &typed in &typed {
            let answer = [None, Some(0), Some(1), Some(2)][random.below(4)];
            operations.push(Operation::Press(key(typed), answer));
            if random.below(12) == 0 {
                operations.push(Operation::Press(random.pick(&EDITS), None));
            }
        }
        for _ in 0..random.below(7) {
            operations.push(Operation::Press(random.pick(&EDITS), None));
        }
        match random.below(12) {
            0 => operations.push(Operation::Terminate),
            1 => operations.push(Operation::Forget),
            _ => {}
        }
        operations.push(Operation::Press(Key::Enter, None));
    }
    Session {
        context: context.clone().filter(|_| random.below(4) > 0),
        operations,
        recorded_from: 0,
    }
}

fn record(data: &Path, cases: &Path, output: &Path) -> Result<(), Error> {
    let dictionary: Arc<[u8]> = read(&data.join("aun.dict"))?.into();
    let meanings = String::from_utf8(read(&data.join("meanings.tsv"))?)?;
    let sessions = sessions(&String::from_utf8(read(cases)?)?)?;
    let converter = || -> Result<Converter, Error> {
        let converter = Converter::new(Dictionary::open(dictionary.clone())?);
        Ok(converter.with_meanings(Meanings::open(meanings.clone())))
    };
    fs::write(output, lines(&sessions, converter)?)?;
    Ok(())
}

fn read(path: &Path) -> Result<Vec<u8>, Error> {
    fs::read(path).map_err(|error| format!("{}を読めない: {error}", path.display()).into())
}

fn lines(
    sessions: &[Session],
    converter: impl Fn() -> Result<Converter, Error> + Sync,
) -> Result<String, Error> {
    let run_all = |sessions: &[Session]| {
        let converter = converter()?;
        let lines = sessions.iter().map(|session| run(&converter, session));
        Ok(lines.map(|line| format!("{line}\n")).collect::<String>())
    };
    sessions
        .par_chunks(SESSIONS_PER_CONVERTER)
        .map(run_all)
        .collect()
}

fn run(converter: &Converter, session: &Session) -> Value {
    converter.set_learned(Default::default());
    let mut composer = Composer::default();
    let context = || session.context.clone();
    let mut states = Vec::new();
    for (at, &operation) in session.operations.iter().enumerate() {
        let operate = || match operation {
            Operation::Press(key, _) if at < session.recorded_from => {
                composer.press(converter, context, key);
                Value::Null
            }
            _ => operate(converter, &mut composer, context, operation),
        };
        let state = panic::catch_unwind(AssertUnwindSafe(operate));
        let is_broken = state.is_err();
        states.push(state.unwrap_or_else(|_| json!({ "パニック": true })));
        if is_broken {
            break;
        }
    }
    let operations = session.operations.iter().map(|operation| match operation {
        Operation::Press(Key::Char(key), None) => key.to_string(),
        Operation::Press(Key::Char(key), Some(answer)) => format!("{key}（答え{answer}）"),
        Operation::Press(key, None) => format!("{key:?}"),
        Operation::Press(key, Some(answer)) => format!("{key:?}（答え{answer}）"),
        Operation::Terminate => "アプリによる打ち切り".to_owned(),
        Operation::Forget => "確定文を忘れる".to_owned(),
    });
    json!({
        "直前の文章": session.context,
        "操作": operations.collect::<Vec<_>>(),
        "状態": states,
    })
}

fn operate(
    converter: &Converter,
    composer: &mut Composer,
    context: impl FnOnce() -> Option<String>,
    operation: Operation,
) -> Value {
    let mut state = json!({});
    match operation {
        Operation::Press(key, answer) => state = press(converter, composer, context, key, answer),
        Operation::Terminate => composer.terminated(),
        Operation::Forget => composer.forget(),
    }
    let view = composer.view();
    let phrases = view.phrases.iter();
    state["表示"] = phrases
        .map(|phrase| json!([phrase.text, phrase.focused]))
        .collect();
    state["打鍵"] = json!(view.keys);
    if let Some(list) = view.candidates {
        state["候補の一覧"] = json!([list.keys, list.selected, list.texts]);
        state["候補の意味"] = json!(list.meaning);
    }
    if !view.completions.is_empty() {
        state["英単語の候補"] = json!(view.completions);
    }
    state
}

fn press(
    converter: &Converter,
    composer: &mut Composer,
    context: impl FnOnce() -> Option<String>,
    key: Key,
    answer: Option<usize>,
) -> Value {
    let uses = [composer.accepts(key), composer.waits_for_answer(key)];
    let response = composer.press(converter, context, key);
    let mut state = json!({
        "キーの扱い": [uses[0], uses[1], response.pass_key],
        "確定": response.commit,
        "学習": response.lessons,
    });
    converter.learn(response.lessons);
    let Some(question) = composer.question() else {
        return state;
    };
    let candidates = question.candidates(converter);
    let segments = |conversion: &Conversion| -> Value {
        let segments = conversion.segments.iter();
        segments
            .map(|word| json!([word.keys, word.reading, word.surface, word.kind]))
            .collect()
    };
    state["変換の文脈"] = json!(question.context);
    state["変換の候補"] = candidates.iter().map(segments).collect();
    state["コスト"] = candidates.iter().map(|candidate| candidate.cost).collect();
    state["モデルへの候補"] = json!(Comparison::new(&question.context, &candidates));
    if let Some(answer) = answer {
        let is_changed = composer.answer(converter, &question, candidates.get(answer));
        state["答えで変わる"] = json!(is_changed);
    }
    state
}

fn read_lines(path: &str) -> Result<impl Iterator<Item = Result<String, Error>>, Error> {
    let file = File::open(path).map_err(|error| format!("{path}を読めない: {error}"))?;
    Ok(BufReader::new(file).lines().map(|line| Ok(line?)))
}

struct Report {
    text: String,
    is_same: bool,
}

/// 状態の項目ごとに、差のあった操作の列の数と、最初の例。
struct Difference {
    name: String,
    count: usize,
    example: String,
}

fn compare(
    mut before: impl Iterator<Item = Result<String, Error>>,
    mut after: impl Iterator<Item = Result<String, Error>>,
) -> Result<Report, Error> {
    let mut differences: Vec<Difference> = Vec::new();
    let (mut total, mut changed) = (0, 0);
    loop {
        let (old, new) = match (before.next().transpose()?, after.next().transpose()?) {
            (None, None) => break,
            (Some(old), Some(new)) => (old, new),
            _ => return Err("操作の列の数が違うので、比べられない".into()),
        };
        total += 1;
        if old == new {
            continue;
        }
        changed += 1;
        let (old, new): (Value, Value) = (serde_json::from_str(&old)?, serde_json::from_str(&new)?);
        if ["直前の文章", "操作"]
            .iter()
            .any(|&name| old[name] != new[name])
        {
            return Err(format!("{total}行目の操作が違うので、比べられない").into());
        }
        for (name, step) in changed_items(&old, &new) {
            match differences.iter_mut().find(|known| known.name == name) {
                Some(known) => known.count += 1,
                None => differences.push(Difference {
                    example: example(&old, &new, &name, step),
                    name,
                    count: 1,
                }),
            }
        }
    }
    if total == 0 {
        return Err("記録が空なので、比べられない".into());
    }
    let mut text =
        format!("打鍵ごとの出力: {total}通りの操作のうち、{changed}通りに差があります。\n");
    if !differences.is_empty() {
        text += "\n| 項目 | 差のある操作 |\n| --- | --- |\n";
        for Difference { name, count, .. } in &differences {
            text += &format!("| {name} | {count} |\n");
        }
        for Difference { name, example, .. } in &differences {
            text += &format!("\n「{name}」が最初に変わった例\n\n```text\n{example}```\n");
        }
    }
    Ok(Report {
        text,
        is_same: changed == 0,
    })
}

/// 差のある項目と、それが最初に変わった操作の番号。
fn changed_items(old: &Value, new: &Value) -> Vec<(String, usize)> {
    let mut found: Vec<(String, usize)> = Vec::new();
    let states = |line: &Value| line["状態"].as_array().cloned().unwrap_or_default();
    for (step, (old, new)) in states(old).iter().zip(&states(new)).enumerate() {
        let names = [old, new].into_iter().filter_map(Value::as_object);
        for name in names.flat_map(|state| state.keys()) {
            if old.get(name) != new.get(name) && !found.iter().any(|(known, _)| known == name) {
                found.push((name.clone(), step));
            }
        }
    }
    found
}

fn example(old: &Value, new: &Value, name: &str, step: usize) -> String {
    let operations = old["操作"].as_array().into_iter().flatten();
    let operations = operations.take(step + 1).filter_map(Value::as_str);
    let (place, old_part, new_part) = first_difference(
        old["状態"][step].get(name),
        new["状態"][step].get(name),
        String::new(),
    );
    let shown = |part: Option<&Value>| part.map_or("なし".to_owned(), Value::to_string);
    format!(
        "直前の文章: {}\n操作: {}\n場所: {name}{place}\n変更前: {}\n変更後: {}\n",
        old["直前の文章"],
        operations.collect::<Vec<_>>().join(" "),
        shown(old_part),
        shown(new_part),
    )
}

/// 並びの中では、最初に違うところまでたどる。
fn first_difference<'a>(
    old: Option<&'a Value>,
    new: Option<&'a Value>,
    place: String,
) -> (String, Option<&'a Value>, Option<&'a Value>) {
    let (Some(Value::Array(olds)), Some(Value::Array(news))) = (old, new) else {
        return (place, old, new);
    };
    let at = (0..olds.len().max(news.len())).find(|&at| olds.get(at) != news.get(at));
    at.map_or((place.clone(), old, new), |at| {
        first_difference(olds.get(at), news.get(at), format!("{place}[{at}]"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aun::{MeaningEntry, Sources};

    const CASES: &str = r#"{"context":"","keys":"gith"}
{"context":"","keys":"kouende kouen"}"#;
    const WORDS: &str = "こうえん 1 1 3000 公園\nこうえん 1 1 3200 講演\nで 1 1 0 で";
    const MEANING: &str = "大勢の前で話すこと。";

    fn recorded(words: &str, symbols: &str, meaning: &str) -> String {
        let words = words.replace(' ', "\t");
        let sources = Sources {
            words: &words,
            connections: "0",
            english: &[(10, "git\ngithub".to_owned())],
            names: "",
            pairs: "",
            triples: "",
            symbols,
        };
        let bytes: Arc<[u8]> = Dictionary::build(sources, &b"0 1\n"[..]).unwrap().into();
        let converter = || {
            let entry = MeaningEntry {
                surface: "講演".to_owned(),
                reading: "こうえん".to_owned(),
                is_inflected: false,
                senses: vec![meaning.to_owned()],
            };
            let meanings = Meanings::open(Meanings::build(&[], [entry]));
            Ok(Converter::new(Dictionary::open(bytes.clone())?).with_meanings(meanings))
        };
        lines(&sessions(CASES).unwrap()[..400], converter).unwrap()
    }

    fn report(before: &str, after: &str) -> Result<Report, Error> {
        let lines = |text: &str| -> Vec<_> { text.lines().map(|l| Ok(l.to_owned())).collect() };
        compare(lines(before).into_iter(), lines(after).into_iter())
    }

    #[test]
    fn the_same_version_records_the_same_states() {
        let report = report(&recorded(WORDS, "", MEANING), &recorded(WORDS, "", MEANING));
        assert!(report.unwrap().is_same);
    }

    #[test]
    fn a_small_change_in_any_source_is_found_with_the_input_that_shows_it() {
        let before = recorded(WORDS, "", MEANING);
        for (after, item) in [
            (
                recorded(&WORDS.replace("3200", "3201"), "", MEANING),
                "コスト",
            ),
            (
                recorded(&WORDS.replace("3200", "2900"), "", MEANING),
                "表示",
            ),
            (recorded(WORDS, "記号\t◎\tこうえん", MEANING), "候補の一覧"),
            (recorded(WORDS, "", "別の意味。"), "候補の意味"),
        ] {
            let report = report(&before, &after).unwrap();
            assert!(!report.is_same);
            let text = report.text;
            assert!(
                text.contains(&format!("「{item}」が最初に変わった例")),
                "{text}"
            );
        }
    }

    #[test]
    fn a_change_in_every_recorded_item_is_found() {
        let before = recorded(WORDS, "記号\t◎\tこうえん", MEANING);
        let mut names = std::collections::BTreeSet::new();
        for line in before.lines() {
            let line: Value = serde_json::from_str(line).unwrap();
            for state in line["状態"].as_array().unwrap() {
                names.extend(
                    state
                        .as_object()
                        .into_iter()
                        .flat_map(|s| s.keys().cloned()),
                );
            }
        }
        assert_eq!(names.len(), 13, "{names:?}");
        for name in names {
            let broken = before.lines().map(|line| {
                let mut line: Value = serde_json::from_str(line).unwrap();
                let states = line["状態"].as_array_mut().unwrap();
                if let Some(state) = states.iter_mut().find_map(|state| state.get_mut(&name)) {
                    *state = json!("違う値");
                }
                format!("{line}\n")
            });
            let text = report(&before, &broken.collect::<String>()).unwrap().text;
            assert!(
                text.contains(&format!("「{name}」が最初に変わった例")),
                "{text}"
            );
        }
    }

    #[test]
    fn records_of_other_operations_are_not_compared() {
        let before = recorded(WORDS, "", MEANING);
        let (_, without_first) = before.split_once('\n').unwrap();
        let (without_last, _) = before.trim_end().rsplit_once('\n').unwrap();
        assert!(report(&before, without_first).is_err());
        assert!(report(&before, without_last).is_err());
        assert!(report("", "").is_err());
    }
}
