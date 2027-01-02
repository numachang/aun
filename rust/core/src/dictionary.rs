use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::ops::Range;

use crate::format::{self, SECTIONS, Section, StringsBuilder};
use crate::sequences::{self, NO_WORD_ID, WordId, WordSequences};
use crate::topic::is_hiragana;
use crate::vectors::{self, WordVectors};

pub(crate) type PosId = u16;

/// 読み、表記（それぞれ位置と長さ）、左右の品詞、コスト、語の並びでの番号。
const WORD_LEN: usize = 5 + 5 + 2 + 2 + 2 + 3;
/// 小文字での打ち方か単語（位置と長さ）、段階、大文字を含む綴り（位置と長さ。なければ空）、その綴りを先に出すか。
const ENGLISH_LEN: usize = 5 + 1 + 5 + 1;
const SYMBOL_LEN: usize = 5 + 5;
const NAME_LEVEL: u8 = 20;

pub(crate) struct Word<'a> {
    pub reading: &'a str,
    pub left: PosId,
    pub right: PosId,
    pub cost: i32,
    pub surface: &'a str,
    pub id: Option<WordId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cased<'a> {
    pub surface: &'a str,
    pub precedes_typed: bool,
}

/// 英単語の1件。打ち方は、ASCIIとは限らない。
#[derive(Clone, Copy)]
pub(crate) struct Spelling<'a> {
    pub typed: &'a [u8],
    pub level: u8,
    surface: &'a [u8],
}

impl<'a> Spelling<'a> {
    pub(crate) fn surface(&self) -> Option<&'a str> {
        std::str::from_utf8(self.surface).ok()
    }
}

struct EnglishEntry<'a> {
    level: u8,
    cased: Option<Cased<'a>>,
}

/// [`build`](Self::build)が作ったバイト列を、そのまま読む。
pub struct Dictionary {
    bytes: Box<dyn AsRef<[u8]> + Send + Sync>,
    sections: [Range<usize>; SECTIONS],
}

pub(crate) struct Tables<'a> {
    pub japanese: Japanese<'a>,
    pub connections: Connections<'a>,
    pub english: English<'a>,
    pub sequences: WordSequences<'a>,
    pub vectors: WordVectors<'a>,
    pub symbols: Symbols<'a>,
}

#[derive(Clone, Copy)]
pub struct Sources<'a> {
    /// `読み<Tab>左の品詞<Tab>右の品詞<Tab>コスト<Tab>表記`の行。
    pub words: &'a str,
    /// 1行目が品詞の数、2行目以降が接続のコスト。
    pub connections: &'a str,
    /// 段階と、その段階の英単語を1行に1つ並べたもの。段階は小さいほどよく使う。
    pub english: &'a [(u8, String)],
    /// 名前や略語の綴りを1行に1つ並べたもの。日本語が混ざる入力では、小文字で打ってもこの綴りにする。
    /// `?`で終わる行は、ふつうの英単語でもあるので、打ったとおりの綴りを先に出す。
    pub names: &'a str,
    /// `語 語<Tab>回数`の行。
    pub pairs: &'a str,
    /// `語 語 語<Tab>回数`の行。
    pub triples: &'a str,
    /// `品詞<Tab>記号<Tab>空白で区切った読み`で始まる行。同じ読みの記号は、行の順に候補に出す。
    pub symbols: &'a str,
}

impl Dictionary {
    /// 区画の長さと件数の整合だけを確かめる。中身は使うときに読み、壊れていてもパニックしない。
    pub fn open(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Result<Self, String> {
        let dictionary = Self {
            sections: format::split(bytes.as_ref())?,
            bytes: Box::new(bytes),
        };
        dictionary.read_tables()?;
        Ok(dictionary)
    }

    /// 単語ベクトルは、`語数 次元`の行に`語 値 値 …`の行が続くテキストで、
    /// 辞書か英単語にある語だけを残す。
    pub fn build(sources: Sources<'_>, vectors: impl BufRead) -> Result<Vec<u8>, String> {
        let words = parse_words(sources.words)?;
        let surfaces: BTreeSet<&str> = words.iter().map(|word| word.surface).collect();
        let english = english_entries(sources.english, sources.names);
        let sequences = sequences::build(&surfaces, sources.pairs, sources.triples)?;
        let keep = |word: &str| surfaces.contains(word) || level_of(&english, word).is_some();
        let vectors =
            vectors::build(vectors, keep).map_err(|error| format!("単語ベクトル: {error}"))?;

        let mut strings = StringsBuilder::default();
        let mut word_records = Vec::with_capacity(words.len() * WORD_LEN);
        for word in &words {
            strings.push(&mut word_records, word.reading)?;
            strings.push(&mut word_records, word.surface)?;
            word_records.extend_from_slice(&word.left.to_le_bytes());
            word_records.extend_from_slice(&word.right.to_le_bytes());
            word_records.extend_from_slice(&word.cost.to_le_bytes());
            let id = sequences.ids.get(word.surface).copied();
            format::push_u24(&mut word_records, id.unwrap_or(NO_WORD_ID));
        }
        let mut english_records = Vec::with_capacity(english.len() * ENGLISH_LEN);
        for (word, entry) in &english {
            strings.push(&mut english_records, word)?;
            english_records.push(entry.level);
            strings.push(
                &mut english_records,
                entry.cased.map_or("", |name| name.surface),
            )?;
            english_records.push(entry.cased.is_some_and(|name| name.precedes_typed).into());
        }
        let mut vector_records = Vec::new();
        let mut vector_values = Vec::with_capacity(vectors.rows.len() * vectors.dimension);
        for (word, values) in &vectors.rows {
            strings.push(&mut vector_records, word)?;
            vector_values.extend_from_slice(values);
        }
        let mut symbol_records = Vec::new();
        for (reading, symbol) in parse_symbols(sources.symbols) {
            strings.push(&mut symbol_records, reading)?;
            strings.push(&mut symbol_records, symbol)?;
        }
        let (connection_size, connections) = build_connections(sources.connections)?;
        let mut meta = Vec::new();
        format::push_u32(&mut meta, connection_size)?;
        format::push_u32(&mut meta, vectors.dimension)?;

        let mut sections = [const { Vec::new() }; SECTIONS];
        for (section, bytes) in [
            (Section::Meta, meta),
            (Section::Strings, strings.bytes),
            (Section::Words, word_records),
            (Section::Connections, connections),
            (Section::English, english_records),
            (Section::VectorWords, vector_records),
            (Section::VectorValues, vector_values),
            (Section::SequenceWords, sequences.words),
            (Section::Pairs, sequences.pairs),
            (Section::PairTriples, sequences.pair_triples),
            (Section::Triples, sequences.triples),
            (Section::Symbols, symbol_records),
        ] {
            sections[section as usize] = bytes;
        }
        Ok(format::assemble(sections))
    }

    pub(crate) fn tables(&self) -> Tables<'_> {
        self.read_tables().expect("開くときに同じ確認を通っている")
    }

    fn read_tables(&self) -> Result<Tables<'_>, String> {
        let bytes: &[u8] = (*self.bytes).as_ref();
        let section = |section: Section| {
            bytes
                .get(self.sections[section as usize].clone())
                .ok_or_else(|| "辞書の長さが変わった".to_owned())
        };
        let meta: &[u8; 8] = section(Section::Meta)?
            .try_into()
            .map_err(|_| "辞書の区画の長さが合わない")?;
        let strings = section(Section::Strings)?;
        Ok(Tables {
            japanese: Japanese {
                strings,
                words: format::records(section(Section::Words)?)?,
            },
            connections: Connections::new(
                format::u32_at(meta, 0) as usize,
                section(Section::Connections)?,
            )?,
            english: English {
                strings,
                words: format::records(section(Section::English)?)?,
            },
            sequences: WordSequences::new(
                section(Section::SequenceWords)?,
                section(Section::Pairs)?,
                section(Section::PairTriples)?,
                section(Section::Triples)?,
            )?,
            vectors: WordVectors::new(
                strings,
                format::records(section(Section::VectorWords)?)?,
                section(Section::VectorValues)?,
                format::u32_at(meta, 4) as usize,
            )?,
            symbols: Symbols {
                strings,
                records: format::records(section(Section::Symbols)?)?,
            },
        })
    }
}

struct SourceWord<'a> {
    reading: &'a str,
    left: PosId,
    right: PosId,
    cost: i16,
    surface: &'a str,
}

fn parse_words(text: &str) -> Result<Vec<SourceWord<'_>>, String> {
    let mut words = text
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            let mut next = || {
                columns
                    .next()
                    .ok_or_else(|| format!("列が足りない: {line}"))
            };
            Ok(SourceWord {
                reading: next()?,
                left: number(next()?)?,
                right: number(next()?)?,
                cost: number(next()?)?,
                surface: next()?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    words.sort_by_key(|word| word.reading);
    Ok(words)
}

/// かなで打てる読みだけを残す。変体仮名は、表示できないフォントが多いので除く。
fn parse_symbols(text: &str) -> Vec<(&str, &str)> {
    let mut symbols: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|line| {
            let mut columns = line.split('\t').skip(1);
            Some((columns.next()?, columns.next()?))
        })
        .map(|(symbol, readings)| (symbol, readings.split(' ')))
        .filter(|(_, readings)| !readings.clone().any(|reading| reading == "へんたいがな"))
        .flat_map(|(symbol, readings)| readings.map(move |reading| (reading, symbol)))
        .filter(|(reading, _)| !reading.is_empty() && reading.chars().all(is_hiragana))
        .collect();
    symbols.sort_by_key(|&(reading, _)| reading);
    symbols
}

fn english_entries<'a>(
    lists: &'a [(u8, String)],
    names: &'a str,
) -> BTreeMap<Cow<'a, str>, EnglishEntry<'a>> {
    let mut entries = BTreeMap::new();
    let mut add = |word: Cow<'a, str>, level: u8, cased: Option<Cased<'a>>| {
        let entry = (entries.entry(word)).or_insert(EnglishEntry { level, cased });
        entry.level = entry.level.min(level);
        entry.cased = cased.or(entry.cased);
    };
    for (level, words) in lists {
        for word in words.lines() {
            add(Cow::Borrowed(word), *level, None);
        }
    }
    for line in names.lines() {
        let surface = line.strip_suffix('?').unwrap_or(line);
        let typed = surface.to_ascii_lowercase();
        let cased = (surface != typed).then_some(Cased {
            surface,
            precedes_typed: surface == line,
        });
        for typed in BTreeSet::from([typed.replace(' ', ""), typed]) {
            add(Cow::Owned(typed), NAME_LEVEL, cased);
        }
    }
    entries
}

fn level_of(entries: &BTreeMap<Cow<'_, str>, EnglishEntry<'_>>, word: &str) -> Option<u8> {
    entries
        .get(word)
        .or_else(|| entries.get(word.to_ascii_lowercase().as_str()))
        .map(|entry| entry.level)
}

fn build_connections(text: &str) -> Result<(usize, Vec<u8>), String> {
    let mut lines = text.lines();
    let size: usize = number(lines.next().unwrap_or_default())?;
    let mut costs = Vec::new();
    for line in lines {
        costs.extend_from_slice(&number::<i16>(line)?.to_le_bytes());
    }
    if size.checked_mul(size) != Some(costs.len() / 2) {
        return Err(format!(
            "コストの数が{size}×{size}と合わない: {}",
            costs.len() / 2
        ));
    }
    Ok((size, costs))
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("数値ではない: {text}"))
}

#[derive(Clone, Copy)]
pub(crate) struct Japanese<'a> {
    strings: &'a [u8],
    words: &'a [[u8; WORD_LEN]],
}

#[derive(Clone)]
pub(crate) struct Prefix {
    words: Range<usize>,
    len: usize,
}

impl<'a> Japanese<'a> {
    pub(crate) fn all(&self) -> Prefix {
        Prefix {
            words: 0..self.words.len(),
            len: 0,
        }
    }

    pub(crate) fn extend(&self, prefix: &Prefix, kana: &str) -> Option<Prefix> {
        let within = self.words.get(prefix.words.clone())?;
        let kana = kana.as_bytes();
        let rest = |word: &[u8; WORD_LEN]| {
            format::string_at(self.strings, word, 0)
                .get(prefix.len..)
                .unwrap_or_default()
        };
        let start = within.partition_point(|word| rest(word) < kana);
        let count = within[start..].partition_point(|word| rest(word).starts_with(kana));
        let first = prefix.words.start + start;
        (count > 0).then_some(Prefix {
            words: first..first + count,
            len: prefix.len + kana.len(),
        })
    }

    pub(crate) fn exact_words(&self, prefix: &Prefix) -> impl Iterator<Item = Word<'a>> {
        let Self { strings, words } = *self;
        let len = prefix.len;
        let text = move |word: &[u8; WORD_LEN], at| {
            std::str::from_utf8(format::string_at(strings, word, at)).unwrap_or_default()
        };
        words
            .get(prefix.words.clone())
            .unwrap_or_default()
            .iter()
            .take_while(move |word| usize::from(word[4]) == len)
            .map(move |word| Word {
                reading: text(word, 0),
                surface: text(word, 5),
                left: format::u16_at(word, 10),
                right: format::u16_at(word, 12),
                cost: format::i16_at(word, 14).into(),
                id: Some(format::u24_at(word, 16)).filter(|&id| id != NO_WORD_ID),
            })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Connections<'a> {
    size: usize,
    costs: &'a [[u8; 2]],
}

impl<'a> Connections<'a> {
    fn new(size: usize, section: &'a [u8]) -> Result<Self, String> {
        let costs: &[[u8; 2]] = format::records(section)?;
        if size.checked_mul(size) != Some(costs.len()) {
            return Err("辞書の接続の表の大きさが合わない".to_owned());
        }
        Ok(Self { size, costs })
    }

    /// 表にない品詞の組は0。
    pub(crate) fn cost(&self, right_of_left: PosId, left_of_right: PosId) -> i32 {
        let (row, column) = (usize::from(right_of_left), usize::from(left_of_right));
        if column >= self.size {
            return 0;
        }
        self.costs
            .get(row * self.size + column)
            .map_or(0, |&cost| i16::from_le_bytes(cost).into())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct English<'a> {
    strings: &'a [u8],
    words: &'a [[u8; ENGLISH_LEN]],
}

impl<'a> English<'a> {
    pub(crate) fn cased(&self, lowercase: &str) -> Option<Cased<'a>> {
        let record = &self.words[format::find(self.words, self.strings, lowercase)?];
        let surface = std::str::from_utf8(format::string_at(self.strings, record, 6)).ok()?;
        (!surface.is_empty()).then_some(Cased {
            surface,
            precedes_typed: record[11] != 0,
        })
    }

    /// `text`の先頭のうち、大文字のままか小文字にすると、どれかの語の先頭と同じになる、最大のバイト数。
    pub(crate) fn longest_prefix(&self, text: &str) -> usize {
        let longest = |text: &str| {
            let word = |at: usize| Some(format::string_at(self.strings, self.words.get(at)?, 0));
            let common = |word: &[u8]| text.bytes().zip(word).take_while(|(a, b)| a == *b).count();
            let after = (self.words).partition_point(|record| {
                format::string_at(self.strings, record, 0) < text.as_bytes()
            });
            // 並べ替えた語の中では、両隣のどちらかと、先頭がいちばん長く同じになる。
            let neighbors = [after.checked_sub(1).and_then(word), word(after)];
            neighbors
                .into_iter()
                .flatten()
                .map(common)
                .max()
                .unwrap_or(0)
        };
        longest(text).max(longest(&text.to_ascii_lowercase()))
    }

    pub(crate) fn len(self) -> usize {
        self.words.len()
    }

    /// 打ち方の順で`at`番目の語。大文字は小文字より前に並ぶ。
    pub(crate) fn at(self, at: usize) -> Spelling<'a> {
        let record = &self.words[at];
        let surface = if record[11] != 0 { 6 } else { 0 };
        Spelling {
            typed: format::string_at(self.strings, record, 0),
            level: record[5],
            surface: format::string_at(self.strings, record, surface),
        }
    }

    /// `words`のうち、打ち方が`is_before`に合う、前のほうの語の終わり。
    pub(crate) fn end_of(self, words: Range<usize>, is_before: impl Fn(&[u8]) -> bool) -> usize {
        let start = words.start;
        let typed = |record: &[u8; ENGLISH_LEN]| format::string_at(self.strings, record, 0);
        start + self.words[words].partition_point(|record| is_before(typed(record)))
    }

    /// 打ち方が`prefix`で始まる語。大文字と小文字は区別する。
    pub(crate) fn starting_with(self, prefix: &str) -> impl Iterator<Item = Spelling<'a>> {
        let prefix = prefix.as_bytes();
        let start = self.end_of(0..self.len(), |typed| typed < prefix);
        let end = self.end_of(start..self.len(), |typed| typed.starts_with(prefix));
        (start..end).map(move |at| self.at(at))
    }

    pub(crate) fn level(&self, word: &str) -> Option<u8> {
        let find = |word: &str| format::find(self.words, self.strings, word);
        let at = find(word).or_else(|| find(&word.to_ascii_lowercase()))?;
        Some(self.words[at][5])
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Symbols<'a> {
    strings: &'a [u8],
    records: &'a [[u8; SYMBOL_LEN]],
}

impl<'a> Symbols<'a> {
    pub(crate) fn read_as(&self, reading: &str) -> Vec<&'a str> {
        let Self { strings, records } = *self;
        let reading_of = |record: &[u8; SYMBOL_LEN]| format::string_at(strings, record, 0);
        let start = records.partition_point(|record| reading_of(record) < reading.as_bytes());
        records[start..]
            .iter()
            .take_while(|&record| reading_of(record) == reading.as_bytes())
            .filter_map(|record| std::str::from_utf8(format::string_at(strings, record, 5)).ok())
            .filter(|symbol| !symbol.is_empty())
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const EMPTY: Sources<'static> = Sources {
        words: "",
        connections: "0",
        english: &[],
        names: "",
        pairs: "",
        triples: "",
        symbols: "",
    };

    pub(crate) const NO_VECTORS: &str = "0 1";

    pub(crate) fn open(sources: Sources<'_>, vectors: &str) -> Dictionary {
        Dictionary::open(Dictionary::build(sources, vectors.as_bytes()).unwrap()).unwrap()
    }

    fn sample() -> Vec<u8> {
        let english = [(10, "go\nmade".to_owned())];
        let sources = Sources {
            words: "はし\t1\t1\t3000\t橋\nはし\t1\t1\t3200\t箸\nを\t1\t1\t0\tを\n\
                    わたる\t1\t1\t5000\t渡る",
            connections: "2\n0\n1\n2\n3",
            english: &english,
            names: "",
            pairs: "橋 を\t100\nを 渡る\t100\n箸 を\t50",
            triples: "橋 を 渡る\t100",
            symbols: "記号\t⌒\tはし",
        };
        let vectors = "3 2\n橋 1 0\n渡る 1 1\ngo 0 1\n";
        Dictionary::build(sources, vectors.as_bytes()).unwrap()
    }

    #[test]
    fn narrows_words_by_reading() {
        let words = "さけ\t1\t1\t10\t酒\nさ\t1\t1\t10\t差\nさけぶ\t1\t1\t10\t叫ぶ";
        let dictionary = open(Sources { words, ..EMPTY }, NO_VECTORS);
        let japanese = dictionary.tables().japanese;
        let surfaces = |prefix: &Prefix| -> Vec<_> {
            japanese
                .exact_words(prefix)
                .map(|word| word.surface)
                .collect()
        };
        let sa = japanese.extend(&japanese.all(), "さ").unwrap();
        assert_eq!(surfaces(&sa), ["差"]);
        let sake = japanese.extend(&sa, "け").unwrap();
        assert_eq!(surfaces(&sake), ["酒"]);
        assert!(japanese.extend(&sake, "の").is_none());
    }

    #[test]
    fn finds_names_typed_in_lowercase() {
        let english = [(10, "slack\nvisual".to_owned())];
        let sources = Sources {
            english: &english,
            names: "Slack?\nVisual Studio\ngrep",
            ..EMPTY
        };
        let dictionary = open(sources, NO_VECTORS);
        let english = dictionary.tables().english;
        let cased = |surface, precedes_typed| {
            Some(Cased {
                surface,
                precedes_typed,
            })
        };
        assert_eq!(english.cased("slack"), cased("Slack", false));
        assert_eq!(english.cased("visualstudio"), cased("Visual Studio", true));
        assert_eq!(english.cased("visual studio"), cased("Visual Studio", true));
        for typed in ["Slack", "visual", "grep"] {
            assert_eq!(english.cased(typed), None);
        }
        assert_eq!(english.level("slack"), Some(10));
        assert_eq!(english.level("grep"), Some(NAME_LEVEL));
    }

    #[test]
    fn finds_english_by_case() {
        let english = [(50, "API\nslack".to_owned()), (10, "slack".to_owned())];
        let dictionary = open(
            Sources {
                english: &english,
                ..EMPTY
            },
            NO_VECTORS,
        );
        let english = dictionary.tables().english;
        assert_eq!(english.level("Slack"), Some(10));
        assert_eq!(english.level("API"), Some(50));
        assert_eq!(english.level("api"), None);
    }

    #[test]
    fn reads_connections_from_left_to_right() {
        let connections = "2\n0\n1\n2\n3\n";
        let dictionary = open(
            Sources {
                connections,
                ..EMPTY
            },
            NO_VECTORS,
        );
        let connections = dictionary.tables().connections;
        assert_eq!(connections.cost(0, 1), 1);
        assert_eq!(connections.cost(1, 0), 2);
        assert_eq!(connections.cost(0, 2), 0);
        assert_eq!(connections.cost(2, 0), 0);

        let short = Sources {
            connections: "2\n0\n1\n",
            ..EMPTY
        };
        assert!(Dictionary::build(short, NO_VECTORS.as_bytes()).is_err());
    }

    #[test]
    fn finds_symbols_by_reading_in_the_order_of_the_list() {
        let symbols = "POS\tCHAR\tReading (space separated)\tdescription\n\
                       記号\t￣\tうえ おーばーらいん\t上線\n\
                       # 注釈\n\n\
                       記号\t↑\tやじるし うえや ^ うえ\t矢印\n\
                       記号\t𛀁\tえ へんたいがな うえ";
        let dictionary = open(Sources { symbols, ..EMPTY }, NO_VECTORS);
        let symbols = dictionary.tables().symbols;
        assert_eq!(symbols.read_as("うえ"), ["￣", "↑"]);
        assert_eq!(symbols.read_as("やじるし"), ["↑"]);
        for reading in ["う", "うえや ", "^", "", "え"] {
            assert!(symbols.read_as(reading).is_empty(), "{reading}");
        }
    }

    #[test]
    fn rejects_truncated_files() {
        let bytes = sample();
        for len in 0..bytes.len() {
            assert!(Dictionary::open(bytes[..len].to_vec()).is_err(), "{len}");
        }
        assert!(Dictionary::open([bytes, vec![0]].concat()).is_err());
    }

    #[test]
    fn rejects_other_files_and_versions() {
        let mut bytes = sample();
        bytes[8] += 1;
        let error = Dictionary::open(bytes).err().unwrap();
        assert!(error.contains("版"), "{error}");
        assert!(Dictionary::open(b"aunvec1\n".to_vec()).is_err());
    }

    #[test]
    fn corrupted_contents_never_panic() {
        let bytes = sample();
        let mut opened = 0;
        for at in 0..bytes.len() {
            for flip in [0x01, 0x80, 0xff] {
                let mut broken = bytes.clone();
                broken[at] ^= flip;
                let Ok(dictionary) = Dictionary::open(broken) else {
                    continue;
                };
                opened += 1;
                let converter = crate::Converter::new(dictionary);
                for keys in ["hashiwowataru", "hashi made Go."] {
                    converter.candidates("橋を渡る go", keys).unwrap();
                }
            }
        }
        assert!(opened > bytes.len());
    }
}
