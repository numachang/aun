//! 語の意味を、配布されているデータから取り出す。

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

use aun::MeaningEntry;
use serde::Deserialize;

pub const CREDITS: &[&str] = &[
    "語の意味。aun prepareが、次の2つから語を選び、長い意味を短くして作った。",
    "1. ウィクショナリー日本語版（https://ja.wiktionary.org/）の執筆者による記事を、kaikki.orgが取り出したデータ。",
    "   ここから作った意味は、CC BY-SA 4.0（https://creativecommons.org/licenses/by-sa/4.0/）で使える。",
    "2. Japanese usage dictionary（https://github.com/hiroyuki-komatsu/japanese-usage-dictionary）。使う条件は次のとおり。",
];

const MAX_SENSES: usize = 3;
const MAX_SENSE_CHARS: usize = 60;
/// 今の使い方ではない意味と、意味が書かれていない項目。
const SKIPPED_TAGS: &[&str] = &["no-gloss", "form-of", "dated", "obsolete", "archaic"];

/// 辞書にある、漢字を含む表記と、その読み。
type Readings<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

/// 同音異義語の使い分けのために書かれた説明。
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

/// Mozcの辞書にある語だけを残すための、表記と読みの表。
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

/// 記事が説明する、表記と読みと意味。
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

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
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
