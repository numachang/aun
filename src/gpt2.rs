use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use crate::gguf::Gguf;
use crate::kernel::{Activation, Linear, Pool, dot, exp, ln, vectorized};

const MAX_WIDTH: usize = 4096;
const MAX_FEED_FORWARD: usize = 4 * MAX_WIDTH;
const MAX_BLOCKS: usize = 64;
const MAX_CONTEXT: usize = 8192;
const LOGIT_BATCH: usize = 64;

pub(crate) struct Gpt2 {
    pool: Pool,
    width: usize,
    heads: usize,
    epsilon: f32,
    context_length: usize,
    token_embeddings: Vec<f32>,
    position_embeddings: Vec<f32>,
    blocks: Vec<Block>,
    final_norm: Norm,
    head: Arc<Linear>,
    recent: Mutex<Prefix>,
}

/// 直前に計算した並び。次の並びと先頭が同じなら、その分は計算し直さない。
#[derive(Default)]
struct Prefix {
    tokens: Vec<u32>,
    /// ブロックごとの`qkv`の出力。先頭に、`tokens`の分が順に並ぶ。
    qkv: Vec<Arc<Vec<f32>>>,
}

struct Block {
    attention_norm: Norm,
    qkv: Arc<Linear>,
    attention_out: Arc<Linear>,
    feed_forward_norm: Norm,
    expand: Arc<Linear>,
    contract: Arc<Linear>,
}

struct Norm {
    gain: Vec<f32>,
    bias: Vec<f32>,
}

struct Node {
    token: u32,
    parent: Option<usize>,
    position: usize,
}

impl Gpt2 {
    pub fn load(gguf: &mut Gguf, vocabulary: usize, threads: usize) -> Result<Self, String> {
        let limited = |key: &str, max: usize| match gguf.uint(key)? {
            value if (1..=max).contains(&value) => Ok(value),
            value => Err(format!("{key}が範囲外: {value}")),
        };
        let width = limited("gpt2.embedding_length", MAX_WIDTH)?;
        let feed_forward = limited("gpt2.feed_forward_length", MAX_FEED_FORWARD)?;
        let block_count = limited("gpt2.block_count", MAX_BLOCKS)?;
        let context_length = limited("gpt2.context_length", MAX_CONTEXT)?;
        let heads = limited("gpt2.attention.head_count", width)?;
        if !width.is_multiple_of(heads) {
            return Err("埋め込みの長さがヘッドの数で割り切れない".to_owned());
        }
        let epsilon = gguf.float("gpt2.attention.layer_norm_epsilon")?;
        if !(epsilon > 0.0 && epsilon.is_finite()) {
            return Err("layer_norm_epsilonが正しくない".to_owned());
        }

        let blocks = (0..block_count)
            .map(|index| {
                let name = |part: &str| format!("blk.{index}.{part}");
                Ok(Block {
                    attention_norm: norm(gguf, &name("attn_norm"), width)?,
                    qkv: linear(gguf, &name("attn_qkv"), width, 3 * width)?,
                    attention_out: linear(gguf, &name("attn_output"), width, width)?,
                    feed_forward_norm: norm(gguf, &name("ffn_norm"), width)?,
                    expand: linear(gguf, &name("ffn_up"), width, feed_forward)?,
                    contract: linear(gguf, &name("ffn_down"), feed_forward, width)?,
                })
            })
            .collect::<Result<_, String>>()?;
        let token_embeddings = gguf.take("token_embd.weight", &[width, vocabulary])?;
        let head = gguf.take("output.weight", &[width, vocabulary])?;
        Ok(Self {
            pool: Pool::new(threads),
            width,
            heads,
            epsilon,
            context_length,
            token_embeddings,
            position_embeddings: gguf.take("position_embd.weight", &[width, context_length])?,
            blocks,
            final_norm: norm(gguf, "output_norm", width)?,
            head: Arc::new(Linear::new(width, head, vec![0.0; vocabulary])),
            recent: Mutex::default(),
        })
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn context_length(&self) -> usize {
        self.context_length
    }

    pub fn log_likelihoods(&self, sequences: &[(Vec<u32>, usize)]) -> Vec<f64> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut known = HashMap::new();
        let targets: Vec<Vec<(usize, u32)>> = sequences
            .iter()
            .map(|(tokens, scored_from)| {
                let mut parent = None;
                let mut targets = Vec::new();
                for (position, pair) in tokens.windows(2).enumerate() {
                    let token = pair[0];
                    let node = *known.entry((parent, token)).or_insert_with(|| {
                        nodes.push(Node {
                            token,
                            parent,
                            position,
                        });
                        nodes.len() - 1
                    });
                    parent = Some(node);
                    if position + 1 >= *scored_from {
                        targets.push((node, pair[1]));
                    }
                }
                targets
            })
            .collect();

        let reusable = sequences.iter().map(|&(_, scored_from)| scored_from);
        let reusable = reusable.min().unwrap_or(0).saturating_sub(1);
        let first = sequences.first().map_or(&[][..], |(tokens, _)| tokens);
        let (known, states) = self.forward(nodes.into(), first, reusable);
        let mut needed: Vec<usize> = targets.iter().flatten().map(|&(node, _)| node).collect();
        needed.sort_unstable();
        needed.dedup();

        let mut log_probabilities = HashMap::new();
        for batch in needed.chunks(LOGIT_BATCH) {
            let selected: Vec<f32> = batch
                .iter()
                .flat_map(|&node| &states[(node - known) * self.width..][..self.width])
                .copied()
                .collect();
            let logits = self.pool.apply(
                &self.head,
                self.normalize(&selected, &self.final_norm),
                Activation::Identity,
            );
            for (&node, logits) in batch.iter().zip(logits.chunks_exact(self.head_size())) {
                let max = logits.iter().copied().fold(f32::MIN, f32::max);
                let sum: f32 = logits.iter().map(|&logit| exp(logit - max)).sum();
                let total = max + ln(sum);
                for &(at, token) in targets.iter().flatten() {
                    if at == node {
                        log_probabilities.insert((node, token), logits[token as usize] - total);
                    }
                }
            }
        }
        targets
            .iter()
            .map(|targets| {
                targets
                    .iter()
                    .map(|target| f64::from(log_probabilities[target]))
                    .sum()
            })
            .collect()
    }

    fn head_size(&self) -> usize {
        self.token_embeddings.len() / self.width
    }

    /// 次の[`log_likelihoods`](Self::log_likelihoods)が`tokens`から始まるなら、その分を先に済ませる。
    pub fn prepare(&self, tokens: &[u32]) {
        let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        if recent.tokens.starts_with(tokens) {
            return;
        }
        drop(recent);
        let nodes = (tokens.iter().enumerate())
            .map(|(position, &token)| Node {
                token,
                parent: position.checked_sub(1),
                position,
            })
            .collect();
        self.forward(nodes, tokens, tokens.len());
    }

    /// `nodes`の先頭には、`first`の最後を除くか全部のトークンが順に並ぶ。
    /// 前の計算から`reusable`個までを使い回し、その数と、残りの出力を返す。
    fn forward(&self, nodes: Arc<[Node]>, first: &[u32], reusable: usize) -> (usize, Vec<f32>) {
        let width = self.width;
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let before = std::mem::take(&mut *recent);
        let first = &first[..first.len().min(nodes.len())];
        let known = (before
            .tokens
            .iter()
            .zip(&first[..reusable.min(first.len())]))
        .take_while(|(before, now)| before == now)
        .count();
        let mut computed = Vec::with_capacity(self.blocks.len());
        let mut x: Vec<f32> = nodes[known..]
            .iter()
            .flat_map(|node| {
                let token = &self.token_embeddings[node.token as usize * width..][..width];
                let position = &self.position_embeddings[node.position * width..][..width];
                token.iter().zip(position).map(|(a, b)| a + b)
            })
            .collect();
        for (index, block) in self.blocks.iter().enumerate() {
            let normalized = self.normalize(&x, &block.attention_norm);
            let mut qkv = self
                .pool
                .apply(&block.qkv, normalized, Activation::Identity);
            if known > 0 {
                qkv = [&before.qkv[index][..known * 3 * width], &qkv].concat();
            }
            let qkv = Arc::new(qkv);
            let attended = self.attend(&nodes, &qkv, known);
            computed.push(qkv);
            let out = self
                .pool
                .apply(&block.attention_out, attended, Activation::Identity);
            add(&mut x, &out);

            let normalized = self.normalize(&x, &block.feed_forward_norm);
            let expanded = self.pool.apply(&block.expand, normalized, Activation::Gelu);
            let out = self
                .pool
                .apply(&block.contract, expanded, Activation::Identity);
            add(&mut x, &out);
        }
        *recent = Prefix {
            tokens: first.to_vec(),
            qkv: computed,
        };
        (known, x)
    }

    fn attend(&self, nodes: &Arc<[Node]>, qkv: &Arc<Vec<f32>>, known: usize) -> Vec<f32> {
        let (nodes, qkv, heads) = (Arc::clone(nodes), Arc::clone(qkv), self.heads);
        let parts = self.pool.split(nodes.len() - known, move |range| {
            attend(&nodes, &qkv, heads, known + range.start..known + range.end)
        });
        parts.into_iter().flat_map(|(_, part)| part).collect()
    }

    fn normalize(&self, x: &[f32], norm: &Norm) -> Vec<f32> {
        normalize(x, norm, self.epsilon)
    }
}

vectorized!(fn attend = portable_attend(nodes: &[Node], qkv: &[f32], heads: usize, range: Range<usize>) -> Vec<f32>);

#[inline(always)]
fn portable_attend(nodes: &[Node], qkv: &[f32], heads: usize, range: Range<usize>) -> Vec<f32> {
    let width = qkv.len() / nodes.len() / 3;
    let head_width = width / heads;
    let scale = 1.0 / (head_width as f32).sqrt();
    let row = |node: usize| &qkv[node * 3 * width..][..3 * width];
    let mut out = vec![0.0; range.len() * width];
    let mut visible = Vec::new();
    let mut weights = Vec::new();
    for (node, out) in range.zip(out.chunks_exact_mut(width)) {
        visible.clear();
        visible.extend(std::iter::successors(Some(node), |&at| nodes[at].parent));
        for (head, out) in out.chunks_exact_mut(head_width).enumerate() {
            let at = head * head_width;
            let query = &row(node)[at..][..head_width];
            weights.clear();
            weights.extend(visible.iter().map(|&other| {
                let key = &row(other)[width + at..][..head_width];
                let [similarity] = dot(query, [key]);
                similarity * scale
            }));
            let max = weights.iter().copied().fold(f32::MIN, f32::max);
            for weight in &mut weights {
                *weight = exp(*weight - max);
            }
            let sum: f32 = weights.iter().sum();
            for (&other, &weight) in visible.iter().zip(&weights) {
                let value = &row(other)[2 * width + at..][..head_width];
                let share = weight / sum;
                for (out, value) in out.iter_mut().zip(value) {
                    *out += share * value;
                }
            }
        }
    }
    out
}

vectorized!(fn normalize = portable_normalize(x: &[f32], norm: &Norm, epsilon: f32) -> Vec<f32>);

#[inline(always)]
fn portable_normalize(x: &[f32], norm: &Norm, epsilon: f32) -> Vec<f32> {
    let width = norm.gain.len();
    let mut out = vec![0.0; x.len()];
    for (row, out) in x.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
        let mean = row.iter().sum::<f32>() / width as f32;
        let variance = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / width as f32;
        let scale = 1.0 / (variance + epsilon).sqrt();
        for (((out, v), gain), bias) in out.iter_mut().zip(row).zip(&norm.gain).zip(&norm.bias) {
            *out = (v - mean) * scale * gain + bias;
        }
    }
    out
}

fn add(x: &mut [f32], y: &[f32]) {
    for (x, y) in x.iter_mut().zip(y) {
        *x += y;
    }
}

fn norm(gguf: &mut Gguf, name: &str, width: usize) -> Result<Norm, String> {
    Ok(Norm {
        gain: gguf.take(&format!("{name}.weight"), &[width])?,
        bias: gguf.take(&format!("{name}.bias"), &[width])?,
    })
}

fn linear(
    gguf: &mut Gguf,
    name: &str,
    inputs: usize,
    outputs: usize,
) -> Result<Arc<Linear>, String> {
    let weights = gguf.take(&format!("{name}.weight"), &[inputs, outputs])?;
    let bias = gguf.take(&format!("{name}.bias"), &[outputs])?;
    Ok(Arc::new(Linear::new(inputs, weights, bias)))
}

#[cfg(test)]
pub(crate) mod build {
    use crate::gguf::build::Builder;

    pub struct Shape {
        pub width: usize,
        pub heads: usize,
        pub blocks: usize,
        pub context: usize,
        pub vocabulary: usize,
    }

    pub fn model(
        builder: Builder,
        shape: &Shape,
        mut values: impl FnMut(&str, usize) -> Vec<f32>,
    ) -> Vec<u8> {
        let Shape {
            width,
            heads,
            blocks,
            context,
            vocabulary,
        } = *shape;
        let mut builder = builder
            .uint("gpt2.embedding_length", width as u32)
            .uint("gpt2.feed_forward_length", 2 * width as u32)
            .uint("gpt2.block_count", blocks as u32)
            .uint("gpt2.context_length", context as u32)
            .uint("gpt2.attention.head_count", heads as u32)
            .float("gpt2.attention.layer_norm_epsilon", 1e-5);
        let mut add = |name: String, shape: &[usize]| {
            let count = shape.iter().product();
            builder = std::mem::take(&mut builder).tensor(&name, shape, &values(&name, count));
        };
        add("token_embd.weight".to_owned(), &[width, vocabulary]);
        add("position_embd.weight".to_owned(), &[width, context]);
        for index in 0..blocks {
            for (part, inputs, outputs) in [
                ("attn_qkv", width, 3 * width),
                ("attn_output", width, width),
                ("ffn_up", width, 2 * width),
                ("ffn_down", 2 * width, width),
            ] {
                add(format!("blk.{index}.{part}.weight"), &[inputs, outputs]);
                add(format!("blk.{index}.{part}.bias"), &[outputs]);
            }
            for part in ["attn_norm", "ffn_norm"] {
                add(format!("blk.{index}.{part}.weight"), &[width]);
                add(format!("blk.{index}.{part}.bias"), &[width]);
            }
        }
        add("output_norm.weight".to_owned(), &[width]);
        add("output_norm.bias".to_owned(), &[width]);
        add("output.weight".to_owned(), &[width, vocabulary]);
        builder.bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::build::{Shape, model};
    use super::*;
    use crate::gguf::build::Builder;
    use crate::kernel::tests::noise;

    const SHAPE: Shape = Shape {
        width: 24,
        heads: 3,
        blocks: 2,
        context: 16,
        vocabulary: 11,
    };

    fn random() -> Vec<u8> {
        let mut seed = 0;
        model(Builder::default(), &SHAPE, |_, count| {
            seed += 1;
            noise(seed, count)
        })
    }

    fn load(bytes: &[u8], threads: usize) -> Result<Gpt2, String> {
        Gpt2::load(&mut Gguf::parse(bytes)?, SHAPE.vocabulary, threads)
    }

    fn sequences() -> Vec<(Vec<u32>, usize)> {
        vec![
            (vec![1, 2, 3, 4, 5, 6], 3),
            (vec![1, 2, 3, 7, 8], 3),
            (vec![1, 2, 3, 4, 5, 10], 3),
            (vec![9, 2], 1),
        ]
    }

    fn bits(values: &[f64]) -> Vec<u64> {
        values.iter().map(|value| value.to_bits()).collect()
    }

    #[test]
    fn scores_are_log_likelihoods() {
        let gpt = load(&random(), 2).unwrap();
        let next: Vec<_> = (0..SHAPE.vocabulary as u32)
            .map(|token| (vec![1, 2, token], 2))
            .collect();
        let total: f64 = gpt.log_likelihoods(&next).iter().map(|l| l.exp()).sum();
        assert!((total - 1.0).abs() < 1e-5, "{total}");
    }

    #[test]
    fn neither_threads_nor_other_sequences_change_a_score() {
        let bytes = random();
        let together = load(&bytes, 1).unwrap().log_likelihoods(&sequences());
        for threads in [2, 4, 8] {
            let gpt = load(&bytes, threads).unwrap();
            assert_eq!(bits(&gpt.log_likelihoods(&sequences())), bits(&together));
        }
        let gpt = load(&bytes, 4).unwrap();
        for (sequence, &score) in sequences().into_iter().zip(&together) {
            assert_eq!(bits(&gpt.log_likelihoods(&[sequence])), bits(&[score]));
        }
    }

    #[test]
    fn the_cpu_does_not_change_any_bit() {
        let bits = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let (count, width, heads) = (9, 40, 2);
        let nodes: Vec<Node> = (0usize..count)
            .map(|position| Node {
                token: 0,
                parent: position.checked_sub(1 + position % 2),
                position,
            })
            .collect();
        let qkv = noise(1, count * 3 * width);
        assert_eq!(
            bits(&attend(&nodes, &qkv, heads, 0..count)),
            bits(&portable_attend(&nodes, &qkv, heads, 0..count))
        );
        let norm = Norm {
            gain: noise(2, width),
            bias: noise(3, width),
        };
        assert_eq!(
            bits(&normalize(&qkv, &norm, 1e-5)),
            bits(&portable_normalize(&qkv, &norm, 1e-5))
        );
    }

    #[test]
    fn reusing_a_prefix_changes_no_bit() {
        let bytes = random();
        let fresh = |sequences: &[_]| load(&bytes, 2).unwrap().log_likelihoods(sequences);
        let expected = fresh(&sequences()[..3]);
        for prepared in [
            &[1][..],
            &[1, 2],
            &[1, 2, 3, 4, 5, 6, 7],
            &[1, 9],
            &[8],
            &[],
        ] {
            let gpt = load(&bytes, 2).unwrap();
            gpt.prepare(prepared);
            for _ in 0..2 {
                assert_eq!(
                    bits(&gpt.log_likelihoods(&sequences()[..3])),
                    bits(&expected)
                );
            }
            let other = [(vec![1, 2, 3, 4, 8], 2), (vec![1, 2, 5], 2)];
            assert_eq!(bits(&gpt.log_likelihoods(&other)), bits(&fresh(&other)));
        }
    }

    #[test]
    fn earlier_tokens_change_the_score() {
        let gpt = load(&random(), 1).unwrap();
        let scores = gpt.log_likelihoods(&[(vec![1, 2, 5], 2), (vec![3, 2, 5], 2)]);
        assert_ne!(scores[0], scores[1]);
    }

    #[test]
    fn rejects_a_broken_model() {
        let bytes = random();
        for length in (0..bytes.len() - 32).step_by(7) {
            assert!(load(&bytes[..length], 1).is_err(), "{length}");
        }
        for key in [
            "embedding_length",
            "feed_forward_length",
            "block_count",
            "context_length",
            "attention.head_count",
        ] {
            let name = format!("gpt2.{key}");
            let at = bytes
                .windows(name.len())
                .position(|window| window == name.as_bytes())
                .unwrap()
                + name.len()
                + 4;
            for value in [0, 5, u32::MAX] {
                let mut broken = bytes.clone();
                broken[at..at + 4].copy_from_slice(&value.to_le_bytes());
                assert!(load(&broken, 1).is_err(), "{key} {value}");
            }
        }
    }
}
