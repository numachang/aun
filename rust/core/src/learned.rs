use std::collections::BTreeMap;
use std::ops::{Bound, Range};

use serde::{Deserialize, Serialize};

use crate::convert::{Kind, Segment};
use crate::topic::is_hiragana;

const MAX_READING_CHARS: usize = 16;
const MAX_SITE_KEYS: usize = 24;
const SYMBOL_COMES_FIRST_STREAK: u8 = 2;

fn is_single_char(reading: &str) -> bool {
    reading.chars().count() == 1
}

fn is_kana(c: char) -> bool {
    is_hiragana(c) || matches!(c, 'ァ'..='ヺ')
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Word {
    kind: Kind,
    reading: String,
    surface: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Site {
    After(String),
    Before(String),
    Between(String, String),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Lesson(Change);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Learn { word: Word, sites: Vec<Site> },
    Symbol(Word),
    Forget(Word),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Learned {
    japanese: BTreeMap<String, Choices>,
    english: BTreeMap<String, Choices>,
    symbols: BTreeMap<String, ChosenSymbol>,
    /// 書きかけか打ち間違いの綴りと、選んだ語。変換には使わず、候補の順だけを決める。
    spellings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ChosenSymbol {
    latest: String,
    streak: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choices {
    latest: String,
    streak: u8,
    sites: Vec<(Site, String)>,
}

pub(crate) enum Strength {
    SameSite,
    Streak(u8),
}

pub(crate) struct Choice<'a> {
    pub reading: &'a str,
    pub surface: &'a str,
    pub strength: Strength,
}

impl Choices {
    fn at_site(&self, keys: &str, at: &Range<usize>) -> Option<&String> {
        let mut newest_first = self.sites.iter().rev();
        let (_, surface) = newest_first.find(|(site, _)| site.matches(keys, at))?;
        Some(surface)
    }
}

impl Word {
    fn joined(words: &[Segment]) -> Option<Self> {
        let kind = words.first()?.kind;
        let is_learnable = matches!(kind, Kind::Japanese | Kind::English)
            && words.iter().all(|word| word.kind == kind);
        let text = |part: fn(&Segment) -> &str| words.iter().map(part).collect::<String>();
        let word = Self {
            kind,
            reading: text(|word| &word.reading),
            surface: text(|word| &word.surface),
        };
        (is_learnable && word.is_sound()).then_some(word)
    }

    fn is_respelled(&self) -> bool {
        self.kind == Kind::English && is_respelled(&self.reading, &self.surface)
    }

    fn is_sound(&self) -> bool {
        let is_letters = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_alphabetic());
        self.reading.chars().count() <= MAX_READING_CHARS
            && is_letters(&self.reading)
            && if self.is_respelled() {
                // `Snowflake Cortex`のような名前もある。
                is_letters(&self.surface.replace(' ', ""))
            } else {
                is_letters(&self.surface)
            }
            && (!is_single_char(&self.reading)
                || self.kind == Kind::Japanese && !self.surface.chars().all(is_kana))
    }
}

impl Site {
    fn of(words: &[Segment], at: &Range<usize>) -> Vec<Self> {
        let is_content = |word: &Segment| {
            matches!(word.kind, Kind::Japanese | Kind::English)
                && !word.surface.chars().all(is_hiragana)
        };
        let keys = |words: &[Segment]| words.iter().map(|w| w.keys.as_str()).collect::<String>();
        let (before, after) = (&words[..at.start], &words[at.end..]);
        let content_before = before.iter().rposition(is_content);
        let content_after = after.iter().position(is_content);
        let mut sites = Vec::new();
        sites.extend(content_before.map(|at| Self::After(keys(&before[at..]))));
        sites.extend(content_after.map(|at| Self::Before(keys(&after[..=at]))));
        if sites.is_empty() {
            sites.push(Self::Between(keys(before), keys(after)));
        }
        sites.retain(|site| site.len() <= MAX_SITE_KEYS);
        sites
    }

    fn len(&self) -> usize {
        match self {
            Self::After(keys) | Self::Before(keys) => keys.len(),
            Self::Between(before, after) => before.len() + after.len(),
        }
    }

    fn matches(&self, keys: &str, word: &Range<usize>) -> bool {
        let (before, after) = (&keys[..word.start], &keys[word.end..]);
        match self {
            Self::After(keys) => before.ends_with(keys),
            Self::Before(keys) => after.starts_with(keys),
            Self::Between(all_before, all_after) => before == all_before && after == all_after,
        }
    }
}

/// 大文字と小文字、全角と半角、空白だけの違いは含まない。
pub(crate) fn is_respelled(typed: &str, surface: &str) -> bool {
    let letters = |text: &str| text.replace(' ', "");
    surface.is_ascii() && !letters(surface).eq_ignore_ascii_case(&letters(typed))
}

impl Lesson {
    /// 打った綴りと違う英単語を選んだこと。ほかの語なら`None`。
    pub(crate) fn spelling(word: &Segment) -> Option<Self> {
        let word = Word::joined(std::slice::from_ref(word))?;
        let sites = Vec::new();
        (word.is_respelled()).then_some(Self(Change::Learn { word, sites }))
    }

    pub(crate) fn symbol(word: &Segment) -> Self {
        Self(Change::Symbol(Word {
            kind: word.kind,
            reading: word.reading.clone(),
            surface: word.surface.clone(),
        }))
    }

    pub(crate) fn learn(words: &[Segment], chosen: &Range<usize>) -> Option<Self> {
        Some(Self(Change::Learn {
            word: Word::joined(&words[chosen.clone()])?,
            sites: Site::of(words, chosen),
        }))
    }
}

impl Learned {
    #[cfg(feature = "blood")]
    pub(crate) fn preferences(&self) -> Vec<serde_json::Value> {
        let mut records = Vec::new();
        for (kind, words) in [
            (Kind::Japanese, &self.japanese),
            (Kind::English, &self.english),
        ] {
            for (reading, choices) in words {
                let mut push = |site: &str, before: &str, after: &str, surface: &str, count: u8| {
                    records.push(serde_json::json!({
                        "kind": kind, "reading": reading, "surface": surface,
                        "site":site, "before":before, "after":after, "count":count
                    }));
                };
                if choices.streak > 0 {
                    push("", "", "", &choices.latest, choices.streak);
                }
                for (site, surface) in &choices.sites {
                    match site {
                        Site::After(a) => push("after", a, "", surface, 0),
                        Site::Before(b) => push("before", "", b, surface, 0),
                        Site::Between(a, b) => push("between", a, b, surface, 0),
                    }
                }
            }
        }
        for (reading, symbol) in &self.symbols {
            records.push(serde_json::json!({
                "kind":"symbol","reading":reading,"surface":symbol.latest,
                "site":"","before":"","after":"","count":symbol.streak
            }));
        }
        for (reading, surface) in &self.spellings {
            records.push(serde_json::json!({
                "kind":"spelling","reading":reading,"surface":surface,
                "site":"","before":"","after":"","count":1
            }));
        }
        records
    }
    pub(crate) fn has_symbol(&self, reading: &str, symbol: &str) -> bool {
        self.symbols
            .get(reading)
            .is_some_and(|chosen| chosen.latest == symbol)
    }

    pub(crate) fn first_symbol(&self, reading: &str) -> Option<&str> {
        let chosen = self.symbols.get(reading)?;
        let comes_first = chosen.streak >= SYMBOL_COMES_FIRST_STREAK && !is_single_char(reading);
        comes_first.then_some(&chosen.latest)
    }

    pub fn apply(&mut self, lesson: Lesson) {
        match lesson.0 {
            Change::Symbol(word) => {
                let chosen = self.symbols.entry(word.reading).or_default();
                if chosen.latest != word.surface {
                    chosen.latest = word.surface;
                    chosen.streak = 0;
                }
                chosen.streak = chosen.streak.saturating_add(1);
            }
            Change::Learn { word, .. } | Change::Forget(word) if !word.is_sound() => {}
            Change::Learn { word, .. } if word.is_respelled() => {
                self.spellings.insert(word.reading, word.surface);
            }
            Change::Learn { word, sites } => {
                if let Some(symbol) = self.symbols.get_mut(&word.reading) {
                    symbol.streak = 0;
                }
                let adds_to_streak = !is_single_char(&word.reading);
                let choices = self.words_mut(word.kind).entry(word.reading).or_default();
                if choices.latest != word.surface {
                    choices.latest.clone_from(&word.surface);
                    choices.streak = 0;
                }
                if adds_to_streak {
                    choices.streak = choices.streak.saturating_add(1);
                }
                choices.sites.retain(|(known, _)| !sites.contains(known));
                let sites = sites.into_iter();
                choices
                    .sites
                    .extend(sites.map(|site| (site, word.surface.clone())));
            }
            Change::Forget(word) => {
                let words = self.words_mut(word.kind);
                if let Some(choices) = words.get_mut(&word.reading) {
                    if choices.latest == word.surface {
                        choices.streak = 0;
                    }
                    choices
                        .sites
                        .retain(|(_, surface)| *surface != word.surface);
                    if choices.streak == 0 && choices.sites.is_empty() {
                        words.remove(&word.reading);
                    }
                }
            }
        }
    }

    pub(crate) fn lesson_to_forget(&self, replaced: &Segment, lesson: &Lesson) -> Option<Lesson> {
        let old = Word::joined(std::slice::from_ref(replaced))?;
        let is_same_reading = matches!(&lesson.0, Change::Learn { word, .. }
            if word.kind == old.kind && word.reading == old.reading);
        let choices = self.words(old.kind).get(&old.reading)?;
        let mut at_sites = choices.sites.iter().map(|(_, surface)| surface);
        let is_learned = (choices.streak > 0 && choices.latest == old.surface)
            || at_sites.any(|surface| *surface == old.surface);
        (is_learned && !is_same_reading).then_some(Lesson(Change::Forget(old)))
    }

    pub(crate) fn spelling(&self, typed: &str) -> Option<&str> {
        self.spellings.get(typed).map(String::as_str)
    }

    pub(crate) fn has_prefix(&self, kind: Kind, prefix: &str) -> bool {
        let from = (Bound::Included(prefix), Bound::Unbounded);
        let mut after = self.words(kind).range::<str, _>(from);
        (after.next()).is_some_and(|(reading, _)| reading.starts_with(prefix))
    }

    pub(crate) fn choice(
        &self,
        kind: Kind,
        reading: &str,
        keys: &str,
        at: &Range<usize>,
    ) -> Option<Choice<'_>> {
        let (reading, choices) = self.words(kind).get_key_value(reading)?;
        if is_single_char(reading) {
            return None;
        }
        let (surface, strength) = match choices.at_site(keys, at) {
            Some(surface) => (surface, Strength::SameSite),
            None if choices.streak == 0 => return None,
            None => (&choices.latest, Strength::Streak(choices.streak)),
        };
        Some(Choice {
            reading,
            surface,
            strength,
        })
    }

    pub(crate) fn single_char_word(
        &self,
        kind: Kind,
        reading: &str,
        keys: &str,
        at: &Range<usize>,
    ) -> Option<&str> {
        let choices = self.words(kind).get(reading)?;
        let surface = choices.at_site(keys, at)?;
        is_single_char(reading).then_some(surface)
    }

    fn words(&self, kind: Kind) -> &BTreeMap<String, Choices> {
        match kind {
            Kind::English => &self.english,
            _ => &self.japanese,
        }
    }

    fn words_mut(&mut self, kind: Kind) -> &mut BTreeMap<String, Choices> {
        match kind {
            Kind::English => &mut self.english,
            _ => &mut self.japanese,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lesson(line: &str) -> Lesson {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn a_lesson_is_one_readable_line() {
        let segment = |keys: &str, reading: &str, surface: &str| Segment {
            keys: keys.to_owned(),
            reading: reading.to_owned(),
            surface: surface.to_owned(),
            kind: Kind::Japanese,
        };
        let words = [
            segment("kyouju", "きょうじゅ", "教授"),
            segment("no", "の", "の"),
            segment("kouen", "こうえん", "講演"),
        ];
        let learned = Lesson::learn(&words, &(2..3)).unwrap();
        let line = r#"{"learn":{"word":{"kind":"japanese","reading":"こうえん","surface":"講演"},"sites":[{"after":"kyoujuno"}]}}"#;
        assert_eq!(serde_json::to_string(&learned).unwrap(), line);
        assert_eq!(lesson(line), learned);
    }

    #[test]
    fn a_forgotten_word_is_not_offered_while_another_is_remembered() {
        let mut learned = Learned::default();
        for line in [
            r#"{"learn":{"word":{"kind":"japanese","reading":"こうえん","surface":"講演"},"sites":[{"after":"kyoujuno"}]}}"#,
            r#"{"learn":{"word":{"kind":"japanese","reading":"こうえん","surface":"香園"},"sites":[]}}"#,
            r#"{"forget":{"kind":"japanese","reading":"こうえん","surface":"香園"}}"#,
        ] {
            learned.apply(lesson(line));
        }
        let surface = |keys: &str| {
            let at = keys.len() - "kouen".len()..keys.len();
            let choice = learned.choice(Kind::Japanese, "こうえん", keys, &at);
            choice.map(|choice| choice.surface)
        };
        assert_eq!(surface("kyoujunokouen"), Some("講演"));
        assert_eq!(surface("kouen"), None);
    }

    #[test]
    fn a_rewritten_record_cannot_add_text_that_would_not_be_learned() {
        for surface in [r"講演\n", "rm -rf", "", "①", r"\u0007"] {
            let line = r#"{"learn":{"word":{"kind":"japanese","reading":"こうえん","surface":"X"},"sites":[]}}"#;
            let mut learned = Learned::default();
            learned.apply(lesson(&line.replace('X', surface)));
            assert_eq!(learned, Learned::default(), "{surface}");
        }
    }
}
