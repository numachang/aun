use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::thread;

use serde::{Deserialize, Serialize};

use crate::convert::{Conversion, Segment, spans};
use crate::gguf::Gguf;
use crate::gpt2::{Gpt2, Sequence};

/// 1位と英字が違う候補を比べる、コストの差の上限。英字を日本語に変えすぎないように狭くする。
const MAX_COST_GAP: i32 = 1000;
/// 1位と英字が同じ候補を比べる、コストの差の上限。
const MAX_COST_GAP_WITH_SAME_LETTERS: i32 = 4000;
const MAX_SCORED: usize = 20;
/// 小さいモデルは、比べる候補が増えると間違いも増えるので、[`MAX_COST_GAP`]以内のこの数までにする。
const MAX_SCORED_BY_SMALL_MODEL: usize = 5;
/// モデルは人名をあまり知らず、辞書にある名前を、よくある別の名前に崩すことがある。
const COST_PER_SPLIT_LONG_WORD: i32 = 6000;
const LONG_READING_CHARS: usize = 5;
const LARGE_MODEL_BLOCKS: usize = 12;
const COST_PER_LOG_LIKELIHOOD: f64 = 1000.0;
const CONTEXT_CHARS: usize = 40;
const MAX_THREADS: usize = 4;
/// 有望な候補から、この数ずつ読む。
const READ_AT_ONCE: usize = 2;

// zenzのプロンプトの区切り。
const CONTEXT: char = '\u{EE02}';
const READING: char = '\u{EE00}';
const SURFACE: char = '\u{EE01}';
const END: &[u8] = b"</s>";
const END_ID: u32 = 3;
/// `[UNK]`。語彙には、制御文字などのバイトがない。
const UNKNOWN_ID: u32 = 0;

/// 僅差の候補。別のプロセスで動くモデルに、そのまま渡せる。
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct Comparison {
    context: String,
    candidates: Vec<Close>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Close {
    reading: String,
    surface: String,
    cost: i32,
}

impl Comparison {
    #[cfg(feature = "blood")]
    pub(crate) fn len(&self) -> usize {
        self.candidates.len()
    }

    /// 候補のない比較。[`Rescorer::compare`]に渡すと、直前の文章の分の計算だけを済ませ、次の比較が速くなる。
    pub fn without_candidates(context: &str) -> Self {
        Self {
            context: last_chars(context),
            candidates: Vec::new(),
        }
    }

    /// [`Converter::candidates`](crate::Converter::candidates)の結果から、1位と僅差のものを選ぶ。
    /// 大文字と小文字や空白だけが違うものは、先のものだけを残す。
    /// 2つ以上なければ、比べるものがない。`candidates`のうち選んだものの番号も返す。
    pub fn new(context: &str, candidates: &[Conversion]) -> Option<(Self, Vec<usize>)> {
        let first = candidates.first()?;
        let first_letters = letters(&first.text());
        let long_words: Vec<_> = spans(&first.segments)
            .filter(|(_, word)| is_long(word))
            .map(|(keys, _)| keys)
            .collect();
        let split_cost = |candidate: &Conversion| {
            let is_split = |long: &&Range<usize>| {
                spans(&candidate.segments)
                    .any(|(keys, _)| long.start < keys.start && keys.start < long.end)
            };
            COST_PER_SPLIT_LONG_WORD * long_words.iter().filter(is_split).count() as i32
        };
        let is_close = |candidate: &Conversion| {
            let gap = candidate.cost.saturating_sub(first.cost);
            gap <= MAX_COST_GAP
                || gap <= MAX_COST_GAP_WITH_SAME_LETTERS
                    && letters(&candidate.text()) == first_letters
        };
        let mut spellings = HashSet::new();
        let close: Vec<usize> = (0..candidates.len())
            .filter(|&at| is_close(&candidates[at]))
            .filter(|&at| spellings.insert(ignoring_case_and_spaces(&candidates[at].text())))
            .take(MAX_SCORED)
            .collect();
        if close.len() < 2 {
            return None;
        }
        let comparison = Self {
            context: last_chars(context),
            candidates: (close.iter())
                .map(|&at| Close {
                    reading: (candidates[at].segments.iter())
                        .map(|segment| segment.reading.as_str())
                        .collect(),
                    surface: candidates[at].text(),
                    cost: (candidates[at].cost).saturating_add(split_cost(&candidates[at])),
                })
                .collect(),
        };
        Some((comparison, close))
    }
}

fn is_long(word: &Segment) -> bool {
    word.reading.chars().count() >= LONG_READING_CHARS && word.surface.contains(is_kanji)
}

fn is_kanji(c: char) -> bool {
    matches!(c, '一'..='鿿' | '々')
}

fn ignoring_case_and_spaces(text: &str) -> String {
    text.replace(' ', "").to_ascii_lowercase()
}

fn letters(text: &str) -> String {
    let letters = text.chars().filter(char::is_ascii_alphabetic);
    letters.map(|letter| letter.to_ascii_lowercase()).collect()
}

pub struct Rescorer {
    model: Gpt2,
    tokenizer: Tokenizer,
}

impl Rescorer {
    /// zenz-v3のGGUFファイルを読む。
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let mut gguf = Gguf::parse(bytes)?;
        let tokens = gguf.strings("tokenizer.ggml.tokens")?;
        let vocabulary = tokens.len();
        let tokenizer = Tokenizer::new(tokens, gguf.strings("tokenizer.ggml.merges")?)?;
        let model = Gpt2::load(&mut gguf, vocabulary, threads.min(MAX_THREADS))?;
        Ok(Self { model, tokenizer })
    }

    /// [`Converter::candidates`](crate::Converter::candidates)の結果から選んだものの番号を返す。
    /// 僅差のものがないか、長すぎて読めなければ、モデルを呼ばずに`None`を返す。
    pub fn choose(&self, context: &str, candidates: &[Conversion]) -> Option<usize> {
        let (comparison, close) = Comparison::new(context, candidates)?;
        Some(close[self.compare(&comparison)?])
    }

    fn prepare(&self, context: &str) {
        let mut tokens = self.tokenizer.tokens(&opening(context));
        if tokens.len() <= self.model.context_length() {
            tokens.push(END_ID);
            let length = tokens.len();
            self.model
                .read(&mut self.model.start(&tokens), &[&(tokens, length)]);
        }
    }

    /// 最もよい候補の、`comparison`の中での番号。長すぎて読めなければ`None`。
    pub fn compare(&self, comparison: &Comparison) -> Option<usize> {
        if comparison.candidates.is_empty() {
            self.prepare(&comparison.context);
            return None;
        }
        let candidates = self.comparable(&comparison.candidates);
        if candidates.len() < 2 {
            return None;
        }
        let sequences: Vec<_> = (candidates.iter())
            .map(|(_, candidate)| self.sequence(&comparison.context, candidate))
            .collect();
        let readable = |(tokens, _): &Sequence| tokens.len() <= self.model.context_length();
        if !sequences.iter().all(readable) {
            return None;
        }
        let mut read = self.model.start(&sequences[0].0);
        loop {
            // まだ読んでいない分は確率1とみなすので、読み進めても、どの候補も今より良くはならない。
            let mut ranked: Vec<_> = (candidates.iter().zip(&sequences))
                .map(|((at, candidate), sequence)| {
                    let (score, is_exact) = read.log_likelihood(sequence);
                    let likelihood = (score * COST_PER_LOG_LIKELIHOOD).round() as i64;
                    let cost = i64::from(candidate.cost).saturating_sub(likelihood);
                    (cost, *at, is_exact, sequence)
                })
                .collect();
            ranked.sort_by_key(|&(cost, at, ..)| (cost, at));
            if let (_, at, true, _) = ranked[0] {
                return Some(at);
            }
            let open = ranked.iter().filter(|(_, _, is_exact, _)| !is_exact);
            let open: Vec<_> = open
                .map(|(.., sequence)| *sequence)
                .take(READ_AT_ONCE)
                .collect();
            self.model.read(&mut read, &open);
        }
    }

    fn comparable<'a>(&self, candidates: &'a [Close]) -> Vec<(usize, &'a Close)> {
        let numbered = candidates.iter().enumerate();
        if self.model.block_count() >= LARGE_MODEL_BLOCKS {
            return numbered.collect();
        }
        let limit = candidates[0].cost.saturating_add(MAX_COST_GAP);
        numbered
            .filter(|(_, candidate)| candidate.cost <= limit)
            .take(MAX_SCORED_BY_SMALL_MODEL)
            .collect()
    }

    fn sequence(&self, context: &str, candidate: &Close) -> Sequence {
        let mut tokens = self.tokenizer.tokens(&prompt(context, &candidate.reading));
        let surface_at = tokens.len();
        tokens.extend(self.tokenizer.tokens(&fullwidth_spaces(&candidate.surface)));
        tokens.push(END_ID);
        (tokens, surface_at)
    }
}

fn last_chars(context: &str) -> String {
    let skipped = context.chars().count().saturating_sub(CONTEXT_CHARS);
    context.chars().skip(skipped).collect()
}

/// 1文字ずつトークンにするので、読みが続いても、この部分のトークンは変わらない。
fn opening(context: &str) -> String {
    let mark = (!context.is_empty()).then_some(CONTEXT);
    fullwidth_spaces(&mark.into_iter().chain(context.chars()).collect::<String>())
}

fn prompt(context: &str, reading: &str) -> String {
    let mut prompt = opening(context);
    prompt.push(READING);
    prompt.extend(fullwidth_spaces(reading).chars().map(katakana));
    prompt.push(SURFACE);
    prompt
}

pub(crate) fn katakana(c: char) -> char {
    match c {
        'ぁ'..='ゖ' => char::from_u32(u32::from(c) + 0x60).unwrap_or(c),
        _ => c,
    }
}

fn fullwidth_spaces(text: &str) -> String {
    text.replace(' ', "\u{3000}")
}

struct Tokenizer {
    ids: HashMap<Box<[u8]>, u32>,
    /// `左 右`の形の、つなげる組の優先順位。小さいほど先。
    ranks: HashMap<Box<[u8]>, usize>,
}

impl Tokenizer {
    fn new(tokens: &[&[u8]], merges: &[&[u8]]) -> Result<Self, String> {
        let ids: HashMap<Box<[u8]>, u32> = tokens
            .iter()
            .map(|&token| Box::from(token))
            .zip(0..)
            .collect();
        if ids.get(END) != Some(&END_ID) {
            return Err("語彙の3番が</s>ではない".to_owned());
        }
        let ranks = merges
            .iter()
            .map(|&pair| Box::from(pair))
            .zip(0..)
            .collect();
        Ok(Self { ids, ranks })
    }

    /// zenzの語彙には2文字以上にまたがるトークンがないので、1文字ずつ分ける。
    fn tokens(&self, text: &str) -> Vec<u32> {
        text.chars().flat_map(|c| self.character(c)).collect()
    }

    fn character(&self, c: char) -> Vec<u32> {
        let mut utf8 = [0; 4];
        let mut pieces: Vec<String> = c
            .encode_utf8(&mut utf8)
            .bytes()
            .map(|byte| byte_symbol(byte).to_string())
            .collect();
        let rank = |pair: &[String]| self.ranks.get(pair.join(" ").as_bytes());
        while let Some((_, at)) = pieces
            .windows(2)
            .enumerate()
            .filter_map(|(at, pair)| Some((rank(pair)?, at)))
            .min()
        {
            let right = pieces.remove(at + 1);
            pieces[at] += &right;
        }
        pieces
            .iter()
            .map(|piece| {
                self.ids
                    .get(piece.as_bytes())
                    .copied()
                    .unwrap_or(UNKNOWN_ID)
            })
            .collect()
    }
}

/// GPT-2の語彙で、1バイトを表す文字。表示できる文字はそのまま、ほかは256番から順に割り当てる。
fn byte_symbol(byte: u8) -> char {
    let printable = |byte: u8| matches!(byte, 33..=126 | 161..=172 | 174..=255);
    let code = if printable(byte) {
        u32::from(byte)
    } else {
        256 + (0..byte).filter(|&other| !printable(other)).count() as u32
    };
    char::from_u32(code).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Kind;
    use crate::gguf::build::Builder;
    use crate::gpt2::build::{Shape, model};
    use crate::kernel::LANES;

    const SPECIALS: [&str; 4] = ["[UNK]", "[PAD]", "<s>", "</s>"];

    fn vocabulary(words: &[&str]) -> Vec<String> {
        let spell = |word: &str| word.bytes().map(byte_symbol).collect::<String>();
        SPECIALS
            .iter()
            .map(|&special| special.to_owned())
            .chain((0..=u8::MAX).map(|byte| byte_symbol(byte).to_string()))
            .chain(words.iter().map(|word| spell(word)))
            .collect()
    }

    fn merges(words: &[&str]) -> Vec<String> {
        words
            .iter()
            .flat_map(|word| {
                let symbols: Vec<String> = word
                    .bytes()
                    .map(|byte| byte_symbol(byte).to_string())
                    .collect();
                (1..symbols.len())
                    .map(|at| format!("{} {}", symbols[..at].concat(), symbols[at]))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn unigram(likes: &[(&str, f32)], blocks: usize) -> Vec<u8> {
        let words: Vec<&str> = likes.iter().map(|&(word, _)| word).collect();
        let tokens = vocabulary(&words);
        let tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        let shape = Shape {
            width: LANES,
            heads: 1,
            blocks,
            context: 64,
            vocabulary: tokens.len(),
        };
        let merges = merges(&words);
        let merges: Vec<&[u8]> = merges.iter().map(String::as_bytes).collect();
        let builder = Builder::default()
            .strings("tokenizer.ggml.tokens", &tokens)
            .strings("tokenizer.ggml.merges", &merges);
        model(builder, &shape, |name, count| {
            let mut values = vec![0.0; count];
            match name {
                "output_norm.bias" => values[0] = 1.0,
                "output.weight" => {
                    for (word, &(_, like)) in likes.iter().enumerate() {
                        values[(SPECIALS.len() + 256 + word) * LANES] = like;
                    }
                }
                _ => {}
            }
            values
        })
    }

    fn rescorer(likes: &[(&str, f32)]) -> Rescorer {
        Rescorer::parse(&unigram(likes, 1)).unwrap()
    }

    fn large_rescorer(likes: &[(&str, f32)]) -> Rescorer {
        Rescorer::parse(&unigram(likes, LARGE_MODEL_BLOCKS)).unwrap()
    }

    fn conversion(surface: &str, cost: i32) -> Conversion {
        Conversion {
            segments: vec![Segment {
                keys: "hashi".to_owned(),
                reading: "はし".to_owned(),
                surface: surface.to_owned(),
                kind: Kind::Japanese,
            }],
            cost,
        }
    }

    fn chosen(rescorer: &Rescorer, candidates: &[(&str, i32)]) -> String {
        let conversions: Vec<_> = candidates
            .iter()
            .map(|&(surface, cost)| conversion(surface, cost))
            .collect();
        candidates[rescorer.choose("川に", &conversions).unwrap()]
            .0
            .to_owned()
    }

    #[test]
    fn a_comparison_without_candidates_changes_no_later_answer() {
        let rescorer = rescorer(&[("橋", 1.0), ("箸", 3.0)]);
        for context in ["川に", "", "別の文章。"] {
            let opening = Comparison::without_candidates(context);
            assert_eq!(rescorer.compare(&opening), None);
            assert_eq!(chosen(&rescorer, &[("橋", 3000), ("箸", 4000)]), "箸");
        }
    }

    #[test]
    fn candidates_that_differ_only_in_case_or_spaces_are_not_compared() {
        let compared = |surfaces: &[&str]| {
            let candidates: Vec<_> = surfaces.iter().map(|s| conversion(s, 0)).collect();
            Comparison::new("", &candidates).map(|(_, close)| close)
        };
        assert_eq!(compared(&["GPT-4を", "gpt-4を"]), None);
        assert_eq!(compared(&["Visual Studio", "visualstudio"]), None);
        assert_eq!(compared(&["AIを", "愛を", "aiを"]), Some(vec![0, 1]));
    }

    #[test]
    fn a_likely_candidate_beats_a_slightly_cheaper_one() {
        let rescorer = rescorer(&[("橋", 1.0), ("箸", 3.0)]);
        assert_eq!(chosen(&rescorer, &[("橋", 3000), ("箸", 4000)]), "箸");
        let weak = self::rescorer(&[("橋", 1.0), ("箸", 1.5)]);
        assert_eq!(chosen(&weak, &[("橋", 3000), ("箸", 3400)]), "箸");
        assert_eq!(chosen(&weak, &[("橋", 3000), ("箸", 3600)]), "橋");
    }

    #[test]
    fn stopping_early_never_misses_the_best_candidate() {
        let words = ["橋", "箸", "端", "橋箸", "端端", "箸箸橋", "はし"];
        let likes = [("橋", 1.0), ("箸", 3.0), ("端", 2.5)];
        let rescorer = large_rescorer(&likes);
        for costs in [
            [0; 7],
            [0, 200, 100, 3000, 3000, 3000, 3000],
            [0, 900, 100, 3000, 0, 2500, 1],
            [3000, 0, 0, 1, 2, 3, 4],
        ] {
            let conversions: Vec<_> = (words.iter().zip(costs))
                .map(|(word, cost)| conversion(word, cost))
                .collect();
            let (comparison, close) = Comparison::new("川に", &conversions).unwrap();
            let total = |candidate: &Close| {
                let sequence = rescorer.sequence(&comparison.context, candidate);
                let mut read = rescorer.model.start(&sequence.0);
                rescorer.model.read(&mut read, &[&sequence]);
                let (score, is_exact) = read.log_likelihood(&sequence);
                assert!(is_exact);
                i64::from(candidate.cost) - (score * COST_PER_LOG_LIKELIHOOD).round() as i64
            };
            let best = (0..close.len()).min_by_key(|&at| total(&comparison.candidates[at]));
            assert_eq!(large_rescorer(&likes).compare(&comparison), best);
        }
    }

    #[test]
    fn a_long_word_is_not_easily_split_into_a_likelier_name() {
        let word = |keys: &str, reading: &str, surface: &str| Segment {
            keys: keys.to_owned(),
            reading: reading.to_owned(),
            surface: surface.to_owned(),
            kind: Kind::Japanese,
        };
        let pick = |rescorer: &Rescorer, segments: Vec<Segment>, split: Vec<Segment>| {
            let candidate = |segments, cost| Conversion { segments, cost };
            rescorer.choose("", &[candidate(segments, 3000), candidate(split, 3500)])
        };
        let kazumasa = vec![word("ishikawakazumasa", "いしかわかずまさ", "石川数正")];
        let split_name = vec![
            word("ishikawa", "いしかわ", "石川"),
            word("kazumasa", "かずまさ", "和正"),
        ];
        let likes = [("数", 0.0), ("和", 5.0)];
        assert_eq!(
            pick(
                &large_rescorer(&likes),
                kazumasa.clone(),
                split_name.clone()
            ),
            Some(0)
        );
        assert_eq!(
            pick(
                &large_rescorer(&[("数", 0.0), ("和", 9.0)]),
                kazumasa,
                split_name
            ),
            Some(1)
        );
        let short = vec![word("hashiwo", "はしを", "橋を")];
        let split = vec![word("hashi", "はし", "箸"), word("wo", "を", "を")];
        let likes = [("橋", 0.0), ("箸", 5.0)];
        assert_eq!(pick(&large_rescorer(&likes), short, split), Some(1));
    }

    #[test]
    fn only_close_candidates_are_compared() {
        let likes = [("橋", 0.0), ("箸", 9.0)];
        for (rescorer, gap, most) in [
            (rescorer(&likes), 1000, 5),
            (large_rescorer(&likes), 4000, 20),
        ] {
            let pick = |cost: i32| {
                let candidates = [conversion("橋", 3000), conversion("箸", 3000 + cost)];
                rescorer.choose("川に", &candidates)
            };
            assert_eq!(pick(gap), Some(1));
            assert_eq!(pick(gap + 1), None);

            let others: Vec<_> = (1..=most).map(|count| "橋".repeat(count)).collect();
            let others = others.iter().map(|other| (other.as_str(), 0));
            let last: Vec<_> = others.chain([("箸", 0)]).collect();
            assert_ne!(chosen(&rescorer, &last), "箸");
            assert_eq!(chosen(&rescorer, &last[1..]), "箸");
        }
        assert_eq!(
            rescorer(&likes).choose("川に", &[conversion("橋", 0)]),
            None
        );
        assert_eq!(rescorer(&likes).choose("川に", &[]), None);
    }

    #[test]
    fn a_candidate_with_other_letters_must_be_closer() {
        let compared = |first: &str, second: &str, cost: i32| {
            let candidates = [conversion(first, 0), conversion(second, cost)];
            Comparison::new("", &candidates).is_some()
        };
        assert!(compared("noteに書く", "の手に書く", 1000));
        assert!(!compared("noteに書く", "の手に書く", 1001));
        assert!(!compared("の手に書く", "noteに書く", 1001));
        assert!(compared("noteに書く", "noteに各", 1001));
        assert!(compared("Noteに書く", "noteに各", 1001));
    }

    #[test]
    fn a_tie_keeps_the_earlier_candidate() {
        let rescorer = rescorer(&[("橋", 1.0), ("箸", 1.0)]);
        assert_eq!(chosen(&rescorer, &[("橋", 3000), ("箸", 3000)]), "橋");
        assert_eq!(chosen(&rescorer, &[("箸", 3000), ("橋", 3000)]), "箸");
    }

    #[test]
    fn input_too_long_for_the_model_is_not_scored() {
        let rescorer = rescorer(&[("橋", 0.0), ("箸", 9.0)]);
        let long = |last: &str| format!("{}{last}", "川".repeat(40));
        let candidates = [(long("橋"), 0), (long("箸"), 0)];
        let candidates = candidates.map(|(surface, cost)| conversion(&surface, cost));
        assert_eq!(rescorer.choose("", &candidates), None);
    }

    #[test]
    fn rejects_a_vocabulary_without_the_end_token() {
        let tokens = vocabulary(&[]);
        let mut tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        tokens[3] = b"";
        assert!(Tokenizer::new(&tokens, &[]).is_err());
        assert!(Tokenizer::new(&[], &[]).is_err());
        assert!(Rescorer::parse(b"GGUF").is_err());
    }

    #[test]
    fn a_byte_outside_the_vocabulary_is_unknown() {
        let tokens = vocabulary(&[]);
        let mut tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        tokens[SPECIALS.len() + usize::from(b'a')] = b"";
        let tokenizer = Tokenizer::new(&tokens, &[]).unwrap();
        assert_eq!(tokenizer.tokens("a"), [UNKNOWN_ID]);
    }

    #[test]
    fn writes_the_prompt_the_way_zenz_learned_it() {
        assert_eq!(prompt("", "はし PR"), "\u{EE00}ハシ\u{3000}PR\u{EE01}");
        assert_eq!(
            prompt("a b", "はし"),
            "\u{EE02}a\u{3000}b\u{EE00}ハシ\u{EE01}"
        );
    }

    #[test]
    fn a_comparison_keeps_the_end_of_the_context_and_survives_a_trip() {
        let with_letters = |surface: &str, cost: i32| {
            let mut both = conversion(surface, cost);
            both.segments.push(Segment {
                keys: " PR".to_owned(),
                reading: " PR".to_owned(),
                surface: " PR".to_owned(),
                kind: Kind::English,
            });
            both
        };
        let candidates = [
            with_letters("橋", 0),
            conversion("端", 1001),
            with_letters("箸", 7),
        ];
        let context = format!("前{}", "a\n".repeat(20));
        let (comparison, close) = Comparison::new(&context, &candidates).unwrap();
        assert_eq!(close, [0, 2]);
        assert_eq!(comparison.context, "a\n".repeat(20));
        assert_eq!(comparison.candidates[0].reading, "はし PR");
        assert_eq!(comparison.candidates[0].surface, "橋 PR");
        let bytes = serde_json::to_vec(&comparison).unwrap();
        assert_eq!(
            serde_json::from_slice::<Comparison>(&bytes).unwrap(),
            comparison
        );
    }

    #[test]
    fn joins_the_bytes_of_a_character_in_the_order_of_the_merges() {
        let symbols: Vec<String> = "🚀".bytes().map(|b| byte_symbol(b).to_string()).collect();
        let [a, b, c, d] = &symbols[..] else {
            unreachable!()
        };
        let mut tokens = vocabulary(&[]);
        tokens.extend([format!("{a}{b}"), format!("{b}{c}"), format!("{b}{c}{d}")]);
        let tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        let merges = [
            format!("{b} {c}"),
            format!("{a} {b}"),
            format!("{b}{c} {d}"),
        ];
        let merges: Vec<&[u8]> = merges.iter().map(String::as_bytes).collect();
        let byte = |b: u8| SPECIALS.len() as u32 + u32::from(b);

        let tokenizer = Tokenizer::new(&tokens, &merges).unwrap();
        assert_eq!(tokenizer.tokens("🚀a"), [byte(0xf0), 262, byte(b'a')]);
        let tokenizer = Tokenizer::new(&tokens, &[]).unwrap();
        let bytes: Vec<_> = "🚀".bytes().map(byte).collect();
        assert_eq!(tokenizer.tokens("🚀"), bytes);
    }
}
