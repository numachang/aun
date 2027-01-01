use std::collections::HashMap;

use crate::kernel::{LANES, Packed};

const MAGIC: &[u8] = b"GGUF";
const DEFAULT_ALIGNMENT: u64 = 32;
const MAX_DIMENSIONS: u32 = 4;

const U32: u32 = 4;
const F32: u32 = 6;
const STRING: u32 = 8;
const ARRAY: u32 = 9;

const TENSOR_F32: u32 = 0;
const TENSOR_Q5_K: u32 = 13;
const TENSOR_Q6_K: u32 = 14;

/// Q5_KとQ6_Kは、この数の値ずつまとめて圧縮する。
const QUANTIZED_BLOCK: usize = 256;
const Q5_K_BYTES: usize = 176;
const Q6_K_BYTES: usize = 210;

pub(crate) struct Gguf<'a> {
    values: HashMap<&'a str, Value<'a>>,
    tensors: HashMap<&'a str, Info>,
    data: &'a [u8],
    unclaimed: usize,
}

enum Value<'a> {
    Uint(u32),
    Float(f32),
    Strings(Vec<&'a [u8]>),
    Other,
}

struct Info {
    shape: Vec<u64>,
    kind: u32,
    offset: u64,
}

impl<'a> Gguf<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let mut reader = Reader { bytes, at: 0 };
        if reader.take(MAGIC.len())? != MAGIC {
            return Err("GGUFのファイルではない".to_owned());
        }
        let version = reader.u32()?;
        if !(2..=3).contains(&version) {
            return Err(format!("対応していないGGUFの版: {version}"));
        }
        let tensor_count = reader.u64()?;
        let value_count = reader.u64()?;

        let mut values = HashMap::new();
        for _ in 0..value_count {
            let key = reader.str()?;
            let kind = reader.u32()?;
            values.insert(key, reader.value(kind)?);
        }
        let mut tensors = HashMap::new();
        for _ in 0..tensor_count {
            let name = reader.str()?;
            let dimensions = reader.u32()?;
            if dimensions > MAX_DIMENSIONS {
                return Err(format!("{name}の次元が多すぎる"));
            }
            let shape = (0..dimensions)
                .map(|_| reader.u64())
                .collect::<Result<_, _>>()?;
            let kind = reader.u32()?;
            let offset = reader.u64()?;
            let info = Info {
                shape,
                kind,
                offset,
            };
            tensors.insert(name, info);
        }

        let alignment = match values.get("general.alignment") {
            None => DEFAULT_ALIGNMENT,
            Some(&Value::Uint(alignment)) if alignment > 0 => alignment.into(),
            Some(_) => return Err("general.alignmentが正しくない".to_owned()),
        };
        let data = usize::try_from((reader.at as u64).next_multiple_of(alignment))
            .ok()
            .and_then(|start| bytes.get(start..))
            .ok_or_else(truncated)?;
        Ok(Self {
            values,
            tensors,
            data,
            unclaimed: data.len(),
        })
    }

    pub fn uint(&self, key: &str) -> Result<usize, String> {
        match self.values.get(key) {
            Some(&Value::Uint(value)) => Ok(value as usize),
            _ => Err(format!("{key}がない")),
        }
    }

    pub fn float(&self, key: &str) -> Result<f32, String> {
        match self.values.get(key) {
            Some(&Value::Float(value)) => Ok(value),
            _ => Err(format!("{key}がない")),
        }
    }

    pub fn strings(&self, key: &str) -> Result<&[&'a [u8]], String> {
        match self.values.get(key) {
            Some(Value::Strings(strings)) => Ok(strings),
            _ => Err(format!("{key}がない")),
        }
    }

    /// `shape`はGGUFの順で、先頭が1行の長さ。
    pub fn take(&mut self, name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        match self.claim(name, shape)? {
            (TENSOR_F32, encoded) => finite(name, floats(encoded), |&value| value),
            (kind, _) => Err(format!("テンソル{name}の型{kind}には対応していない")),
        }
    }

    /// 重みを、圧縮されたまま取り出す。f32のものは8ビットに丸める。
    pub fn take_packed(&mut self, name: &str, shape: &[usize]) -> Result<Vec<Packed>, String> {
        let (kind, encoded) = self.claim(name, shape)?;
        let packed: Vec<Packed> = match kind {
            TENSOR_Q5_K => encoded.as_chunks().0.iter().flat_map(unpack_q5_k).collect(),
            TENSOR_Q6_K => encoded.as_chunks().0.iter().flat_map(unpack_q6_k).collect(),
            _ if shape[0].is_multiple_of(LANES) => finite(name, floats(encoded), |&value| value)?
                .as_chunks()
                .0
                .iter()
                .map(Packed::rounded)
                .collect(),
            _ => return Err(format!("テンソル{name}の行の長さが{LANES}の倍数ではない")),
        };
        // 整数の値は±128までなので、これが有限なら、どの重みも有限になる。
        finite(name, packed, |part| {
            part.factor.abs() * 128.0 + part.offset.abs()
        })
    }

    fn claim(&mut self, name: &str, shape: &[usize]) -> Result<(u32, &'a [u8]), String> {
        let info = self
            .tensors
            .remove(name)
            .ok_or_else(|| format!("テンソル{name}がない"))?;
        if !info
            .shape
            .iter()
            .copied()
            .eq(shape.iter().map(|&n| n as u64))
        {
            return Err(format!("テンソル{name}の形が合わない: {:?}", info.shape));
        }
        let count = shape
            .iter()
            .try_fold(1usize, |count, &n| count.checked_mul(n))
            .ok_or_else(truncated)?;
        let row = shape.first().copied().unwrap_or(1);
        let (block, block_bytes) = match info.kind {
            TENSOR_F32 => (1, 4),
            TENSOR_Q5_K => (QUANTIZED_BLOCK, Q5_K_BYTES),
            TENSOR_Q6_K => (QUANTIZED_BLOCK, Q6_K_BYTES),
            kind => return Err(format!("テンソル{name}の型{kind}には対応していない")),
        };
        if !row.is_multiple_of(block) {
            return Err(format!("テンソル{name}の行の長さが{block}の倍数ではない"));
        }
        let length = (count / block)
            .checked_mul(block_bytes)
            .ok_or_else(truncated)?;
        let encoded = usize::try_from(info.offset)
            .ok()
            .and_then(|start| self.data.get(start..))
            .and_then(|rest| rest.get(..length))
            .ok_or_else(truncated)?;
        self.unclaimed = self.unclaimed.checked_sub(length).ok_or_else(truncated)?;

        Ok((info.kind, encoded))
    }
}

fn floats(encoded: &[u8]) -> Vec<f32> {
    encoded
        .as_chunks()
        .0
        .iter()
        .map(|&bytes| f32::from_le_bytes(bytes))
        .collect()
}

fn finite<T>(name: &str, values: Vec<T>, size: impl Fn(&T) -> f32) -> Result<Vec<T>, String> {
    if values.iter().all(|value| size(value).is_finite()) {
        Ok(values)
    } else {
        Err(format!("テンソル{name}に数値でない値がある"))
    }
}

/// llama.cppの`block_q5_K`。順に、全体の倍率と下限（f16）、32個ずつの8組の倍率と下限
/// （6ビットずつ12バイト）、値の5ビット目（32バイト）、値の下位4ビット（128バイト）。
fn unpack_q5_k(block: &[u8; Q5_K_BYTES]) -> [Packed; 16] {
    let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
    let minimum = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
    let (packed, high, low) = (&block[4..16], &block[16..48], &block[48..]);
    std::array::from_fn(|sixteen| {
        let group = sixteen / 2;
        let (group_scale, group_minimum) = if group < 4 {
            (packed[group] & 63, packed[group + 4] & 63)
        } else {
            (
                (packed[group + 4] & 15) | (packed[group - 4] >> 6 << 4),
                (packed[group + 4] >> 4) | (packed[group] >> 6 << 4),
            )
        };
        Packed {
            factor: scale * f32::from(group_scale),
            offset: minimum * f32::from(group_minimum),
            values: std::array::from_fn(|i| {
                let i = sixteen % 2 * 16 + i;
                // 2組で1バイトを分け合う。
                let low = (low[group / 2 * 32 + i] >> (group % 2 * 4)) & 15;
                (low | ((high[i] >> group & 1) << 4)) as i8
            }),
        }
    })
}

/// llama.cppの`block_q6_K`。順に、値の下位4ビット（128バイト）、値の上位2ビット
/// （64バイト）、16個ずつの16組の倍率（i8）、全体の倍率（f16）。
fn unpack_q6_k(block: &[u8; Q6_K_BYTES]) -> [Packed; 16] {
    let scale = f16_to_f32(u16::from_le_bytes([block[208], block[209]]));
    std::array::from_fn(|sixteen| {
        let group = sixteen / 2;
        let (half_block, quarter) = (group / 4, group % 4);
        Packed {
            factor: scale * f32::from(block[192 + sixteen] as i8),
            offset: 0.0,
            values: std::array::from_fn(|i| {
                let i = sixteen % 2 * 16 + i;
                let low = block[half_block * 64 + quarter % 2 * 32 + i] >> (quarter / 2 * 4) & 15;
                let high = block[128 + half_block * 32 + i] >> (quarter * 2) & 3;
                (low | (high << 4)) as i8 - 32
            }),
        }
    })
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from(bits >> 10 & 31);
    let mantissa = u32::from(bits & 1023);
    match exponent {
        0 => f32::from_bits(sign | 1.0f32.to_bits()) * (mantissa as f32 / (1 << 24) as f32),
        31 => f32::from_bits(sign | 0x7f80_0000 | mantissa << 13),
        _ => f32::from_bits(sign | (exponent + 112) << 23 | mantissa << 13),
    }
}

fn truncated() -> String {
    "GGUFのファイルが途中で切れているか、壊れている".to_owned()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let taken = self.bytes[self.at..].get(..length).ok_or_else(truncated)?;
        self.at += length;
        Ok(taken)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?.try_into().map_err(|_| truncated())?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let bytes = self.take(8)?.try_into().map_err(|_| truncated())?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn length(&mut self) -> Result<usize, String> {
        usize::try_from(self.u64()?).map_err(|_| truncated())
    }

    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let length = self.length()?;
        self.take(length)
    }

    fn str(&mut self) -> Result<&'a str, String> {
        std::str::from_utf8(self.bytes()?).map_err(|_| truncated())
    }

    fn value(&mut self, kind: u32) -> Result<Value<'a>, String> {
        Ok(match kind {
            U32 => Value::Uint(self.u32()?),
            F32 => Value::Float(f32::from_bits(self.u32()?)),
            STRING => {
                self.bytes()?;
                Value::Other
            }
            ARRAY => {
                let kind = self.u32()?;
                let count = self.length()?;
                if kind == STRING {
                    let mut strings = Vec::new();
                    for _ in 0..count {
                        strings.push(self.bytes()?);
                    }
                    Value::Strings(strings)
                } else {
                    let length = count
                        .checked_mul(value_bytes(kind)?)
                        .ok_or_else(truncated)?;
                    self.take(length)?;
                    Value::Other
                }
            }
            kind => {
                self.take(value_bytes(kind)?)?;
                Value::Other
            }
        })
    }
}

fn value_bytes(kind: u32) -> Result<usize, String> {
    match kind {
        0 | 1 | 7 => Ok(1),
        2 | 3 => Ok(2),
        U32 | 5 | F32 => Ok(4),
        10..=12 => Ok(8),
        kind => Err(format!("GGUFの値の型{kind}には対応していない")),
    }
}

#[cfg(test)]
pub(crate) mod build {
    use super::*;

    #[derive(Default)]
    pub struct Builder {
        values: Vec<u8>,
        value_count: u64,
        infos: Vec<u8>,
        tensor_count: u64,
        data: Vec<u8>,
    }

    fn string(out: &mut Vec<u8>, text: &[u8]) {
        out.extend((text.len() as u64).to_le_bytes());
        out.extend(text);
    }

    impl Builder {
        fn key(&mut self, key: &str, kind: u32) {
            string(&mut self.values, key.as_bytes());
            self.values.extend(kind.to_le_bytes());
            self.value_count += 1;
        }

        pub fn uint(mut self, key: &str, value: u32) -> Self {
            self.key(key, U32);
            self.values.extend(value.to_le_bytes());
            self
        }

        pub fn float(mut self, key: &str, value: f32) -> Self {
            self.key(key, F32);
            self.values.extend(value.to_le_bytes());
            self
        }

        pub fn strings(mut self, key: &str, strings: &[&[u8]]) -> Self {
            self.key(key, ARRAY);
            self.values.extend(STRING.to_le_bytes());
            self.values.extend((strings.len() as u64).to_le_bytes());
            for text in strings {
                string(&mut self.values, text);
            }
            self
        }

        pub fn encoded(mut self, name: &str, shape: &[usize], kind: u32, data: &[u8]) -> Self {
            string(&mut self.infos, name.as_bytes());
            self.infos.extend((shape.len() as u32).to_le_bytes());
            for &n in shape {
                self.infos.extend((n as u64).to_le_bytes());
            }
            self.infos.extend(kind.to_le_bytes());
            self.infos.extend((self.data.len() as u64).to_le_bytes());
            self.data.extend(data);
            self.data.resize(self.data.len().next_multiple_of(32), 0);
            self.tensor_count += 1;
            self
        }

        pub fn tensor(self, name: &str, shape: &[usize], values: &[f32]) -> Self {
            assert_eq!(shape.iter().product::<usize>(), values.len());
            let data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            self.encoded(name, shape, TENSOR_F32, &data)
        }

        pub fn bytes(&self) -> Vec<u8> {
            let mut out = MAGIC.to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(self.tensor_count.to_le_bytes());
            out.extend(self.value_count.to_le_bytes());
            out.extend(&self.values);
            out.extend(&self.infos);
            out.resize(out.len().next_multiple_of(32), 0);
            out.extend(&self.data);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::build::Builder;
    use super::*;

    fn take(bytes: &[u8], name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        Gguf::parse(bytes)?.take(name, shape)
    }

    fn sample() -> Vec<u8> {
        Builder::default()
            .uint("count", 3)
            .float("epsilon", 0.5)
            .strings("tokens", &[b"a", b"bc"])
            .tensor("w", &[3, 2], &[1.0, -2.0, 3.0, 4.0, 5.0, 6.5])
            .bytes()
    }

    #[test]
    fn reads_values_and_tensors() {
        let bytes = sample();
        let mut gguf = Gguf::parse(&bytes).unwrap();
        assert_eq!(gguf.uint("count"), Ok(3));
        assert_eq!(gguf.float("epsilon"), Ok(0.5));
        assert_eq!(gguf.strings("tokens").unwrap(), [&b"a"[..], b"bc"]);
        assert!(gguf.uint("epsilon").is_err());
        assert_eq!(
            gguf.take("w", &[3, 2]).unwrap(),
            [1.0, -2.0, 3.0, 4.0, 5.0, 6.5]
        );
        assert!(gguf.take("w", &[3, 2]).is_err());
    }

    #[test]
    fn rejects_truncated_files() {
        let bytes = sample();
        let end = bytes.len() - 8;
        for length in 0..end {
            assert!(take(&bytes[..length], "w", &[3, 2]).is_err(), "{length}");
        }
    }

    #[test]
    fn never_panics_on_broken_bytes() {
        let bytes = sample();
        for at in 0..bytes.len() {
            for byte in [0x00, 0x01, 0x7f, 0xff] {
                let mut broken = bytes.clone();
                broken[at] = byte;
                let _ = take(&broken, "w", &[3, 2]);
            }
        }
    }

    #[test]
    fn rejects_what_does_not_match() {
        let bytes = sample();
        assert!(take(&bytes, "w", &[2, 3]).is_err());
        assert!(take(&bytes, "x", &[3, 2]).is_err());
        let huge = Builder::default()
            .encoded("w", &[usize::MAX, usize::MAX], TENSOR_F32, &[])
            .bytes();
        assert!(take(&huge, "w", &[usize::MAX, usize::MAX]).is_err());
        let long = Builder::default()
            .encoded("w", &[usize::MAX / 8], TENSOR_F32, &[0; 4])
            .bytes();
        assert!(take(&long, "w", &[usize::MAX / 8]).is_err());
        let infinite = Builder::default()
            .tensor("w", &[1], &[f32::INFINITY])
            .bytes();
        assert!(take(&infinite, "w", &[1]).is_err());
        let mut weights = [1.0; LANES];
        weights[3] = f32::NAN;
        let bytes = Builder::default().tensor("w", &[LANES], &weights).bytes();
        let packed = Gguf::parse(&bytes).unwrap().take_packed("w", &[LANES]);
        assert!(packed.is_err());
    }

    #[test]
    fn tensors_cannot_share_data() {
        let mut bytes = Builder::default()
            .tensor("a", &[8], &[1.0; 8])
            .tensor("b", &[8], &[2.0; 8])
            .bytes();
        let offset = bytes
            .windows(8)
            .rposition(|window| window == 32u64.to_le_bytes())
            .unwrap();
        bytes[offset..offset + 8].fill(0);
        bytes.truncate(bytes.len() - 32);
        let mut gguf = Gguf::parse(&bytes).unwrap();
        assert!(gguf.take("a", &[8]).is_ok());
        assert!(gguf.take("b", &[8]).is_err());
    }

    const ONE: [u8; 2] = 0x3c00u16.to_le_bytes();
    const HALF: [u8; 2] = 0x3800u16.to_le_bytes();

    fn decode(kind: u32, block: &[u8]) -> Vec<f32> {
        let bytes = Builder::default().encoded("w", &[256], kind, block).bytes();
        let weights = Gguf::parse(&bytes).unwrap().take_packed("w", &[256]);
        weights
            .unwrap()
            .iter()
            .flat_map(|part| part.lanes().0)
            .collect()
    }

    #[test]
    fn decodes_q5_k() {
        let scales: Vec<u8> = (0..8).map(|g| 8 * g + 1).collect();
        let minimums: Vec<u8> = (0..8).map(|g| 7 * g + 2).collect();
        let mut block = [0; Q5_K_BYTES];
        block[..2].copy_from_slice(&ONE);
        block[2..4].copy_from_slice(&HALF);
        for g in 0..4 {
            block[4 + g] = scales[g] | (scales[g + 4] >> 4 << 6);
            block[8 + g] = minimums[g] | (minimums[g + 4] >> 4 << 6);
            block[12 + g] = (scales[g + 4] & 15) | ((minimums[g + 4] & 15) << 4);
        }
        let value = |g: usize, i: usize| ((g * 32 + i) * 7 % 32) as u8;
        for g in 0..8 {
            for i in 0..32 {
                block[16 + i] |= (value(g, i) >> 4) << g;
                block[48 + g / 2 * 32 + i] |= (value(g, i) & 15) << (g % 2 * 4);
            }
        }
        let expected: Vec<f32> = (0..256)
            .map(|at| {
                let (g, i) = (at / 32, at % 32);
                f32::from(scales[g]) * f32::from(value(g, i)) - 0.5 * f32::from(minimums[g])
            })
            .collect();
        assert_eq!(decode(TENSOR_Q5_K, &block), expected);
    }

    #[test]
    fn decodes_q6_k() {
        let scale = |group: usize| group as i8 * 3 - 20;
        let value = |at: usize| (at * 11 % 64) as u8;
        let mut block = [0; Q6_K_BYTES];
        for at in 0..256 {
            let (half_block, quarter, i) = (at / 128, at / 32 % 4, at % 32);
            block[half_block * 64 + quarter % 2 * 32 + i] |= (value(at) & 15) << (quarter / 2 * 4);
            block[128 + half_block * 32 + i] |= (value(at) >> 4) << (quarter * 2);
        }
        for group in 0..16 {
            block[192 + group] = scale(group) as u8;
        }
        block[208..].copy_from_slice(&HALF);
        let expected: Vec<f32> = (0..256)
            .map(|at| 0.5 * f32::from(scale(at / 16)) * (i32::from(value(at)) - 32) as f32)
            .collect();
        assert_eq!(decode(TENSOR_Q6_K, &block), expected);
    }

    #[test]
    fn reads_half_precision_numbers() {
        for (bits, value) in [
            (0x0000, 0.0),
            (0x3c00, 1.0),
            (0xc000, -2.0),
            (0x3555, 0.33325195),
            (0x0001, 1.0 / 16_777_216.0),
            (0x8200, -1.0 / 32768.0),
        ] {
            assert_eq!(f16_to_f32(bits), value, "{bits:#06x}");
        }
    }
}
