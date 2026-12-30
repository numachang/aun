use std::collections::BTreeMap;
use std::fmt;

use crate::dictionary::{Connections, English, Japanese, PosId, Prefix};
use crate::romaji::{Kana, kana_at};
use crate::sequences::{History, WordSequences};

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
}

struct Node<'a> {
    start: usize,
    end: usize,
    left: PosId,
    right: PosId,
    cost: i32,
    surface: &'a str,
    kind: Kind,
    from_dictionary: bool,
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
struct State<'a> {
    kind: Kind,
    right: PosId,
    history: History<'a>,
}

type Arrivals<'a> = BTreeMap<State<'a>, Arrival>;

impl Converter {
    pub fn new(
        japanese: Japanese,
        connections: Connections,
        english: English,
        sequences: WordSequences,
    ) -> Self {
        Self {
            japanese,
            connections,
            english,
            sequences,
        }
    }

    pub fn convert(&self, keys: &str) -> Result<Conversion, UnsupportedKey> {
        if let Some(key) = keys.chars().find(|c| !matches!(c, ' '..='~')) {
            return Err(UnsupportedKey(key));
        }
        Ok(self.shortest_path(keys, &self.nodes(keys)))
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
                kind: Kind::Japanese,
                from_dictionary: true,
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
        debug_assert!(nodes.is_sorted_by_key(|node| node.start));
        let mut arrivals: Vec<Arrivals> = vec![BTreeMap::new(); keys.len() + 1];
        let origin = Arrival {
            cost: 0,
            last_step: None,
        };
        let sentence_start = State {
            kind: Kind::Symbol,
            right: SENTENCE_EDGE,
            history: History::default(),
        };
        arrivals[0].insert(sentence_start, origin);

        let mut steps = Vec::new();
        let mut index = 0;
        for group in nodes.chunk_by(|a, b| a.start == b.start) {
            let states = cheapest(std::mem::take(&mut arrivals[group[0].start]));
            for node in group {
                for (history, best) in self.cheapest_extensions(&states, node) {
                    let state = State {
                        kind: node.kind,
                        right: node.right,
                        history,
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

        let last = cheapest(std::mem::take(&mut arrivals[keys.len()]))
            .into_iter()
            .filter_map(|(state, arrival)| {
                let connection = self.connection(&state, Kind::Symbol, SENTENCE_EDGE)?;
                Some(Arrival {
                    cost: arrival.cost + connection,
                    ..arrival
                })
            })
            .min_by_key(|arrival| arrival.cost)
            .expect("どの打鍵も、記号かかなか英字として必ず経路に入る");
        let mut segments = Vec::new();
        let mut next = last.last_step;
        while let Some(step) = next {
            let node = &nodes[steps[step].node];
            segments.push(Segment {
                keys: keys[node.start..node.end].to_owned(),
                surface: node.surface.to_owned(),
                kind: node.kind,
            });
            next = steps[step].previous;
        }
        segments.reverse();
        Conversion {
            segments,
            cost: last.cost,
        }
    }

    fn cheapest_extensions<'a>(
        &self,
        states: &[(State<'a>, Arrival)],
        node: &Node<'a>,
    ) -> Vec<(History<'a>, Arrival)> {
        let mut extended: Vec<(History, Arrival)> = Vec::new();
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
                cost: arrival.cost + added,
                ..arrival
            };
            match extended.iter_mut().find(|(known, _)| *known == history) {
                Some((_, known)) if total.cost < known.cost => *known = total,
                Some(_) => {}
                None => extended.push((history, total)),
            }
        }
        extended
    }

    fn connection(&self, previous: &State<'_>, kind: Kind, left: PosId) -> Option<i32> {
        match (previous.kind, kind) {
            (Kind::English, Kind::English) => None,
            (Kind::English, Kind::Space) | (Kind::Space, _) => Some(0),
            (_, Kind::Space) => Some(STRAY_SPACE_COST),
            _ => Some(self.connections.cost(previous.right, left)),
        }
    }
}

fn cheapest(arrivals: Arrivals<'_>) -> Vec<(State<'_>, Arrival)> {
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
        kind,
        from_dictionary: false,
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
            kind,
            from_dictionary: false,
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
        let mut english = English::default();
        english.add(10, "made\nin\nto\ngo");
        Converter::new(
            Japanese::parse(japanese.replace(' ', "\t")).unwrap(),
            Connections::zero_cost(usize::from(COMMA) + 1),
            english,
            sequences,
        )
    }

    fn convert(japanese: &str, keys: &str) -> String {
        converter(japanese).convert(keys).unwrap().text()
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
        let text = |keys| converter.convert(keys).unwrap().text();
        assert_eq!(text("hashidetaberu"), "箸で食べる");
        assert_eq!(text("hashiwowataru"), "橋を渡る");
    }

    #[test]
    fn unseen_sequences_change_nothing() {
        let unrelated =
            WordSequences::parse("雨 が\t100\nが 降る\t100", "雨 が 降る\t100").unwrap();
        let converter_with = with_sequences(HASHI, unrelated);
        for keys in ["hashidetaberu", "hashiwowataru", "hashi made"] {
            assert_eq!(converter_with.convert(keys), converter(HASHI).convert(keys));
        }
    }

    #[test]
    fn breaks_ties_between_sequences_the_same_way_every_time() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3000 箸\nを 1 1 0 を";
        let sequences = WordSequences::parse("橋 を\t100\n箸 を\t100", "").unwrap();
        let converter = with_sequences(words, sequences);
        for _ in 0..10 {
            assert_eq!(converter.convert("hashiwo").unwrap().text(), "橋を");
        }
    }

    #[test]
    fn keeps_choosing_by_sequences_in_long_input() {
        let converter = with_sequences(HASHI, hashi_sequences());
        let keys = "hashidetaberu.".repeat(200);
        let text = converter.convert(&keys).unwrap().text();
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
            assert!(converter("").convert(keys).is_ok(), "{keys:?}");
        }
        assert_eq!(converter("").convert("あ"), Err(UnsupportedKey('あ')));
    }
}
