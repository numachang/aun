use std::collections::BTreeMap;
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
    vectors: &'a WordVectors,
    keys: &'a str,
    clues: Vec<Clue<'a>>,
    first_pass: BTreeMap<(usize, usize), &'a str>,
}

impl<'a> Topic<'a> {
    pub(crate) fn new(
        vectors: &'a WordVectors,
        context: &'a str,
        keys: &'a str,
        chosen: &[FirstPassWord<'a>],
    ) -> Self {
        let mut clues = context_clues(vectors, context);
        clues.extend(chosen.iter().filter_map(|word| {
            Some(Clue {
                vector: clue_vector(vectors, word.surface)?,
                keys: Some(word.keys.clone()),
            })
        }));
        Self {
            vectors,
            keys,
            clues,
            first_pass: chosen
                .iter()
                .map(|word| ((word.keys.start, word.keys.end), word.surface))
                .collect(),
        }
    }

    pub(crate) fn keeps_first_pass(&self, span: Range<usize>, surface: &str) -> bool {
        self.first_pass
            .get(&(span.start, span.end))
            .is_some_and(|first| surface == *first || !first.chars().all(is_hiragana))
    }

    pub(crate) fn discount(&self, span: Range<usize>, surface: &str) -> i32 {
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

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
}

fn clue_vector<'a>(vectors: &'a WordVectors, word: &str) -> Option<Vector<'a>> {
    let meaningful = word.chars().any(|c| c.is_alphabetic() && !is_hiragana(c));
    vectors.get(word).filter(|_| meaningful)
}

fn context_clues<'a>(vectors: &'a WordVectors, context: &'a str) -> Vec<Clue<'a>> {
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
