//! コストが僅差の変換結果を、言語モデル（zenz）で採点して選び直す。

use std::collections::HashMap;
use std::thread;

use crate::convert::Conversion;
use crate::gguf::Gguf;
use crate::gpt2::Gpt2;

/// 1位とのコストの差がこれ以内の変換結果を、採点する。
const MARGIN: i32 = 1000;
const MAX_SCORED: usize = 5;
/// 対数尤度1の差を、コストのこれだけの差と同じに扱う。
const COST_PER_LOG_LIKELIHOOD: f64 = 1000.0;
/// モデルに渡す直前の文章の長さ。
const CONTEXT_CHARS: usize = 40;
/// 入力中にCPUを使い切らないように抑える。
const MAX_THREADS: usize = 4;

// zenzのプロンプトの区切り。
const CONTEXT: char = '\u{EE02}';
const READING: char = '\u{EE00}';
const SURFACE: char = '\u{EE01}';
const END: &[u8] = b"</s>";
const END_ID: u32 = 3;
/// `[UNK]`。語彙には、制御文字などのバイトがない。
const UNKNOWN_ID: u32 = 0;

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
        let tokenizer = Tokenizer::new(tokens)?;
        let model = Gpt2::load(&mut gguf, vocabulary, threads.min(MAX_THREADS))?;
        Ok(Self { model, tokenizer })
    }

    /// [`Converter::candidates`](crate::Converter::candidates)の結果から1つを選ぶ。
    /// 僅差のものがなければ、モデルを呼ばずに先頭を返す。
    ///
    /// # Panics
    ///
    /// `candidates`が空のとき。
    pub fn choose(&self, context: &str, candidates: Vec<Conversion>) -> Conversion {
        let mut close = close(candidates);
        let mut best = 0;
        if close.len() > 1 {
            let sequences: Vec<_> = close
                .iter()
                .map(|conversion| self.sequence(context, conversion))
                .collect();
            // 長すぎてモデルが読めない入力は、コストのまま選ぶ。
            if sequences
                .iter()
                .all(|(tokens, _)| tokens.len() <= self.model.context_length())
            {
                let scores = self.model.log_likelihoods(&sequences);
                // どの環境でも同じものを選ぶように、整数にしてから比べる。同点なら先頭に近い方。
                best = (0..close.len())
                    .min_by_key(|&at| {
                        let likelihood = (scores[at] * COST_PER_LOG_LIKELIHOOD).round() as i64;
                        i64::from(close[at].cost).saturating_sub(likelihood)
                    })
                    .unwrap_or(0);
            }
        }
        close.swap_remove(best)
    }

    /// プロンプトと候補の表記をつないだトークンと、候補の表記が始まる位置。
    fn sequence(&self, context: &str, conversion: &Conversion) -> (Vec<u32>, usize) {
        let mut tokens = self.tokenizer.tokens(&prompt(context, conversion));
        let surface_at = tokens.len();
        tokens.extend(self.tokenizer.tokens(&fullwidth_spaces(&conversion.text())));
        tokens.push(END_ID);
        (tokens, surface_at)
    }
}

/// [`Rescorer::choose`]がモデルで比べる変換結果があるか。
pub fn is_close_call(candidates: &[Conversion]) -> bool {
    candidates
        .iter()
        .filter(|other| is_close(&candidates[0], other))
        .nth(1)
        .is_some()
}

fn is_close(first: &Conversion, other: &Conversion) -> bool {
    other.cost.saturating_sub(first.cost) <= MARGIN
}

fn close(mut candidates: Vec<Conversion>) -> Vec<Conversion> {
    let others = candidates.split_off(1);
    let near: Vec<_> = others
        .into_iter()
        .filter(|other| is_close(&candidates[0], other))
        .take(MAX_SCORED - 1)
        .collect();
    candidates.extend(near);
    candidates
}

fn prompt(context: &str, conversion: &Conversion) -> String {
    let mut prompt = String::new();
    let skipped = context.chars().count().saturating_sub(CONTEXT_CHARS);
    if !context.is_empty() {
        prompt.push(CONTEXT);
        prompt.extend(context.chars().skip(skipped));
    }
    prompt.push(READING);
    for segment in &conversion.segments {
        prompt.extend(segment.reading.chars().map(katakana));
    }
    prompt.push(SURFACE);
    fullwidth_spaces(&prompt)
}

fn katakana(c: char) -> char {
    match c {
        'ぁ'..='ゖ' => char::from_u32(u32::from(c) + 0x60).unwrap_or(c),
        _ => c,
    }
}

fn fullwidth_spaces(text: &str) -> String {
    text.replace(' ', "\u{3000}")
}

/// 1文字を1トークンにする。語彙にない文字は、UTF-8のバイトに分ける。
struct Tokenizer {
    ids: HashMap<Box<[u8]>, u32>,
    bytes: [u32; 256],
}

impl Tokenizer {
    fn new(tokens: &[&[u8]]) -> Result<Self, String> {
        let ids: HashMap<Box<[u8]>, u32> = tokens
            .iter()
            .map(|&token| Box::from(token))
            .zip(0..)
            .collect();
        if ids.get(END) != Some(&END_ID) {
            return Err("語彙の3番が</s>ではない".to_owned());
        }
        let mut bytes = [0; 256];
        for (byte, id) in (0..=u8::MAX).zip(&mut bytes) {
            let mut utf8 = [0; 4];
            let symbol = byte_symbol(byte).encode_utf8(&mut utf8).as_bytes();
            *id = ids.get(symbol).copied().unwrap_or(UNKNOWN_ID);
        }
        Ok(Self { ids, bytes })
    }

    fn tokens(&self, text: &str) -> Vec<u32> {
        let mut tokens = Vec::new();
        for c in text.chars() {
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            // 文字全体、なければ先頭の2バイトが、1つのトークンのことがある。
            let found = [bytes.len(), 2].into_iter().find_map(|length| {
                let head: String = bytes
                    .get(..length)?
                    .iter()
                    .copied()
                    .map(byte_symbol)
                    .collect();
                Some((*self.ids.get(head.as_bytes())?, length))
            });
            let rest = match found {
                Some((id, length)) => {
                    tokens.push(id);
                    &bytes[length..]
                }
                None => bytes,
            };
            tokens.extend(rest.iter().map(|&byte| self.bytes[usize::from(byte)]));
        }
        tokens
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
    use crate::convert::{Kind, Segment};
    use crate::gguf::build::Builder;
    use crate::gpt2::build::{Shape, model};

    /// 語彙の先頭。この後ろに、256個のバイトと`words`が続く。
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

    /// 前の文字に関係なく、`likes`の文字ほど続きやすいと答えるモデル。
    fn unigram(likes: &[(&str, f32)]) -> Vec<u8> {
        let words: Vec<&str> = likes.iter().map(|&(word, _)| word).collect();
        let tokens = vocabulary(&words);
        let tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        let shape = Shape {
            width: 2,
            heads: 1,
            blocks: 1,
            context: 64,
            vocabulary: tokens.len(),
        };
        let builder = Builder::default().strings("tokenizer.ggml.tokens", &tokens);
        model(builder, &shape, |name, count| {
            let mut values = vec![0.0; count];
            // 最後の正規化の結果を常に(1, 0)にして、出力の重みの1列目をそのまま点にする。
            match name {
                "output_norm.bias" => values[0] = 1.0,
                "output.weight" => {
                    for (word, &(_, like)) in likes.iter().enumerate() {
                        values[(SPECIALS.len() + 256 + word) * 2] = like;
                    }
                }
                _ => {}
            }
            values
        })
    }

    fn rescorer(likes: &[(&str, f32)]) -> Rescorer {
        Rescorer::parse(&unigram(likes)).unwrap()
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
        let candidates = candidates
            .iter()
            .map(|&(surface, cost)| conversion(surface, cost))
            .collect();
        rescorer.choose("川に", candidates).text()
    }

    #[test]
    fn a_likely_candidate_beats_a_slightly_cheaper_one() {
        let rescorer = rescorer(&[("橋", 1.0), ("箸", 3.0)]);
        // 尤度の差は2、コストに直すと2000。
        assert_eq!(chosen(&rescorer, &[("橋", 3000), ("箸", 4000)]), "箸");
        let weak = self::rescorer(&[("橋", 1.0), ("箸", 1.5)]);
        assert_eq!(chosen(&weak, &[("橋", 3000), ("箸", 3400)]), "箸");
        assert_eq!(chosen(&weak, &[("橋", 3000), ("箸", 3600)]), "橋");
    }

    #[test]
    fn only_close_candidates_are_compared() {
        let rescorer = rescorer(&[("橋", 0.0), ("箸", 9.0)]);
        let far = [("橋", 3000), ("箸", 4001)];
        assert_eq!(chosen(&rescorer, &far), "橋");
        assert!(!is_close_call(&far.map(|(s, c)| conversion(s, c))));
        assert!(is_close_call(
            &[("橋", 3000), ("箸", 4000)].map(|(s, c)| conversion(s, c))
        ));
        assert!(!is_close_call(&[conversion("橋", 3000)]));
        let sixth = [
            ("橋", 0),
            ("端", 1),
            ("嘴", 2),
            ("梯", 3),
            ("階", 4),
            ("箸", 5),
        ];
        assert_ne!(chosen(&rescorer, &sixth), "箸");
    }

    #[test]
    fn a_tie_keeps_the_earlier_candidate() {
        let rescorer = rescorer(&[("橋", 1.0), ("箸", 1.0)]);
        assert_eq!(chosen(&rescorer, &[("橋", 3000), ("箸", 3000)]), "橋");
        assert_eq!(chosen(&rescorer, &[("箸", 3000), ("橋", 3000)]), "箸");
    }

    #[test]
    fn input_too_long_for_the_model_keeps_the_cheapest() {
        let rescorer = rescorer(&[("橋", 0.0), ("箸", 9.0)]);
        let long = |last: &str| format!("{}{last}", "川".repeat(40));
        let candidates = [(long("橋"), 0), (long("箸"), 0)];
        let candidates = candidates.map(|(surface, cost)| conversion(&surface, cost));
        assert_eq!(rescorer.choose("", candidates.into()).text(), long("橋"));
    }

    #[test]
    fn rejects_a_vocabulary_without_the_end_token() {
        let tokens = vocabulary(&[]);
        let mut tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        tokens[3] = b"";
        assert!(Tokenizer::new(&tokens).is_err());
        assert!(Tokenizer::new(&[]).is_err());
        assert!(Rescorer::parse(b"GGUF").is_err());
    }

    #[test]
    fn a_byte_outside_the_vocabulary_is_unknown() {
        let tokens = vocabulary(&[]);
        let mut tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        tokens[SPECIALS.len() + usize::from(b'a')] = b"";
        let tokenizer = Tokenizer::new(&tokens).unwrap();
        assert_eq!(tokenizer.tokens("a"), [UNKNOWN_ID]);
    }

    #[test]
    fn writes_the_prompt_the_way_zenz_learned_it() {
        let mut both = conversion("橋", 0);
        both.segments.push(Segment {
            keys: " PR".to_owned(),
            reading: " PR".to_owned(),
            surface: " PR".to_owned(),
            kind: Kind::English,
        });
        assert_eq!(prompt("", &both), "\u{EE00}ハシ\u{3000}PR\u{EE01}");
        let context = format!("前{}", "a ".repeat(20));
        assert_eq!(
            prompt(&context, &both),
            format!(
                "\u{EE02}{}\u{EE00}ハシ\u{3000}PR\u{EE01}",
                "a\u{3000}".repeat(20)
            )
        );
    }

    #[test]
    fn splits_characters_that_are_not_in_the_vocabulary() {
        let mut tokens = vocabulary(&["橋"]);
        // 「箸」の先頭の2バイトを、1つのトークンにする。
        tokens.push("箸".bytes().take(2).map(byte_symbol).collect());
        let tokens: Vec<&[u8]> = tokens.iter().map(String::as_bytes).collect();
        let tokenizer = Tokenizer::new(&tokens).unwrap();
        let byte = |b: u8| SPECIALS.len() as u32 + u32::from(b);
        assert_eq!(tokenizer.tokens("橋a"), [260, byte(b'a')]);
        assert_eq!(tokenizer.tokens("箸"), [261, byte("箸".as_bytes()[2])]);
        assert_eq!(
            tokenizer.tokens("端"),
            "端".bytes().map(byte).collect::<Vec<_>>()
        );
    }
}
