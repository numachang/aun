use std::collections::BTreeMap;
use std::fmt;

use crate::dictionary::{Connections, English, Japanese, PosId, Prefix};
use crate::romaji::{Kana, kana_at};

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
}

struct Node<'a> {
    start: usize,
    end: usize,
    left: PosId,
    right: PosId,
    cost: i32,
    surface: &'a str,
    kind: Kind,
}

#[derive(Clone, Copy)]
struct Arrival {
    cost: i32,
    last_node: Option<usize>,
}

type State = (Kind, PosId);

impl Converter {
    pub fn new(japanese: Japanese, connections: Connections, english: English) -> Self {
        Self {
            japanese,
            connections,
            english,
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
        let mut arrivals: Vec<BTreeMap<State, Arrival>> = vec![BTreeMap::new(); keys.len() + 1];
        let origin = Arrival {
            cost: 0,
            last_node: None,
        };
        arrivals[0].insert((Kind::Symbol, SENTENCE_EDGE), origin);

        let mut previous = vec![None; nodes.len()];
        let mut from_left: BTreeMap<State, Option<Arrival>> = BTreeMap::new();
        let mut position = 0;
        for (index, node) in nodes.iter().enumerate() {
            if node.start != position {
                position = node.start;
                from_left.clear();
            }
            let best = *from_left
                .entry((node.kind, node.left))
                .or_insert_with(|| self.best(&arrivals[position], node.kind, node.left));
            let Some(best) = best else { continue };
            previous[index] = best.last_node;
            let arrival = Arrival {
                cost: best.cost + node.cost,
                last_node: Some(index),
            };
            arrivals[node.end]
                .entry((node.kind, node.right))
                .and_modify(|known| {
                    if arrival.cost < known.cost {
                        *known = arrival;
                    }
                })
                .or_insert(arrival);
        }

        let last = self
            .best(&arrivals[keys.len()], Kind::Symbol, SENTENCE_EDGE)
            .expect("どの打鍵も、記号かかなか英字として必ず経路に入る");
        let mut segments = Vec::new();
        let mut next = last.last_node;
        while let Some(index) = next {
            let node = &nodes[index];
            segments.push(Segment {
                keys: keys[node.start..node.end].to_owned(),
                surface: node.surface.to_owned(),
                kind: node.kind,
            });
            next = previous[index];
        }
        segments.reverse();
        Conversion {
            segments,
            cost: last.cost,
        }
    }

    fn best(
        &self,
        arrivals: &BTreeMap<State, Arrival>,
        kind: Kind,
        left: PosId,
    ) -> Option<Arrival> {
        arrivals
            .iter()
            .filter_map(|(&(previous, right), arrival)| {
                let connection = match (previous, kind) {
                    (Kind::English, Kind::English) => return None,
                    (Kind::English, Kind::Space) | (Kind::Space, _) => 0,
                    (_, Kind::Space) => STRAY_SPACE_COST,
                    _ => self.connections.cost(right, left),
                };
                Some(Arrival {
                    cost: arrival.cost + connection,
                    ..*arrival
                })
            })
            .min_by_key(|arrival| arrival.cost)
    }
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converter(japanese: &str) -> Converter {
        let mut english = English::default();
        english.add(10, "made\nin\nto\ngo");
        Converter::new(
            Japanese::parse(japanese.replace(' ', "\t")).unwrap(),
            Connections::zero_cost(usize::from(COMMA) + 1),
            english,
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
