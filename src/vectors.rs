use std::collections::HashMap;
use std::io::{self, BufRead, Write};

const MAGIC: &[u8] = b"aunvec1\n";
const HEADER_LEN: usize = MAGIC.len() + 3 * 4;
/// 長さ1のベクトルの成分に掛けて、i8にする値。
const UNIT: f32 = 127.0;
const MAX_DIMENSION: usize = 4096;

/// 語の意味を表すベクトル。長さを1に揃えた値を、i8で持つ。
#[derive(Default)]
pub struct WordVectors {
    rows: HashMap<Box<str>, u32>,
    bytes: Vec<u8>,
    values_at: usize,
    dimension: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Vector<'a>(&'a [u8]);

impl Vector<'_> {
    /// コサインの1000倍。
    pub(crate) fn closeness(self, other: Self) -> i32 {
        let dot: i32 = self
            .0
            .iter()
            .zip(other.0)
            .map(|(&a, &b)| i32::from(a as i8) * i32::from(b as i8))
            .sum();
        dot * 1000 / (UNIT as i32 * UNIT as i32)
    }
}

impl WordVectors {
    /// `語数 次元`の行に`語 値 値 …`の行が続くテキストから、`keep`が選ぶ語を小さな形にして書く。
    /// 書いた語の数を返す。
    pub fn compact(
        text: impl BufRead,
        keep: impl Fn(&str) -> bool,
        mut out: impl Write,
    ) -> io::Result<usize> {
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

        let (mut read, mut kept) = (0, 0);
        let mut words = String::new();
        let mut values = Vec::new();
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
            kept += 1;
            words.push_str(word);
            words.push('\n');
            values.extend(
                row.iter()
                    .rev()
                    .map(|value| (value / length * UNIT).round() as i8 as u8),
            );
        }
        if read != count {
            return Err(invalid(&format!("語が{count}ではなく{read}ある")));
        }

        out.write_all(MAGIC)?;
        for number in [kept, dimension, words.len()] {
            let number = u32::try_from(number).map_err(|_| invalid("大きすぎる"))?;
            out.write_all(&number.to_le_bytes())?;
        }
        out.write_all(words.as_bytes())?;
        out.write_all(&values)?;
        out.flush()?;
        Ok(kept)
    }

    /// [`compact`](Self::compact)が書いた内容を読む。
    pub fn parse(bytes: Vec<u8>) -> Result<Self, String> {
        let broken = || "単語ベクトルのファイルが壊れている".to_owned();
        if bytes.len() < HEADER_LEN || !bytes.starts_with(MAGIC) {
            return Err(broken());
        }
        let number = |index: usize| {
            let at = MAGIC.len() + index * 4;
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
        };
        let (count, dimension, words_len) = (number(0), number(1), number(2));
        let values_at = HEADER_LEN.checked_add(words_len).ok_or_else(broken)?;
        let end = count
            .checked_mul(dimension)
            .and_then(|values| values.checked_add(values_at));
        if !(1..=MAX_DIMENSION).contains(&dimension) || end != Some(bytes.len()) {
            return Err(broken());
        }
        let words = std::str::from_utf8(&bytes[HEADER_LEN..values_at]).map_err(|_| broken())?;
        if words.split_terminator('\n').count() != count {
            return Err(broken());
        }
        let rows = words
            .split_terminator('\n')
            .map(Box::from)
            .zip(0..)
            .collect();
        Ok(Self {
            rows,
            bytes,
            values_at,
            dimension,
        })
    }

    pub(crate) fn get(&self, word: &str) -> Option<Vector<'_>> {
        let row = *self.rows.get(word)? as usize;
        let start = self.values_at + row * self.dimension;
        Some(Vector(&self.bytes[start..start + self.dimension]))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compact(text: &str) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        WordVectors::compact(text.as_bytes(), |word| word != "捨", &mut out)?;
        Ok(out)
    }

    #[test]
    fn keeps_the_direction_of_the_chosen_words() {
        let bytes = compact("3 2\n東 3 0\n捨 1 1\n北 0 0.5 \n").unwrap();
        let vectors = WordVectors::parse(bytes).unwrap();
        let closeness = |a, b| Some(vectors.get(a)?.closeness(vectors.get(b)?));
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
            assert!(compact(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn rejects_truncated_or_broken_files() {
        let bytes = compact("2 2\n東 1 0\n北 0 1\n").unwrap();
        for len in 0..bytes.len() {
            assert!(WordVectors::parse(bytes[..len].to_vec()).is_err(), "{len}");
        }
        for at in 0..HEADER_LEN {
            let mut broken = bytes.clone();
            broken[at] = 0xff;
            assert!(WordVectors::parse(broken).is_err(), "{at}");
        }
    }
}
