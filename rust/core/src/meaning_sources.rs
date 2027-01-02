//! 語の意味と、候補に加える英訳と絵文字を、配布されているデータから取り出す。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{BufRead, Read};

use aun::MeaningEntry;
use serde::Deserialize;

use crate::is_hiragana;

pub const CREDITS: &[&str] = &[
    "語の意味、英訳、絵文字。aun prepareが、次の4つから語を選び、長い意味を短くして作った。",
    "1. ウィクショナリー日本語版（https://ja.wiktionary.org/）の執筆者による記事を、kaikki.orgが取り出したデータ。",
    "   ここから作った意味は、CC BY-SA 4.0（https://creativecommons.org/licenses/by-sa/4.0/）で使える。",
    "2. Electronic Dictionary Research and Development Group（https://www.edrdg.org/）のJMdictを、",
    "   jmdict-simplified（https://github.com/scriptin/jmdict-simplified）がJSONに変えたデータ。",
    "   ここから作った英訳も、CC BY-SA 4.0で使える。",
    "3. Mozc（https://github.com/google/mozc）のemoji_data.tsv。BSD 3-Clauseで使える。",
    "4. Japanese usage dictionary（https://github.com/hiroyuki-komatsu/japanese-usage-dictionary）。使う条件は次のとおり。",
];

const MAX_SENSES: usize = 3;
const MAX_SENSE_CHARS: usize = 60;
const SKIPPED_TAGS: &[&str] = &["no-gloss", "form-of", "dated", "obsolete", "archaic"];

const MAX_TRANSLATION_CHARS: usize = 24;
const MAX_TRANSLATION_WORDS: usize = 3;
/// 英訳を候補に出しても役に立たない、付属語などの品詞。
const UNTRANSLATED_PARTS: &[&str] = &[
    "prt", "aux", "aux-v", "aux-adj", "cop", "pref", "suf", "conj", "unc", "exp",
];
const UNTRANSLATED_USES: &[&str] = &[
    "arch", "obs", "dated", "rare", "vulg", "derog", "X", "on-mim",
];
/// 今は使わない表記や読みに付く印。
const OLD_FORMS: &[&str] = &["rK", "sK", "iK", "oK", "sk", "ok", "ik"];

const MAX_EMOJI: usize = 18;
/// Windows 10でも表示できる版まで。
const LATEST_EMOJI_VERSION: f32 = 12.0;
/// 「❤️」のように、日本語の名前が決まっていない絵文字の、名前の列の値。
const UNNAMED_EMOJI: &str = "絵文字";

type Readings<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

/// `読み<Tab>表記<Tab>活用<Tab>説明`の行で、説明の中の`\n`が意味の区切り。
pub fn from_usage(text: &str) -> impl Iterator<Item = MeaningEntry> {
    text.lines().filter_map(|line| {
        let mut columns = line.split('\t');
        let (reading, surface) = (columns.next()?, columns.next()?);
        let (inflection, definition) = (columns.next()?, columns.next()?);
        let numbered = |c: char| c.is_ascii_digit() || matches!(c, '.' | ' ');
        let senses = (definition.split("\\n")).map(|sense| sense.trim_start_matches(numbered));
        Some(MeaningEntry {
            surface: surface.to_owned(),
            reading: reading.to_owned(),
            is_inflected: ["五段", "一段", "形容詞"]
                .iter()
                .any(|kind| inflection.starts_with(kind)),
            senses: shorten(senses),
        })
    })
}

pub fn readings(words: &str) -> Readings<'_> {
    let mut readings = Readings::new();
    for line in words.lines() {
        let mut columns = line.split('\t');
        if let (Some(reading), Some(surface)) = (columns.next(), columns.nth(3))
            && surface.contains(is_kanji)
        {
            readings.entry(surface).or_default().insert(reading);
        }
    }
    readings
}

/// 読みと表記の組。
pub fn pairs(words: &str) -> HashSet<(&str, &str)> {
    let pair_of = |line| {
        let mut columns = str::split(line, '\t');
        Some((columns.next()?, columns.nth(3)?))
    };
    words.lines().filter_map(pair_of).collect()
}

#[derive(Deserialize)]
struct Article {
    word: String,
    #[serde(default)]
    lang_code: String,
    #[serde(default)]
    pos: String,
    #[serde(default)]
    forms: Vec<Form>,
    #[serde(default)]
    senses: Vec<Sense>,
}

#[derive(Deserialize)]
struct Form {
    #[serde(default)]
    form: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct Sense {
    #[serde(default)]
    glosses: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
}

/// 1行に1つの記事が入った、wiktextractのJSON。
pub fn from_wiktionary(
    articles: impl BufRead,
    readings: &Readings<'_>,
) -> std::io::Result<Vec<MeaningEntry>> {
    let mut found: Vec<MeaningEntry> = Vec::new();
    let mut known: BTreeMap<(String, String), usize> = BTreeMap::new();
    for line in articles.lines() {
        let Ok(article) = serde_json::from_str::<Article>(&line?) else {
            continue;
        };
        if article.lang_code != "ja" || matches!(&*article.pos, "character" | "name") {
            continue;
        }
        let is_inflected = matches!(&*article.pos, "verb" | "adj");
        for (surface, reading, senses) in words_in(&article, readings) {
            let is_ours = (readings.get(&*surface)).is_some_and(|all| all.contains(&*reading));
            // 「確信する」の記事の表記は「確信」で、活用しない。
            let is_inflected = is_inflected && surface.ends_with(is_hiragana);
            if senses.is_empty() || !is_ours {
                continue;
            }
            match known.get(&(surface.clone(), reading.clone())) {
                Some(&at) => {
                    let room = MAX_SENSES.saturating_sub(found[at].senses.len());
                    found[at].senses.extend(senses.into_iter().take(room));
                }
                None => {
                    known.insert((surface.clone(), reading.clone()), found.len());
                    found.push(MeaningEntry {
                        surface,
                        reading,
                        is_inflected,
                        senses,
                    });
                }
            }
        }
    }
    Ok(found)
}

fn words_in(article: &Article, readings: &Readings<'_>) -> Vec<(String, String, Vec<String>)> {
    let senses: Vec<(Vec<&str>, &str)> = (article.senses.iter())
        .filter(|sense| !(sense.tags.iter()).any(|tag| SKIPPED_TAGS.contains(&&**tag)))
        .filter_map(|sense| Some(split_label(sense.glosses.last()?)))
        .collect();
    let of = |applies: &dyn Fn(&[&str]) -> bool| {
        let chosen = senses.iter().filter(|(label, _)| applies(label));
        shorten(chosen.map(|(_, text)| *text))
    };
    let word = &article.word;
    if word.contains(is_kanji) {
        let given: BTreeSet<String> = (article.forms.iter())
            .filter(|form| form.tags.iter().any(|tag| tag == "transliteration"))
            .map(|form| to_hiragana(&form.form))
            .collect();
        // 読みが書かれていない記事は、読みが1つに決まる語だけを使う。
        let only = readings.get(&**word).filter(|all| all.len() == 1);
        let all = match only {
            Some(only) if given.is_empty() => only.iter().map(|&only| only.to_owned()).collect(),
            _ => given,
        };
        return (all.into_iter())
            .map(|reading| {
                let applies = |label: &[&str]| {
                    let is_reading = |text: &&str| text.chars().all(is_kana);
                    !label.iter().any(is_reading)
                        || label.iter().any(|text| to_hiragana(text) == reading)
                };
                let senses = of(&applies);
                (word.clone(), reading, senses)
            })
            .collect();
    }
    if !word.chars().all(is_hiragana) {
        return Vec::new();
    }
    // かなの記事は、意味ごとに「（変える）」のように表記を示す。
    let spelled: BTreeSet<&str> = (article.forms.iter())
        .filter(|form| form.tags.is_empty())
        .map(|form| &*form.form)
        .filter(|form| form.contains(is_kanji))
        .collect();
    let labelled = senses.iter().flat_map(|(label, _)| label).copied();
    let surfaces: BTreeSet<&str> = (labelled.filter(|text| text.contains(is_kanji)))
        .chain(spelled.iter().copied())
        .collect();
    (surfaces.into_iter())
        .map(|surface| {
            let is_only = spelled.len() == 1 && spelled.contains(surface);
            let applies =
                |label: &[&str]| label.contains(&surface) || (is_only && label.is_empty());
            (surface.to_owned(), word.clone(), of(&applies))
        })
        .collect()
}

/// 始まりの「（打つ、撃つ）」を、中の語と残りの文に分ける。語の一覧でなければ、文に残す。
fn split_label(gloss: &str) -> (Vec<&str>, &str) {
    let gloss = gloss.trim();
    let inside = gloss
        .strip_prefix(['（', '('])
        .and_then(|rest| rest.split_once(['）', ')']));
    let Some((label, text)) = inside else {
        return (Vec::new(), gloss);
    };
    let words: Vec<&str> = (label.split(['、', ',', '・', ' ', '　']))
        .filter(|word| !word.is_empty())
        .collect();
    let is_word = |word: &&str| {
        let is_spelled = word.contains(is_kanji) && word.ends_with(is_hiragana);
        is_spelled || word.chars().all(is_kana)
    };
    if !words.is_empty() && words.iter().all(is_word) {
        (words, text.trim())
    } else {
        (Vec::new(), gloss)
    }
}

fn shorten<'a>(senses: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut short: Vec<String> = Vec::new();
    for sense in senses {
        let sense = shorten_one(sense);
        if !sense.is_empty() && !short.contains(&sense) {
            short.push(sense);
        }
        if short.len() == MAX_SENSES {
            break;
        }
    }
    short
}

/// 「[720年～]」のような初出の年を除き、長ければ文の終わりか途中で切る。
fn shorten_one(sense: &str) -> String {
    let mut text = String::new();
    let mut rest = sense;
    while let Some((before, after)) = rest.split_once('[') {
        text += before;
        rest = after.split_once(']').map_or("", |(_, after)| after);
    }
    text += rest;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((limit, _)) = text.char_indices().nth(MAX_SENSE_CHARS) else {
        return text;
    };
    match text[..limit].rfind('。') {
        Some(end) => text[..end + '。'.len_utf8()].to_owned(),
        None => format!("{}…", &text[..limit]),
    }
}

fn is_kanji(c: char) -> bool {
    matches!(c, '一'..='鿿' | '㐀'..='䶿' | '々')
}

/// 音読みは、カタカナで書かれていることがある。
fn to_hiragana(text: &str) -> String {
    let shift = |c| match c {
        'ァ'..='ヶ' => char::from_u32(u32::from(c) - 0x60).unwrap_or(c),
        _ => c,
    };
    text.chars().map(shift).collect()
}

fn is_kana(c: char) -> bool {
    is_hiragana(c) || matches!(c, 'ァ'..='ヺ')
}

#[derive(Deserialize)]
struct Jmdict {
    words: Vec<JmdictWord>,
}

#[derive(Deserialize)]
struct JmdictWord {
    kanji: Vec<JmdictForm>,
    kana: Vec<JmdictForm>,
    sense: Vec<JmdictSense>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmdictForm {
    common: bool,
    text: String,
    tags: Vec<String>,
    /// 読みだけにある。
    #[serde(default)]
    applies_to_kanji: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmdictSense {
    part_of_speech: Vec<String>,
    applies_to_kanji: Vec<String>,
    applies_to_kana: Vec<String>,
    misc: Vec<String>,
    gloss: Vec<JmdictGloss>,
}

#[derive(Deserialize)]
struct JmdictGloss {
    text: String,
}

/// `known`は、変換できる語の読みと表記。
pub fn from_jmdict(
    dictionary: impl Read,
    known: &HashSet<(&str, &str)>,
) -> serde_json::Result<Vec<MeaningEntry>> {
    let mut words = serde_json::from_reader::<_, Jmdict>(dictionary)?.words;
    // 同じ表記と読みの語は、よく使うほうの英訳を先にする。
    words.sort_by_key(|word| !word.kanji.iter().chain(&word.kana).any(|form| form.common));
    let mut found: BTreeMap<(&str, String), Vec<String>> = BTreeMap::new();
    for word in &words {
        let is_usually_kana = (word.sense.iter()).any(|sense| has_any(&sense.misc, &["uk"]));
        for kana in &word.kana {
            let reading = to_hiragana(&kana.text);
            let spelled = (word.kanji.iter())
                .filter(|form| applies(&kana.applies_to_kanji, form))
                .map(|form| (form, Some(form)));
            let in_kana = (word.kanji.is_empty() || is_usually_kana).then_some((kana, None));
            for (form, kanji) in spelled.chain(in_kana) {
                if has_any(&form.tags, OLD_FORMS)
                    || is_ambiguous(form)
                    || !known.contains(&(&*reading, &*form.text))
                {
                    continue;
                }
                let english = (word.sense.iter())
                    .filter(|sense| {
                        applies(&sense.applies_to_kana, kana)
                            && kanji.is_none_or(|kanji| applies(&sense.applies_to_kanji, kanji))
                            && !has_any(&sense.part_of_speech, UNTRANSLATED_PARTS)
                            && !has_any(&sense.misc, UNTRANSLATED_USES)
                    })
                    .flat_map(|sense| &sense.gloss)
                    .filter_map(|gloss| translation(&gloss.text));
                let all = found.entry((&form.text, reading.clone())).or_default();
                for text in english {
                    if all.len() < MAX_SENSES && !all.contains(&text) {
                        all.push(text);
                    }
                }
            }
        }
    }
    Ok((found.into_iter())
        .map(|((surface, reading), english)| MeaningEntry::translations(surface, &reading, english))
        .collect())
}

fn has_any(tags: &[String], wanted: &[&str]) -> bool {
    tags.iter().any(|tag| wanted.contains(&&**tag))
}

fn applies(forms: &[String], form: &JmdictForm) -> bool {
    forms
        .iter()
        .any(|known| known == "*" || *known == form.text)
}

/// 「です」とデス（death）のように、ほかの語や活用と重なりやすい、かなの短い語か。
fn is_ambiguous(form: &JmdictForm) -> bool {
    let is_short = form.text.chars().count() < 3;
    is_short
        && (form.text.chars().all(is_hiragana)
            || !form.common && form.text.chars().all(|c| is_kana(c) || c == 'ー'))
}

/// 説明のかっこと、動詞の`to`を除く。文章のような長い説明は使わない。
fn translation(gloss: &str) -> Option<String> {
    let mut text = String::new();
    let mut rest = gloss;
    while let Some((before, after)) = rest.split_once('(') {
        text += before;
        rest = after.split_once(')').map_or("", |(_, after)| after);
    }
    text += rest;
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if words.len() > 1 && words[0] == "to" {
        words.remove(0);
    }
    let text = words.join(" ");
    let is_plain = |c: char| c.is_ascii_alphanumeric() || " '-./&".contains(c);
    (words.len() <= MAX_TRANSLATION_WORDS
        && text.len() <= MAX_TRANSLATION_CHARS
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(is_plain))
    .then_some(text)
}

/// Mozcの`emoji_data.tsv`。列は、符号位置、絵文字、空白で区切った読み、英語の名前、日本語の名前、説明、版。
pub fn from_emoji(text: &str, known: &HashSet<(&str, &str)>) -> Vec<MeaningEntry> {
    let mut found: BTreeMap<&str, Vec<(_, &str)>> = BTreeMap::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let columns: Vec<&str> = line.split('\t').collect();
        let [_, emoji, readings, _, name, _, version] = columns[..] else {
            continue;
        };
        let version = version.strip_prefix('E').and_then(|v| v.parse().ok());
        let is_shown = version.is_some_and(|version: f32| version <= LATEST_EMOJI_VERSION);
        // Windowsは、国旗を2つの英字で表示する。
        let is_flag = emoji.contains(|c| matches!(c, '🇦'..='🇿'));
        if emoji.is_empty() || !is_shown || is_flag {
            continue;
        }
        let readings: Vec<&str> = readings.split_whitespace().collect();
        for reading in &readings {
            if !reading.chars().all(|c| is_hiragana(c) || c == 'ー') {
                continue;
            }
            // その読みの名前を持つものと、ほかの読みが少ないものを先にする。
            let is_named = known.contains(&(reading, name))
                || to_hiragana(name) == *reading
                || name == UNNAMED_EMOJI;
            let order = (!is_named, emoji.contains('\u{200d}'), readings.len());
            found.entry(reading).or_default().push((order, emoji));
        }
    }
    (found.into_iter())
        .map(|(reading, mut all)| {
            all.sort_by_key(|&(order, _)| order);
            let emoji = all.into_iter().take(MAX_EMOJI);
            MeaningEntry::emoji(reading, emoji.map(|(_, emoji)| emoji.to_owned()).collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = "こうえん\t1\t1\t0\t公園\nはし\t1\t1\t0\t橋\nきょう\t1\t1\t0\t橋\n\
                         かえる\t1\t1\t0\t変える\nかえる\t1\t1\t0\t代える\nのぞむ\t1\t1\t0\t臨む\n\
                         かくしん\t1\t1\t0\t確信\nじょうず\t1\t1\t0\t上手\nうわて\t1\t1\t0\t上手\n\
                         えき\t1\t1\t0\t駅";

    fn extract(articles: &[&str]) -> Vec<(String, String, bool, String)> {
        let text = articles.join("\n");
        let mut found: Vec<_> = from_wiktionary(text.as_bytes(), &readings(WORDS))
            .unwrap()
            .into_iter()
            .map(|e| (e.surface, e.reading, e.is_inflected, e.senses.join("/")))
            .collect();
        found.sort();
        found
    }

    fn row(
        surface: &str,
        reading: &str,
        inflected: bool,
        senses: &str,
    ) -> (String, String, bool, String) {
        (surface.into(), reading.into(), inflected, senses.into())
    }

    #[test]
    fn a_noun_gets_the_senses_of_its_reading() {
        let found = extract(&[
            r#"{"word":"公園","lang_code":"ja","pos":"noun","forms":[{"form":"こうえん","tags":["transliteration"]}],"senses":[{"glosses":["広場。"]},{"glosses":["昔の意味。"],"tags":["dated"]},{"glosses":["地域。"]}]}"#,
            r#"{"word":"公園","lang_code":"zh","pos":"noun","senses":[{"glosses":["別の言語。"]}]}"#,
            r#"{"word":"橋","lang_code":"ja","pos":"noun","forms":[{"form":"キョウ","tags":["transliteration"]},{"form":"はし","tags":["transliteration"]}],"senses":[{"glosses":["（はし ばし）渡るもの。"]},{"glosses":["（キョウ）脳の一部。"]}]}"#,
            r#"{"word":"駅","lang_code":"ja","pos":"noun","senses":[{"glosses":["列車が止まる所。"]}]}"#,
            r#"{"word":"上手","lang_code":"ja","pos":"noun","senses":[{"glosses":["読みが分からない。"]}]}"#,
            "壊れた行",
        ]);
        assert_eq!(
            found,
            [
                row("公園", "こうえん", false, "広場。/地域。"),
                row("橋", "きょう", false, "脳の一部。"),
                row("橋", "はし", false, "渡るもの。"),
                row("駅", "えき", false, "列車が止まる所。"),
            ]
        );
    }

    #[test]
    fn a_kana_article_is_divided_by_the_spelling_of_each_sense() {
        let found = extract(&[
            r#"{"word":"かえる","lang_code":"ja","pos":"verb","forms":[{"form":"変える"},{"form":"代える"}],"senses":[{"glosses":["(変える) 別の状態にする。[720年～]"]},{"glosses":["（変える、代える）どちらでも。"]},{"glosses":["どちらか分からない。"]}]}"#,
            r#"{"word":"のぞむ","lang_code":"ja","pos":"verb","forms":[{"form":"臨む"}],"senses":[{"glosses":["面する。"]}]}"#,
            r#"{"word":"確信","lang_code":"ja","pos":"verb","forms":[{"form":"かくしん","tags":["transliteration"]}],"senses":[{"glosses":["固く信じる。"]}]}"#,
        ]);
        assert_eq!(
            found,
            [
                row("代える", "かえる", true, "どちらでも。"),
                row("変える", "かえる", true, "別の状態にする。/どちらでも。"),
                row("確信", "かくしん", false, "固く信じる。"),
                row("臨む", "のぞむ", true, "面する。"),
            ]
        );
    }

    fn built(entries: Vec<MeaningEntry>) -> String {
        aun::Meanings::build(&[], entries)
    }

    #[test]
    fn a_translation_is_a_short_name_of_a_word_in_use() {
        let sense = |parts: &str, misc: &str, glosses: &str| {
            let glosses: Vec<_> = (glosses.split(','))
                .map(|text| format!(r#"{{"text":"{text}"}}"#))
                .collect();
            format!(
                r#"{{"partOfSpeech":["{parts}"],"appliesToKanji":["*"],"appliesToKana":["*"],"misc":["{misc}"],"gloss":[{}]}}"#,
                glosses.join(",")
            )
        };
        let form = |text: &str, common: bool, tag: &str| {
            format!(
                r#"{{"common":{common},"text":"{text}","tags":["{tag}"],"appliesToKanji":["*"]}}"#
            )
        };
        let word = |kanji: &[String], kana: &[String], senses: &[String]| {
            format!(
                r#"{{"kanji":[{}],"kana":[{}],"sense":[{}]}}"#,
                kanji.join(","),
                kana.join(","),
                senses.join(",")
            )
        };
        let words = [
            word(
                &[form("端", false, "")],
                &[form("はし", false, "")],
                &[sense("n", "", "tip")],
            ),
            word(
                &[form("端", true, ""), form("耑", false, "oK")],
                &[form("はし", true, "")],
                &[
                    sense("n", "", "end (e.g. of street),edge"),
                    sense("n", "arch", "beginning"),
                ],
            ),
            word(
                &[form("食べる", true, "")],
                &[form("たべる", true, "")],
                &[sense("v1", "", "to eat,to live on (e.g. a salary)")],
            ),
            word(
                &[],
                &[form("サーバ", true, "")],
                &[sense(
                    "n",
                    "",
                    "server,サーバ,(long) text of four words here",
                )],
            ),
            word(
                &[form("林檎", true, "")],
                &[form("りんご", true, "")],
                &[sense("n", "uk", "apple")],
            ),
            word(&[], &[form("です", true, "")], &[sense("cop", "", "be")]),
            word(&[], &[form("デス", false, "")], &[sense("n", "", "death")]),
            word(&[], &[form("バス", true, "")], &[sense("n", "", "bus")]),
            word(&[], &[form("ゾゾ", true, "")], &[sense("n", "", "unknown")]),
        ];
        let known = HashSet::from([
            ("はし", "端"),
            ("はし", "耑"),
            ("たべる", "食べる"),
            ("さーば", "サーバ"),
            ("りんご", "林檎"),
            ("りんご", "りんご"),
            ("です", "です"),
            ("です", "デス"),
            ("ばす", "バス"),
        ]);
        let source = format!(r#"{{"words":[{}]}}"#, words.join(","));
        let found = from_jmdict(source.as_bytes(), &known).unwrap();
        assert_eq!(
            built(found),
            "りんご\t=りんご\tapple\nサーバ\t=さーば\tserver\nバス\t=ばす\tbus\n\
             林檎\t=りんご\tapple\n端\t=はし\tend\tedge\ttip\n食べる\t=たべる\teat\tlive on\n"
        );
    }

    #[test]
    fn emoji_named_by_the_reading_come_first() {
        let text = "# 説明\n\
                    1\t🐾\tあしあと いぬ\t\t足跡\t\tE0.6\n\
                    2\t🐩\tいぬ\t\tプードル\t\tE0.6\n\
                    3\t🐶\tいぬ かお ペット\t\t犬\t\tE0.6\n\
                    4\t🫏\tいぬ\t\tロバ\t\tE15.0\n\
                    5\t🇯🇵\tにほん\t\t日本\t\tE0.6\n";
        let found = from_emoji(text, &HashSet::from([("いぬ", "犬")]));
        assert_eq!(
            built(found),
            "あしあと\t=\t🐾\nいぬ\t=\t🐶\t🐩\t🐾\nかお\t=\t🐶\n"
        );
    }

    #[test]
    fn usage_lines_are_split_into_senses() {
        let text = "あう\t合う\t五段・ワ行促音便\tぴったりあう。「息が合う」\n\
                    あか\t垢\t*\t汚れ。\nあげ\t揚げ\t*\t1. 揚げること。\\n2. 油揚げの略。";
        let found: Vec<_> = from_usage(text)
            .map(|e| (e.surface, e.is_inflected, e.senses))
            .collect();
        assert_eq!(
            found[0],
            (
                "合う".into(),
                true,
                vec!["ぴったりあう。「息が合う」".into()]
            )
        );
        assert_eq!(found[1], ("垢".into(), false, vec!["汚れ。".into()]));
        assert_eq!(found[2].2, ["揚げること。", "油揚げの略。"]);
    }

    #[test]
    fn long_senses_end_at_a_sentence_or_with_an_ellipsis() {
        let long = "長".repeat(80);
        assert_eq!(shorten_one(&format!("短い文。{long}")), "短い文。");
        assert_eq!(shorten_one(&long).chars().count(), MAX_SENSE_CHARS + 1);
        assert_eq!(shorten_one("ちょうど。"), "ちょうど。");
    }
}
