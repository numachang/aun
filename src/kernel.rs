//! 推論の計算の部品。どのCPU、OS、スレッド数でも、結果はビット単位で同じになる。
//!
//! そのために、積和は16レーンに分けて決まった順で足し、FMAは使わず、OSごとに結果が違う
//! `exp`や`ln`の代わりに自前の式を使う。

use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread;

const LANES: usize = 16;
/// まとめて掛ける入力の行の数。
const ROWS: usize = 4;

#[inline(always)]
pub(crate) fn dot<const N: usize>(weights: &[f32], inputs: [&[f32]; N]) -> [f32; N] {
    let (weight_blocks, weight_tail) = weights.as_chunks::<LANES>();
    let blocks = inputs.map(|input| &input.as_chunks::<LANES>().0[..weight_blocks.len()]);
    let mut sums = [[0.0f32; LANES]; N];
    for (at, weight) in weight_blocks.iter().enumerate() {
        for n in 0..N {
            let input = &blocks[n][at];
            for lane in 0..LANES {
                sums[n][lane] += weight[lane] * input[lane];
            }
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

/// eのx乗。xは、結果が正規化数になる範囲に丸める。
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

/// 自然対数。xは正の正規化数。
pub(crate) fn ln(x: f32) -> f32 {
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

/// 全結合の層。
pub(crate) struct Linear {
    inputs: usize,
    /// 出力ごとに`inputs`個。
    weights: Vec<f32>,
    /// 出力ごとに1個。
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

    /// `first`番目からの出力を計算し、出力ごとに入力の行の順で`out`に書く。
    #[inline(always)]
    fn apply_rows(&self, x: &[f32], first: usize, activation: Activation, out: &mut [f32]) {
        let inputs: Vec<&[f32]> = x.chunks_exact(self.inputs).collect();
        let (groups, rest) = inputs.as_chunks::<ROWS>();
        for (j, out) in (first..).zip(out.chunks_exact_mut(inputs.len())) {
            let weights = &self.weights[j * self.inputs..][..self.inputs];
            let (grouped, single) = out.split_at_mut(groups.len() * ROWS);
            for (&group, out) in groups.iter().zip(grouped.as_chunks_mut::<ROWS>().0) {
                *out = dot(weights, group);
            }
            for (&input, out) in rest.iter().zip(single) {
                [*out] = dot(weights, [input]);
            }
            for value in out {
                *value += self.bias[j];
                if let Activation::Gelu = activation {
                    *value = gelu(*value);
                }
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn apply_rows_avx2(&self, x: &[f32], first: usize, activation: Activation, out: &mut [f32]) {
        self.apply_rows(x, first, activation, out);
    }

    fn rows(&self, x: &[f32], first: usize, count: usize, activation: Activation) -> Vec<f32> {
        let mut out = vec![0.0; count * (x.len() / self.inputs)];
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: このCPUにAVX2があることを、直前に確かめた。
            unsafe { self.apply_rows_avx2(x, first, activation, &mut out) };
            return out;
        }
        self.apply_rows(x, first, activation, &mut out);
        out
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// 行列の掛け算を、出力で分けて受け持つスレッド。
pub(crate) struct Pool {
    workers: Vec<Sender<Job>>,
}

impl Pool {
    /// `threads`は、呼び出し元のスレッドを含めた数。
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

    /// `x`は行ごとに`inputs`個の値。行ごとに出力の数だけの値を返す。
    pub fn apply(&self, layer: &Arc<Linear>, x: Vec<f32>, activation: Activation) -> Vec<f32> {
        let count = x.len() / layer.inputs;
        let outputs = layer.outputs();
        if count == 0 {
            return Vec::new();
        }
        let share = outputs.div_ceil(self.workers.len() + 1);
        let x = Arc::new(x);
        let (sender, finished) = channel();
        let mut waiting = 0;
        for (first, worker) in (share..outputs).step_by(share).zip(&self.workers) {
            let (layer, x, sender) = (Arc::clone(layer), Arc::clone(&x), sender.clone());
            let job = Box::new(move || {
                let rows = layer.rows(&x, first, share.min(outputs - first), activation);
                // 受け取る側は、すべての結果を待つので、なくなることはない。
                let _ = sender.send((first, rows));
            });
            worker.send(job).expect(STOPPED);
            waiting += 1;
        }
        drop(sender);
        let own = (0, layer.rows(&x, 0, share.min(outputs), activation));

        let mut result = vec![0.0; count * outputs];
        let others = (0..waiting).map(|_| finished.recv().expect(STOPPED));
        for (first, rows) in std::iter::once(own).chain(others) {
            for (j, column) in (first..).zip(rows.chunks_exact(count)) {
                for (i, &value) in column.iter().enumerate() {
                    result[i * outputs + j] = value;
                }
            }
        }
        result
    }
}

const STOPPED: &str = "推論のスレッドが異常終了した";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 毎回同じ、ばらばらな値。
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
                let mut portable = vec![0.0; outputs * count];
                layer.apply_rows(&x, 0, activation, &mut portable);
                // このCPUにAVX2があれば、AVX2を使う経路になる。
                let widest = layer.rows(&x, 0, outputs, activation);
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
