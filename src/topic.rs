use std::collections::BTreeSet;
use std::ops::Range;

use crate::vectors::{Vector, WordVectors};

/// これより近くない語は、手がかりにしない。コサインの1000倍。
const CLOSENESS_FLOOR: i32 = 300;
/// 下限を超えた近さ1あたりに下げるコスト。
const DISCOUNT_PER_CLOSENESS: i32 = 10;
const MAX_CLUE_DISTANCE: usize = 200;
const MAX_CONTEXT_CHARS: usize = 200;
const MAX_CONTEXT_WORD_CHARS: usize = 20;

/// 1回目の変換で区切った語。
pub(crate) struct Chosen<'a> {
    pub keys: Range<usize>,
    pub surface: &'a str,
}

struct Clue<'a> {
    vector: Vector<'a>,
    /// 直前の文脈から取った手がかりにはない。
    keys: Option<Range<usize>>,
}

/// 直前の文脈と1回目の変換結果から分かる、話題の手がかり。
pub(crate) struct Topic<'a> {
    vectors: &'a WordVectors,
    keys: &'a str,
    clues: Vec<Clue<'a>>,
    starts: BTreeSet<usize>,
    ends: BTreeSet<usize>,
    kana_spans: BTreeSet<(usize, usize)>,
}

impl<'a> Topic<'a> {
    pub(crate) fn new(
        vectors: &'a WordVectors,
        context: &'a str,
        keys: &'a str,
        chosen: &[Chosen<'a>],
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
            starts: chosen.iter().map(|word| word.keys.start).collect(),
            ends: chosen.iter().map(|word| word.keys.end).collect(),
            kana_spans: chosen
                .iter()
                .filter(|word| word.surface.chars().all(is_kana))
                .map(|word| (word.keys.start, word.keys.end))
                .collect(),
        }
    }

    /// 打鍵の`span`を`surface`にする候補の、下げるコスト。
    pub(crate) fn discount(&self, span: Range<usize>, surface: &str) -> i32 {
        // 同じ読みの語どうしに差をつけるためのもの。区切りを細かくして下げる回数を稼いだり、
        // かなで書く語を漢字にしたりしないようにする。
        if self.clues.is_empty()
            || !self.starts.contains(&span.start)
            || !self.ends.contains(&span.end)
            || self.kana_spans.contains(&(span.start, span.end))
        {
            return 0;
        }
        let Some(vector) = clue_vector(self.vectors, surface) else {
            return 0;
        };
        // 一番近い手がかりだけを使う。足し合わせると、無関係な文脈でも隣の語の手がかりに勝ちやすい。
        let nearest = self
            .clues
            .iter()
            .filter(|clue| {
                clue.keys
                    .as_ref()
                    .is_none_or(|keys| self.is_evidence(keys, &span))
            })
            .map(|clue| vector.closeness(clue.vector))
            .max();
        nearest.map_or(0, |closeness| {
            (closeness - CLOSENESS_FLOOR).max(0) * DISCOUNT_PER_CLOSENESS
        })
    }

    fn is_evidence(&self, clue: &Range<usize>, span: &Range<usize>) -> bool {
        let apart = (span.start.checked_sub(clue.end)).or_else(|| clue.start.checked_sub(span.end));
        // 同じ打鍵の語は同じ迷いを抱えているので、1回目の選び方を裏付けることにはならない。
        apart.is_some_and(|apart| apart <= MAX_CLUE_DISTANCE)
            && self.keys[clue.clone()] != self.keys[span.clone()]
    }
}

fn is_kana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
}

/// ひらがなだけの語や記号は、話題を表さないものとして扱う。
fn clue_vector<'a>(vectors: &'a WordVectors, word: &str) -> Option<Vector<'a>> {
    let meaningful = word.chars().any(|c| c.is_alphabetic() && !is_kana(c));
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
