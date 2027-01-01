//! 推論の計算の部品。どのCPU、OS、スレッド数でも、結果はビット単位で同じになる。
//!
//! そのために、行列の積和は整数で行い、小数は16レーンに分けて決まった順で足す。FMAは使わず、
//! OSごとに結果が違う`exp`や`ln`の代わりに自前の式を使う。

use std::array::from_fn;

use rayon::prelude::*;

pub(crate) const LANES: usize = 16;
const PAIRS: usize = LANES / 2;
/// 一度に計算する行数。AVX2のレジスターに収まる数にする。
const ROWS: usize = 6;
/// 重みは大きくてキャッシュに残らないので、この数だけ先の[`Tile`]を読み込んでおく。
#[cfg(target_arch = "x86_64")]
const PREFETCHED_TILES: usize = 16;
/// スレッドに分ける仕事の大きさの下限。積和では、[`Tile`]と[`Inputs`]の組の数。
const MIN_TILES_PER_JOB: usize = 256;

#[repr(C, align(64))]
#[derive(Clone, Copy, Default)]
pub(crate) struct Lanes(pub [f32; LANES]);

impl Lanes {
    #[inline(always)]
    pub fn map2(self, other: Self, f: impl Fn(f32, f32) -> f32) -> Self {
        Self(from_fn(|lane| f(self.0[lane], other.0[lane])))
    }

    #[inline(always)]
    pub fn add(self, other: Self) -> Self {
        self.map2(other, |a, b| a + b)
    }

    #[inline(always)]
    fn reduce(self, f: impl Fn(f32, f32) -> f32) -> f32 {
        let half: [f32; 8] = from_fn(|at| f(self.0[at], self.0[at + 8]));
        let half: [f32; 4] = from_fn(|at| f(half[at], half[at + 4]));
        f(f(half[0], half[2]), f(half[1], half[3]))
    }

    #[inline(always)]
    pub fn sum(self) -> f32 {
        self.reduce(|a, b| a + b)
    }

    #[inline(always)]
    pub fn max(self) -> f32 {
        self.reduce(larger)
    }

    pub fn all(values: &[f32]) -> Vec<Self> {
        let padded = |lanes: &[f32]| from_fn(|lane| lanes.get(lane).copied().unwrap_or(0.0));
        values
            .chunks(LANES)
            .map(|lanes| Self(padded(lanes)))
            .collect()
    }
}

#[inline(always)]
pub(crate) fn larger(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// 幅を[`LANES`]列ずつの帯に分け、帯ごとに全部の行を並べた行列。
pub(crate) struct Matrix {
    pub rows: usize,
    pub lanes: Vec<Lanes>,
}

impl Matrix {
    pub fn zeros(rows: usize, width: usize) -> Self {
        let lanes = vec![Lanes::default(); rows * width.div_ceil(LANES)];
        Self { rows, lanes }
    }

    pub fn row(&self, row: usize) -> impl Iterator<Item = Lanes> {
        self.lanes.iter().skip(row).step_by(self.rows).copied()
    }

    pub fn set_row(&mut self, row: usize, lanes: impl Iterator<Item = Lanes>) {
        let places = self.lanes.iter_mut().skip(row).step_by(self.rows);
        places.zip(lanes).for_each(|(place, lanes)| *place = lanes);
    }

    pub fn add(&mut self, other: &Self) {
        for (a, b) in self.lanes.iter_mut().zip(&other.lanes) {
            *a = a.add(*b);
        }
    }
}

/// 関数`name`を、使えるCPUではAVX2の命令で動くように作る。結果は`portable`と変わらない。
macro_rules! vectorized {
    ($vis:vis fn $name:ident = $portable:ident($($arg:ident: $type:ty),* $(,)?)) => {
        $vis fn $name($($arg: $type),*) {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn with_avx2($($arg: $type),*) {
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
pub(crate) fn exp(x: f32) -> f32 {
    // ln 2を、丸め誤差の出ない大きい部分と、残りに分けて引く。
    const LN_2_HIGH: f32 = 0.693_359_4;
    const LN_2_LOW: f32 = -2.121_944_4e-4;
    let x = x.clamp(-87.0, 88.0);
    let k = (x * std::f32::consts::LOG2_E).round_ties_even();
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

/// 続いた[`LANES`]個の重み。`factor * 値 - offset`が、元の重みになる。
#[derive(Clone, Copy)]
pub(crate) struct Packed {
    pub factor: f32,
    pub offset: f32,
    pub values: [i8; LANES],
}

impl Packed {
    const ZERO: Self = Self {
        factor: 0.0,
        offset: 0.0,
        values: [0; LANES],
    };

    pub fn rounded(weights: &[f32; LANES]) -> Self {
        let factor = weights.iter().fold(0.0f32, |max, v| max.max(v.abs())) / 127.0;
        let round = |weight: f32| {
            if factor > 0.0 {
                (weight / factor).round() as i8
            } else {
                0
            }
        };
        Self {
            factor,
            offset: 0.0,
            values: weights.map(round),
        }
    }

    pub fn lanes(&self) -> Lanes {
        Lanes(
            self.values
                .map(|value| self.factor * f32::from(value) - self.offset),
        )
    }
}

/// 出力[`LANES`]個と入力[`LANES`]個の間の[`Packed`]。隣り合う入力2個の分を、出力の順に並べる。
#[repr(C, align(64))]
struct Tile {
    values: [[[i8; 2]; LANES]; PAIRS],
    factor: Lanes,
    offset: Lanes,
}

/// [`Tile`]に掛ける入力。行ごとに、絶対値の最大が[`i16::MAX`]になるように整数にする。
/// `scale`を掛けると、元の値に戻る。
#[repr(C, align(64))]
#[derive(Clone, PartialEq)]
struct Inputs {
    values: [[[i16; 2]; ROWS]; PAIRS],
    scale: [f32; ROWS],
    sum: [f32; ROWS],
}

impl Inputs {
    const ZERO: Self = Self {
        values: [[[0; 2]; ROWS]; PAIRS],
        scale: [0.0; ROWS],
        sum: [0.0; ROWS],
    };
}

vectorized!(fn quantize = portable_quantize(rows: &[Lanes], out: &mut [Inputs]));

#[inline(always)]
fn portable_quantize(rows: &[Lanes], out: &mut [Inputs]) {
    const MAX: f32 = i16::MAX as f32;
    for (rows, out) in rows.chunks(ROWS).zip(out) {
        for (n, Lanes(row)) in rows.iter().enumerate() {
            let max = Lanes(row.map(f32::abs)).max();
            let up = if max > 0.0 { MAX / max } else { 0.0 };
            let values = row.map(|value| (value * up).round_ties_even() as i32);
            for (pair, out) in values.as_chunks::<2>().0.iter().zip(&mut out.values) {
                out[n] = pair.map(|value| value as i16);
            }
            out.scale[n] = max / MAX;
            out.sum[n] = values.iter().sum::<i32>() as f32;
        }
    }
}

fn portable_multiply<const N: usize>(tile: &Tile, inputs: &Inputs, out: &mut [Lanes; N]) {
    for (n, out) in out.iter_mut().enumerate() {
        let mut sums = [0i32; LANES];
        for (values, inputs) in tile.values.iter().zip(&inputs.values) {
            let [a, b] = inputs[n].map(i32::from);
            for (sum, [v, w]) in sums.iter_mut().zip(values) {
                *sum += i32::from(*v) * a + i32::from(*w) * b;
            }
        }
        for (lane, out) in out.0.iter_mut().enumerate() {
            let value =
                tile.factor.0[lane] * sums[lane] as f32 - tile.offset.0[lane] * inputs.sum[n];
            *out += inputs.scale[n] * value;
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    use super::{Inputs, Lanes, Tile, from_fn};

    #[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
    pub fn multiply_avx512<const N: usize>(tile: &Tile, inputs: &Inputs, out: &mut [Lanes; N]) {
        let mut sums = [_mm512_setzero_si512(); N];
        for (values, inputs) in tile.values.iter().zip(&inputs.values) {
            // SAFETY: `values`は32バイトある。
            let values =
                _mm512_cvtepi8_epi16(unsafe { _mm256_loadu_si256(values.as_ptr().cast()) });
            for (sum, &pair) in sums.iter_mut().zip(inputs) {
                *sum = _mm512_dpwssd_epi32(*sum, values, _mm512_set1_epi32(joined(pair)));
            }
        }
        // SAFETY: `Lanes`は64バイトある。
        let load = |lanes: &Lanes| unsafe { _mm512_loadu_ps(lanes.0.as_ptr()) };
        let (factor, offset) = (load(&tile.factor), load(&tile.offset));
        for n in 0..N {
            let value = _mm512_sub_ps(
                _mm512_mul_ps(factor, _mm512_cvtepi32_ps(sums[n])),
                _mm512_mul_ps(offset, _mm512_set1_ps(inputs.sum[n])),
            );
            let share = _mm512_mul_ps(_mm512_set1_ps(inputs.scale[n]), value);
            let total = _mm512_add_ps(load(&out[n]), share);
            // SAFETY: `Lanes`は64バイトある。
            unsafe { _mm512_storeu_ps(out[n].0.as_mut_ptr(), total) };
        }
    }

    #[target_feature(enable = "avx2")]
    pub fn multiply_avx2<const N: usize>(tile: &Tile, inputs: &Inputs, out: &mut [Lanes; N]) {
        let mut sums = [[_mm256_setzero_si256(); N]; 2];
        for (values, inputs) in tile.values.iter().zip(&inputs.values) {
            let halves = values.as_chunks::<8>().0;
            // SAFETY: `halves`の1つは16バイトある。
            let load = |half: usize| unsafe { _mm_loadu_si128(halves[half].as_ptr().cast()) };
            let values: [_; 2] = [_mm256_cvtepi8_epi16(load(0)), _mm256_cvtepi8_epi16(load(1))];
            for (n, &pair) in inputs.iter().enumerate().take(N) {
                let pair = _mm256_set1_epi32(joined(pair));
                for (sums, values) in sums.iter_mut().zip(values) {
                    sums[n] = _mm256_add_epi32(sums[n], _mm256_madd_epi16(values, pair));
                }
            }
        }
        for (half, sums) in sums.iter().enumerate() {
            // SAFETY: `Lanes`は32バイトが2つ分ある。
            let load = |lanes: &Lanes| unsafe { _mm256_loadu_ps(lanes.0.as_ptr().add(8 * half)) };
            let (factor, offset) = (load(&tile.factor), load(&tile.offset));
            for n in 0..N {
                let value = _mm256_sub_ps(
                    _mm256_mul_ps(factor, _mm256_cvtepi32_ps(sums[n])),
                    _mm256_mul_ps(offset, _mm256_set1_ps(inputs.sum[n])),
                );
                let share = _mm256_mul_ps(_mm256_set1_ps(inputs.scale[n]), value);
                let total = _mm256_add_ps(load(&out[n]), share);
                // SAFETY: `Lanes`は32バイトが2つ分ある。
                unsafe { _mm256_storeu_ps(out[n].0.as_mut_ptr().add(8 * half), total) };
            }
        }
    }

    pub fn prefetch(tile: *const Tile) {
        let start = tile.cast::<i8>();
        for at in (0..size_of::<Tile>()).step_by(64) {
            // SAFETY: 先読みは、正しくないアドレスでも例外を起こさない。SSEは、どのx86_64のCPUにもある。
            unsafe { _mm_prefetch::<_MM_HINT_T0>(start.wrapping_add(at)) };
        }
    }

    fn joined([a, b]: [i16; 2]) -> i32 {
        let bytes: [[u8; 2]; 2] = [a.to_ne_bytes(), b.to_ne_bytes()];
        let bytes: [u8; 4] = from_fn(|at| bytes[at / 2][at % 2]);
        i32::from_ne_bytes(bytes)
    }
}

/// 帯1つ分の出力を、`out`に足す。`inputs`は、入力の帯ごとに全部の行を並べたもの。
macro_rules! band {
    ($name:ident, $multiply:path $(, $feature:literal)?) => {
        $(#[target_feature(enable = $feature)])?
        fn $name(tiles: &[Tile], inputs: &[Inputs], out: &mut [Lanes]) {
            let groups = out.len().div_ceil(ROWS);
            for (tile, inputs) in tiles.iter().zip(inputs.chunks_exact(groups)) {
                #[cfg(target_arch = "x86_64")]
                x86::prefetch((&raw const *tile).wrapping_add(PREFETCHED_TILES));
                let (full, rest) = out.as_chunks_mut::<ROWS>();
                for (out, inputs) in full.iter_mut().zip(inputs) {
                    $multiply(tile, inputs, out);
                }
                let inputs = &inputs[groups - 1];
                match rest.len() {
                    1 => $multiply(tile, inputs, rest.as_mut_array::<1>().unwrap()),
                    2 => $multiply(tile, inputs, rest.as_mut_array::<2>().unwrap()),
                    3 => $multiply(tile, inputs, rest.as_mut_array::<3>().unwrap()),
                    4 => $multiply(tile, inputs, rest.as_mut_array::<4>().unwrap()),
                    5 => $multiply(tile, inputs, rest.as_mut_array::<5>().unwrap()),
                    _ => {}
                }
            }
        }
    };
}

band!(portable_band, portable_multiply);
#[cfg(target_arch = "x86_64")]
band!(band_avx2, x86::multiply_avx2, "avx2");
#[cfg(target_arch = "x86_64")]
band!(
    band_avx512,
    x86::multiply_avx512,
    "avx512f,avx512bw,avx512vnni"
);

fn band(tiles: &[Tile], inputs: &[Inputs], out: &mut [Lanes]) {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::is_x86_feature_detected as has;
        if has!("avx512f") && has!("avx512bw") && has!("avx512vnni") {
            // SAFETY: このCPUに使う命令があることを、直前に確かめた。
            return unsafe { band_avx512(tiles, inputs, out) };
        }
        if has!("avx2") {
            // SAFETY: このCPUにAVX2があることを、直前に確かめた。
            return unsafe { band_avx2(tiles, inputs, out) };
        }
    }
    portable_band(tiles, inputs, out);
}

vectorized!(fn finish = portable_finish(out: &mut [Lanes], bias: Lanes, activation: Activation));

#[inline(always)]
fn portable_finish(out: &mut [Lanes], bias: Lanes, activation: Activation) {
    for out in out {
        *out = out.add(bias);
        if let Activation::Gelu = activation {
            out.0 = out.0.map(gelu);
        }
    }
}

pub(crate) struct Linear {
    /// 出力の帯ごとに、入力の帯の数だけ並ぶ。
    tiles: Vec<Tile>,
    bias: Vec<Lanes>,
}

impl Linear {
    /// `weights`は、出力ごとに、入力の幅の分だけ並ぶ。
    pub fn new(inputs: usize, weights: &[Packed], bias: &[f32]) -> Self {
        let width = inputs / LANES;
        let rows: Vec<_> = weights.chunks_exact(width).collect();
        let tile = |rows: &[&[Packed]], at: usize| {
            let parts: [Packed; LANES] =
                from_fn(|lane| rows.get(lane).map_or(Packed::ZERO, |row| row[at]));
            Tile {
                values: from_fn(|pair| parts.map(|part| part.values.as_chunks().0[pair])),
                factor: Lanes(parts.map(|part| part.factor)),
                offset: Lanes(parts.map(|part| part.offset)),
            }
        };
        let bands = rows.chunks(LANES);
        Self {
            tiles: bands
                .flat_map(|rows| (0..width).map(move |at| tile(rows, at)))
                .collect(),
            bias: Lanes::all(bias),
        }
    }

    pub fn apply(&self, x: &Matrix, activation: Activation) -> Matrix {
        let (rows, groups) = (x.rows, x.rows.div_ceil(ROWS));
        let width = x.lanes.len() / rows;
        let mut inputs = vec![Inputs::ZERO; width * groups];
        (inputs.par_chunks_mut(groups))
            .zip(x.lanes.par_chunks(rows))
            .with_min_len(MIN_TILES_PER_JOB.div_ceil(groups))
            .for_each(|(out, rows)| quantize(rows, out));
        let mut out = Matrix {
            rows,
            lanes: vec![Lanes::default(); rows * self.bias.len()],
        };
        (out.lanes.par_chunks_mut(rows))
            .zip(self.tiles.par_chunks(width))
            .zip(&self.bias)
            .with_min_len(MIN_TILES_PER_JOB.div_ceil(width * groups))
            .for_each(|((out, tiles), bias)| {
                band(tiles, &inputs, out);
                finish(out, *bias, activation);
            });
        out
    }
}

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

    fn bits(lanes: &[Lanes]) -> Vec<u32> {
        lanes
            .iter()
            .flat_map(|lanes| lanes.0)
            .map(f32::to_bits)
            .collect()
    }

    fn matrix(seed: u32, rows: usize, width: usize) -> Matrix {
        Matrix {
            rows,
            lanes: Lanes::all(&noise(seed, rows * width)),
        }
    }

    fn packed(values: &[f32]) -> Vec<Packed> {
        values.as_chunks().0.iter().map(Packed::rounded).collect()
    }

    #[test]
    fn multiplies_matrices() {
        let (inputs, outputs) = (48, 35);
        for rows in [1, 5, 6, 7, 20] {
            let weights = packed(&noise(1, inputs * outputs));
            let bias = noise(2, outputs);
            let x = matrix(3, rows, inputs);
            let out = Linear::new(inputs, &weights, &bias).apply(&x, Activation::Identity);
            for row in 0..rows {
                let x: Vec<f32> = x.row(row).flat_map(|lanes| lanes.0).collect();
                let out: Vec<f32> = out.row(row).flat_map(|lanes| lanes.0).collect();
                for output in 0..outputs {
                    let weights = &weights[output * inputs / LANES..][..inputs / LANES];
                    let weights = weights.iter().flat_map(|part| part.lanes().0);
                    let exact: f32 = weights.zip(&x).map(|(w, x)| w * x).sum();
                    assert!((out[output] - exact - bias[output]).abs() < 1e-3);
                }
            }
        }
    }

    #[test]
    fn the_cpu_does_not_change_any_bit() {
        let (inputs, rows) = (64, 11);
        let layer = Linear::new(inputs, &packed(&noise(1, inputs * 16)), &noise(2, 16));
        let x = matrix(3, rows, inputs);
        let groups = rows.div_ceil(ROWS);
        let mut quantized = [
            vec![Inputs::ZERO; 4 * groups],
            vec![Inputs::ZERO; 4 * groups],
        ];
        for at in 0..4 {
            let rows = &x.lanes[at * rows..][..rows];
            quantize(rows, &mut quantized[0][at * groups..][..groups]);
            portable_quantize(rows, &mut quantized[1][at * groups..][..groups]);
        }
        assert!(quantized[0] == quantized[1]);
        let run = |band: &dyn Fn(&mut [Lanes])| {
            let mut out = vec![Lanes::default(); rows];
            band(&mut out);
            finish(&mut out, layer.bias[0], Activation::Gelu);
            bits(&out)
        };
        let (tiles, inputs) = (&layer.tiles, &quantized[0]);
        let expected = run(&|out| portable_band(tiles, inputs, out));
        assert_eq!(run(&|out| band(tiles, inputs, out)), expected);
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: このCPUにAVX2があることを、直前に確かめた。
            assert_eq!(
                run(&|out| unsafe { band_avx2(tiles, inputs, out) }),
                expected
            );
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
