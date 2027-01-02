//! 書きかけか打ち間違いの綴りから、打とうとした英単語を探す。

use std::collections::BTreeSet;

use crate::dictionary::English;
use crate::romaji::read;

/// これより短い綴りには、合う語が多すぎる。
pub(crate) const MIN_LEN: usize = 4;
pub(crate) const MAX_LEN: usize = 20;
const MIN_TYPO_LEN: usize = 6;
const MIN_TWO_TYPOS_LEN: usize = 8;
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
        let typo = Typo::new(typed_lower.as_bytes());
        found = (english.starting_with(""))
            .filter_map(|entry| {
                let is_name = entry.typed.first()?.is_ascii_uppercase();
                if is_name && !is_capitalized {
                    return None;
                }
                let (distance, is_unfinished) = typo.compare(entry.typed)?;
                Some((distance, is_unfinished, entry))
            })
            .collect();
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

struct Typo<'a> {
    typed: &'a [u8],
    letters: u32,
    max: usize,
}

impl<'a> Typo<'a> {
    fn new(typed: &'a [u8]) -> Self {
        Self {
            typed,
            letters: letters(typed),
            max: match typed.len() {
                ..MIN_TYPO_LEN => 0,
                MIN_TYPO_LEN..MIN_TWO_TYPOS_LEN => 1,
                _ => 2,
            },
        }
    }

    /// 違いの数と、書きかけの語か。1つの違いは、抜けた字、余分な字、別の字、隣と入れ替わった字のどれか。
    fn compare(&self, word: &[u8]) -> Option<(usize, bool)> {
        let Self { typed, max, .. } = *self;
        if max == 0 || word.len() + max < typed.len() {
            return None;
        }
        let near = &word[..word.len().min(typed.len() + max)];
        let is_far = (self.letters & !letters(near)).count_ones() as usize > max;
        if is_far || !is_word(word) {
            return None;
        }
        // `rows[i][j]`は、`typed`の始めのi字と、語の始めのj字の違い。
        let mut rows = [[0; MAX_LEN + 3]; MAX_LEN + 1];
        rows[0] = std::array::from_fn(|at| at);
        for (i, &key) in typed.iter().enumerate() {
            rows[i + 1][0] = i + 1;
            for (j, letter) in near.iter().map(u8::to_ascii_lowercase).enumerate() {
                let mut least = (rows[i][j] + usize::from(key != letter))
                    .min(rows[i][j + 1] + 1)
                    .min(rows[i + 1][j] + 1);
                if i > 0
                    && j > 0
                    && key == near[j - 1].to_ascii_lowercase()
                    && typed[i - 1] == letter
                {
                    least = least.min(rows[i - 1][j - 1] + 1);
                }
                rows[i + 1][j + 1] = least;
            }
        }
        let last = &rows[typed.len()][..=near.len()];
        if near.len() == word.len() && last[near.len()] <= max {
            return Some((last[near.len()], false));
        }
        last.contains(&1).then_some((1, true))
    }
}

/// 使われている英字を、1ビットずつで表す。
fn letters(word: &[u8]) -> u32 {
    (word.iter()).fold(0, |letters, byte| letters | 1 << (byte & 31))
}
