use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use crate::format;

/// Mozcのコストと同じく、確率の自然対数に-500を掛けた値をコストにする。
const COST_SCALE: f64 = 500.0;
const BACKOFF_COST: i32 = 500;

/// 次の語の番号とコスト。
const ROW_LEN: usize = 3 + 2;

/// 並びに出る語の番号。表記のバイト順に振る。経路の状態の順が、同じコストのときの結果に出るため。
pub(crate) type WordId = u32;

/// 並びに出ない語の番号の代わりに書く値。番号は3バイトで書く。
pub(crate) const NO_WORD_ID: WordId = 0xff_ffff;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct History {
    /// 2語前と直前の語の、`pairs`の行。3語の並びが続くときだけ入る。
    pair: Option<usize>,
    last: Option<WordId>,
}

/// 語の並びのコストの表。
///
/// `words`は語ごとの「`pairs`の行の始まり(u32)、並びの最初の語か(u8)」で、終わりの1件が続く。
/// `pairs`は最初の語ごと、`triples`は`pairs`の行ごとに、次の語の番号順に並ぶ。
/// `pair_triples`は`pairs`の行ごとの`triples`の行の始まりで、終わりの1件が続く。
#[derive(Clone, Copy)]
pub(crate) struct WordSequences<'a> {
    words: &'a [[u8; 5]],
    pairs: &'a [[u8; ROW_LEN]],
    pair_triples: &'a [[u8; 4]],
    triples: &'a [[u8; ROW_LEN]],
}

impl<'a> WordSequences<'a> {
    pub(crate) fn new(
        words: &'a [u8],
        pairs: &'a [u8],
        pair_triples: &'a [u8],
        triples: &'a [u8],
    ) -> Result<Self, String> {
        let sequences = Self {
            words: format::records(words)?,
            pairs: format::records(pairs)?,
            pair_triples: format::records(pair_triples)?,
            triples: format::records(triples)?,
        };
        if sequences.words.is_empty() || sequences.pair_triples.len() != sequences.pairs.len() + 1 {
            return Err("辞書の語の並びの件数が合わない".to_owned());
        }
        Ok(sequences)
    }

    /// `word`を続けたときの、次の語のための履歴と、並びにあれば`word`のコスト。
    ///
    /// 後の語のコストに影響しない語は残さず、同じ結果になる経路をまとめられるようにする。
    pub(crate) fn follow(&self, history: History, word: Option<WordId>) -> (History, Option<i32>) {
        let Some(word) = word else {
            return (History::default(), None);
        };
        // 頻度で足切りしたデータでは、3語の並びがあれば後ろの2語の並びもある。
        let pair = history.last.and_then(|last| self.pair(last, word));
        let next = History {
            pair: pair.filter(|&pair| !self.triples_after(pair).is_empty()),
            last: Some(word).filter(|&word| {
                self.words
                    .get(word as usize)
                    .is_some_and(|record| record[4] != 0)
            }),
        };
        let cost = pair.map(|pair| {
            let triple = history.pair.and_then(|context| self.triple(context, word));
            match triple {
                Some(triple) => cost_in(&self.triples[triple]),
                None => cost_in(&self.pairs[pair]) + BACKOFF_COST,
            }
        });
        (next, cost)
    }

    fn pair(&self, first: WordId, second: WordId) -> Option<usize> {
        let start = |at: usize| Some(format::u32_at(self.words.get(at)?, 0) as usize);
        let first = first as usize;
        search(self.pairs, start(first)?, start(first + 1)?, second)
    }

    fn triple(&self, pair: usize, third: WordId) -> Option<usize> {
        let Range { start, end } = self.triples_after(pair);
        search(self.triples, start, end, third)
    }

    fn triples_after(&self, pair: usize) -> Range<usize> {
        let start = |at: usize| u32::from_le_bytes(self.pair_triples[at]) as usize;
        start(pair)..start(pair + 1)
    }
}

fn search(rows: &[[u8; ROW_LEN]], start: usize, end: usize, next: WordId) -> Option<usize> {
    let row = rows.get(start..end)?;
    let at = row
        .binary_search_by_key(&next, |record| format::u24_at(record, 0))
        .ok()?;
    Some(start + at)
}

fn cost_in(record: &[u8; ROW_LEN]) -> i32 {
    format::i16_at(record, 3).into()
}

pub(crate) struct Built<'a> {
    pub ids: HashMap<&'a str, WordId>,
    pub words: Vec<u8>,
    pub pairs: Vec<u8>,
    pub pair_triples: Vec<u8>,
    pub triples: Vec<u8>,
}

pub(crate) fn build<'a>(
    surfaces: &BTreeSet<&'a str>,
    pair_lines: &str,
    triple_lines: &str,
) -> Result<Built<'a>, String> {
    let surfaces: Vec<&str> = surfaces.iter().copied().collect();
    let index: HashMap<&str, u32> = surfaces.iter().copied().zip(0..).collect();

    let mut totals = vec![None; surfaces.len()];
    let mut used = vec![false; surfaces.len()];
    let mut pairs = Vec::new();
    for line in pair_lines.lines() {
        let ([first, second], count) = columns(line)?;
        let Some(&first) = index.get(first) else {
            continue;
        };
        *totals[first as usize].get_or_insert(0) += count;
        used[first as usize] = true;
        if let Some(&second) = index.get(second) {
            used[second as usize] = true;
            pairs.push(((first, second), count));
        }
    }

    let mut ids = HashMap::new();
    let mut id_of = vec![None; surfaces.len()];
    let mut totals_by_id: Vec<Option<u64>> = Vec::new();
    for (at, &surface) in surfaces.iter().enumerate() {
        if !used[at] {
            continue;
        }
        let id = u32::try_from(totals_by_id.len())
            .ok()
            .filter(|&id| id < NO_WORD_ID)
            .ok_or("並びに出る語が多すぎる")?;
        ids.insert(surface, id);
        id_of[at] = Some(id);
        totals_by_id.push(totals[at]);
    }
    for ((first, second), _) in &mut pairs {
        let id = |at: u32| id_of[at as usize].expect("使う語には番号がある");
        (*first, *second) = (id(*first), id(*second));
    }
    keep_last(&mut pairs);

    let mut triples = Vec::new();
    for line in triple_lines.lines() {
        let ([first, second, third], count) = columns(line)?;
        let id = |word| ids.get(word).copied();
        if let (Some(first), Some(second), Some(third)) = (id(first), id(second), id(third))
            && let Ok(pair) = pairs.binary_search_by_key(&(first, second), |&(words, _)| words)
        {
            triples.push(((pair, third), count));
        }
    }
    keep_last(&mut triples);

    let mut words = Vec::new();
    let mut next = 0;
    for (id, total) in (0..).zip(&totals_by_id) {
        format::push_u32(&mut words, next)?;
        words.push(u8::from(total.is_some()));
        next += pairs[next..]
            .iter()
            .take_while(|((first, _), _)| *first == id)
            .count();
    }
    format::push_u32(&mut words, next)?;
    words.push(0);

    let mut pair_rows = Vec::with_capacity(pairs.len() * ROW_LEN);
    for &((first, second), count) in &pairs {
        let total = totals_by_id[first as usize].expect("並びの最初の語には合計がある");
        push_row(&mut pair_rows, second, cost_of(count, total)?);
    }

    let mut pair_triples = Vec::with_capacity((pairs.len() + 1) * 4);
    let mut triple_rows = Vec::with_capacity(triples.len() * ROW_LEN);
    let mut next = 0;
    for (pair, &(_, context)) in pairs.iter().enumerate() {
        format::push_u32(&mut pair_triples, next)?;
        for &((_, third), count) in triples[next..]
            .iter()
            .take_while(|((of, _), _)| *of == pair)
        {
            push_row(&mut triple_rows, third, cost_of(count, context)?);
            next += 1;
        }
    }
    format::push_u32(&mut pair_triples, next)?;

    Ok(Built {
        ids,
        words,
        pairs: pair_rows,
        pair_triples,
        triples: triple_rows,
    })
}

fn keep_last<K: Copy + Ord>(rows: &mut Vec<(K, u64)>) {
    rows.sort_by_key(|&(key, _)| key);
    rows.dedup_by(|later, earlier| {
        let same = later.0 == earlier.0;
        if same {
            earlier.1 = later.1;
        }
        same
    });
}

fn push_row(rows: &mut Vec<u8>, next: WordId, cost: i16) {
    format::push_u24(rows, next);
    rows.extend_from_slice(&cost.to_le_bytes());
}

fn cost_of(count: u64, context: u64) -> Result<i16, String> {
    let cost = (-COST_SCALE * (count as f64 / context as f64).ln()).round() as i32;
    i16::try_from(cost).map_err(|_| format!("語の並びのコストが大きすぎる: {count}/{context}"))
}

fn columns<const N: usize>(line: &str) -> Result<([&str; N], u64), String> {
    let malformed = || format!("語の並びの行が読めない: {line}");
    let (words, count) = line.split_once('\t').ok_or_else(malformed)?;
    let mut words = words.split(' ');
    let mut taken = [""; N];
    for word in &mut taken {
        *word = words.next().ok_or_else(malformed)?;
    }
    match (words.next(), count.parse()) {
        (None, Ok(count)) => Ok((taken, count)),
        _ => Err(malformed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dictionary;
    use crate::dictionary::tests::{EMPTY, NO_VECTORS, open};
    use crate::dictionary::{Sources, Tables};

    fn id(tables: &Tables, reading: &str) -> Option<WordId> {
        let japanese = tables.japanese;
        let prefix = japanese.extend(&japanese.all(), reading)?;
        japanese.exact_words(&prefix).next()?.id
    }

    #[test]
    fn prefers_three_words_over_two() {
        let words = "a\t0\t0\t0\ta\nb\t0\t0\t0\tb\nc\t0\t0\t0\tc\nd\t0\t0\t0\td\ne\t0\t0\t0\te";
        let dictionary = open(
            Sources {
                words,
                pairs: "a b\t100\nb c\t10\nb d\t90",
                triples: "a b c\t100",
                ..EMPTY
            },
            NO_VECTORS,
        );
        let tables = dictionary.tables();
        let cost = |second_last: Option<&str>, last: Option<&str>, word| {
            let words = [second_last, last].into_iter().flatten();
            let history = words.fold(History::default(), |history, reading| {
                tables.sequences.follow(history, id(&tables, reading)).0
            });
            tables.sequences.follow(history, id(&tables, word)).1
        };
        assert_eq!(cost(Some("a"), Some("b"), "c"), Some(0));
        assert!(cost(None, Some("b"), "c") > cost(None, Some("b"), "d"));
        assert!(cost(None, Some("b"), "d") > Some(0));
        assert_eq!(cost(Some("a"), Some("b"), "e"), None);
        assert_eq!(cost(None, None, "c"), None);
    }

    #[test]
    fn words_outside_the_dictionary_still_count() {
        let words = "a\t0\t0\t0\ta\nb\t0\t0\t0\tb";
        let cost = |pairs| {
            let dictionary = open(
                Sources {
                    words,
                    pairs,
                    ..EMPTY
                },
                NO_VECTORS,
            );
            let tables = dictionary.tables();
            let (after_a, _) = tables
                .sequences
                .follow(History::default(), id(&tables, "a"));
            assert_eq!(after_a.last, id(&tables, "a"));
            tables.sequences.follow(after_a, id(&tables, "b")).1
        };
        assert!(cost("a b\t1\na x\t99") > cost("a b\t1"));
        assert_eq!(cost("a x\t99"), None);
    }

    #[test]
    fn forgets_the_second_last_word_when_no_three_words_follow() {
        let words = "a\t0\t0\t0\ta\nb\t0\t0\t0\tb\nc\t0\t0\t0\tc\nd\t0\t0\t0\td";
        let dictionary = open(
            Sources {
                words,
                pairs: "a c\t10\nb c\t10\nd c\t10\nc d\t10",
                triples: "d c d\t10",
                ..EMPTY
            },
            NO_VECTORS,
        );
        let tables = dictionary.tables();
        let after = |words: [&str; 2]| {
            words.iter().fold(History::default(), |history, word| {
                tables.sequences.follow(history, id(&tables, word)).0
            })
        };
        assert_eq!(after(["a", "c"]), after(["b", "c"]));
        assert_ne!(after(["a", "c"]), after(["d", "c"]));
    }

    #[test]
    fn rejects_lines_of_another_length() {
        for (pairs, triples) in [("a b c\t1", ""), ("", "a b\t1"), ("a b\tmany", "")] {
            let sources = Sources {
                pairs,
                triples,
                ..EMPTY
            };
            assert!(Dictionary::build(sources, NO_VECTORS.as_bytes()).is_err());
        }
    }
}
