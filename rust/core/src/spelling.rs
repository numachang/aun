//! 書きかけか打ち間違いの綴りから、打とうとした英単語を探す。

use std::collections::BTreeSet;
use std::ops::Range;

use crate::dictionary::{English, Spelling};
use crate::romaji::read;

/// これより短い綴りには、合う語が多すぎる。
pub(crate) const MIN_LEN: usize = 4;
pub(crate) const MAX_LEN: usize = 20;
const MIN_TYPO_LEN: usize = 6;
const MIN_TWO_TYPOS_LEN: usize = 8;
/// 語の始めのこの字数までは、違いを1つまでにする。2つまで許すと、調べる語が多すぎる。
const CAREFUL_LEN: usize = 4;
const FAR: u8 = 100;
/// 語の後に続く「で」や「を」の打鍵の、最も長いもの。
const MAX_PARTICLE_LEN: usize = 3;

/// 合う順に並べる。`typed`は英字だけ。`allows_typos`でなければ、書きかけの語だけを探す。
pub(crate) fn find(english: English<'_>, typed: &str, allows_typos: bool) -> Vec<String> {
    let typed_lower = typed.to_ascii_lowercase();
    // 大文字で始まる人名などは、大文字で打ったときだけ探す。
    let is_capitalized = typed != typed_lower;
    let prefixes = [
        Some(typed_lower.clone()),
        is_capitalized.then(|| capitalized(&typed_lower)),
    ];
    let mut found: Vec<_> = (prefixes.iter().flatten())
        .flat_map(|prefix| english.starting_with(prefix))
        .filter(|entry| is_word(entry.typed))
        .map(|entry| (0, false, entry))
        .collect();
    if found.is_empty() && allows_typos && !is_followed_by_kana(english, typed) {
        found = Typos::find(english, typed_lower.as_bytes(), is_capitalized);
        found.retain(|(.., entry)| is_word(entry.typed));
    }
    found.sort_by_key(|(distance, is_unfinished, entry)| {
        let typed = entry.typed;
        (*distance, *is_unfinished, entry.level, typed.len(), typed)
    });
    let mut seen = BTreeSet::new();
    (found.into_iter())
        .filter_map(|(.., entry)| Some(in_case_of(typed, entry.surface()?)))
        .filter(|surface| seen.insert(surface.clone()))
        .collect()
}

/// 「Slackで」の途中の`Slackd`のように、正しい語の後にかなを打ち始めた綴りか。
fn is_followed_by_kana(english: English<'_>, typed: &str) -> bool {
    let longest = typed.len().saturating_sub(MAX_PARTICLE_LEN).max(MIN_LEN);
    (longest..typed.len()).any(|at| {
        let (word, rest) = typed.split_at(at);
        is_unfinished_kana(rest) && english.level(word).is_some()
    })
}

/// かなで読めるか、`de`、`k`、`desh`のように、続きを打てばかなになるか。
fn is_unfinished_kana(keys: &str) -> bool {
    let kana = keys.trim_end_matches(is_consonant);
    let starts_kana = match &keys.as_bytes()[kana.len()..] {
        [] | [_] => true,
        [_, b'y'] | [b'c' | b's' | b't' | b'd', b'h'] | [b't', b's'] => true,
        [first, second] => first == second,
        _ => false,
    };
    starts_kana && (kana.is_empty() || read(kana).is_some())
}

fn is_word(typed: &[u8]) -> bool {
    typed.iter().all(u8::is_ascii_alphabetic)
}

pub(crate) fn is_consonant(key: char) -> bool {
    !matches!(key.to_ascii_lowercase(), 'a' | 'i' | 'u' | 'e' | 'o')
}

fn capitalized(word: &str) -> String {
    word[..1].to_ascii_uppercase() + &word[1..]
}

fn in_case_of(typed: &str, surface: &str) -> String {
    let is_upper = |byte: u8| byte.is_ascii_uppercase();
    if surface.bytes().any(is_upper) {
        surface.to_owned()
    } else if typed.bytes().all(is_upper) {
        surface.to_ascii_uppercase()
    } else if typed.bytes().next().is_some_and(is_upper) {
        capitalized(surface)
    } else {
        surface.to_owned()
    }
}

/// 違いの数。`i`番目は、打った綴りの始めの`i`字と、語の始めとの違い。
type Row = [u8; MAX_LEN + 1];

/// 綴りの順に並んだ語を、始まりの同じ語ごとにたどる。始まりが違いすぎる語は、まとめて飛ばす。
struct Typos<'a> {
    english: English<'a>,
    typed: &'a [u8],
    max: u8,
    /// 違いの数と、書きかけの語か。同じ語が2度入ることがある。
    found: Vec<(u8, bool, Spelling<'a>)>,
}

impl<'a> Typos<'a> {
    fn find(
        english: English<'a>,
        typed: &'a [u8],
        finds_names: bool,
    ) -> Vec<(u8, bool, Spelling<'a>)> {
        let max = match typed.len() {
            ..MIN_TYPO_LEN => return Vec::new(),
            MIN_TYPO_LEN..MIN_TWO_TYPOS_LEN => 1,
            _ => 2,
        };
        let found = Vec::new();
        let mut typos = Self {
            english,
            typed,
            max,
            found,
        };
        let all = 0..english.len();
        let names = english.end_of(all.clone(), |word| word < b"a".as_slice());
        let words = if finds_names { all } else { names..all.end };
        let row = std::array::from_fn(|at| at as u8);
        if !words.is_empty() {
            typos.walk(words, 0, [&row, &row], false);
        }
        typos.found
    }

    /// `words`は、始めの`len`字が同じ語。`rows`は、1字前までとの違いと、`len`字との違い。
    /// 1つの違いは、抜けた字、余分な字、別の字、隣と入れ替わった字のどれか。
    fn walk(&mut self, mut words: Range<usize>, len: usize, rows: [&Row; 2], is_unfinished: bool) {
        let [before, row] = rows;
        let distance = row[self.typed.len()];
        let starts_unfinished = distance == 1 && !is_unfinished;
        if starts_unfinished {
            let unfinished = words.clone().map(|at| (1, true, self.english.at(at)));
            self.found.extend(unfinished);
        }
        if self.english.at(words.start).typed.len() == len {
            if distance <= self.max {
                let word = self.english.at(words.start);
                self.found.push((distance, false, word));
            }
            words.start += 1;
        }
        if words.is_empty() {
            return;
        }
        let max = if len < CAREFUL_LEN { 1 } else { self.max };
        let previous = (len.checked_sub(1)).map(|at| self.english.at(words.start).typed[at]);
        let letters = self.next_letters(max, previous, rows);
        while !words.is_empty() {
            let letter = self.english.at(words.start).typed[len];
            if letters & bit(letter) == 0 {
                let Some(next) = (letter..=b'z').find(|&next| letters & bit(next) != 0) else {
                    return;
                };
                words.start = (self.english).end_of(words.clone(), |word| word[len] < next);
                continue;
            }
            let end = (self.english).end_of(words.clone(), |word| word[len] <= letter);
            let next = self.next_row(len + 1, letter, previous, [before, row]);
            if next.iter().any(|&distance| distance <= max) {
                let is_unfinished = is_unfinished || starts_unfinished;
                self.walk(words.start..end, len + 1, [row, &next], is_unfinished);
            }
            words.start = end;
        }
    }

    /// 次に続いても、違いが`max`を超えない字。
    fn next_letters(&self, max: u8, previous: Option<u8>, [before, row]: [&Row; 2]) -> u32 {
        if row.iter().any(|&distance| distance < max) {
            return u32::MAX;
        }
        let is_swapped = |at: usize| {
            before[at] < max
                && previous.is_some_and(|previous| {
                    self.typed.get(at + 1) == Some(&previous.to_ascii_lowercase())
                })
        };
        (self.typed.iter().enumerate())
            .filter(|&(at, _)| row[at] == max || is_swapped(at))
            .fold(0, |letters, (_, &letter)| letters | bit(letter))
    }

    fn next_row(&self, len: usize, letter: u8, previous: Option<u8>, rows: [&Row; 2]) -> Row {
        let [before, row] = rows;
        let is = |at: usize, letter: u8| self.typed[at] == letter.to_ascii_lowercase();
        let mut next = [FAR; MAX_LEN + 1];
        // 長さが`max`より違えば、違いも`max`より多い。
        let max = usize::from(self.max);
        for at in len.saturating_sub(max)..=self.typed.len().min(len + max) {
            if at == 0 {
                next[0] = len as u8;
                continue;
            }
            let mut least = (row[at - 1] + u8::from(!is(at - 1, letter)))
                .min(row[at] + 1)
                .min(next[at - 1] + 1);
            if at > 1 && is(at - 2, letter) && previous.is_some_and(|previous| is(at - 1, previous))
            {
                least = least.min(before[at - 2] + 1);
            }
            next[at] = least;
        }
        next
    }
}

/// 英字を1ビットで表す。大文字と小文字は同じにする。
fn bit(letter: u8) -> u32 {
    1 << (letter & 31)
}
