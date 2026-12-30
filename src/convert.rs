use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::dictionary::{Connections, English, Japanese, PosId, Prefix};
use crate::romaji::{Kana, kana_at};
use crate::sequences::{History, WordSequences};
use crate::topic::{FirstPassWord, Topic};
use crate::vectors::WordVectors;

// Mozcの`id.def`の番号。
const SENTENCE_EDGE: PosId = 0;
const NOUN_VERBAL: PosId = 1841;
const NOUN: PosId = 1851;
const NUMBER: PosId = 2043;
const SYMBOL: PosId = 2644;
const PERIOD: PosId = 2652;
const COMMA: PosId = 2658;

const ENGLISH_BASE_COST: i32 = 4500;
const ENGLISH_COST_PER_LEVEL: i32 = 50;
const UNKNOWN_ENGLISH_BASE_COST: i32 = 5000;
const UNKNOWN_ENGLISH_COST_PER_KEY: i32 = 1400;
const UNKNOWN_ENGLISH_COST_PER_CASE_CHANGE: i32 = 3000;
/// これより長い英単語は、英字の並びの終わりまで続くものだけを候補にする。
const MAX_ENGLISH_LEN: usize = 40;
const UNKNOWN_KANA_COST: i32 = 12000;
const STRAY_SPACE_COST: i32 = 30000;
const SEQUENCE_PENALTY: i32 = 1000;
const BEAM_WIDTH: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Japanese,
    English,
    Space,
    Symbol,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Segment {
    pub keys: String,
    /// かなで打った語は読み。英単語や記号は表記と同じ。
    pub reading: String,
    pub surface: String,
    pub kind: Kind,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Conversion {
    pub segments: Vec<Segment>,
    pub cost: i32,
}

impl Conversion {
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.surface.as_str()).collect()
    }
}

/// 打鍵列に、ASCIIの文字と空白以外が入っていた。
#[derive(Debug, PartialEq, Eq)]
pub struct UnsupportedKey(pub char);

impl fmt::Display for UnsupportedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "打鍵として扱えない文字: {:?}", self.0)
    }
}

impl std::error::Error for UnsupportedKey {}

pub struct Converter {
    japanese: Japanese,
    connections: Connections,
    english: English,
    sequences: WordSequences,
    vectors: WordVectors,
}

struct Node<'a> {
    start: usize,
    end: usize,
    left: PosId,
    right: PosId,
    cost: i32,
    surface: &'a str,
    reading: &'a str,
    kind: Kind,
    from_dictionary: bool,
    topic_discount: i32,
}

#[derive(Clone, Copy)]
struct Arrival {
    cost: i32,
    last_step: Option<usize>,
}

struct Step {
    node: usize,
    previous: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct State<'a, T> {
    kind: Kind,
    right: PosId,
    history: History<'a>,
    text: T,
}

type Arrivals<'a, T> = BTreeMap<State<'a, T>, Arrival>;

/// 経路の見分け方のうち、ここまでの表記の部分。
trait Spelled: Copy + Default + Ord {
    fn then(self, surface: &str) -> Self;
}

/// 表記を区別しない。最も安い経路だけを探すときに使う。
impl Spelled for () {
    fn then(self, _: &str) {}
}

/// ここまでの表記のFNV-1aハッシュ。区切り方が違っても、表記が同じなら同じ値になる。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TextHash(u64);

impl Default for TextHash {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Spelled for TextHash {
    fn then(self, surface: &str) -> Self {
        Self(surface.bytes().fold(self.0, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        }))
    }
}

/// 打鍵列の終わりまで届いた経路。
struct Paths<T> {
    steps: Vec<Step>,
    ends: Vec<(T, Arrival)>,
}

impl Converter {
    pub fn new(
        japanese: Japanese,
        connections: Connections,
        english: English,
        sequences: WordSequences,
        vectors: WordVectors,
    ) -> Self {
        Self {
            japanese,
            connections,
            english,
            sequences,
            vectors,
        }
    }

    /// `context`は、カーソルの直前にある確定済みの文章。
    pub fn convert(&self, context: &str, keys: &str) -> Result<Conversion, UnsupportedKey> {
        Ok(self.best(context, keys)?.1)
    }

    /// 表記の違う変換結果を並べる。先頭は[`convert`](Self::convert)の結果で、残りはコストの安い順。
    pub fn candidates(&self, context: &str, keys: &str) -> Result<Vec<Conversion>, UnsupportedKey> {
        let (nodes, best) = self.best(context, keys)?;
        let best_text = best.text();
        let mut paths = self.paths::<TextHash>(keys, &nodes);
        paths.ends.sort_by_key(|(_, arrival)| arrival.cost);
        let mut seen = BTreeSet::new();
        let others = paths
            .ends
            .iter()
            .filter(|(text, _)| seen.insert(*text))
            .map(|&(_, end)| trace(keys, &nodes, &paths.steps, end))
            .filter(|other| other.text() != best_text);
        Ok(std::iter::once(best).chain(others).collect())
    }

    /// 最も安い変換結果と、それを選んだときの語の候補。
    fn best<'a>(
        &'a self,
        context: &str,
        keys: &'a str,
    ) -> Result<(Vec<Node<'a>>, Conversion), UnsupportedKey> {
        if let Some(key) = keys.chars().find(|c| !matches!(c, ' '..='~')) {
            return Err(UnsupportedKey(key));
        }
        let mut nodes = self.nodes(keys);
        let first = self.shortest_path(keys, &nodes);
        let best = if self.discount_by_topic(context, keys, &first, &mut nodes) {
            self.shortest_path(keys, &nodes)
        } else {
            first
        };
        Ok((nodes, best))
    }

    fn discount_by_topic(
        &self,
        context: &str,
        keys: &str,
        first: &Conversion,
        nodes: &mut [Node<'_>],
    ) -> bool {
        let mut end = 0;
        let chosen: Vec<_> = first
            .segments
            .iter()
            .map(|segment| {
                let start = end;
                end += segment.keys.len();
                FirstPassWord {
                    keys: start..end,
                    surface: &segment.surface,
                }
            })
            .collect();
        let topic = Topic::new(&self.vectors, context, keys, &chosen);
        let mut discounted = false;
        for node in nodes {
            if node.from_dictionary || node.kind == Kind::English {
                node.topic_discount = topic.discount(node.start..node.end, node.surface);
                discounted |= node.topic_discount > 0;
            }
        }
        discounted
    }

    fn nodes<'a>(&'a self, keys: &'a str) -> Vec<Node<'a>> {
        let kana: Vec<_> = (0..keys.len()).map(|at| kana_at(keys, at)).collect();
        let mut nodes = Vec::new();
        for start in 0..keys.len() {
            self.push_japanese(&kana, start, start, &self.japanese.all(), &mut nodes);
            for &Kana { text, key_count } in &kana[start] {
                nodes.push(Node::noun(
                    start,
                    key_count,
                    text,
                    Kind::Japanese,
                    UNKNOWN_KANA_COST,
                ));
            }
            self.push_english(keys, start, &mut nodes);
            nodes.extend(non_letter(keys, start));
        }
        nodes
    }

    fn push_japanese<'a>(
        &'a self,
        kana: &[Vec<Kana>],
        start: usize,
        at: usize,
        prefix: &Prefix,
        nodes: &mut Vec<Node<'a>>,
    ) {
        for &Kana { text, key_count } in kana.get(at).into_iter().flatten() {
            let Some(prefix) = self.japanese.extend(prefix, text) else {
                continue;
            };
            let end = at + key_count;
            nodes.extend(self.japanese.exact_words(&prefix).map(|word| Node {
                start,
                end,
                left: word.left,
                right: word.right,
                cost: word.cost,
                surface: word.surface,
                reading: word.reading,
                kind: Kind::Japanese,
                from_dictionary: true,
                topic_discount: 0,
            }));
            self.push_japanese(kana, start, end, &prefix, nodes);
        }
    }

    fn push_english<'a>(&self, keys: &'a str, start: usize, nodes: &mut Vec<Node<'a>>) {
        let letters = keys[start..]
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        let whole_run = (letters > MAX_ENGLISH_LEN).then_some(letters);
        for len in (1..=letters.min(MAX_ENGLISH_LEN)).chain(whole_run) {
            let word = &keys[start..start + len];
            let cost = match self.english.level(word) {
                Some(level) => ENGLISH_BASE_COST + ENGLISH_COST_PER_LEVEL * i32::from(level),
                None => unknown_english_cost(word),
            };
            let noun = Node::noun(start, len, word, Kind::English, cost);
            nodes.push(Node {
                left: NOUN_VERBAL,
                right: NOUN_VERBAL,
                ..noun
            });
            nodes.push(noun);
        }
    }

    fn shortest_path(&self, keys: &str, nodes: &[Node<'_>]) -> Conversion {
        let paths = self.paths::<()>(keys, nodes);
        let &(_, end) = paths
            .ends
            .iter()
            .min_by_key(|(_, arrival)| arrival.cost)
            .expect("どの打鍵も、記号かかなか英字として必ず経路に入る");
        trace(keys, nodes, &paths.steps, end)
    }

    fn paths<T: Spelled>(&self, keys: &str, nodes: &[Node<'_>]) -> Paths<T> {
        debug_assert!(nodes.is_sorted_by_key(|node| node.start));
        let mut arrivals: Vec<Arrivals<T>> = vec![BTreeMap::new(); keys.len() + 1];
        let origin = Arrival {
            cost: 0,
            last_step: None,
        };
        let sentence_start = State {
            kind: Kind::Symbol,
            right: SENTENCE_EDGE,
            history: History::default(),
            text: T::default(),
        };
        arrivals[0].insert(sentence_start, origin);

        let mut steps = Vec::new();
        let mut index = 0;
        for group in nodes.chunk_by(|a, b| a.start == b.start) {
            let states = cheapest(std::mem::take(&mut arrivals[group[0].start]));
            for node in group {
                for ((history, text), best) in self.cheapest_extensions(&states, node) {
                    let state = State {
                        kind: node.kind,
                        right: node.right,
                        history,
                        text,
                    };
                    let known = arrivals[node.end].get(&state);
                    if known.is_none_or(|known| best.cost < known.cost) {
                        let arrival = Arrival {
                            cost: best.cost,
                            last_step: Some(steps.len()),
                        };
                        arrivals[node.end].insert(state, arrival);
                        steps.push(Step {
                            node: index,
                            previous: best.last_step,
                        });
                    }
                }
                index += 1;
            }
        }

        let ends = cheapest(std::mem::take(&mut arrivals[keys.len()]))
            .into_iter()
            .filter_map(|(state, arrival)| {
                let connection = self.connection(&state, Kind::Symbol, SENTENCE_EDGE)?;
                let end = Arrival {
                    cost: arrival.cost + connection,
                    ..arrival
                };
                Some((state.text, end))
            })
            .collect();
        Paths { steps, ends }
    }

    fn cheapest_extensions<'a, T: Spelled>(
        &self,
        states: &[(State<'a, T>, Arrival)],
        node: &Node<'a>,
    ) -> Vec<((History<'a>, T), Arrival)> {
        let mut extended: Vec<((History, T), Arrival)> = Vec::new();
        for &(state, arrival) in states {
            let Some(connection) = self.connection(&state, node.kind, node.left) else {
                continue;
            };
            let mut added = node.cost + connection;
            let mut history = History::default();
            if node.from_dictionary {
                history = self.sequences.history_after(state.history, node.surface);
                if let Some(sequence) = self.sequences.cost(state.history, node.surface) {
                    added = added.min(sequence + SEQUENCE_PENALTY);
                }
            }
            let total = Arrival {
                cost: arrival.cost + added - node.topic_discount,
                ..arrival
            };
            let key = (history, state.text.then(node.surface));
            match extended.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known)) if total.cost < known.cost => *known = total,
                Some(_) => {}
                None => extended.push((key, total)),
            }
        }
        extended
    }

    fn connection<T>(&self, previous: &State<'_, T>, kind: Kind, left: PosId) -> Option<i32> {
        match (previous.kind, kind) {
            (Kind::English, Kind::English) => None,
            (Kind::English, Kind::Space) | (Kind::Space, _) => Some(0),
            (_, Kind::Space) => Some(STRAY_SPACE_COST),
            _ => Some(self.connections.cost(previous.right, left)),
        }
    }
}

fn trace(keys: &str, nodes: &[Node<'_>], steps: &[Step], end: Arrival) -> Conversion {
    let mut segments = Vec::new();
    let mut next = end.last_step;
    while let Some(step) = next {
        let node = &nodes[steps[step].node];
        segments.push(Segment {
            keys: keys[node.start..node.end].to_owned(),
            reading: node.reading.to_owned(),
            surface: node.surface.to_owned(),
            kind: node.kind,
        });
        next = steps[step].previous;
    }
    segments.reverse();
    Conversion {
        segments,
        cost: end.cost,
    }
}

fn cheapest<T>(arrivals: Arrivals<'_, T>) -> Vec<(State<'_, T>, Arrival)> {
    let mut states: Vec<_> = arrivals.into_iter().collect();
    states.sort_by_key(|(_, arrival)| arrival.cost);
    states.truncate(BEAM_WIDTH);
    states
}

fn unknown_english_cost(word: &str) -> i32 {
    let is_upper: Vec<bool> = word.bytes().map(|key| key.is_ascii_uppercase()).collect();
    let without_initial_capital = match is_upper[..] {
        [true, false, ..] => &is_upper[1..],
        _ => &is_upper[..],
    };
    let case_changes = without_initial_capital
        .windows(2)
        .filter(|pair| pair[0] != pair[1])
        .count();
    UNKNOWN_ENGLISH_BASE_COST
        + UNKNOWN_ENGLISH_COST_PER_KEY * word.len() as i32
        + UNKNOWN_ENGLISH_COST_PER_CASE_CHANGE * case_changes as i32
}

fn non_letter(keys: &str, start: usize) -> Option<Node<'_>> {
    let rest = &keys[start..];
    let (surface, pos, kind) = match rest.chars().next()? {
        ' ' => (" ", SYMBOL, Kind::Space),
        ',' => ("、", COMMA, Kind::Symbol),
        '.' => ("。", PERIOD, Kind::Symbol),
        '0'..='9' => (leading_number(rest), NUMBER, Kind::Symbol),
        key if key.is_ascii_alphabetic() => return None,
        _ => (&rest[..1], SYMBOL, Kind::Symbol),
    };
    let len = if pos == NUMBER { surface.len() } else { 1 };
    Some(Node {
        start,
        end: start + len,
        left: pos,
        right: pos,
        cost: 0,
        surface,
        reading: surface,
        kind,
        from_dictionary: false,
        topic_discount: 0,
    })
}

fn leading_number(rest: &str) -> &str {
    let is_digit = |at: usize| rest.as_bytes().get(at).is_some_and(u8::is_ascii_digit);
    let mut len = 0;
    while is_digit(len) || (rest[len..].starts_with('.') && is_digit(len + 1)) {
        len += 1;
    }
    &rest[..len]
}

impl<'a> Node<'a> {
    fn noun(start: usize, len: usize, surface: &'a str, kind: Kind, cost: i32) -> Self {
        Self {
            start,
            end: start + len,
            left: NOUN,
            right: NOUN,
            cost,
            surface,
            reading: surface,
            kind,
            from_dictionary: false,
            topic_discount: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converter(japanese: &str) -> Converter {
        with_sequences(japanese, WordSequences::default())
    }

    fn with_sequences(japanese: &str, sequences: WordSequences) -> Converter {
        build(japanese, sequences, WordVectors::default())
    }

    fn build(japanese: &str, sequences: WordSequences, vectors: WordVectors) -> Converter {
        let mut english = English::default();
        english.add(10, "made\nin\nto\ngo");
        Converter::new(
            Japanese::parse(japanese.replace(' ', "\t")).unwrap(),
            Connections::zero_cost(usize::from(COMMA) + 1),
            english,
            sequences,
            vectors,
        )
    }

    fn convert(japanese: &str, keys: &str) -> String {
        converter(japanese).convert("", keys).unwrap().text()
    }

    #[test]
    fn chooses_the_cheapest_words() {
        let words = "あさ 1 1 3000 朝\nあさ 1 1 4000 麻\nまで 1 1 0 まで";
        assert_eq!(convert(words, "asamade."), "朝まで。");
    }

    #[test]
    fn breaks_ties_the_same_way_every_time() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3000 箸";
        assert_eq!(convert(words, "hashi"), "橋");
        assert_eq!(convert(words, "hashi"), "橋");
    }

    const HASHI: &str = "はし 1 1 3000 橋\nはし 1 1 3200 箸\nを 1 1 0 を\nで 1 1 0 で\n\
                         わたる 1 1 5000 渡る\nたべる 1 1 5000 食べる";

    fn hashi_sequences() -> WordSequences {
        WordSequences::parse(
            "橋 を\t100\nを 渡る\t100\n箸 で\t100\nで 食べる\t100",
            "橋 を 渡る\t100\n箸 で 食べる\t100",
        )
        .unwrap()
    }

    #[test]
    fn a_word_sequence_picks_the_homophone() {
        assert_eq!(convert(HASHI, "hashidetaberu"), "橋で食べる");
        let converter = with_sequences(HASHI, hashi_sequences());
        let text = |keys| converter.convert("", keys).unwrap().text();
        assert_eq!(text("hashidetaberu"), "箸で食べる");
        assert_eq!(text("hashiwowataru"), "橋を渡る");
    }

    #[test]
    fn unseen_sequences_change_nothing() {
        let unrelated =
            WordSequences::parse("雨 が\t100\nが 降る\t100", "雨 が 降る\t100").unwrap();
        let converter_with = with_sequences(HASHI, unrelated);
        for keys in ["hashidetaberu", "hashiwowataru", "hashi made"] {
            assert_eq!(
                converter_with.convert("", keys),
                converter(HASHI).convert("", keys)
            );
        }
    }

    #[test]
    fn breaks_ties_between_sequences_the_same_way_every_time() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3000 箸\nを 1 1 0 を";
        let sequences = WordSequences::parse("橋 を\t100\n箸 を\t100", "").unwrap();
        let converter = with_sequences(words, sequences);
        for _ in 0..10 {
            assert_eq!(converter.convert("", "hashiwo").unwrap().text(), "橋を");
        }
    }

    #[test]
    fn keeps_choosing_by_sequences_in_long_input() {
        let converter = with_sequences(HASHI, hashi_sequences());
        let keys = "hashidetaberu.".repeat(200);
        let text = converter.convert("", &keys).unwrap().text();
        assert_eq!(text, "箸で食べる。".repeat(200));
    }

    #[test]
    fn decides_the_language_by_cost() {
        assert_eq!(convert("まで 1 1 0 まで", "made"), "まで");
        assert_eq!(convert("まで 1 1 9000 まで", "made"), "made");
        assert_eq!(convert("を 1 1 0 を", "PRwo"), "PRを");
    }

    #[test]
    fn splits_unknown_english_where_the_case_changes() {
        let words = "けさ 1 1 4000 今朝\nは 1 1 0 は";
        assert_eq!(convert(words, "kesaPR"), "今朝PR");
        assert_eq!(convert(words, "APIhajson"), "APIはjson");
        assert_eq!(convert(words, "GitHub"), "GitHub");
    }

    #[test]
    fn space_follows_english() {
        assert_eq!(convert("まで 1 1 0 まで", "made in"), "made in");
    }

    #[test]
    fn reads_n_and_nn_by_dictionary() {
        let words = "きねん 1 1 3000 記念\nきんえん 1 1 4000 禁煙";
        assert_eq!(convert(words, "kinen"), "記念");
        assert_eq!(convert(words, "kinnen"), "禁煙");
    }

    #[test]
    fn keeps_decimal_points() {
        assert_eq!(convert("", "1.5."), "1.5。");
    }

    #[test]
    fn candidates_grow_in_proportion_to_the_input() {
        let count = |keys: usize| converter("").nodes(&"q".repeat(keys)).len();
        assert!(count(2000) < count(1000) * 3);
        let keys = "q".repeat(2000);
        assert_eq!(convert("", &keys), keys);
    }

    #[test]
    fn converts_any_printable_keys() {
        for keys in ["", " ", "q", "kyo", " a  b ", "x86_64!?", "n"] {
            assert!(converter("").convert("", keys).is_ok(), "{keys:?}");
        }
        assert_eq!(converter("").convert("", "あ"), Err(UnsupportedKey('あ')));
    }

    const KOUEN: &str = "こうえん 1 1 3000 公園\nこうえん 1 1 3200 講演\n\
                         きょうじゅ 1 1 3000 教授\nあめ 1 1 3000 雨\n\
                         の 1 1 0 の\nを 1 1 0 を\nする 1 1 1000 する\nの 1 1 4000 野";

    fn with_vectors(japanese: &str, vectors: &[(&str, [f32; 3])]) -> Converter {
        let mut text = format!("{} 3\n", vectors.len());
        for (word, [x, y, z]) in vectors {
            text += &format!("{word} {x} {y} {z}\n");
        }
        let mut compact = Vec::new();
        WordVectors::compact(text.as_bytes(), |_| true, &mut compact).unwrap();
        build(
            japanese,
            WordSequences::default(),
            WordVectors::parse(compact).unwrap(),
        )
    }

    fn lecture() -> Converter {
        with_vectors(
            KOUEN,
            &[
                ("教授", [1.0, 0.0, 0.0]),
                ("講演", [1.0, 0.5, 0.0]),
                ("公園", [0.0, 1.0, 0.0]),
                ("雨", [0.0, 0.0, 1.0]),
                ("野", [1.0, 0.0, 0.0]),
            ],
        )
    }

    fn text(converter: &Converter, context: &str, keys: &str) -> String {
        converter.convert(context, keys).unwrap().text()
    }

    #[test]
    fn a_distant_word_picks_the_homophone() {
        assert_eq!(text(&lecture(), "", "kouen"), "公園");
        assert_eq!(text(&lecture(), "", "kyoujunokouen"), "教授の講演");
        assert_eq!(text(&lecture(), "", "kouenwosurukyouju"), "講演をする教授");
    }

    #[test]
    fn the_preceding_text_picks_the_homophone() {
        assert_eq!(text(&lecture(), "教授が来た。", "kouen"), "講演");
    }

    #[test]
    fn unrelated_or_unknown_clues_change_nothing() {
        for context in ["", "雨だった。", "会議だった。", "きょうじゅ", "PR"] {
            for keys in ["kouen", "nazonokouen"] {
                assert_eq!(
                    lecture().convert(context, keys),
                    converter(KOUEN).convert("", keys),
                    "{context} {keys}"
                );
            }
        }
        assert_eq!(text(&lecture(), "", "amenokouen"), "雨の公園");
    }

    #[test]
    fn one_close_clue_beats_many_loose_ones() {
        let converter = with_vectors(
            KOUEN,
            &[
                ("公園", [0.0, 1.0, 0.0]),
                ("講演", [1.0, 0.0, 0.0]),
                ("庭", [0.0, 1.0, 0.0]),
                ("駅", [0.6, 0.0, 0.8]),
            ],
        );
        assert_eq!(text(&converter, "駅", "kouen"), "講演");
        assert_eq!(text(&converter, "庭。駅。駅。駅。", "kouen"), "公園");
    }

    #[test]
    fn the_topic_keeps_particles_in_kana() {
        assert_eq!(text(&lecture(), "教授", "kyoujunokouen"), "教授の講演");
    }

    #[test]
    fn the_topic_does_not_split_a_word() {
        let converter = with_vectors(
            "こうえん 1 1 3000 公園\nこう 1 1 3000 講\nえん 1 1 3000 演\nきょうじゅ 1 1 3000 教授",
            &[
                ("教授", [1.0, 0.0, 0.0]),
                ("講", [1.0, 0.0, 0.0]),
                ("演", [1.0, 0.0, 0.0]),
            ],
        );
        assert_eq!(text(&converter, "教授", "kouen"), "公園");
    }

    #[test]
    fn the_topic_joins_a_word_split_by_the_first_pass() {
        let converter = with_vectors(
            "して 1 1 1000 して\nき 1 1 1000 き\nしてき 1 1 3000 指摘",
            &[("矛盾", [1.0, 0.0, 0.0]), ("指摘", [1.0, 0.0, 0.0])],
        );
        assert_eq!(text(&converter, "", "shiteki"), "してき");
        assert_eq!(text(&converter, "矛盾", "shiteki"), "指摘");
    }

    #[test]
    fn the_same_keys_elsewhere_are_not_evidence() {
        let converter = with_vectors(
            "きしゃ 1 1 3000 記者\nきしゃ 1 1 3200 帰社\nしゃいん 1 1 3000 社員\nと 1 1 0 と",
            &[
                ("記者", [1.0, 0.0, 0.0]),
                ("社員", [0.0, 1.0, 0.0]),
                ("帰社", [0.0, 1.0, 1.0]),
            ],
        );
        assert_eq!(
            text(&converter, "", "shaintokishatokisha"),
            "社員と帰社と帰社"
        );
    }

    #[test]
    fn breaks_ties_between_topics_the_same_way_every_time() {
        let converter = with_vectors(
            "はし 1 1 3000 橋\nはし 1 1 3000 箸",
            &[
                ("橋", [1.0, 0.0, 0.0]),
                ("箸", [1.0, 0.0, 0.0]),
                ("川", [1.0, 0.0, 0.0]),
            ],
        );
        for _ in 0..10 {
            assert_eq!(text(&converter, "川", "hashi"), "橋");
        }
    }

    #[test]
    fn only_nearby_clues_count_in_long_input() {
        let filler = "ame.".repeat(100);
        let filler_text = "雨。".repeat(100);
        assert_eq!(
            text(&lecture(), "", &format!("kyouju.{filler}kouen")),
            format!("教授。{filler_text}公園")
        );
        assert_eq!(
            text(&lecture(), "", &format!("{filler}kyoujunokouen")),
            format!("{filler_text}教授の講演")
        );
        let old_context = format!("教授{}", "。".repeat(200));
        assert_eq!(text(&lecture(), &old_context, "kouen"), "公園");
    }

    fn candidate_texts(converter: &Converter, context: &str, keys: &str) -> Vec<String> {
        let found = converter.candidates(context, keys).unwrap();
        found.iter().map(Conversion::text).collect()
    }

    #[test]
    fn candidates_differ_in_spelling_and_come_cheapest_first() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3200 箸\nは 1 1 9000 箸\nし 1 1 0 \nを 1 1 0 を";
        let found = converter(words).candidates("", "hashiwo").unwrap();
        assert_eq!(found[0].text(), "橋を");
        assert_eq!(found[1].text(), "箸を");
        assert!(found.is_sorted_by_key(|conversion| conversion.cost));
        let texts: BTreeSet<_> = found.iter().map(Conversion::text).collect();
        assert_eq!(texts.len(), found.len());
    }

    #[test]
    fn the_first_candidate_is_the_conversion() {
        let with_sequence = with_sequences(HASHI, hashi_sequences());
        for (converter, context) in [(&with_sequence, ""), (&lecture(), "教授が来た。")] {
            for keys in ["", "hashidetaberu", "kouen", "made in PR 1.5."] {
                let found = converter.candidates(context, keys).unwrap();
                assert_eq!(
                    found[0],
                    converter.convert(context, keys).unwrap(),
                    "{keys}"
                );
            }
        }
        assert_eq!(candidate_texts(&lecture(), "教授", "kouen")[0], "講演");
        assert_eq!(
            converter("").candidates("", "あ"),
            Err(UnsupportedKey('あ'))
        );
    }

    #[test]
    fn segments_keep_how_each_word_reads() {
        let words = "きょうは 1 1 0 今日は";
        let conversion = converter(words).convert("", "kyouhaPR made.").unwrap();
        let readings: Vec<_> = conversion.segments.iter().map(|s| &*s.reading).collect();
        assert_eq!(readings, ["きょうは", "PR", " ", "made", "。"]);
    }
}
