//! `data/aun.dict`の形。先頭に識別子、版、ファイルの長さ、区画の位置と長さがあり、区画が続く。
//! 数はリトルエンディアンで、位置合わせはしない。

use std::collections::HashMap;
use std::ops::Range;

const MAGIC: &[u8; 8] = b"aundict\n";
const VERSION: u32 = 1;

#[derive(Clone, Copy)]
pub(crate) enum Section {
    Meta,
    Strings,
    Words,
    Connections,
    English,
    VectorWords,
    VectorValues,
    SequenceWords,
    Pairs,
    PairTriples,
    Triples,
}

pub(crate) const SECTIONS: usize = Section::Triples as usize + 1;

const TABLE_AT: usize = MAGIC.len() + 4 + 8;
const HEADER_LEN: usize = TABLE_AT + SECTIONS * 16;

/// `sections`は[`Section`]の順に並べる。
pub(crate) fn assemble(sections: [Vec<u8>; SECTIONS]) -> Vec<u8> {
    let len = HEADER_LEN + sections.iter().map(Vec::len).sum::<usize>();
    let mut file = Vec::with_capacity(len);
    file.extend_from_slice(MAGIC);
    file.extend_from_slice(&VERSION.to_le_bytes());
    file.extend_from_slice(&(len as u64).to_le_bytes());
    let mut at = HEADER_LEN as u64;
    for section in &sections {
        let len = section.len() as u64;
        file.extend_from_slice(&at.to_le_bytes());
        file.extend_from_slice(&len.to_le_bytes());
        at += len;
    }
    for section in sections {
        file.extend_from_slice(&section);
    }
    file
}

pub(crate) fn split(file: &[u8]) -> Result<[Range<usize>; SECTIONS], String> {
    let truncated = || "辞書が途中で切れている".to_owned();
    if !file.starts_with(MAGIC) {
        return Err(if MAGIC.starts_with(file) {
            truncated()
        } else {
            "aunの辞書ではない".to_owned()
        });
    }
    let header: &[u8; HEADER_LEN] = file.first_chunk().ok_or_else(truncated)?;
    let version = u32_at(header, MAGIC.len());
    if version != VERSION {
        return Err(format!("辞書の形式の版が違う: {version}"));
    }
    if u64_at(header, MAGIC.len() + 4) != file.len() as u64 {
        return Err(truncated());
    }

    let broken = || "辞書の区画の位置が壊れている".to_owned();
    let mut sections = [const { 0..0 }; SECTIONS];
    let mut at = HEADER_LEN;
    for (index, section) in sections.iter_mut().enumerate() {
        let entry = TABLE_AT + index * 16;
        let len = usize::try_from(u64_at(header, entry + 8)).map_err(|_| broken())?;
        let end = at.checked_add(len).ok_or_else(broken)?;
        if u64_at(header, entry) != at as u64 || end > file.len() {
            return Err(broken());
        }
        *section = at..end;
        at = end;
    }
    if at != file.len() {
        return Err(broken());
    }
    Ok(sections)
}

/// 区画を、長さ`N`のレコードの並びとして読む。
pub(crate) fn records<const N: usize>(section: &[u8]) -> Result<&[[u8; N]], String> {
    match section.as_chunks() {
        (records, []) => Ok(records),
        _ => Err("辞書の区画の長さが合わない".to_owned()),
    }
}

fn bytes_at<const N: usize>(record: &[u8], at: usize) -> [u8; N] {
    let mut bytes = [0; N];
    bytes.copy_from_slice(&record[at..at + N]);
    bytes
}

pub(crate) fn u16_at(record: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes_at(record, at))
}

pub(crate) fn i16_at(record: &[u8], at: usize) -> i16 {
    i16::from_le_bytes(bytes_at(record, at))
}

pub(crate) fn u24_at(record: &[u8], at: usize) -> u32 {
    let [a, b, c] = bytes_at(record, at);
    u32::from_le_bytes([a, b, c, 0])
}

pub(crate) fn u32_at(record: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes_at(record, at))
}

fn u64_at(record: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes_at(record, at))
}

pub(crate) fn push_u24(out: &mut Vec<u8>, number: u32) {
    out.extend_from_slice(&number.to_le_bytes()[..3]);
}

pub(crate) fn push_u32(out: &mut Vec<u8>, number: usize) -> Result<(), String> {
    let number = u32::try_from(number).map_err(|_| "辞書が大きすぎる")?;
    out.extend_from_slice(&number.to_le_bytes());
    Ok(())
}

/// 文字列の区画を作る。同じ文字列は1回だけ持つ。
#[derive(Default)]
pub(crate) struct StringsBuilder {
    pub bytes: Vec<u8>,
    known: HashMap<Box<str>, u32>,
}

impl StringsBuilder {
    /// レコードに、文字列を指す「位置(u32)と長さ(u8)」を足す。
    pub(crate) fn push(&mut self, record: &mut Vec<u8>, text: &str) -> Result<(), String> {
        let len = u8::try_from(text.len()).map_err(|_| format!("語が長すぎる: {text}"))?;
        let at = match self.known.get(text) {
            Some(&at) => at,
            None => {
                let at = u32::try_from(self.bytes.len()).map_err(|_| "辞書が大きすぎる")?;
                self.bytes.extend_from_slice(text.as_bytes());
                self.known.insert(text.into(), at);
                at
            }
        };
        record.extend_from_slice(&at.to_le_bytes());
        record.push(len);
        Ok(())
    }
}

/// レコードの`at`バイト目から始まる「位置と長さ」が指す文字列。壊れていれば空。
pub(crate) fn string_at<'a>(strings: &'a [u8], record: &[u8], at: usize) -> &'a [u8] {
    let start = u32_at(record, at) as usize;
    let len = usize::from(record[at + 4]);
    start
        .checked_add(len)
        .and_then(|end| strings.get(start..end))
        .unwrap_or_default()
}

/// 先頭の文字列の順に並んだレコードから、`word`のものを探す。
pub(crate) fn find<const N: usize>(
    records: &[[u8; N]],
    strings: &[u8],
    word: &str,
) -> Option<usize> {
    records
        .binary_search_by(|record| string_at(strings, record, 0).cmp(word.as_bytes()))
        .ok()
}
