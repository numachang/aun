use std::collections::HashMap;
use std::ops::Range;

pub(crate) type PosId = u16;

pub(crate) struct Word<'a> {
    pub reading: &'a str,
    pub left: PosId,
    pub right: PosId,
    pub cost: i32,
    pub surface: &'a str,
}

struct Entry {
    left: PosId,
    right: PosId,
    cost: i32,
    reading: Range<u32>,
    surface: Range<u32>,
}

pub struct Japanese {
    text: String,
    entries: Vec<Entry>,
}

#[derive(Clone)]
pub(crate) struct Prefix {
    entries: Range<usize>,
    len: usize,
}

impl Japanese {
    /// `読み<Tab>左の品詞<Tab>右の品詞<Tab>コスト<Tab>表記`の行を読む。
    pub fn parse(text: String) -> Result<Self, String> {
        let base = text.as_ptr() as usize;
        let range = |part: &str| {
            let start = (part.as_ptr() as usize - base) as u32;
            start..start + part.len() as u32
        };
        let mut entries = text
            .lines()
            .map(|line| {
                let mut columns = line.split('\t');
                let mut next = || {
                    columns
                        .next()
                        .ok_or_else(|| format!("列が足りない: {line}"))
                };
                Ok(Entry {
                    reading: range(next()?),
                    left: number(next()?)?,
                    right: number(next()?)?,
                    cost: number(next()?)?,
                    surface: range(next()?),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        entries.sort_by(|a, b| slice(&text, &a.reading).cmp(slice(&text, &b.reading)));
        Ok(Self { text, entries })
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .map(|entry| slice(&self.text, &entry.surface))
    }

    pub(crate) fn all(&self) -> Prefix {
        Prefix {
            entries: 0..self.entries.len(),
            len: 0,
        }
    }

    pub(crate) fn extend(&self, prefix: &Prefix, kana: &str) -> Option<Prefix> {
        let within = &self.entries[prefix.entries.clone()];
        let rest = |entry: &Entry| &slice(&self.text, &entry.reading)[prefix.len..];
        let start = within.partition_point(|entry| rest(entry) < kana);
        let count = within[start..].partition_point(|entry| rest(entry).starts_with(kana));
        let first = prefix.entries.start + start;
        (count > 0).then_some(Prefix {
            entries: first..first + count,
            len: prefix.len + kana.len(),
        })
    }

    pub(crate) fn exact_words(&self, prefix: &Prefix) -> impl Iterator<Item = Word<'_>> {
        let len = prefix.len;
        self.entries[prefix.entries.clone()]
            .iter()
            .take_while(move |entry| entry.reading.len() == len)
            .map(|entry| Word {
                reading: slice(&self.text, &entry.reading),
                left: entry.left,
                right: entry.right,
                cost: entry.cost,
                surface: slice(&self.text, &entry.surface),
            })
    }
}

fn slice<'a>(text: &'a str, range: &Range<u32>) -> &'a str {
    &text[range.start as usize..range.end as usize]
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("数値ではない: {text}"))
}

pub struct Connections {
    size: usize,
    costs: Vec<i16>,
}

impl Connections {
    /// 1行目が品詞の数、2行目以降がコストの表を読む。
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        let size = number(lines.next().unwrap_or_default())?;
        let costs = lines.map(number).collect::<Result<Vec<_>, _>>()?;
        if costs.len() != size * size {
            return Err(format!(
                "コストの数が{size}×{size}と合わない: {}",
                costs.len()
            ));
        }
        Ok(Self { size, costs })
    }

    #[cfg(test)]
    pub(crate) fn zero_cost(size: usize) -> Self {
        Self {
            size,
            costs: vec![0; size * size],
        }
    }

    pub(crate) fn cost(&self, right_of_left: PosId, left_of_right: PosId) -> i32 {
        self.costs[right_of_left as usize * self.size + left_of_right as usize].into()
    }
}

/// 英単語と、よく使われる度合いの段階。段階は小さいほどよく使う。
#[derive(Default)]
pub struct English {
    levels: HashMap<String, u8>,
}

impl English {
    /// SCOWLの1ファイル分の単語を足す。
    pub fn add(&mut self, level: u8, words: &str) {
        for word in words.lines() {
            let known = self.levels.entry(word.to_owned()).or_insert(level);
            *known = level.min(*known);
        }
    }

    /// 大文字を含む打ち方は、小文字の単語にも当てはまる。
    pub fn contains(&self, word: &str) -> bool {
        self.level(word).is_some()
    }

    pub(crate) fn level(&self, word: &str) -> Option<u8> {
        self.levels
            .get(word)
            .or_else(|| self.levels.get(&word.to_ascii_lowercase()))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrows_words_by_reading() {
        let words = "さけ\t1\t1\t10\t酒\nさ\t1\t1\t10\t差\nさけぶ\t1\t1\t10\t叫ぶ";
        let dictionary = Japanese::parse(words.to_owned()).unwrap();
        let surfaces = |prefix: &Prefix| -> Vec<_> {
            dictionary
                .exact_words(prefix)
                .map(|word| word.surface)
                .collect()
        };
        let sa = dictionary.extend(&dictionary.all(), "さ").unwrap();
        assert_eq!(surfaces(&sa), ["差"]);
        let sake = dictionary.extend(&sa, "け").unwrap();
        assert_eq!(surfaces(&sake), ["酒"]);
        assert!(dictionary.extend(&sake, "の").is_none());
    }

    #[test]
    fn finds_english_by_case() {
        let mut english = English::default();
        english.add(50, "API\nslack");
        english.add(10, "slack");
        assert_eq!(english.level("Slack"), Some(10));
        assert_eq!(english.level("API"), Some(50));
        assert_eq!(english.level("api"), None);
    }

    #[test]
    fn reads_connections_from_left_to_right() {
        let connections = Connections::parse("2\n0\n1\n2\n3\n").unwrap();
        assert_eq!(connections.cost(0, 1), 1);
        assert_eq!(connections.cost(1, 0), 2);
        assert!(Connections::parse("2\n0\n1\n").is_err());
    }
}
