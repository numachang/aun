use std::collections::BTreeSet;
use std::ops::Range;

use crate::vectors::{Vector, WordVectors};

const MIN_COSINE_PERMILLE: i32 = 300;
const DISCOUNT_PER_PERMILLE: i32 = 10;
const MAX_CLUE_DISTANCE: usize = 200;
const MAX_CONTEXT_CHARS: usize = 200;
const MAX_CONTEXT_WORD_CHARS: usize = 20;

pub(crate) struct FirstPassWord<'a> {
    pub keys: Range<usize>,
    pub surface: &'a str,
}

struct Clue<'a> {
    vector: Vector<'a>,
    keys: Option<Range<usize>>,
}

pub(crate) struct Topic<'a> {
    vectors: WordVectors<'a>,
    keys: &'a str,
    clues: Vec<Clue<'a>>,
    starts: BTreeSet<usize>,
    ends: BTreeSet<usize>,
    hiragana_spans: BTreeSet<(usize, usize)>,
}

impl<'a> Topic<'a> {
    pub(crate) fn new(
        vectors: WordVectors<'a>,
        context: &'a str,
        keys: &'a str,
        chosen: &[FirstPassWord<'a>],
    ) -> Self {
        let mut clues = context_clues(vectors, context);
        clues.extend(chosen.iter().flat_map(|word| {
            word_vectors(vectors, word.surface)
                .into_iter()
                .map(|vector| Clue {
                    vector,
                    keys: Some(word.keys.clone()),
                })
        }));
        Self {
            vectors,
            keys,
            clues,
            starts: chosen.iter().map(|word| word.keys.start).collect(),
            ends: chosen.iter().map(|word| word.keys.end).collect(),
            hiragana_spans: chosen
                .iter()
                .filter(|word| word.surface.chars().all(is_hiragana))
                .map(|word| (word.keys.start, word.keys.end))
                .collect(),
        }
    }

    pub(crate) fn discount(&self, span: Range<usize>, surface: &str) -> i32 {
        if self.clues.is_empty()
            || !self.starts.contains(&span.start)
            || !self.ends.contains(&span.end)
            || self.hiragana_spans.contains(&(span.start, span.end))
        {
            return 0;
        }
        let Some(vector) = clue_vector(self.vectors, surface) else {
            return 0;
        };
        let nearest = self
            .clues
            .iter()
            .filter(|clue| {
                clue.keys
                    .as_ref()
                    .is_none_or(|keys| self.is_evidence(keys, &span))
            })
            .map(|clue| vector.cosine_permille(clue.vector))
            .max();
        nearest.map_or(0, |cosine| {
            (cosine - MIN_COSINE_PERMILLE).max(0) * DISCOUNT_PER_PERMILLE
        })
    }

    fn is_evidence(&self, clue: &Range<usize>, span: &Range<usize>) -> bool {
        let apart = (span.start.checked_sub(clue.end)).or_else(|| clue.start.checked_sub(span.end));
        apart.is_some_and(|apart| apart <= MAX_CLUE_DISTANCE)
            && self.keys[clue.clone()] != self.keys[span.clone()]
    }
}

pub(crate) fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
}

fn clue_vector<'a>(vectors: WordVectors<'a>, word: &str) -> Option<Vector<'a>> {
    let meaningful = word.chars().any(|c| c.is_alphabetic() && !is_hiragana(c));
    // 大文字に直した名前も、小文字の綴りのベクトルで引けるようにする。
    let vector = || {
        let lowercase = || vectors.get(&word.to_ascii_lowercase());
        vectors.get(word).or_else(lowercase)
    };
    meaningful.then(vector).flatten()
}

/// 「Google Cloud」のような名前にベクトルがなければ、中の語ごとに引く。
fn word_vectors<'a>(vectors: WordVectors<'a>, surface: &str) -> Vec<Vector<'a>> {
    match clue_vector(vectors, surface) {
        Some(vector) => vec![vector],
        None if surface.contains(' ') => surface
            .split(' ')
            .filter_map(|word| clue_vector(vectors, word))
            .collect(),
        None => Vec::new(),
    }
}

fn context_clues<'a>(vectors: WordVectors<'a>, context: &'a str) -> Vec<Clue<'a>> {
    let recent = context
        .char_indices()
        .rev()
        .nth(MAX_CONTEXT_CHARS - 1)
        .map_or(0, |(at, _)| at);
    let mut rest = &context[recent..];
    let mut clues = Vec::new();
    while let Some(first) = rest.chars().next() {
        let len = if first.is_ascii_alphabetic() {
            rest.find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len())
        } else {
            rest.char_indices()
                .take(MAX_CONTEXT_WORD_CHARS)
                .map(|(at, c)| at + c.len_utf8())
                .filter(|&end| vectors.get(&rest[..end]).is_some())
                .last()
                .unwrap_or(first.len_utf8())
        };
        let (surface, after) = rest.split_at(len);
        clues.extend(clue_vector(vectors, surface).map(|vector| Clue { vector, keys: None }));
        rest = after;
    }
    clues
}
