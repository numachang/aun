use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::{Deserialize, Serialize};

use crate::dictionary::{Dictionary, PosId, Prefix, Tables};
use crate::form::wide;
use crate::learned::{Choice, Learned, Lesson, Scene, Strength};
use crate::literal;
use crate::meanings::Meanings;
use crate::romaji::{Kana, kana_at};
use crate::sequences::{History, WordId};
use crate::spelling;
use crate::topic::{Topic, is_hiragana};

// Mozcの`id.def`の番号。
const SENTENCE_EDGE: PosId = 0;
const NOUN_VERBAL: PosId = 1841;
const NOUN: PosId = 1851;
const NUMBER: PosId = 2043;
/// 「共」「旧」など。「各」「新」のように英語の前にもよく付く接頭辞は、別の番号を持つ。
const RARE_PREFIX: PosId = 2600;
const SYMBOL: PosId = 2644;
const PERIOD: PosId = 2652;
const COMMA: PosId = 2658;

const ENGLISH_BASE_COST: i32 = 4500;
const ENGLISH_COST_PER_LEVEL: i32 = 50;
const OTHER_CASE_COST: i32 = 1500;
const CAPITALIZED_ENDS_MID_SYLLABLE_COST: i32 = 3500;
const CAPITALIZED_ENDS_SHORT_COST: i32 = 2500;
const SHORT_CAPITALIZED_LEN: usize = 3;
const COMMON_ENGLISH_LEVEL: u8 = 20;
const UNKNOWN_CAPITALIZED_COST_PER_KEY: i32 = 1000;
const UNKNOWN_ENGLISH_BASE_COST: i32 = 5000;
const UNKNOWN_ENGLISH_COST_PER_KEY: i32 = 1700;
const UNKNOWN_ENGLISH_COST_PER_CASE_CHANGE: i32 = 3000;
/// これより長い英単語は、英字の並びの終わりまで続くものだけを候補にする。
const MAX_ENGLISH_LEN: usize = 40;
/// 空白は英単語の間に打つので、その後の日本語は選ばれにくくする。
const JAPANESE_AFTER_SPACE_COST: i32 = 4000;
const OPTION_BASE_COST: i32 = 1500;
const OPTION_COST_PER_KEY: i32 = 900;
pub(crate) const FILE_EXTENSIONS: &[&str] = &[
    "bat", "c", "cfg", "conf", "cpp", "cs", "css", "csv", "dll", "docx", "env", "exe", "gif",
    "git", "go", "h", "html", "ini", "java", "jpg", "js", "json", "jsonl", "jsx", "kt", "lock",
    "log", "md", "pdf", "php", "png", "pptx", "ps1", "py", "rb", "rs", "sh", "sql", "svg", "swift",
    "tar", "toml", "ts", "tsv", "tsx", "txt", "xlsx", "xml", "yaml", "yml", "zip",
];
const UNKNOWN_KANA_COST: i32 = 12000;
const ENGLISH_AFTER_RARE_PREFIX_COST: i32 = 500;
const STRAY_SPACE_COST: i32 = 30000;
const LEARNED_DISCOUNT_PER_CHOICE: i32 = 1000;
const MAX_LEARNED_STREAK: u8 = 4;
const DECISIVE_LEARNED_DISCOUNT: i32 = 10000;
const LEARNED_UNKNOWN_COST: i32 = 7000;
const SEQUENCE_PENALTY: i32 = 1000;
const BEAM_WIDTH: usize = 50;
/// 覚えた語に変わると次の語の直前の表記も変わるので、落ち着くまで解き直す。その回数の上限。
const MAX_PLACE_PASSES: usize = 4;
const MAX_UNSORTED: usize = 4 * BEAM_WIDTH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Japanese,
    English,
    Space,
    Symbol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "blood", derive(Serialize, Deserialize))]
pub struct Segment {
    pub keys: String,
    /// かなで打った語は読み。英単語は打鍵と同じ。記号は表記と同じ。
    pub reading: String,
    pub surface: String,
    pub kind: Kind,
}

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(feature = "blood", derive(Deserialize))]
pub struct Conversion {
    pub segments: Vec<Segment>,
    pub cost: i32,
}

impl Conversion {
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.surface.as_str()).collect()
    }
}

/// 語と、その語の打鍵の範囲。
pub(crate) fn spans(words: &[Segment]) -> impl Iterator<Item = (Range<usize>, &Segment)> {
    let mut end = 0;
    words.iter().map(move |word| {
        let start = end;
        end += word.keys.len();
        (start..end, word)
    })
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
    #[cfg(feature = "blood")]
    pub(crate) blood: Option<crate::blood::Engine>,
    dictionary: Dictionary,
    meanings: Option<Meanings>,
    learned: RwLock<Arc<Learned>>,
    /// 変換の間だけ借りる。同時に変換したスレッドの数まで増える。
    recent: Mutex<Vec<Recent>>,
}

/// 打鍵の範囲。どの経路の語も、この両端をまたがない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fixed {
    pub keys: Range<usize>,
    /// `None`なら区切りだけが決まっている。`Some`なら、範囲をこの語の並びで書く。
    pub words: Option<Vec<Segment>>,
}

struct Limits<'a> {
    walls: BTreeSet<usize>,
    words: Vec<(Range<usize>, &'a Segment)>,
    /// 打ったまま1語にする範囲。
    literals: Vec<Range<usize>>,
}

impl<'a> Limits<'a> {
    /// `literals`のうち、`fixed`と重なるものは使わない。直した結果を優先するため。
    fn new(fixed: &'a [Fixed], mut literals: Vec<Range<usize>>) -> Self {
        let mut walls = BTreeSet::new();
        let mut words = Vec::new();
        for range in fixed {
            walls.extend([range.keys.start, range.keys.end]);
            let start = range.keys.start;
            for (at, word) in spans(range.words.as_deref().unwrap_or_default()) {
                walls.insert(start + at.end);
                words.push((start + at.start..start + at.end, word));
            }
        }
        literals.retain(|literal| {
            let mut others = fixed.iter().map(|fixed| &fixed.keys);
            !others.any(|keys| keys.start < literal.end && literal.start < keys.end)
        });
        walls.extend(literals.iter().flat_map(|keys| [keys.start, keys.end]));
        Self {
            walls,
            words,
            literals,
        }
    }

    fn wall_after(&self, at: usize) -> Option<usize> {
        self.walls.range(at + 1..).next().copied()
    }

    fn allows(&self, node: &Node<'_>) -> bool {
        if self
            .wall_after(node.start)
            .is_some_and(|wall| wall < node.end)
        {
            return false;
        }
        self.word_at(node.start)
            .is_none_or(|(keys, word)| *keys == (node.start..node.end) && node.spells(word))
    }

    fn word_at(&self, at: usize) -> Option<&(Range<usize>, &'a Segment)> {
        let index = self.words.partition_point(|(keys, _)| keys.end <= at);
        self.words.get(index).filter(|(keys, _)| keys.start <= at)
    }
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
    word: Option<WordId>,
    topic_discount: i32,
    learned_discount: i32,
    after_wall: bool,
    is_recased: bool,
    /// 直前が日本語のときだけ使うなら`Some(true)`、日本語でないときだけ使うなら`Some(false)`。
    follows_japanese: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct State<T> {
    kind: Kind,
    right: PosId,
    history: History,
    text: T,
}

/// 経路の探索で、ある位置に、ある状態で着く、いちばん安い行き方。
#[derive(Clone, Copy, PartialEq)]
struct Arrival<T> {
    state: State<T>,
    cost: i32,
    /// [`Column::edges`]の番号と、その語の始まる位置の[`Column::arrivals`]の番号。
    from: Option<(usize, usize)>,
}

/// [`Node`]のうち、経路の探索の結果を左右するもの。
#[derive(Clone, Copy, PartialEq)]
struct Edge<T> {
    start: usize,
    left: PosId,
    right: PosId,
    kind: Kind,
    cost: i32,
    discount: i32,
    word: Option<WordId>,
    after_wall: bool,
    follows_japanese: Option<bool>,
    surface: T,
}

/// 打鍵の1つの位置。
#[derive(Clone, Default)]
struct Column<T> {
    /// ここで終わる語。
    edges: Vec<Edge<T>>,
    arrivals: Vec<Arrival<T>>,
}

/// 前の打鍵での探索。同じ語が並ぶ位置の結果は、次の打鍵でも使い回す。
#[derive(Default)]
struct Recent {
    first: Vec<Column<()>>,
    second: Vec<Column<()>>,
    texts: Vec<Column<TextHash>>,
}

trait Spelled: Copy + Default + Ord {
    fn then(self, surface: &str) -> Self;
}

impl Spelled for () {
    fn then(self, _: &str) {}
}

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

impl Converter {
    pub fn new(dictionary: Dictionary) -> Self {
        Self {
            #[cfg(feature = "blood")]
            blood: None,
            dictionary,
            meanings: None,
            learned: RwLock::default(),
            recent: Mutex::default(),
        }
    }

    fn with_recent<R>(&self, run: impl FnOnce(&mut Recent) -> R) -> R {
        let pool = || self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let mut recent = pool().pop().unwrap_or_default();
        let result = run(&mut recent);
        pool().push(recent);
        result
    }

    pub fn set_learned(&self, learned: Learned) {
        *self.learned.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(learned);
    }

    pub fn learn(&self, lessons: impl IntoIterator<Item = Lesson>) {
        let mut learned = self.learned.write().unwrap_or_else(PoisonError::into_inner);
        for lesson in lessons {
            Arc::make_mut(&mut learned).apply(lesson);
        }
    }

    pub(crate) fn learned(&self) -> Arc<Learned> {
        let learned = self.learned.read();
        learned.unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn with_meanings(self, meanings: Meanings) -> Self {
        Self {
            meanings: Some(meanings),
            ..self
        }
    }

    pub(crate) fn meaning(&self, words: &[Segment]) -> Vec<&str> {
        let Some(meanings) = &self.meanings else {
            return Vec::new();
        };
        (words.iter())
            .filter(|word| word.kind == Kind::Japanese)
            .map(|word| meanings.of(&word.surface, &word.reading))
            .find(|senses| !senses.is_empty())
            .unwrap_or_default()
    }

    pub(crate) fn translations(&self, surface: &str, reading: &str) -> Vec<&str> {
        let meanings = self.meanings.as_ref();
        meanings.map_or_else(Vec::new, |known| known.translations(surface, reading))
    }

    pub(crate) fn emoji(&self, reading: &str) -> Vec<&str> {
        let meanings = self.meanings.as_ref();
        meanings.map_or_else(Vec::new, |known| known.emoji(reading))
    }

    /// `context`は、カーソルの直前にある確定済みの文章。
    pub fn convert(&self, context: &str, keys: &str) -> Result<Conversion, UnsupportedKey> {
        self.convert_fixed(context, keys, &[])
    }

    /// `fixed`は打鍵の順に並び、重ならない。
    pub(crate) fn convert_fixed(
        &self,
        context: &str,
        keys: &str,
        fixed: &[Fixed],
    ) -> Result<Conversion, UnsupportedKey> {
        #[cfg(feature = "blood")]
        if let Some(mut results) = self.blood_convert(context, keys, fixed, false) {
            return Ok(results.swap_remove(0));
        }
        let learned = self.learned();
        let tables = self.dictionary.tables();
        let best =
            self.with_recent(|recent| tables.best(context, keys, fixed, &learned, recent))?;
        Ok(best.1)
    }

    /// 表記の違う変換結果を並べる。先頭は[`convert`](Self::convert)の結果で、残りはコストの安い順。
    pub fn candidates(&self, context: &str, keys: &str) -> Result<Vec<Conversion>, UnsupportedKey> {
        self.candidates_fixed(context, keys, &[])
    }

    /// 最後の語が、打ったまま残すパスなどか。
    pub(crate) fn ends_in_literal(&self, context: &str, keys: &str, fixed: &[Fixed]) -> bool {
        let limits = Limits::new(fixed, self.dictionary.tables().literals(context, keys));
        limits
            .literals
            .last()
            .is_some_and(|last| last.end == keys.len())
    }

    pub(crate) fn is_english_word(&self, word: &str) -> bool {
        self.dictionary.tables().english.level(word).is_some()
    }

    /// 書きかけか打ち間違いの綴りから、打とうとした英単語を探す。前に選んだ語を先頭にする。
    pub(crate) fn spellings(&self, typed: &str, allows_typos: bool) -> Vec<String> {
        let mut found = spelling::find(self.dictionary.tables().english, typed, allows_typos);
        let learned = self.learned();
        let chosen = learned.spelling(typed);
        if let Some(at) = chosen.and_then(|chosen| found.iter().position(|word| word == chosen)) {
            found[..=at].rotate_right(1);
        }
        found
    }

    pub(crate) fn symbols(&self, reading: &str) -> Vec<&str> {
        self.dictionary.tables().symbols.read_as(reading)
    }

    pub(crate) fn candidates_fixed(
        &self,
        context: &str,
        keys: &str,
        fixed: &[Fixed],
    ) -> Result<Vec<Conversion>, UnsupportedKey> {
        #[cfg(feature = "blood")]
        if let Some(results) = self.blood_convert(context, keys, fixed, true) {
            return Ok(results);
        }
        let tables = self.dictionary.tables();
        let learned = self.learned();
        self.with_recent(|recent| {
            let (nodes, best) = tables.best(context, keys, fixed, &learned, recent)?;
            let mut seen_texts = BTreeSet::from([best.text()]);
            let ending = ending(keys, &nodes);
            let mut ends = tables.search(&ending, &mut recent.texts);
            ends.sort_by_key(|&(_, cost)| cost);
            let mut seen = BTreeSet::new();
            let columns = &recent.texts;
            let others = (ends.iter())
                .filter(|(end, _)| seen.insert(columns[keys.len()].arrivals[*end].state.text))
                .map(|&(end, cost)| trace(context, keys, &ending, columns, end, cost))
                .filter(|other| seen_texts.insert(other.text()));
            Ok(std::iter::once(best).chain(others).collect())
        })
    }
}

impl<'a> Tables<'a> {
    fn literals(&self, context: &str, keys: &str) -> Vec<Range<usize>> {
        literal::ranges(context, keys, |word| self.english.level(word).is_some())
    }

    fn best(
        &self,
        context: &str,
        keys: &'a str,
        fixed: &'a [Fixed],
        learned: &'a Learned,
        recent: &mut Recent,
    ) -> Result<(Vec<Node<'a>>, Conversion), UnsupportedKey> {
        if let Some(key) = keys.chars().find(|c| !matches!(c, ' '..='~')) {
            return Err(UnsupportedKey(key));
        }
        let limits = Limits::new(fixed, self.literals(context, keys));
        let mut nodes = self.nodes(keys, &limits, learned, &Scene::new(context, keys));
        let first = self.shortest_path(context, keys, &nodes, &mut recent.first);
        let mut scene = Scene::with_words(context, keys, &first.segments);
        let mut places = learned.places_within(&scene);
        let mut best = None;
        for _ in 0..MAX_PLACE_PASSES {
            let is_moved = best.is_some() || !places.is_empty();
            if is_moved {
                nodes = self.nodes(keys, &limits, learned, &scene);
            }
            let is_replaced = favor_instead_of_words(learned, &scene, &first, &mut nodes);
            let is_discounted = self.discount_by_topic(context, keys, &first, &mut nodes);
            if !(is_moved || is_replaced || is_discounted) {
                break;
            }
            let solved = self.shortest_path(context, keys, &nodes, &mut recent.second);
            scene = Scene::with_words(context, keys, &solved.segments);
            best = Some(solved);
            let moved = learned.places_within(&scene);
            if moved == places {
                break;
            }
            places = moved;
        }
        Ok((nodes, best.unwrap_or(first)))
    }

    fn discount_by_topic(
        &self,
        context: &str,
        keys: &str,
        first: &Conversion,
        nodes: &mut [Node<'_>],
    ) -> bool {
        let topic = Topic::new(self.vectors, context, keys, &first.segments);
        let mut discounted = false;
        for node in nodes {
            if node.from_dictionary || node.kind == Kind::English {
                node.topic_discount =
                    topic.discount(node.start..node.end, node.surface_ignoring_recase());
                discounted |= node.topic_discount > 0;
            }
        }
        discounted
    }

    fn nodes(
        &self,
        keys: &'a str,
        limits: &Limits<'a>,
        learned: &'a Learned,
        scene: &Scene,
    ) -> Vec<Node<'a>> {
        let kana: Vec<_> = (0..keys.len())
            .map(|at| {
                let mut kana = kana_at(keys, at);
                kana.retain(|kana| kana.text != "ー" || follows_kana(keys, at));
                kana
            })
            .collect();
        let mut nodes = Vec::new();
        for start in 0..keys.len() {
            if let Some(literal) = limits.literals.iter().find(|keys| keys.contains(&start)) {
                if start == literal.start {
                    let word = &keys[literal.clone()];
                    nodes.push(Node::noun(start, word.len(), word, Kind::English, 0));
                }
                continue;
            }
            let first_at_start = nodes.len();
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
            // 数字と長い英字の並びは途中で切ったノードを作らないので、区切りで終わりにする。
            let within = &keys[..limits.wall_after(start).unwrap_or(keys.len())];
            self.push_english(within, start, &mut nodes);
            self.push_names(within, start, &mut nodes);
            nodes.extend(option(within, start));
            nodes.extend(self.file_name(within, start));
            nodes.extend(non_letter(within, start).map(|node| {
                // 始めに打ったパスなどの後ろでは、文の初めと同じように、日本語か英語かを決める。
                // `cat ./a.txt make`のように、コマンドの途中なら変えない。
                let restarts = node.kind == Kind::Space
                    && limits.literals.iter().any(|keys| keys.end == start)
                    && !keys[..start].contains(' ');
                let right = if restarts { SENTENCE_EDGE } else { node.right };
                Node { right, ..node }
            }));
            for (end, kind, choice) in learned_words(learned, &kana, keys, scene, start) {
                favor(&mut nodes, first_at_start, start..end, kind, &choice);
            }
        }
        if !limits.walls.is_empty() {
            apply(limits, &mut nodes);
        }
        nodes
    }

    fn push_japanese(
        &self,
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
                left: word.left,
                right: word.right,
                reading: word.reading,
                from_dictionary: true,
                word: word.id,
                ..Node::noun(start, end - start, word.surface, Kind::Japanese, word.cost)
            }));
            self.push_japanese(kana, start, end, &prefix, nodes);
        }
    }

    fn push_english(&self, keys: &'a str, start: usize, nodes: &mut Vec<Node<'a>>) {
        let letters = keys[start..]
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        let listed = self.english.longest_prefix(&keys[start..]);
        let whole_run = (letters > MAX_ENGLISH_LEN).then_some(letters);
        for len in (1..=letters.min(MAX_ENGLISH_LEN)).chain(whole_run) {
            let word = &keys[start..start + len];
            let is_listed = len <= listed;
            let mut cost = if is_listed {
                self.english_cost(word)
            } else {
                unknown_english_cost(word)
            };
            if len < letters && starts_with_one_capital(word) {
                if splits_syllable(word, &keys[start + len..])
                    && !(is_listed && self.has_cased_spelling(word))
                {
                    cost += CAPITALIZED_ENDS_MID_SYLLABLE_COST;
                }
                if len <= SHORT_CAPITALIZED_LEN && !(is_listed && self.is_common_english(word)) {
                    cost += CAPITALIZED_ENDS_SHORT_COST;
                }
            }
            let noun = Node::noun(start, len, word, Kind::English, cost);
            if !(is_listed && self.prefers_cased_spelling(keys, start..start + len)) {
                push_noun(noun, nodes);
                continue;
            }
            let follows_japanese = needs_japanese_before(keys, start);
            if follows_japanese.is_some() {
                push_noun(
                    Node {
                        follows_japanese: Some(false),
                        ..noun
                    },
                    nodes,
                );
            }
            push_noun(
                Node {
                    cost: cost + OTHER_CASE_COST,
                    follows_japanese,
                    ..noun
                },
                nodes,
            );
        }
    }

    fn push_names(&self, keys: &'a str, start: usize, nodes: &mut Vec<Node<'a>>) {
        for len in 1..=self
            .english
            .longest_prefix(&keys[start..])
            .min(MAX_ENGLISH_LEN)
        {
            let typed = &keys[start..start + len];
            let Some(name) = self.english.cased(typed) else {
                continue;
            };
            if is_part_of_identifier_or_number(keys, start..start + len) {
                continue;
            }
            let mut cost = self.english_cost(typed);
            if !name.precedes_typed {
                cost += OTHER_CASE_COST;
            }
            let noun = Node {
                reading: typed,
                is_recased: true,
                follows_japanese: needs_japanese_before(keys, start),
                ..Node::noun(start, len, name.surface, Kind::English, cost)
            };
            push_noun(noun, nodes);
        }
    }

    fn has_cased_spelling(&self, word: &str) -> bool {
        self.english.cased(&word.to_ascii_lowercase()).is_some()
    }

    fn is_common_english(&self, word: &str) -> bool {
        let level = self.english.level(&word.to_ascii_lowercase());
        level.is_some_and(|level| level <= COMMON_ENGLISH_LEVEL)
    }

    fn prefers_cased_spelling(&self, keys: &str, word: Range<usize>) -> bool {
        let name = self.english.cased(&keys[word.clone()]);
        name.is_some_and(|name| name.precedes_typed) && !is_part_of_identifier_or_number(keys, word)
    }

    fn english_cost(&self, word: &str) -> i32 {
        match self.english.level(word) {
            Some(level) => ENGLISH_BASE_COST + ENGLISH_COST_PER_LEVEL * i32::from(level),
            None => unknown_english_cost(word),
        }
    }

    fn file_name(&self, keys: &'a str, start: usize) -> Option<Node<'a>> {
        if keys[..start].ends_with(is_name_key) {
            return None;
        }
        let rest = &keys[start..];
        let (name, after) = rest.split_once('.')?;
        if name.is_empty() || !name.chars().all(is_name_key) {
            return None;
        }
        let extension = (FILE_EXTENSIONS.iter())
            .filter(|&&extension| after.starts_with(extension))
            .max_by_key(|extension| extension.len())?;
        let len = name.len() + 1 + extension.len();
        let mut cost = self.english_cost(name);
        if self.prefers_cased_spelling(keys, start..start + len) {
            cost = cost.max(self.english_cost(&rest[..len])) + OTHER_CASE_COST;
        }
        Some(Node::noun(start, len, &rest[..len], Kind::English, cost))
    }

    fn shortest_path(
        &self,
        context: &str,
        keys: &str,
        nodes: &[Node<'_>],
        columns: &mut Vec<Column<()>>,
    ) -> Conversion {
        let ending = ending(keys, nodes);
        let ends = self.search(&ending, columns);
        let &(end, cost) = (ends.iter())
            .min_by_key(|(_, cost)| *cost)
            .expect("どの打鍵も、記号かかなか英字として必ず経路に入る");
        trace(context, keys, &ending, columns, end, cost)
    }

    /// 全部の打鍵を読む経路の、最後の位置での[`Column::arrivals`]の番号とコスト。
    fn search<T: Spelled>(
        &self,
        ending: &[Vec<&Node<'_>>],
        columns: &mut Vec<Column<T>>,
    ) -> Vec<(usize, i32)> {
        columns.resize(ending.len(), Column::default());
        columns[0].arrivals = vec![Arrival {
            state: State {
                kind: Kind::Symbol,
                right: SENTENCE_EDGE,
                history: History::default(),
                text: T::default(),
            },
            cost: 0,
            from: None,
        }];
        let mut is_same = vec![true];
        for (end, nodes) in ending.iter().enumerate().skip(1) {
            let edges: Vec<Edge<T>> = nodes.iter().map(|node| node.edge()).collect();
            let (before, column) = columns.split_at_mut(end);
            let column = &mut column[0];
            if column.edges == edges && edges.iter().all(|edge| is_same[edge.start]) {
                is_same.push(true);
                continue;
            }
            let arrivals = self.arrive(before, &edges, nodes);
            is_same.push(arrivals == column.arrivals);
            *column = Column { edges, arrivals };
        }
        (columns[ending.len() - 1].arrivals.iter().enumerate())
            .filter_map(|(at, arrival)| {
                let connection = self.connection(&arrival.state, Kind::Symbol, SENTENCE_EDGE)?;
                Some((at, arrival.cost + connection))
            })
            .collect()
    }

    /// ある位置で終わる語`edges`のどれかで着く、いちばん安い[`BEAM_WIDTH`]通り。
    fn arrive<T: Spelled>(
        &self,
        before: &[Column<T>],
        edges: &[Edge<T>],
        nodes: &[&Node<'_>],
    ) -> Vec<Arrival<T>> {
        let mut arrivals: Vec<Arrival<T>> = Vec::new();
        let mut limit = i32::MAX;
        for (at, (edge, node)) in edges.iter().zip(nodes).enumerate() {
            for (previous, arrival) in before[edge.start].arrivals.iter().enumerate() {
                let Some((cost, history)) = self.step(arrival, edge) else {
                    continue;
                };
                if cost > limit {
                    continue;
                }
                let state = State {
                    kind: edge.kind,
                    right: edge.right,
                    history,
                    text: arrival.state.text.then(node.surface),
                };
                arrivals.push(Arrival {
                    state,
                    cost,
                    from: Some((at, previous)),
                });
                if arrivals.len() == MAX_UNSORTED {
                    keep_cheapest(&mut arrivals);
                    if let Some(last) = arrivals.get(BEAM_WIDTH - 1) {
                        limit = last.cost;
                    }
                }
            }
        }
        keep_cheapest(&mut arrivals);
        arrivals
    }

    /// 語`edge`を続けたときのコストの合計と、次の語のための履歴。続けられなければ`None`。
    fn step<T: Spelled>(&self, before: &Arrival<T>, edge: &Edge<T>) -> Option<(i32, History)> {
        let is_japanese = before.state.kind == Kind::Japanese;
        if (edge.follows_japanese).is_some_and(|needed| needed != is_japanese) {
            return None;
        }
        let connection = self.connection(&before.state, edge.kind, edge.left);
        let mut added = edge.cost + connection.or(edge.after_wall.then_some(0))?;
        let (history, sequence) = self.sequences.follow(before.state.history, edge.word);
        if let Some(sequence) = sequence {
            added = added.min(sequence + SEQUENCE_PENALTY);
        }
        Some((before.cost + added - edge.discount, history))
    }

    fn connection<T>(&self, previous: &State<T>, kind: Kind, left: PosId) -> Option<i32> {
        match (previous.kind, kind) {
            (Kind::English, Kind::English) => None,
            (Kind::Space, _) if previous.right == SENTENCE_EDGE && kind != Kind::Space => {
                Some(self.connections.cost(SENTENCE_EDGE, left))
            }
            (Kind::Space, Kind::Japanese) => Some(JAPANESE_AFTER_SPACE_COST),
            (Kind::English, Kind::Space) | (Kind::Space, _) => Some(0),
            (_, Kind::Space) => Some(STRAY_SPACE_COST),
            (Kind::Japanese, Kind::English) if previous.right == RARE_PREFIX => {
                Some(self.connections.cost(previous.right, left) + ENGLISH_AFTER_RARE_PREFIX_COST)
            }
            _ => Some(self.connections.cost(previous.right, left)),
        }
    }
}

fn learned_words<'a>(
    learned: &'a Learned,
    kana: &[Vec<Kana>],
    keys: &str,
    scene: &Scene,
    start: usize,
) -> Vec<(usize, Kind, Choice<'a>)> {
    let mut words = Vec::new();
    let mut find = |kind, reading: &str, end| {
        if !learned.has_prefix(kind, reading) {
            return false;
        }
        let choice = learned.choice(kind, reading, scene, &(start..end));
        words.extend(choice.map(|choice| (end, kind, choice)));
        true
    };
    let mut prefixes = vec![(start, String::new())];
    while let Some((at, prefix)) = prefixes.pop() {
        for &Kana { text, key_count } in kana.get(at).into_iter().flatten() {
            let (end, reading) = (at + key_count, format!("{prefix}{text}"));
            if find(Kind::Japanese, &reading, end) {
                prefixes.push((end, reading));
            }
        }
    }
    let mut ends = start + 1..=keys.len();
    ends.all(|end| find(Kind::English, &keys[start..end], end));
    words
}

fn favor<'a>(
    nodes: &mut Vec<Node<'a>>,
    first_at_start: usize,
    keys: Range<usize>,
    kind: Kind,
    choice: &Choice<'a>,
) {
    let (learned_discount, keeps_case) = match choice.strength {
        Strength::SameSite => (DECISIVE_LEARNED_DISCOUNT, true),
        Strength::Streak(streak) => {
            let streak = i32::from(streak.min(MAX_LEARNED_STREAK));
            (LEARNED_DISCOUNT_PER_CHOICE * streak, false)
        }
    };
    let mut is_known = false;
    for node in &mut nodes[first_at_start..] {
        if node.end == keys.end
            && node.kind == kind
            && node.surface == choice.surface
            && node.reading == choice.reading
        {
            node.learned_discount = learned_discount;
            node.is_recased &= !keeps_case;
            is_known = true;
        }
    }
    if !is_known {
        let cost = LEARNED_UNKNOWN_COST;
        nodes.push(Node {
            reading: choice.reading,
            learned_discount,
            ..Node::noun(keys.start, keys.len(), choice.surface, kind, cost)
        });
    }
}

/// 「変更｜語」の「語」のように漢字などの語になったところだけを替え、「ごと」や「しか」の一部には当てない。
fn favor_instead_of_words(
    learned: &Learned,
    scene: &Scene,
    first: &Conversion,
    nodes: &mut [Node<'_>],
) -> bool {
    let mut is_replaced = false;
    for (at, word) in spans(&first.segments) {
        if word.surface.chars().all(is_hiragana) {
            continue;
        }
        let learned = learned.single_char_word(word.kind, &word.reading, scene, &at);
        let Some(surface) = learned else {
            continue;
        };
        for node in nodes.iter_mut() {
            if (node.start, node.end, node.kind) == (at.start, at.end, word.kind)
                && (node.surface, node.reading) == (surface, &word.reading)
            {
                node.learned_discount = DECISIVE_LEARNED_DISCOUNT;
                is_replaced = true;
            }
        }
    }
    is_replaced
}

fn push_noun<'a>(noun: Node<'a>, nodes: &mut Vec<Node<'a>>) {
    nodes.push(Node {
        left: NOUN_VERBAL,
        right: NOUN_VERBAL,
        ..noun
    });
    nodes.push(noun);
}

fn apply<'a>(limits: &Limits<'a>, nodes: &mut Vec<Node<'a>>) {
    nodes.retain(|node| limits.allows(node));
    let missing: Vec<_> = limits
        .words
        .iter()
        .filter(|(keys, _)| {
            let from = nodes.partition_point(|node| node.start < keys.start);
            !nodes[from..]
                .iter()
                .take_while(|node| node.start == keys.start)
                .any(|node| node.end == keys.end)
        })
        .map(|(keys, word)| Node {
            reading: &word.reading,
            ..Node::noun(keys.start, keys.len(), &word.surface, word.kind, 0)
        })
        .collect();
    nodes.extend(missing);
    nodes.sort_by_key(|node| node.start);
    for node in nodes {
        node.after_wall = limits.walls.contains(&node.start);
        if limits.word_at(node.start).is_some() {
            node.is_recased = false;
            node.follows_japanese = None;
        }
    }
}

/// 同じ状態では安いものを、同じコストなら先のものを残す。
fn keep_cheapest<T: Spelled>(arrivals: &mut Vec<Arrival<T>>) {
    arrivals.sort_by(|a, b| a.state.cmp(&b.state).then(a.cost.cmp(&b.cost)));
    arrivals.dedup_by(|later, earlier| later.state == earlier.state);
    arrivals.sort_by_key(|arrival| arrival.cost);
    arrivals.truncate(BEAM_WIDTH);
}

fn ending<'n, 'a>(keys: &str, nodes: &'n [Node<'a>]) -> Vec<Vec<&'n Node<'a>>> {
    let mut ending = vec![Vec::new(); keys.len() + 1];
    for node in nodes {
        ending[node.end].push(node);
    }
    ending
}

fn trace<T>(
    context: &str,
    keys: &str,
    ending: &[Vec<&Node<'_>>],
    columns: &[Column<T>],
    mut arrival: usize,
    cost: i32,
) -> Conversion {
    let mut path = Vec::new();
    let mut end = keys.len();
    while let Some((edge, previous)) = columns[end].arrivals[arrival].from {
        let node = ending[end][edge];
        path.push(node);
        (end, arrival) = (node.start, previous);
    }
    let has_japanese = path.iter().any(|node| node.kind == Kind::Japanese);
    let mut segments: Vec<_> = (path.iter().rev())
        .map(|node| Segment {
            keys: keys[node.start..node.end].to_owned(),
            reading: node.reading.to_owned(),
            surface: if has_japanese {
                node.surface.to_owned()
            } else {
                node.surface_ignoring_recase().to_owned()
            },
            kind: node.kind,
        })
        .collect();
    keep_ascii_punctuation(&mut segments);
    choose_widths(context, &mut segments);
    Conversion { segments, cost }
}

fn keep_ascii_punctuation(segments: &mut [Segment]) {
    let has = |kind| segments.iter().any(|segment| segment.kind == kind);
    if has(Kind::Japanese) {
        return;
    }
    let has_english = has(Kind::English);
    for segment in segments {
        let is_kept = match (segment.keys.as_str(), segment.surface.as_str()) {
            (".", "。") | (",", "、") => has_english,
            _ => false,
        };
        if is_kept {
            segment.surface.clone_from(&segment.keys);
            segment.reading.clone_from(&segment.keys);
        }
    }
}

pub(crate) const LINE_BREAKS: [char; 7] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
];

const BRACKETS: [[char; 2]; 4] = [['[', ']'], ['(', ')'], ['{', '}'], ['<', '>']];

pub(crate) fn is_bracket(key: char) -> bool {
    BRACKETS.as_flattened().contains(&key)
}

/// 全角の括弧を開いた直後に、`key`で閉じるか。
pub(crate) fn closes_empty_brackets(before: &str, key: char) -> bool {
    BRACKETS.iter().any(|&[opening, closing]| {
        closing == key && wide_symbol(opening).is_some_and(|wide| before.ends_with(wide))
    })
}

/// 日本語の後ろに打ったときの字。いつも打ったとおりにするキーなら`None`。
pub(crate) fn wide_symbol(key: char) -> Option<char> {
    match key {
        '-' => Some('ー'),
        '[' => Some('「'),
        ']' => Some('」'),
        // 句読点は、入力全体で決める。
        '.' | ',' => None,
        // 始めと終わりに同じ字を使うので、片方だけ全角になると対にならない。
        '"' | '\'' | '`' | '*' | '_' => None,
        // 日本語の後ろでも、メールアドレスやパスにしか使わない。
        '@' | '\\' => None,
        _ if key.is_ascii_punctuation() => Some(wide(key)),
        _ => None,
    }
}

fn choose_widths(context: &str, segments: &mut [Segment]) {
    let typed_symbol = |segment: &Segment| {
        let key = segment.keys.chars().next()?;
        let is_one_symbol = segment.kind == Kind::Symbol && segment.keys.len() == 1;
        is_one_symbol.then_some((key, wide_symbol(key)?))
    };
    if !segments.iter().any(|s| typed_symbol(s).is_some()) {
        return;
    }
    let has = |kind| segments.iter().any(|segment| segment.kind == kind);
    let has_japanese = has(Kind::Japanese);
    let is_english = has(Kind::English) && !has_japanese;
    let mut before = context.to_owned();
    for at in 0..segments.len() {
        if let Some((key, wide)) = typed_symbol(&segments[at]) {
            let line = before.rsplit(LINE_BREAKS).next().unwrap_or_default();
            let follows_ascii = |line: &str| line.chars().next_back().map(|last| last.is_ascii());
            let is_arrow = match key {
                '-' | '=' => segments.get(at + 1).is_some_and(|next| next.keys == ">"),
                _ => is_arrow_head(&before, key),
            };
            let is_typed = match (last_open_bracket(&before, key), key) {
                _ if is_arrow => true,
                (Some(open), _) => open.is_ascii(),
                (None, '[' | ']') => follows_ascii(line.trim_end()).unwrap_or(is_english),
                (None, '?' | '!') => !has_japanese && follows_ascii(line).unwrap_or(true),
                (None, _) => follows_ascii(line).unwrap_or(true),
            };
            let surface = if is_typed { key } else { wide };
            segments[at].surface = surface.to_string();
            segments[at].reading = surface.to_string();
        }
        before.push_str(&segments[at].surface);
    }
}

fn is_arrow_head(before: &str, key: char) -> bool {
    key == '>' && before.ends_with(['-', '='])
}

/// `key`が閉じる括弧なら、対になる開いた括弧。
fn last_open_bracket(text: &str, key: char) -> Option<char> {
    let [opening, closing] = *BRACKETS.iter().find(|[_, closing]| *closing == key)?;
    let is = |c: char, bracket: char| c == bracket || Some(c) == wide_symbol(bracket);
    let mut open = Vec::new();
    for (at, c) in text.char_indices() {
        if is(c, opening) {
            open.push(c);
        } else if is(c, closing) && !is_arrow_head(&text[..at], c) {
            open.pop();
        }
    }
    open.pop()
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
    let cost_per_key = if starts_with_one_capital(word) {
        UNKNOWN_CAPITALIZED_COST_PER_KEY
    } else {
        UNKNOWN_ENGLISH_COST_PER_KEY
    };
    UNKNOWN_ENGLISH_BASE_COST
        + cost_per_key * word.len() as i32
        + UNKNOWN_ENGLISH_COST_PER_CASE_CHANGE * case_changes as i32
}

fn starts_with_one_capital(word: &str) -> bool {
    let is_lower = |key: &u8| key.is_ascii_lowercase();
    matches!(word.as_bytes(), [first, second, ..] if first.is_ascii_uppercase() && is_lower(second))
}

fn splits_syllable(word: &str, rest: &str) -> bool {
    let is_vowel = |key: char| "aiueo".contains(key);
    !word.ends_with(is_vowel) && rest.starts_with(is_vowel)
}

fn is_part_of_identifier_or_number(keys: &str, word: Range<usize>) -> bool {
    let joins = |key: char| matches!(key, '-' | '_' | '/' | '\\' | '@' | '=' | ':');
    let (before, after) = (&keys[..word.start], &keys[word.end..]);
    let is_digit = |key: char| key.is_ascii_digit();
    (before.ends_with(joins) && needs_japanese_before(keys, word.start).is_none())
        || after.starts_with(joins)
        || (keys[..word.end].ends_with(is_digit) && after.starts_with(is_digit))
}

/// 直前の`-`は、長音か（`sa-ba-kafka`）、綴りをつなぐ記号か（`kafka-redis`）が打鍵だけでは決まらない。
/// 長音のときだけ、名前を大文字に直す。
fn needs_japanese_before(keys: &str, at: usize) -> Option<bool> {
    (keys[..at].ends_with('-') && follows_kana(keys, at)).then_some(true)
}

fn follows_kana(keys: &str, at: usize) -> bool {
    keys[..at]
        .trim_end_matches('-')
        .ends_with(['a', 'i', 'u', 'e', 'o', 'n'])
}

fn is_name_key(key: char) -> bool {
    key.is_ascii_alphanumeric() || matches!(key, '-' | '_')
}

fn option(keys: &str, start: usize) -> Option<Node<'_>> {
    let rest = &keys[start..];
    if !(start == 0 || keys[..start].ends_with(' ')) || !rest.starts_with('-') {
        return None;
    }
    let len = rest.find(|key| !is_name_key(key)).unwrap_or(rest.len());
    if !rest[..len].contains(|key: char| key.is_ascii_alphabetic()) {
        return None;
    }
    let cost = OPTION_BASE_COST + OPTION_COST_PER_KEY * len as i32;
    Some(Node::noun(start, len, &rest[..len], Kind::English, cost))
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
        left: pos,
        right: pos,
        ..Node::noun(start, len, surface, kind, 0)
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
    fn edge<T: Spelled>(&self) -> Edge<T> {
        Edge {
            start: self.start,
            left: self.left,
            right: self.right,
            kind: self.kind,
            cost: self.cost,
            discount: self.topic_discount + self.learned_discount,
            word: self.word,
            after_wall: self.after_wall,
            follows_japanese: self.follows_japanese,
            surface: T::default().then(self.surface),
        }
    }

    fn spells(&self, word: &Segment) -> bool {
        self.surface == word.surface && self.reading == word.reading && self.kind == word.kind
    }

    fn surface_ignoring_recase(&self) -> &'a str {
        if self.is_recased {
            self.reading
        } else {
            self.surface
        }
    }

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
            word: None,
            topic_discount: 0,
            learned_discount: 0,
            after_wall: false,
            is_recased: false,
            follows_japanese: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Sources;
    use crate::dictionary::tests::{EMPTY, NO_VECTORS, open};

    type Sequences<'a> = (&'a str, &'a str);

    const NAMES: &str = "Kafka\nGo?\nVisual Studio\nNode.js\nS3\nWeb";

    fn converter(japanese: &str) -> Converter {
        with_sequences(japanese, ("", ""))
    }

    fn with_sequences(japanese: &str, sequences: Sequences) -> Converter {
        build(japanese, sequences, NO_VECTORS)
    }

    fn build(japanese: &str, (pairs, triples): Sequences, vectors: &str) -> Converter {
        let english = [(10, "made\nin\nto\ngo".to_owned())];
        let words = japanese.replace(' ', "\t");
        let sources = Sources {
            words: &words,
            english: &english,
            names: NAMES,
            pairs,
            triples,
            ..EMPTY
        };
        Converter::new(open(sources, vectors))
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
    fn a_rare_prefix_needs_to_be_clearly_cheaper_before_english() {
        for (cost, expected) in [(2800, "今日made"), (2000, "共made")] {
            let words = format!("きょう 1 1 3000 今日\nきょう 2600 2600 {cost} 共");
            assert_eq!(convert(&words, "kyoumade"), expected);
        }
        let words = "きょう 1 1 3000 今日\nきょう 2600 2600 2800 共\nしゃ 1 1 0 者";
        assert_eq!(convert(words, "kyousya"), "共者");
    }

    #[test]
    fn breaks_ties_the_same_way_every_time() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3000 箸";
        assert_eq!(convert(words, "hashi"), "橋");
        assert_eq!(convert(words, "hashi"), "橋");
    }

    const HASHI: &str = "はし 1 1 3000 橋\nはし 1 1 3200 箸\nを 1 1 0 を\nで 1 1 0 で\n\
                         わたる 1 1 5000 渡る\nたべる 1 1 5000 食べる";

    const HASHI_SEQUENCES: Sequences = (
        "橋 を\t100\nを 渡る\t100\n箸 で\t100\nで 食べる\t100",
        "橋 を 渡る\t100\n箸 で 食べる\t100",
    );

    #[test]
    fn a_word_sequence_picks_the_homophone() {
        assert_eq!(convert(HASHI, "hashidetaberu"), "橋で食べる");
        let converter = with_sequences(HASHI, HASHI_SEQUENCES);
        let text = |keys| converter.convert("", keys).unwrap().text();
        assert_eq!(text("hashidetaberu"), "箸で食べる");
        assert_eq!(text("hashiwowataru"), "橋を渡る");
    }

    #[test]
    fn earlier_input_changes_no_later_result() {
        let vectors = "3 2\n橋 1 0\n渡る 1 0\n箸 0 1";
        let used = build(HASHI, HASHI_SEQUENCES, vectors);
        let typed = ["hashidetaberuhashiwowataru", "hashiwo made S3", "hashi"];
        for keys in typed.into_iter().chain(["hashidewataru"]) {
            for end in (1..=keys.len()).chain((1..keys.len()).rev()) {
                let wall = Fixed {
                    keys: 0..end.min(5),
                    words: None,
                };
                for fixed in [&[][..], std::slice::from_ref(&wall)] {
                    let fresh = build(HASHI, HASHI_SEQUENCES, vectors);
                    let results = [&used, &fresh].map(|converter| {
                        let one = converter.convert_fixed("橋", &keys[..end], fixed);
                        (one, converter.candidates_fixed("橋", &keys[..end], fixed))
                    });
                    assert_eq!(results[0], results[1], "{}", &keys[..end]);
                }
            }
        }
    }

    #[test]
    fn unseen_sequences_change_nothing() {
        let words = format!("{HASHI}\nあめ 1 1 0 雨\nが 1 1 0 が\nふる 1 1 0 降る");
        let unrelated = ("雨 が\t100\nが 降る\t100", "雨 が 降る\t100");
        let converter_with = with_sequences(&words, unrelated);
        for keys in ["hashidetaberu", "hashiwowataru", "hashi made"] {
            assert_eq!(
                converter_with.convert("", keys),
                converter(&words).convert("", keys)
            );
        }
    }

    #[test]
    fn breaks_ties_between_sequences_the_same_way_every_time() {
        let words = "はし 1 1 3000 橋\nはし 1 1 3000 箸\nを 1 1 0 を";
        let sequences = ("橋 を\t100\n箸 を\t100", "");
        let converter = with_sequences(words, sequences);
        for _ in 0..10 {
            assert_eq!(converter.convert("", "hashiwo").unwrap().text(), "橋を");
        }
    }

    #[test]
    fn keeps_choosing_by_sequences_in_long_input() {
        let converter = with_sequences(HASHI, HASHI_SEQUENCES);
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

    const USE: &str = "を 1 1 0 を\nつかう 1 1 4000 使う\nあ 1 1 3000 あ\nか 1 1 3000 か\nあぷり 1 1 4000 アプリ\nなか 1 1 3000 中";

    #[test]
    fn names_typed_in_lowercase_are_recased_only_with_japanese() {
        for (keys, expected) in [
            ("kafkawotsukau", "Kafkaを使う"),
            ("KAFKAwotsukau", "KAFKAを使う"),
            ("visualstudiowotsukau", "Visual Studioを使う"),
            ("visual studiowotsukau", "Visual Studioを使う"),
            ("node.jswotsukau", "Node.jsを使う"),
            ("s3wotsukau", "S3を使う"),
            ("s30wotsukau", "s30を使う"),
            ("gowotsukau", "goを使う"),
            (
                "my_kafka_go.kafka-gowotsukau",
                "my_kafka_go。kafka-goを使う",
            ),
            ("kafka/s3wotsukau", "kafka/s3を使う"),
            ("node.js/wotsukau", "node.js/を使う"),
            ("kafka", "kafka"),
            (
                "go kafka node.js visual studio",
                "go kafka node.js visual studio",
            ),
        ] {
            assert_eq!(convert(USE, keys), expected);
        }
    }

    #[test]
    fn a_name_after_a_hyphen_is_recased_only_if_the_hyphen_is_a_long_vowel() {
        let words = format!("{USE}\nさーばー 1 1 4000 サーバー");
        for (keys, expected) in [
            ("sa-ba-kafkawotsukau", "サーバーKafkaを使う"),
            ("kafka-kafkawotsukau", "kafka-kafkaを使う"),
        ] {
            assert_eq!(convert(&words, keys), expected);
        }
    }

    #[test]
    fn a_recased_name_is_still_a_clue() {
        let words = "の 1 1 0 の\nこうせい 1 1 3000 公正\nこうせい 1 1 3200 構成";
        let vectors = [
            ("kafka", [1.0, 0.0, 0.0]),
            ("visual", [1.0, 0.0, 0.0]),
            ("構成", [1.0, 0.1, 0.0]),
            ("公正", [0.0, 1.0, 0.0]),
        ];
        let converter = with_vectors(words, &vectors);
        assert_eq!(text(&converter, "", "nokousei"), "の公正");
        assert_eq!(text(&converter, "", "kafkanokousei"), "Kafkaの構成");
        assert_eq!(text(&converter, "Kafka", "nokousei"), "の構成");
        for keys in ["visual studionokousei", "visualstudionokousei"] {
            assert_eq!(text(&converter, "", keys), "Visual Studioの構成");
        }
    }

    #[test]
    fn the_other_spelling_of_a_name_is_a_later_candidate() {
        for (keys, spellings) in [
            ("kafkawo", ["Kafkaを", "kafkaを"]),
            ("gowo", ["goを", "Goを"]),
            ("node.jswo", ["Node.jsを", "node.jsを"]),
        ] {
            let found = converter(USE).candidates("", keys).unwrap();
            let cost = |text: &str| found.iter().find(|c| c.text() == text).unwrap().cost;
            assert!(cost(spellings[0]) < cost(spellings[1]), "{keys}");
        }
        let texts = candidate_texts(&converter(USE), "", "kafka");
        assert_eq!(texts.iter().filter(|&text| text == "kafka").count(), 1);
    }

    #[test]
    fn a_capitalized_word_does_not_turn_into_japanese_midway() {
        for (keys, expected) in [
            ("Meta", "Meta"),
            ("Metawotsukau", "Metaを使う"),
            ("Tanakawotsukau", "Tanakaを使う"),
            ("Webapuri", "Webアプリ"),
            ("PRapuri", "PRアプリ"),
        ] {
            assert_eq!(convert(USE, keys), expected);
        }
    }

    #[test]
    fn a_long_vowel_follows_kana() {
        let words = "ー 1 1 0 ー\nらーめん 1 1 0 ラーメン\nか 1 1 0 か";
        assert_eq!(convert(words, "ra-men"), "ラーメン");
        assert_eq!(convert(words, "ka--"), "かーー");
        assert_eq!(convert(words, "go -"), "go -");
        assert_eq!(convert(words, "go 3-"), "go 3-");
    }

    #[test]
    fn keeps_command_options_and_file_names() {
        let words = "ぁ 1 1 5000 ァ\nを 1 1 0 を\nあ 1 1 0 あ\nした 1 1 0 した\nご 1 1 4000 後";
        assert_eq!(convert(words, "go -la"), "go -la");
        assert_eq!(convert(words, "go --in-go"), "go --in-go");
        assert_eq!(convert(words, "go a.txt"), "go a.txt");
        assert_eq!(convert(words, "a.txtwo"), "a.txtを");
        assert_eq!(convert(words, "shita.go"), "した。後");
    }

    #[test]
    fn paths_and_addresses_survive_every_candidate() {
        let converter =
            converter("たなか 1 1 0 田中\nまけ 1 1 0 負け\nを 1 1 0 を\nです 1 1 0 です");
        for keys in ["/make", "$tanaka", "tanaka@make.com", "tanaka/make.rs"] {
            assert_eq!(candidate_texts(&converter, "", keys), [keys]);
            for text in candidate_texts(&converter, "", &format!("{keys} desu.")) {
                assert!(text.starts_with(keys), "{text}");
            }
        }
        for (context, keys, expected) in [
            ("", "tanaka@make", "田中@負け"),
            ("", "@tanaka", "@田中"),
            ("", "tanaka/make.rswo", "tanaka/make.rsを"),
            ("/", "make", "make"),
            ("", "make", "負け"),
        ] {
            assert_eq!(text(&converter, context, keys), expected);
        }
    }

    #[test]
    fn a_space_after_a_leading_path_restarts_language_detection() {
        let words = "です 1 1 9000 です";
        assert_eq!(convert(words, "go desu"), "go desu");
        assert_eq!(convert(words, "/go desu"), "/go です");
        assert_eq!(convert(words, "cat ./go desu"), "cat ./go desu");
    }

    #[test]
    fn prefers_english_after_a_space() {
        let words = "で 1 1 0 デ\nの 1 1 0 の";
        assert_eq!(convert(words, "go dev"), "go dev");
        assert_eq!(convert(words, "go no"), "go の");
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
    fn question_and_exclamation_marks_are_wide_only_with_japanese() {
        let words = "あさ 1 1 3000 朝";
        for (keys, expected) in [
            ("asa?", "朝？"),
            ("asa!?", "朝！？"),
            ("made?asa", "made？朝"),
            ("made?", "made?"),
            ("go made!", "go made!"),
            ("10?", "10?"),
        ] {
            assert_eq!(convert(words, keys), expected);
        }
    }

    #[test]
    fn square_brackets_become_japanese_quotes_unless_they_follow_ascii() {
        let converter = converter("あさ 1 1 3000 朝\nを 1 1 0 を");
        for (context, keys, expected) in [
            ("", "[", "「"),
            ("彼は", "[", "「"),
            ("foo = [\n", "[", "「"),
            ("foo = [\u{85}", "[", "「"),
            ("", "[asa]", "「朝」"),
            ("", "asa[made]", "朝「made」"),
            ("彼は", "[made]", "「made」"),
            ("彼は「朝", "]", "」"),
            ("", "[made]", "[made]"),
            ("", "[made]wo", "「made」を"),
            ("arr", "[", "["),
            ("foo = ", "[1]", "[1]"),
            ("foo\t", "[", "["),
            ("foo\n\t", "[", "「"),
            ("arr[", "1]", "1]"),
            ("foo = [\n", "1]", "1]"),
            ("彼は「\n", "asa]", "朝」"),
            ("", "made[1]", "made[1]"),
            ("", "made[1]wo", "made[1]を"),
            ("", "[made[1]]wo", "「made[1]」を"),
        ] {
            assert_eq!(
                text(&converter, context, keys),
                expected,
                "{context}|{keys}"
            );
        }
    }

    #[test]
    fn a_symbol_is_wide_only_right_after_japanese() {
        let converter = converter("あさ 1 1 3000 朝\nいんすと 1 1 3000 インスト\nを 1 1 0 を");
        for (context, keys, expected) in [
            ("", "insuto-", "インストー"),
            ("", "insuto-r", "インストーr"),
            ("", "made-", "made-"),
            ("", "made-asa", "made-朝"),
            ("", "asa~asa", "朝～朝"),
            ("", "10~20wo", "10~20を"),
            ("", "asa:", "朝："),
            ("朝 ", ":", ":"),
            ("朝", ":", "："),
            ("朝\n", ":", ":"),
            ("", "asa(made)", "朝（made）"),
            ("", "made(asa)", "made(朝)"),
            ("(", "asa)", "朝)"),
            ("", "asa(made(asa))", "朝（made(朝)）"),
            ("", "asa[(asa]", "朝「（朝」"),
            ("", "asa->asa", "朝->朝"),
            ("", "asa=>asa", "朝=>朝"),
            ("", "asa<asa->asa>", "朝＜朝->朝＞"),
            ("", "asa<asa=>asa>", "朝＜朝=>朝＞"),
            ("朝＜朝->", "asa>", "朝＞"),
            ("", "asa**asa**", "朝**朝**"),
            ("", "asa\"made\"", "朝\"made\""),
            ("朝", "?", "？"),
            ("made", "?", "?"),
        ] {
            assert_eq!(
                text(&converter, context, keys),
                expected,
                "{context}|{keys}"
            );
        }
    }

    #[test]
    fn english_only_input_keeps_ascii_punctuation() {
        let words = "です 1 1 0 です";
        assert_eq!(convert(words, "made."), "made.");
        assert_eq!(convert(words, "in, go."), "in, go.");
        assert_eq!(convert(words, "cd .."), "cd ..");
        assert_eq!(convert(words, "."), "。");
        assert_eq!(convert(words, "1,.5"), "1、。5");
        assert_eq!(convert(words, "made.desu"), "made。です");
        let converter = converter(words);
        let readings = |keys: &str| -> Vec<String> {
            let found = converter.convert("", keys).unwrap();
            found.segments.into_iter().map(|s| s.reading).collect()
        };
        assert_eq!(readings("go."), ["go", "."]);
        for found in converter.candidates("", "made.").unwrap() {
            let japanese = found.segments.iter().any(|s| s.kind == Kind::Japanese);
            assert_eq!(found.text().ends_with('.'), !japanese, "{}", found.text());
        }
    }

    #[test]
    fn candidates_grow_in_proportion_to_the_input() {
        let count = |keys: usize| {
            let converter = converter("");
            let keys = "q".repeat(keys);
            converter
                .dictionary
                .tables()
                .nodes(
                    &keys,
                    &Limits::new(&[], Vec::new()),
                    &Learned::default(),
                    &Scene::new("", &keys),
                )
                .len()
        };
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
        // ベクトルは辞書にある語だけが残るので、打たない読みで語を足す。
        let mut words = japanese.to_owned();
        let mut text = format!("{} 3\n", vectors.len());
        for (word, [x, y, z]) in vectors {
            words += &format!("\nゐ 1 1 0 {word}");
            text += &format!("{word} {x} {y} {z}\n");
        }
        build(&words, ("", ""), &text)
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
        let with_sequence = with_sequences(HASHI, HASHI_SEQUENCES);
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

    fn fixed(keys: Range<usize>) -> Fixed {
        Fixed { keys, words: None }
    }

    fn word(keys: &str, reading: &str, surface: &str, kind: Kind) -> Segment {
        Segment {
            keys: keys.to_owned(),
            reading: reading.to_owned(),
            surface: surface.to_owned(),
            kind,
        }
    }

    fn fixed_words(start: usize, words: Vec<Segment>) -> Fixed {
        let len: usize = words.iter().map(|word| word.keys.len()).sum();
        Fixed {
            keys: start..start + len,
            words: Some(words),
        }
    }

    fn boundaries(conversion: &Conversion) -> BTreeSet<usize> {
        let mut at = 0;
        let ends = conversion.segments.iter().map(|segment| {
            at += segment.keys.len();
            at
        });
        std::iter::once(0).chain(ends).collect()
    }

    fn spelled(conversion: &Conversion) -> String {
        conversion.segments.iter().map(|s| &*s.keys).collect()
    }

    const BOUND: &str = "はし 1 1 3000 橋\nはし 1 1 3200 箸\nを 1 1 0 を\nわたる 1 1 5000 渡る\n\
                         まで 1 1 0 まで\nこうえん 1 1 3000 公園";

    #[test]
    fn words_do_not_cross_a_fixed_boundary() {
        let converter = converter(BOUND);
        assert_eq!(converter.convert("", "kouen").unwrap().text(), "公園");
        let found = converter.convert_fixed("", "kouen", &[fixed(0..4)]);
        let found = found.unwrap();
        assert_eq!(boundaries(&found), BTreeSet::from([0, 4, 5]));
    }

    #[test]
    fn a_fixed_word_replaces_the_cheaper_one() {
        let converter = converter(BOUND);
        let chopsticks = word("hashi", "はし", "箸", Kind::Japanese);
        let fixed = [fixed_words(0, vec![chopsticks])];
        let found = converter.convert_fixed("", "hashiwowataru", &fixed);
        assert_eq!(found.unwrap().text(), "箸を渡る");
    }

    #[test]
    fn a_fixed_name_stays_when_the_word_before_it_becomes_english() {
        let converter = converter("を 1 1 0 を\nさーばー 1 1 4000 サーバー");
        for name in ["Kafka", "kafka"] {
            let words = vec![
                word("sa-ba-", "sa-ba-", "sa-ba-", Kind::English),
                word("kafka", "kafka", name, Kind::English),
            ];
            let found = converter.convert_fixed("", "sa-ba-kafkawo", &[fixed_words(0, words)]);
            assert_eq!(found.unwrap().text(), format!("sa-ba-{name}を"));
        }
    }

    #[test]
    fn a_fixed_word_outside_the_dictionary_is_used_as_is() {
        let converter = converter(BOUND);
        let katakana = word("hashi", "はし", "ハシ", Kind::Japanese);
        let letters = word("wo", "wo", "wo", Kind::English);
        let fixed = [
            fixed_words(0, vec![katakana]),
            fixed_words(5, vec![letters]),
        ];
        let found = converter
            .convert_fixed("", "hashiwowataru", &fixed)
            .unwrap();
        assert_eq!(found.text(), "ハシwo渡る");
        assert_eq!(found.segments[0].reading, "はし");
    }

    #[test]
    fn any_fixed_ranges_leave_a_conversion() {
        let converter = converter(BOUND);
        let inputs = ["hashiwowataru", "made in PR", "1.5.0, ok", "kkyo-nnyatch"];
        for keys in inputs {
            for start in 0..keys.len() {
                for end in start + 1..=keys.len() {
                    let one_word_per_key: Vec<_> = keys[start..end]
                        .chars()
                        .map(|key| {
                            let key = key.to_string();
                            word(&key, &key, "語", Kind::English)
                        })
                        .collect();
                    let mut cases = vec![
                        vec![fixed(start..end)],
                        vec![fixed_words(start, one_word_per_key)],
                    ];
                    if start > 0 && end < keys.len() {
                        cases.push(vec![fixed(0..start), fixed(end..keys.len())]);
                    }
                    for case in cases {
                        let found = converter.convert_fixed("", keys, &case).unwrap();
                        assert_eq!(spelled(&found), keys, "{case:?}");
                        let boundaries = boundaries(&found);
                        for fixed in &case {
                            assert!(boundaries.contains(&fixed.keys.start), "{keys} {case:?}");
                            assert!(boundaries.contains(&fixed.keys.end), "{keys} {case:?}");
                        }
                        converter.candidates_fixed("", keys, &case).unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn a_boundary_splits_long_english_and_numbers() {
        let converter = converter("");
        for key in ["q", "7"] {
            let keys = key.repeat(MAX_ENGLISH_LEN * 5);
            for at in [1, 41, 100, keys.len() - 1] {
                for range in [0..at, at..keys.len()] {
                    let found = converter.convert_fixed("", &keys, &[fixed(range)]).unwrap();
                    assert_eq!(found.text(), keys);
                    assert_eq!(boundaries(&found), BTreeSet::from([0, at, keys.len()]));
                }
            }
        }
    }
}
