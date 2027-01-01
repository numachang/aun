//! 打ち直しの記録。使う人が選んだときだけ、Backspaceを使った入力を、打った順に残す。

use std::mem;
use std::path::PathBuf;
use std::time::Instant;

use aun::Key;
use serde::{Deserialize, Serialize};

use crate::{lessons, settings};

pub fn path() -> Option<PathBuf> {
    Some(lessons::folder()?.join("retyped.jsonl"))
}

pub fn is_on() -> bool {
    settings::is("Record", "retyping")
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Retyped {
    pub strokes: Vec<Stroke>,
    pub committed: String,
    /// 同じ入力先で、前に打ち直した入力からあとに、打ち直さずに確定した打鍵数。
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

    /// 打ち直していなければ`None`。
    pub fn commit(&mut self, text: &str) -> Option<Retyped> {
        let strokes = self.discard();
        if strokes.iter().all(|stroke| stroke.erased.is_empty()) {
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
