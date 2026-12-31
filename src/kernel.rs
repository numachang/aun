//! 推論の計算の部品。どのCPU、OS、スレッド数でも、結果はビット単位で同じになる。
//!
//! そのために、積和は16レーンに分けて決まった順で足し、FMAは使わず、OSごとに結果が違う
//! `exp`や`ln`の代わりに自前の式を使う。

use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread;

const LANES: usize = 16;
const ROWS: usize = 4;
/// 重みをこの行数ずつ使い回し、入力と一緒にキャッシュに収める。
const BLOCK: usize = 16;

/// 関数`name`を、使えるCPUではAVX2の命令で動くように作る。結果は`portable`と変わらない。
macro_rules! vectorized {
    ($vis:vis fn $name:ident = $portable:ident($($arg:ident: $type:ty),* $(,)?) -> $out:ty) => {
        $vis fn $name($($arg: $type),*) -> $out {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn with_avx2($($arg: $type),*) -> $out {
                    $portable($($arg),*)
                }
                if std::arch::is_x86_feature_detected!("avx2") {
                    // SAFETY: このCPUにAVX2があることを、直前に確かめた。
                    return unsafe { with_avx2($($arg),*) };
                }
            }
            $portable($($arg),*)
        }
    };
}
pub(crate) use vectorized;

#[inline(always)]
pub(crate) fn dot<const N: usize>(weights: &[f32], inputs: [&[f32]; N]) -> [f32; N] {
    let (weight_blocks, weight_tail) = weights.as_chunks::<LANES>();
    let blocks = inputs.map(|input| &input.as_chunks::<LANES>().0[..weight_blocks.len()]);
    let mut sums = [[0.0f32; LANES]; N];
    for (at, weight) in weight_blocks.iter().enumerate() {
        for (sum, block) in sums.iter_mut().zip(&blocks) {
            let (before, input) = (*sum, block[at]);
            *sum = std::array::from_fn(|lane| before[lane] + weight[lane] * input[lane]);
        }
    }
    let mut totals = sums.map(|lanes| lanes.iter().fold(0.0, |total, sum| total + sum));
    let tail = weight_blocks.len() * LANES;
    for n in 0..N {
        for (weight, input) in weight_tail.iter().zip(&inputs[n][tail..]) {
            totals[n] += weight * input;
        }
    }
    totals
}

#[inline(always)]
pub(crate) fn exp(x: f32) -> f32 {
    // ln 2を、丸め誤差の出ない大きい部分と、残りに分けて引く。
    const LN_2_HIGH: f32 = 0.693_359_4;
    const LN_2_LOW: f32 = -2.121_944_4e-4;
    let x = x.clamp(-87.0, 88.0);
    let k = (x * std::f32::consts::LOG2_E).round();
    let r = x - k * LN_2_HIGH - k * LN_2_LOW;
    let series = 1.0
        + r * (1.0
            + r * (0.5 + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r / 720.0)))));
    series * f32::from_bits(((k as i32 + 127) as u32) << 23)
}

pub(crate) fn ln(x: f32) -> f32 {
    debug_assert!(x.is_normal() && x > 0.0);
    let bits = x.to_bits();
    let mut exponent = (bits >> 23) as i32 - 127;
    let mut mantissa = f32::from_bits(bits & 0x007f_ffff | 1.0f32.to_bits());
    if mantissa > std::f32::consts::SQRT_2 {
        mantissa *= 0.5;
        exponent += 1;
    }
    let t = (mantissa - 1.0) / (mantissa + 1.0);
    let square = t * t;
    let series =
        1.0 + square * (1.0 / 3.0 + square * (0.2 + square * (1.0 / 7.0 + square * (1.0 / 9.0))));
    exponent as f32 * std::f32::consts::LN_2 + 2.0 * t * series
}

/// GPT-2の活性化関数。`0.5x(1 + tanh(√(2/π)(x + 0.044715x³)))`。
#[inline(always)]
fn gelu(x: f32) -> f32 {
    let y = 0.797_884_6 * (x + 0.044_715 * x * x * x);
    let e = exp(2.0 * y);
    0.5 * x * (1.0 + (e - 1.0) / (e + 1.0))
}

#[derive(Clone, Copy)]
pub(crate) enum Activation {
    Identity,
    Gelu,
}

pub(crate) struct Linear {
    inputs: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Linear {
    pub fn new(inputs: usize, weights: Vec<f32>, bias: Vec<f32>) -> Self {
        debug_assert_eq!(weights.len(), inputs * bias.len());
        Self {
            inputs,
            weights,
            bias,
        }
    }

    fn outputs(&self) -> usize {
        self.bias.len()
    }

    fn row(&self, output: usize) -> &[f32] {
        &self.weights[output * self.inputs..][..self.inputs]
    }
}

/// 出力のうち`range`の分を、入力ごとにまとめて返す。
#[inline(always)]
fn portable_columns(
    layer: &Linear,
    x: &[f32],
    range: Range<usize>,
    activation: Activation,
) -> Vec<f32> {
    let inputs: Vec<&[f32]> = x.chunks_exact(layer.inputs).collect();
    let (groups, rest) = inputs.as_chunks::<ROWS>();
    let width = range.len();
    let mut out = vec![0.0; inputs.len() * width];
    let (grouped, single) = out.split_at_mut(groups.len() * ROWS * width);
    for block in (0..width).step_by(BLOCK) {
        let block = block..(block + BLOCK).min(width);
        for (&group, out) in groups.iter().zip(grouped.chunks_exact_mut(ROWS * width)) {
            for column in block.clone() {
                let values = dot(layer.row(range.start + column), group);
                for (n, value) in values.into_iter().enumerate() {
                    out[n * width + column] = value;
                }
            }
        }
        for (&input, out) in rest.iter().zip(single.chunks_exact_mut(width)) {
            for column in block.clone() {
                [out[column]] = dot(layer.row(range.start + column), [input]);
            }
        }
    }
    for out in out.chunks_exact_mut(width) {
        for (value, bias) in out.iter_mut().zip(&layer.bias[range.clone()]) {
            *value += bias;
            if let Activation::Gelu = activation {
                *value = gelu(*value);
            }
        }
    }
    out
}

vectorized!(fn columns = portable_columns(layer: &Linear, x: &[f32], range: Range<usize>, activation: Activation) -> Vec<f32>);

type Job = Box<dyn FnOnce() + Send>;

pub(crate) struct Pool {
    workers: Vec<Sender<Job>>,
}

impl Pool {
    pub fn new(threads: usize) -> Self {
        let workers = (1..threads)
            .map(|_| {
                let (sender, jobs) = channel::<Job>();
                thread::spawn(move || jobs.into_iter().for_each(|job| job()));
                sender
            })
            .collect();
        Self { workers }
    }

    /// `0..count`を分けて並べて計算し、結果を範囲の順に返す。
    pub fn split<T: Send + 'static>(
        &self,
        count: usize,
        work: impl Fn(Range<usize>) -> T + Send + Sync + 'static,
    ) -> Vec<(Range<usize>, T)> {
        let share = count.div_ceil(self.workers.len() + 1).max(1);
        let mut ranges = (0..count)
            .step_by(share)
            .map(|start| start..(start + share).min(count));
        let Some(own) = ranges.next() else {
            return Vec::new();
        };
        let work = Arc::new(work);
        let (sender, finished) = channel();
        for (range, worker) in ranges.zip(&self.workers) {
            let (work, sender) = (Arc::clone(&work), sender.clone());
            let job = Box::new(move || {
                let part = work(range.clone());
                let _ = sender.send((range, part));
            });
            worker.send(job).expect(STOPPED);
        }
        drop(sender);
        let mut parts = vec![(own.clone(), work(own))];
        parts.extend(finished);
        assert_eq!(
            parts.iter().map(|(range, _)| range.len()).sum::<usize>(),
            count,
            "{STOPPED}"
        );
        parts.sort_by_key(|(range, _)| range.start);
        parts
    }

    pub fn apply(&self, layer: &Arc<Linear>, x: Vec<f32>, activation: Activation) -> Vec<f32> {
        let count = x.len() / layer.inputs;
        let outputs = layer.outputs();
        let layer = Arc::clone(layer);
        let parts = self.split(outputs, move |range| columns(&layer, &x, range, activation));
        let mut result = Vec::with_capacity(count * outputs);
        for at in 0..count {
            for (range, part) in &parts {
                result.extend_from_slice(&part[at * range.len()..][..range.len()]);
            }
        }
        result
    }
}

const STOPPED: &str = "推論のスレッドが異常終了した";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn noise(seed: u32, count: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(2_654_435_761) | 1;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 8) as f32 / (1 << 23) as f32 - 1.0
            })
            .collect()
    }

    fn bits(values: &[f32]) -> Vec<u32> {
        values.iter().map(|value| value.to_bits()).collect()
    }

    #[test]
    fn multiplies_matrices() {
        let layer = Arc::new(Linear::new(
            2,
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
            vec![0.0, 0.5, -1.0],
        ));
        let x = vec![1.0, 1.0, 2.0, -1.0];
        for threads in [1, 2, 8] {
            let out = Pool::new(threads).apply(&layer, x.clone(), Activation::Identity);
            assert_eq!(out, [3.0, 7.5, 10.0, 0.0, 2.5, 3.0]);
        }
    }

    #[test]
    fn the_thread_count_and_the_cpu_do_not_change_any_bit() {
        for (inputs, outputs, count) in [(5, 3, 1), (64, 7, 6), (83, 33, 11)] {
            let layer = Arc::new(Linear::new(
                inputs,
                noise(1, inputs * outputs),
                noise(2, outputs),
            ));
            let x = noise(3, inputs * count);
            for activation in [Activation::Identity, Activation::Gelu] {
                let portable = portable_columns(&layer, &x, 0..outputs, activation);
                let widest = columns(&layer, &x, 0..outputs, activation);
                assert_eq!(bits(&widest), bits(&portable));
                let expected = Pool::new(1).apply(&layer, x.clone(), activation);
                for threads in [2, 3, 4, 9] {
                    let out = Pool::new(threads).apply(&layer, x.clone(), activation);
                    assert_eq!(bits(&out), bits(&expected), "{threads}");
                }
            }
        }
    }

    #[test]
    fn exp_and_ln_are_close_to_the_true_values() {
        for step in -2000..=2000 {
            let x = step as f32 * 0.04;
            let exact = f64::from(x).exp();
            let relative = (f64::from(exp(x)) - exact).abs() / exact;
            assert!(relative < 1e-5, "exp {x}: {relative}");
        }
        for step in 1..=4000 {
            let x = step as f32 * step as f32 * 0.001;
            let error = (f64::from(ln(x)) - f64::from(x).ln()).abs();
            assert!(error < 2e-6, "ln {x}: {error}");
        }
    }
}
