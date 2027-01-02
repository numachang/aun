use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use rayon::prelude::*;
use rayon::{ThreadPool, ThreadPoolBuilder};

use crate::gguf::Gguf;
use crate::kernel::{
    Activation, LANES, Lanes, Linear, Matrix, Packed, exp, larger, ln, vectorized,
};

const MAX_WIDTH: usize = 4096;
const MAX_FEED_FORWARD: usize = 4 * MAX_WIDTH;
const MAX_BLOCKS: usize = 64;
const MAX_CONTEXT: usize = 8192;

pub(crate) struct Gpt2 {
    pool: ThreadPool,
    width: usize,
    heads: usize,
    epsilon: f32,
    context_length: usize,
    vocabulary: usize,
    token_embeddings: Vec<Packed>,
    position_embeddings: Vec<Lanes>,
    blocks: Vec<Block>,
    final_norm: Norm,
    head: Linear,
    read: Mutex<Read>,
}

struct Block {
    attention_norm: Norm,
    qkv: Linear,
    attention_out: Linear,
    feed_forward_norm: Norm,
    expand: Linear,
    contract: Linear,
}

struct Norm {
    gain: Vec<Lanes>,
    bias: Vec<Lanes>,
}

/// トークンの並びと、確率を求める最初のトークンの番号。
pub(crate) type Sequence = (Vec<u32>, usize);

/// 計算済みのトークンの木。先頭が同じ並びは、その分を計算し直さない。
#[derive(Default)]
pub(crate) struct Read {
    nodes: Vec<Node>,
    children: HashMap<(Option<usize>, u32), usize>,
    /// ブロックごと、ヘッドごと。
    memories: Vec<Vec<Memory>>,
}

struct Node {
    token: u32,
    parent: Option<usize>,
    position: usize,
    state: Vec<Lanes>,
    /// 次に来るトークンごとの対数確率。求めるまでは空。
    next: Vec<f32>,
}

/// ヘッドの鍵と値。[`Read::nodes`]の順に、1つにつきヘッドの幅の分だけ並ぶ。
#[derive(Clone, Default)]
struct Memory {
    keys: Vec<Lanes>,
    values: Vec<Lanes>,
}

impl Read {
    /// 番号の順に`tokens`と同じ並びになっている分だけを残す。
    fn keep(&mut self, tokens: &[u32]) {
        let kept = (self.nodes.iter().zip(tokens).enumerate())
            .take_while(|&(at, (node, &token))| {
                node.token == token && node.parent == at.checked_sub(1)
            })
            .count();
        for memory in self.memories.iter_mut().flatten() {
            let lanes = memory.keys.len() / self.nodes.len().max(1);
            memory.keys.truncate(kept * lanes);
            memory.values.truncate(kept * lanes);
        }
        self.nodes.truncate(kept);
        self.children.retain(|_, at| *at < kept);
    }

    fn insert(&mut self, parent: Option<usize>, token: u32) -> usize {
        *self.children.entry((parent, token)).or_insert_with(|| {
            let position = parent.map_or(0, |parent| self.nodes[parent].position + 1);
            self.nodes.push(Node {
                token,
                parent,
                position,
                state: Vec::new(),
                next: Vec::new(),
            });
            self.nodes.len() - 1
        })
    }

    /// `tokens`の`from`番目からの対数確率の合計と、全部が計算済みか。まだの分は、確率を1とみなす。
    pub fn log_likelihood(&self, (tokens, from): &Sequence) -> (f64, bool) {
        let (mut total, mut parent) = (0.0, None);
        for (at, pair) in tokens.windows(2).enumerate() {
            let Some(&node) = self.children.get(&(parent, pair[0])) else {
                return (total, false);
            };
            if at + 1 >= *from {
                let Some(next) = self.nodes[node].next.get(pair[1] as usize) else {
                    return (total, false);
                };
                total += f64::from(*next);
            }
            parent = Some(node);
        }
        (total, true)
    }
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
        if !width.is_multiple_of(heads * LANES) || !feed_forward.is_multiple_of(LANES) {
            return Err(format!("ヘッドの幅か中間層の幅が{LANES}の倍数ではない"));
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
        let positions = gguf.take("position_embd.weight", &[width, context_length])?;
        let head = gguf.take_packed("output.weight", &[width, vocabulary])?;
        Ok(Self {
            pool: (ThreadPoolBuilder::new().num_threads(threads).build())
                .map_err(|error| error.to_string())?,
            width: width / LANES,
            heads,
            epsilon,
            context_length,
            vocabulary,
            token_embeddings: gguf.take_packed("token_embd.weight", &[width, vocabulary])?,
            position_embeddings: Lanes::all(&positions),
            blocks,
            final_norm: norm(gguf, "output_norm", width)?,
            head: Linear::new(width, &head, &vec![0.0; vocabulary]),
            read: Mutex::default(),
        })
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn context_length(&self) -> usize {
        self.context_length
    }

    pub fn start(&self, tokens: &[u32]) -> MutexGuard<'_, Read> {
        let mut read = self.read.lock().unwrap_or_else(|poisoned| {
            // 計算の途中で止まったものは、トークンと中身の数が合わない。
            self.read.clear_poison();
            let mut read = poisoned.into_inner();
            *read = Read::default();
            read
        });
        read.memories
            .resize(self.blocks.len(), vec![Memory::default(); self.heads]);
        read.keep(tokens);
        read
    }

    pub fn read(&self, read: &mut Read, sequences: &[&Sequence]) {
        let known = read.nodes.len();
        let mut wanted = Vec::new();
        for (tokens, from) in sequences {
            let mut parent = None;
            for (at, &token) in tokens[..tokens.len().saturating_sub(1)].iter().enumerate() {
                let node = read.insert(parent, token);
                if at + 1 >= *from && read.nodes[node].next.is_empty() && !wanted.contains(&node) {
                    wanted.push(node);
                }
                parent = Some(node);
            }
        }
        self.pool.install(|| {
            if known < read.nodes.len() {
                self.forward(read, known);
            }
            if !wanted.is_empty() {
                self.predict(read, &wanted);
            }
        });
    }

    fn forward(&self, read: &mut Read, known: usize) {
        let new = &read.nodes[known..];
        let mut x = Matrix::zeros(new.len(), self.width * LANES);
        for (row, node) in new.iter().enumerate() {
            let token = &self.token_embeddings[node.token as usize * self.width..][..self.width];
            let position = &self.position_embeddings[node.position * self.width..];
            x.set_row(
                row,
                token.iter().zip(position).map(|(a, b)| a.lanes().add(*b)),
            );
        }
        for (block, memories) in self.blocks.iter().zip(&mut read.memories) {
            let normalized = self.normalize(&x, &block.attention_norm);
            let qkv = block.qkv.apply(&normalized, Activation::Identity);
            let mut attended = Matrix::zeros(x.rows, self.width * LANES);
            let head_width = self.width / self.heads;
            (attended.lanes.par_chunks_mut(head_width * x.rows))
                .zip(memories)
                .enumerate()
                .for_each(|(head, (out, memory))| {
                    attend(&read.nodes, &qkv, head * head_width, memory, out)
                });
            x.add(&block.attention_out.apply(&attended, Activation::Identity));
            let normalized = self.normalize(&x, &block.feed_forward_norm);
            let expanded = block.expand.apply(&normalized, Activation::Gelu);
            x.add(&block.contract.apply(&expanded, Activation::Identity));
        }
        let x = self.normalize(&x, &self.final_norm);
        for (row, node) in read.nodes[known..].iter_mut().enumerate() {
            node.state = x.row(row).collect();
        }
    }

    fn predict(&self, read: &mut Read, wanted: &[usize]) {
        let mut states = Matrix::zeros(wanted.len(), self.width * LANES);
        for (row, &node) in wanted.iter().enumerate() {
            states.set_row(row, read.nodes[node].state.iter().copied());
        }
        let logits = self.head.apply(&states, Activation::Identity);
        let next: Vec<Vec<f32>> = (0..wanted.len())
            .into_par_iter()
            .map(|row| {
                let mut next: Vec<f32> = logits.row(row).flat_map(|lanes| lanes.0).collect();
                next.truncate(self.vocabulary);
                log_softmax(&mut next);
                next
            })
            .collect();
        for (&node, next) in wanted.iter().zip(next) {
            read.nodes[node].next = next;
        }
    }

    fn normalize(&self, x: &Matrix, norm: &Norm) -> Matrix {
        let mut out = Matrix::zeros(x.rows, self.width * LANES);
        normalize(x, norm, self.epsilon, &mut out);
        out
    }
}

vectorized!(fn log_softmax = portable_log_softmax(logits: &mut [f32]));

#[inline(always)]
fn portable_log_softmax(logits: &mut [f32]) {
    let (blocks, rest) = logits.as_chunks::<LANES>();
    let max = (blocks.iter()).fold(Lanes([f32::MIN; LANES]), |max, block| {
        max.map2(Lanes(*block), larger)
    });
    let max = rest.iter().copied().fold(max.max(), larger);
    let sums = (blocks.iter()).fold(Lanes::default(), |sums, block| {
        sums.add(Lanes(block.map(|v| exp(v - max))))
    });
    let sum = sums.sum() + rest.iter().map(|v| exp(v - max)).sum::<f32>();
    let total = max + ln(sum);
    for logit in logits {
        *logit -= total;
    }
}

vectorized!(fn attend = portable_attend(nodes: &[Node], qkv: &Matrix, band: usize, memory: &mut Memory, out: &mut [Lanes]));

/// 帯`band`から始まるヘッドの、新しい行の分。
#[inline(always)]
fn portable_attend(
    nodes: &[Node],
    qkv: &Matrix,
    band: usize,
    memory: &mut Memory,
    out: &mut [Lanes],
) {
    let rows = qkv.rows;
    let width = out.len() / rows;
    let part = qkv.lanes.len() / rows / 3;
    let scale = 1.0 / ((width * LANES) as f32).sqrt();
    for row in 0..rows {
        let lanes = |part_at: usize| {
            (0..width).map(move |at| qkv.lanes[(part_at * part + band + at) * rows + row])
        };
        memory.keys.extend(lanes(1));
        memory.values.extend(lanes(2));
    }
    let mut visible = Vec::new();
    let mut weights = Vec::new();
    for row in 0..rows {
        let node = nodes.len() - rows + row;
        visible.clear();
        visible.extend(std::iter::successors(Some(node), |&at| nodes[at].parent));
        weights.clear();
        weights.extend(visible.iter().map(|&other| {
            let mut sums = Lanes::default();
            for (at, key) in memory.keys[other * width..][..width].iter().enumerate() {
                let query = qkv.lanes[(band + at) * rows + row];
                sums = sums.add(query.map2(*key, |a, b| a * b));
            }
            sums.sum() * scale
        }));
        let max = weights.iter().copied().fold(f32::MIN, f32::max);
        for weight in &mut weights {
            *weight = exp(*weight - max);
        }
        let sum: f32 = weights.iter().sum();
        for at in 0..width {
            let mut total = Lanes::default();
            for (&other, &weight) in visible.iter().zip(&weights) {
                let share = weight / sum;
                total = total.map2(memory.values[other * width + at], |a, b| a + share * b);
            }
            out[at * rows + row] = total;
        }
    }
}

vectorized!(fn normalize = portable_normalize(x: &Matrix, norm: &Norm, epsilon: f32, out: &mut Matrix));

#[inline(always)]
fn portable_normalize(x: &Matrix, norm: &Norm, epsilon: f32, out: &mut Matrix) {
    let width = (norm.gain.len() * LANES) as f32;
    for row in 0..x.rows {
        let mean = x
            .row(row)
            .fold(Lanes::default(), |sums, v| sums.add(v))
            .sum()
            / width;
        let squares = x.row(row).fold(Lanes::default(), |sums, v| {
            sums.map2(v, |sum, v| sum + (v - mean) * (v - mean))
        });
        let scale = 1.0 / (squares.sum() / width + epsilon).sqrt();
        let places = out.lanes.iter_mut().skip(row).step_by(x.rows);
        for (((out, v), gain), bias) in places.zip(x.row(row)).zip(&norm.gain).zip(&norm.bias) {
            *out = v
                .map2(*gain, |v, gain| (v - mean) * scale * gain)
                .add(*bias);
        }
    }
}

fn norm(gguf: &mut Gguf, name: &str, width: usize) -> Result<Norm, String> {
    Ok(Norm {
        gain: Lanes::all(&gguf.take(&format!("{name}.weight"), &[width])?),
        bias: Lanes::all(&gguf.take(&format!("{name}.bias"), &[width])?),
    })
}

fn linear(gguf: &mut Gguf, name: &str, inputs: usize, outputs: usize) -> Result<Linear, String> {
    let weights = gguf.take_packed(&format!("{name}.weight"), &[inputs, outputs])?;
    let bias = gguf.take(&format!("{name}.bias"), &[outputs])?;
    Ok(Linear::new(inputs, &weights, &bias))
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
        width: 32,
        heads: 2,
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

    fn sequences() -> Vec<Sequence> {
        vec![
            (vec![1, 2, 3, 4, 5, 6], 3),
            (vec![1, 2, 3, 7, 8], 3),
            (vec![1, 2, 3, 4, 5, 10], 3),
            (vec![9, 2], 1),
        ]
    }

    fn scores(gpt: &Gpt2, sequences: &[Sequence]) -> Vec<f64> {
        let mut read = gpt.start(&sequences[0].0);
        gpt.read(&mut read, &sequences.iter().collect::<Vec<_>>());
        sequences
            .iter()
            .map(|sequence| {
                let (score, is_exact) = read.log_likelihood(sequence);
                assert!(is_exact);
                score
            })
            .collect()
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
        let total: f64 = scores(&gpt, &next).iter().map(|l| l.exp()).sum();
        assert!((total - 1.0).abs() < 1e-5, "{total}");
    }

    #[test]
    fn neither_threads_nor_other_sequences_change_a_score() {
        let bytes = random();
        let together = scores(&load(&bytes, 1).unwrap(), &sequences());
        for threads in [2, 4, 8] {
            let gpt = load(&bytes, threads).unwrap();
            assert_eq!(bits(&scores(&gpt, &sequences())), bits(&together));
        }
        let gpt = load(&bytes, 4).unwrap();
        for (sequence, &score) in sequences().into_iter().zip(&together) {
            assert_eq!(bits(&scores(&gpt, &[sequence])), bits(&[score]));
        }
    }

    #[test]
    fn the_cpu_does_not_change_any_bit() {
        let bits = |lanes: &[Lanes]| {
            lanes
                .iter()
                .flat_map(|l| l.0)
                .map(f32::to_bits)
                .collect::<Vec<_>>()
        };
        let (rows, width) = (9, 32);
        let nodes: Vec<Node> = (0usize..rows)
            .map(|position| Node {
                token: 0,
                parent: position.checked_sub(1 + position % 2),
                position,
                state: Vec::new(),
                next: Vec::new(),
            })
            .collect();
        let qkv = Matrix {
            rows,
            lanes: Lanes::all(&noise(1, rows * 3 * width)),
        };
        let run = |attend: fn(&[Node], &Matrix, usize, &mut Memory, &mut [Lanes])| {
            let mut out = Matrix::zeros(rows, width);
            attend(&nodes, &qkv, 0, &mut Memory::default(), &mut out.lanes);
            bits(&out.lanes)
        };
        assert_eq!(run(attend), run(portable_attend));
        let norm = Norm {
            gain: Lanes::all(&noise(2, width)),
            bias: Lanes::all(&noise(3, width)),
        };
        let x = Matrix {
            rows,
            lanes: qkv.lanes[..rows * width / LANES].to_vec(),
        };
        let run = |normalize: fn(&Matrix, &Norm, f32, &mut Matrix)| {
            let mut out = Matrix::zeros(rows, width);
            normalize(&x, &norm, 1e-5, &mut out);
            bits(&out.lanes)
        };
        assert_eq!(run(normalize), run(portable_normalize));
        let run = |log_softmax: fn(&mut [f32])| {
            let mut logits = noise(4, 35);
            log_softmax(&mut logits);
            logits.into_iter().map(f32::to_bits).collect::<Vec<_>>()
        };
        assert_eq!(run(log_softmax), run(portable_log_softmax));
    }

    #[test]
    fn reusing_a_prefix_changes_no_bit() {
        let bytes = random();
        let fresh = |sequences: &[Sequence]| scores(&load(&bytes, 2).unwrap(), sequences);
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
            gpt.read(&mut gpt.start(prepared), &[&(prepared.to_vec(), 1)]);
            for _ in 0..2 {
                assert_eq!(bits(&scores(&gpt, &sequences()[..3])), bits(&expected));
            }
            let other = [(vec![1, 2, 3, 4, 8], 2), (vec![1, 2, 5], 2)];
            assert_eq!(bits(&scores(&gpt, &other)), bits(&fresh(&other)));
        }
    }

    #[test]
    fn earlier_tokens_change_the_score() {
        let gpt = load(&random(), 1).unwrap();
        let scores = scores(&gpt, &[(vec![1, 2, 5], 2), (vec![3, 2, 5], 2)]);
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
