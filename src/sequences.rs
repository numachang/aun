use std::collections::HashMap;
use std::hash::{BuildHasherDefault, DefaultHasher, Hash, Hasher};
use std::thread;

/// Mozcのコストと同じく、確率の自然対数に-500を掛けた値をコストにする。
const COST_SCALE: f64 = 500.0;
const BACKOFF_COST: i32 = 500;

#[derive(Default)]
struct PassthroughHasher(u64);

impl Hasher for PassthroughHasher {
    fn write(&mut self, _: &[u8]) {
        unreachable!("鍵はu64だけ");
    }

    fn write_u64(&mut self, key: u64) {
        self.0 = key;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type Counts = HashMap<u64, u64, BuildHasherDefault<PassthroughHasher>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct History<'a> {
    pub second_last: Option<&'a str>,
    pub last: Option<&'a str>,
}

#[derive(Default)]
pub struct WordSequences {
    pairs: Counts,
    triples: Counts,
    totals_by_first_word: Counts,
}

impl WordSequences {
    /// 2語と3語の並びを、それぞれ`語 語<Tab>回数`と`語 語 語<Tab>回数`の行から読む。
    pub fn parse(pairs: &str, triples: &str) -> Result<Self, String> {
        thread::scope(|scope| {
            let triples = scope.spawn(|| {
                let mut counts = Counts::default();
                for line in triples.lines() {
                    let (words, count): ([&str; 3], u64) = columns(line)?;
                    counts.insert(key(&words), count);
                }
                Ok::<_, String>(counts)
            });
            let mut sequences = Self::default();
            for line in pairs.lines() {
                let ([first, second], count) = columns(line)?;
                sequences.pairs.insert(key(&[first, second]), count);
                *sequences
                    .totals_by_first_word
                    .entry(key(&[first]))
                    .or_default() += count;
            }
            sequences.triples = triples.join().expect("並びを読むスレッドが異常終了した")?;
            Ok(sequences)
        })
    }

    /// 後の語のコストに影響しない語は残さず、同じ結果になる経路をまとめられるようにする。
    pub(crate) fn history_after<'a>(&self, history: History<'a>, word: &'a str) -> History<'a> {
        History {
            second_last: history
                .last
                .filter(|last| self.pairs.contains_key(&key(&[last, word]))),
            last: Some(word).filter(|word| self.totals_by_first_word.contains_key(&key(&[word]))),
        }
    }

    pub(crate) fn cost(&self, history: History<'_>, word: &str) -> Option<i32> {
        let last = history.last?;
        // 頻度で足切りしたデータでは、3語の並びがあれば後ろの2語の並びもある。
        let pair = *self.pairs.get(&key(&[last, word]))?;
        if let Some(second_last) = history.second_last
            && let Some(&triple) = self.triples.get(&key(&[second_last, last, word]))
            && let Some(&context) = self.pairs.get(&key(&[second_last, last]))
        {
            return Some(cost_of(triple, context));
        }
        let total = self.totals_by_first_word[&key(&[last])];
        Some(cost_of(pair, total) + BACKOFF_COST)
    }
}

fn cost_of(count: u64, context: u64) -> i32 {
    (-COST_SCALE * (count as f64 / context as f64).ln()).round() as i32
}

fn key(words: &[&str]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for word in words {
        word.hash(&mut hasher);
    }
    hasher.finish()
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

    #[test]
    fn prefers_three_words_over_two() {
        let sequences = WordSequences::parse("a b\t100\nb c\t10\nb d\t90", "a b c\t100").unwrap();
        let cost = |second_last, last, word| sequences.cost(History { second_last, last }, word);
        assert_eq!(cost(Some("a"), Some("b"), "c"), Some(0));
        assert!(cost(None, Some("b"), "c") > cost(None, Some("b"), "d"));
        assert!(cost(None, Some("b"), "d") > Some(0));
        assert_eq!(cost(Some("a"), Some("b"), "e"), None);
        assert_eq!(cost(None, None, "c"), None);
    }

    #[test]
    fn rejects_lines_of_another_length() {
        assert!(WordSequences::parse("a b c\t1", "").is_err());
        assert!(WordSequences::parse("", "a b\t1").is_err());
        assert!(WordSequences::parse("a b\tmany", "").is_err());
    }
}
