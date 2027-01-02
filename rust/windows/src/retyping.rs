//! 打鍵の記録。使う人が選んだときだけ、打った順に残す。Backspaceを使った入力だけか、全部かを選べる。

use std::mem;
use std::path::PathBuf;
use std::time::Instant;

use aun::Key;
use serde::{Deserialize, Serialize};

use crate::{lessons, settings};

pub fn path() -> Option<PathBuf> {
    Some(lessons::folder()?.join("retyped.jsonl"))
}

/// 打鍵の記録に、何を残すか。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Record {
    #[default]
    Off,
    /// Backspaceを使った入力だけ。
    Retyping,
    All,
}

impl Record {
    pub const CHOICES: [Self; 3] = [Self::Off, Self::Retyping, Self::All];

    /// レジストリに書く値。
    pub fn value(self) -> &'static str {
        match self {
            Self::Off => "nothing",
            Self::Retyping => "retyping",
            Self::All => "all",
        }
    }

    /// 設定が`is_set`の値になっている選択。知らない値や、値がないときは、残さない。
    pub fn chosen(is_set: impl Fn(&str) -> bool) -> Self {
        let choice = Self::CHOICES.into_iter().find(|it| is_set(it.value()));
        choice.unwrap_or_default()
    }
}

pub fn chosen() -> Record {
    Record::chosen(|value| settings::is("Record", value))
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Retyped {
    pub strokes: Vec<Stroke>,
    pub committed: String,
    /// 同じ入力先で、前に記録した入力からあとに、記録せずに確定した打鍵数。
    pub clean_strokes: usize,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Stroke {
    pub key: String,
    /// 前の打鍵からのミリ秒。
    pub after: u32,
    /// Backspaceで消えた打鍵。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub erased: String,
}

/// 確定するまでの打鍵。全部消して打ち直したときは、続きとして数える。
#[derive(Default)]
pub struct Strokes {
    strokes: Vec<Stroke>,
    /// 最後に打ったあとに残っていた打鍵。
    keys: String,
    last: Option<Instant>,
    clean_strokes: usize,
}

impl Strokes {
    /// `keys`は、打ったあとに残っている打鍵。
    pub fn push(&mut self, key: Key, keys: &str) {
        let erased = if key == Key::Backspace {
            let same = self.keys.bytes().zip(keys.bytes());
            self.keys
                .split_off(same.take_while(|(a, b)| a == b).count())
        } else {
            String::new()
        };
        keys.clone_into(&mut self.keys);
        let now = Instant::now();
        let last = self.last.replace(now).unwrap_or(now);
        self.strokes.push(Stroke {
            key: match key {
                Key::Char(c) => c.to_string(),
                _ => format!("{key:?}"),
            },
            after: u32::try_from((now - last).as_millis()).unwrap_or(u32::MAX),
            erased,
        });
    }

    /// 残すものがなければ`None`。残さなかった打鍵は、数だけを覚えておく。
    pub fn commit(&mut self, text: &str, record: Record) -> Option<Retyped> {
        let strokes = self.discard();
        let is_retyped = strokes.iter().any(|stroke| !stroke.erased.is_empty());
        if strokes.is_empty() || (!is_retyped && record != Record::All) {
            self.clean_strokes += strokes.len();
            return None;
        }
        Some(Retyped {
            strokes,
            committed: text.to_owned(),
            clean_strokes: mem::take(&mut self.clean_strokes),
        })
    }

    pub fn discard(&mut self) -> Vec<Stroke> {
        self.keys.clear();
        self.last = None;
        mem::take(&mut self.strokes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed(strokes: &mut Strokes, keys: &str, record: Record) -> Option<(usize, usize)> {
        for (at, key) in keys.char_indices() {
            strokes.push(Key::Char(key), &keys[..=at]);
        }
        let retyped = strokes.commit("公園", record)?;
        Some((retyped.strokes.len(), retyped.clean_strokes))
    }

    #[test]
    fn all_keeps_every_typed_commit_and_counts_no_stroke_twice() {
        let mut strokes = Strokes::default();
        assert_eq!(committed(&mut strokes, "kouen", Record::Retyping), None);
        assert_eq!(committed(&mut strokes, "ni", Record::All), Some((2, 5)));
        assert_eq!(committed(&mut strokes, "iku", Record::All), Some((3, 0)));
        assert_eq!(committed(&mut strokes, "", Record::All), None);
        assert_eq!(committed(&mut strokes, "yo", Record::Retyping), None);
    }

    #[test]
    fn an_unknown_value_records_nothing() {
        for record in Record::CHOICES {
            assert_eq!(Record::chosen(|value| value == record.value()), record);
        }
        for unknown in ["", "All", "everything"] {
            assert_eq!(Record::chosen(|value| value == unknown), Record::Off);
        }
    }
}
