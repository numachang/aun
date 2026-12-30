use std::collections::BTreeMap;
use std::io::{self, BufRead};

use crate::format;

const I8_SCALE: f32 = 127.0;
const MAX_DIMENSION: usize = 4096;
/// 長さ1に揃えて丸めたベクトルのコサインは、この範囲を超えない。壊れた値での桁あふれを防ぐ。
const MAX_COSINE_PERMILLE: i64 = 2000;

/// 語の順に並んだ単語ベクトル。
#[derive(Clone, Copy)]
pub(crate) struct WordVectors<'a> {
    strings: &'a [u8],
    words: &'a [[u8; 5]],
    values: &'a [u8],
    dimension: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Vector<'a>(&'a [u8]);

impl Vector<'_> {
    pub(crate) fn cosine_permille(self, other: Self) -> i32 {
        let dot: i32 = self
            .0
            .iter()
            .zip(other.0)
            .map(|(&a, &b)| i32::from(a as i8) * i32::from(b as i8))
            .sum();
        let permille = i64::from(dot) * 1000 / (I8_SCALE as i64 * I8_SCALE as i64);
        permille.clamp(-MAX_COSINE_PERMILLE, MAX_COSINE_PERMILLE) as i32
    }
}

impl<'a> WordVectors<'a> {
    pub(crate) fn new(
        strings: &'a [u8],
        words: &'a [[u8; 5]],
        values: &'a [u8],
        dimension: usize,
    ) -> Result<Self, String> {
        if !(1..=MAX_DIMENSION).contains(&dimension)
            || words.len().checked_mul(dimension) != Some(values.len())
        {
            return Err("辞書の単語ベクトルの件数が合わない".to_owned());
        }
        Ok(Self {
            strings,
            words,
            values,
            dimension,
        })
    }

    pub(crate) fn get(&self, word: &str) -> Option<Vector<'a>> {
        let row = format::find(self.words, self.strings, word)?;
        let start = row * self.dimension;
        self.values.get(start..start + self.dimension).map(Vector)
    }
}

pub(crate) struct Built {
    pub dimension: usize,
    pub rows: BTreeMap<Box<str>, Vec<u8>>,
}

/// `語数 次元`の行に`語 値 値 …`の行が続くテキストから、`keep`が選ぶ語を小さな形にする。
pub(crate) fn build(text: impl BufRead, keep: impl Fn(&str) -> bool) -> io::Result<Built> {
    let mut lines = text.lines();
    let header = lines.next().transpose()?.unwrap_or_default();
    let (count, dimension) = header
        .split_once(' ')
        .and_then(|(count, dimension)| {
            Some((
                count.parse::<usize>().ok()?,
                dimension.trim().parse::<usize>().ok()?,
            ))
        })
        .filter(|&(_, dimension)| (1..=MAX_DIMENSION).contains(&dimension))
        .ok_or_else(|| invalid("1行目が語数と次元ではない"))?;

    let mut read = 0;
    let mut rows = BTreeMap::new();
    let mut row = Vec::with_capacity(dimension);
    for line in lines {
        let line = line?;
        read += 1;
        let mut columns = line.trim_end().rsplitn(dimension + 1, ' ');
        row.clear();
        for column in columns.by_ref().take(dimension) {
            let value: f32 = column
                .parse()
                .map_err(|_| invalid(&format!("{}行目の値が読めない", read + 1)))?;
            row.push(value);
        }
        let word = columns
            .next()
            .filter(|_| row.len() == dimension)
            .ok_or_else(|| invalid(&format!("{}行目の値が足りない", read + 1)))?;
        let length = row.iter().map(|value| value * value).sum::<f32>().sqrt();
        if !keep(word) || !length.is_normal() {
            continue;
        }
        let values = row
            .iter()
            .rev()
            .map(|value| (value / length * I8_SCALE).round() as i8 as u8)
            .collect();
        rows.insert(Box::from(word), values);
    }
    if read != count {
        return Err(invalid(&format!("語が{count}ではなく{read}ある")));
    }
    Ok(Built { dimension, rows })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

#[cfg(test)]
mod tests {
    use crate::Dictionary;
    use crate::dictionary::Sources;
    use crate::dictionary::tests::{EMPTY, open};

    #[test]
    fn keeps_the_direction_of_the_chosen_words() {
        let words = "ひがし\t0\t0\t0\t東\nきた\t0\t0\t0\t北";
        let dictionary = open(
            Sources { words, ..EMPTY },
            "3 2\n東 3 0\n捨 1 1\n北 0 0.5 \n",
        );
        let vectors = dictionary.tables().vectors;
        let closeness = |a, b| Some(vectors.get(a)?.cosine_permille(vectors.get(b)?));
        assert_eq!(closeness("東", "東"), Some(1000));
        assert_eq!(closeness("東", "北"), Some(0));
        assert!(vectors.get("捨").is_none());
    }

    #[test]
    fn rejects_malformed_text() {
        for text in [
            "",
            "1\n東 1 0",
            "1 0\n東",
            "1 2\n東 1",
            "1 2\n東 1 x",
            "2 2\n東 1 0",
        ] {
            assert!(
                Dictionary::build(EMPTY, text.as_bytes()).is_err(),
                "{text:?}"
            );
        }
    }
}
