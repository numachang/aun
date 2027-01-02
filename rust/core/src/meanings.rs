use std::collections::BTreeMap;

use crate::topic::is_hiragana;

/// 活用する語は、語幹で引く。読みの後ろに付けて、語幹だと示す。
const STEM_MARK: char = '~';
/// 英訳と絵文字の行では、読みの前に付ける。
const TRANSLATION_MARK: char = '=';

/// 候補の横に出す語の意味と、候補に加える英訳と絵文字。
///
/// 中身は`表記<Tab>読み<Tab>意味<Tab>意味…`の行を、表記のバイト順に並べたテキスト。
/// 英訳は`表記<Tab>=読み<Tab>英訳…`、絵文字は`読み<Tab>=<Tab>絵文字…`の行に入れる。
/// `#`で始まる行は出典。壊れていてもパニックせず、見つからないだけになる。
pub struct Meanings {
    bytes: Box<dyn AsRef<[u8]> + Send + Sync>,
}

pub struct Entry {
    pub surface: String,
    /// ひらがな。
    pub reading: String,
    /// `surface`と`reading`は終止形で、最後の1文字が活用で変わる。
    pub is_inflected: bool,
    pub senses: Vec<String>,
}

impl Entry {
    pub fn translations(surface: &str, reading: &str, english: Vec<String>) -> Self {
        Self {
            surface: surface.to_owned(),
            reading: format!("{TRANSLATION_MARK}{reading}"),
            is_inflected: false,
            senses: english,
        }
    }

    pub fn emoji(reading: &str, emoji: Vec<String>) -> Self {
        Self::translations(reading, "", emoji)
    }
}

impl Meanings {
    pub fn open(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Self {
        Self {
            bytes: Box::new(bytes),
        }
    }

    /// 同じ語が2度あれば、先のものを使う。
    pub fn build(sources: &[&str], entries: impl IntoIterator<Item = Entry>) -> String {
        let mut lines = BTreeMap::new();
        for entry in entries {
            let (mut surface, mut reading) = (entry.surface, entry.reading);
            if entry.is_inflected {
                surface.pop();
                reading.pop();
                reading.push(STEM_MARK);
            }
            let senses: Vec<String> = (entry.senses.iter())
                .map(|sense| sense.replace(['\t', '\n', '\r'], " "))
                .collect();
            if !surface.is_empty() && !senses.is_empty() {
                lines.entry((surface, reading)).or_insert(senses);
            }
        }
        let mut text: String = sources.iter().map(|line| format!("# {line}\n")).collect();
        for ((surface, reading), senses) in lines {
            text += &format!("{surface}\t{reading}\t{}\n", senses.join("\t"));
        }
        text
    }

    pub(crate) fn of(&self, surface: &str, reading: &str) -> Vec<&str> {
        let is_inflection_of = |known: &str| {
            (known.strip_suffix(STEM_MARK)).is_some_and(|stem| reading.starts_with(stem))
        };
        let mut stem = surface;
        let mut found = self.find(stem, |known| known == reading);
        while found.is_none() && !stem.is_empty() {
            found = self.find(stem, is_inflection_of);
            let Some(shorter) = stem.strip_suffix(is_hiragana) else {
                break;
            };
            stem = shorter;
        }
        found.unwrap_or_default()
    }

    pub(crate) fn translations(&self, surface: &str, reading: &str) -> Vec<&str> {
        let is_translation = |known: &str| known.strip_prefix(TRANSLATION_MARK) == Some(reading);
        self.find(surface, is_translation).unwrap_or_default()
    }

    pub(crate) fn emoji(&self, reading: &str) -> Vec<&str> {
        self.translations(reading, "")
    }

    fn find(&self, surface: &str, reads: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
        let bytes: &[u8] = (*self.bytes).as_ref();
        let mut at = first_line_from(bytes, surface.as_bytes());
        loop {
            let line = line_at(bytes, at);
            let mut columns = std::str::from_utf8(line).ok()?.split('\t');
            if columns.next() != Some(surface) {
                return None;
            }
            if columns.next().is_some_and(&reads) {
                return Some(columns.collect());
            }
            at += line.len() + 1;
        }
    }
}

fn line_at(bytes: &[u8], start: usize) -> &[u8] {
    let rest = bytes.get(start..).unwrap_or_default();
    rest.split(|&byte| byte == b'\n').next().unwrap_or_default()
}

fn first_line_from(bytes: &[u8], surface: &[u8]) -> usize {
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = low + (high - low) / 2;
        let start = (bytes[low..middle].iter())
            .rposition(|&byte| byte == b'\n')
            .map_or(low, |at| low + at + 1);
        let line = line_at(bytes, start);
        let known = line.split(|&byte| byte == b'\t').next().unwrap_or_default();
        if known < surface {
            low = (start + line.len() + 1).min(high);
        } else {
            high = start;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(surface: &str, reading: &str, senses: &[&str]) -> Entry {
        Entry {
            surface: surface.to_owned(),
            reading: reading.to_owned(),
            is_inflected: false,
            senses: senses.iter().map(|&sense| sense.to_owned()).collect(),
        }
    }

    fn verb(surface: &str, reading: &str, sense: &str) -> Entry {
        Entry {
            is_inflected: true,
            ..entry(surface, reading, &[sense])
        }
    }

    fn sample() -> String {
        let entries = [
            entry(
                "公園",
                "こうえん",
                &["遊具のある広場。", "保護された地域。"],
            ),
            entry("公園", "こうえん", &["後から来た説明"]),
            entry("上手", "じょうず", &["巧みなこと。"]),
            entry("上手", "うわて", &["他より優れること。"]),
            entry("打ち", "うち", &["接頭語。"]),
            verb("打つ", "うつ", "たたく。"),
            verb("生む", "うむ", "子をつくる。"),
            verb("生きる", "いきる", "命を保つ。"),
            verb("開く", "あく", "ひらいた状態になる。"),
            verb("開く", "ひらく", "あける。"),
            entry("空", "そら", &[]),
        ];
        Meanings::build(&["出典: 試験"], entries)
    }

    #[test]
    fn a_word_is_found_by_its_surface_and_reading() {
        let meanings = Meanings::open(sample());
        assert_eq!(
            meanings.of("公園", "こうえん"),
            ["遊具のある広場。", "保護された地域。"]
        );
        assert_eq!(meanings.of("上手", "うわて"), ["他より優れること。"]);
        assert_eq!(meanings.of("上手", "じょうず"), ["巧みなこと。"]);
        for (surface, reading) in [
            ("上手", "かみて"),
            ("公", "こう"),
            ("公園前", "こうえんまえ"),
            ("空", "そら"),
            ("龠", "やく"),
            ("#", ""),
            ("", ""),
        ] {
            assert!(meanings.of(surface, reading).is_empty(), "{surface}");
        }
    }

    #[test]
    fn translations_and_emoji_are_not_meanings() {
        let english = |text: &str| vec![text.to_owned()];
        let text = Meanings::build(
            &[],
            [
                entry("橋", "はし", &["川に架ける。"]),
                Entry::translations("橋", "はし", english("bridge")),
                Entry::translations("はし", "はし", english("edge")),
                Entry::emoji("はし", english("🌉")),
            ],
        );
        let meanings = Meanings::open(text);
        assert_eq!(meanings.of("橋", "はし"), ["川に架ける。"]);
        assert_eq!(meanings.translations("橋", "はし"), ["bridge"]);
        assert_eq!(meanings.translations("はし", "はし"), ["edge"]);
        assert_eq!(meanings.emoji("はし"), ["🌉"]);
        assert!(meanings.of("はし", "はし").is_empty());
        assert!(meanings.translations("橋", "きょう").is_empty());
        assert!(meanings.emoji("橋").is_empty());
    }

    #[test]
    fn an_inflected_word_is_found_by_its_stem() {
        let meanings = Meanings::open(sample());
        for (surface, reading, meaning) in [
            ("打っ", "うっ", "たたく。"),
            ("打つ", "うつ", "たたく。"),
            ("打ち", "うち", "接頭語。"),
            ("生ま", "うま", "子をつくる。"),
            ("生き", "いき", "命を保つ。"),
            ("開い", "あい", "ひらいた状態になる。"),
            ("開い", "ひらい", "あける。"),
        ] {
            assert_eq!(meanings.of(surface, reading), [meaning], "{surface}");
        }
        assert!(meanings.of("打者", "だしゃ").is_empty());
        assert!(meanings.of("打楽器", "うがっき").is_empty());
    }

    #[test]
    fn every_line_is_reachable_and_broken_files_never_panic() {
        let words: Vec<_> = (0..200).map(|at| format!("語{at}")).collect();
        let entries = words.iter().map(|word| entry(word, "ご", &[word]));
        let text = Meanings::build(&[], entries);
        let meanings = Meanings::open(text.clone());
        for word in &words {
            assert_eq!(meanings.of(word, "ご"), [word]);
        }
        for bytes in [Vec::new(), b"\n\n\n".to_vec(), vec![0xff; 40]] {
            assert!(Meanings::open(bytes).of("語1", "ご").is_empty());
        }
        for end in 0..300 {
            let cut = text.as_bytes()[..end].to_vec();
            Meanings::open(cut).of("語1", "ご");
        }
    }
}
