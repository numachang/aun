use std::ops::RangeInclusive;

use crate::rescore::katakana;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Hiragana,
    Katakana,
    HalfKatakana,
    WideLetters,
    Letters,
}

impl Form {
    pub(crate) fn is_letters(self) -> bool {
        matches!(self, Self::WideLetters | Self::Letters)
    }

    /// `text`は、かなへの直しではひらがな、英字への直しでは打鍵。
    pub(crate) fn write(self, text: &str) -> String {
        match self {
            Self::Hiragana | Self::Letters => text.to_owned(),
            Self::Katakana => text.chars().map(katakana).collect(),
            Self::HalfKatakana => text.chars().map(katakana).map(half_katakana).collect(),
            Self::WideLetters => text.chars().map(wide).collect(),
        }
    }
}

pub(crate) fn cases(keys: &str) -> Vec<String> {
    let lower = keys.to_ascii_lowercase();
    let mut capital = lower.clone();
    if let Some(first) = capital.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let mut cases = vec![keys.to_owned()];
    for case in [lower, keys.to_ascii_uppercase(), capital] {
        if !cases.contains(&case) {
            cases.push(case);
        }
    }
    cases
}

pub(crate) fn wide(c: char) -> char {
    match c {
        ' ' => '\u{3000}',
        '!'..='~' => char::from_u32(u32::from(c) + 0xfee0).unwrap_or(c),
        _ => c,
    }
}

/// 数字だけの打鍵の、ほかの書き方。よく使う順に並べる。数字だけでなければ空。
pub(crate) fn numerals(keys: &str) -> Vec<String> {
    if keys.is_empty() || !keys.bytes().all(|key| key.is_ascii_digit()) {
        return Vec::new();
    }
    let wide_digits = Form::WideLetters.write(keys);
    let number = match keys.parse::<u32>() {
        Ok(number) if keys == "0" || !keys.starts_with('0') => number,
        _ => return vec![wide_digits],
    };
    // 番号の範囲と、その最初の番号の字。
    let one_character = |ranges: &[(RangeInclusive<u32>, char)]| {
        let (numbers, first) = ranges.iter().find(|(all, _)| all.contains(&number))?;
        char::from_u32(u32::from(*first) + number - numbers.start()).map(String::from)
    };
    let circled = [
        (0..=0, '⓪'),
        (1..=20, '①'),
        (21..=35, '㉑'),
        (36..=50, '㊱'),
    ];
    [
        one_character(&circled),
        Some(wide_digits),
        kanji_number(keys),
        one_character(&[(1..=12, 'Ⅰ')]),
        one_character(&[(1..=12, 'ⅰ')]),
        one_character(&[(1..=20, '⑴')]),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// 4桁までの漢数字。
fn kanji_number(digits: &str) -> Option<String> {
    const UNITS: [&str; 4] = ["", "十", "百", "千"];
    if digits == "0" {
        return Some("〇".to_owned());
    }
    let mut kanji = String::new();
    for (at, digit) in digits.bytes().enumerate() {
        let digit = digit - b'0';
        let unit = UNITS.get(digits.len() - 1 - at)?;
        if digit > 1 || (digit == 1 && unit.is_empty()) {
            kanji.extend("〇一二三四五六七八九".chars().nth(digit.into()));
        }
        if digit > 0 {
            kanji.push_str(unit);
        }
    }
    Some(kanji)
}

/// 濁点と半濁点は、別の1文字になる。
fn half_katakana(c: char) -> String {
    const PLAIN: [&str; 2] = [
        "ァアィイゥウェエォオカキクケコサシスセソタチッツテトナニヌネノハヒフヘホマミムメモャヤュユョヨラリルレロワヲンーヮヰヱヵヶ",
        "ｧｱｨｲｩｳｪｴｫｵｶｷｸｹｺｻｼｽｾｿﾀﾁｯﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓｬﾔｭﾕｮﾖﾗﾘﾙﾚﾛﾜｦﾝｰﾜｲｴｶｹ",
    ];
    const VOICED: [&str; 2] = [
        "ガギグゲゴザジズゼゾダヂヅデドバビブベボヴ",
        "ｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾊﾋﾌﾍﾎｳ",
    ];
    const HALF_VOICED: [&str; 2] = ["パピプペポ", "ﾊﾋﾌﾍﾎ"];
    for ([full, half], mark) in [(PLAIN, ""), (VOICED, "ﾞ"), (HALF_VOICED, "ﾟ")] {
        if let Some((_, half)) = full.chars().zip(half.chars()).find(|&(full, _)| full == c) {
            return format!("{half}{mark}");
        }
    }
    c.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_writes_its_own_characters() {
        let kana = "がっこうのぱーてぃーゔ";
        assert_eq!(Form::Hiragana.write(kana), kana);
        assert_eq!(Form::Katakana.write(kana), "ガッコウノパーティーヴ");
        assert_eq!(Form::HalfKatakana.write(kana), "ｶﾞｯｺｳﾉﾊﾟｰﾃｨｰｳﾞ");
        assert_eq!(Form::Letters.write("a B.1~"), "a B.1~");
        assert_eq!(Form::WideLetters.write("a B.1~"), "ａ　Ｂ．１～");
    }

    #[test]
    fn every_hiragana_has_a_half_width_form() {
        for c in 'ぁ'..='ゖ' {
            let half = Form::HalfKatakana.write(&c.to_string());
            assert!(half.chars().all(|c| ('ｦ'..='ﾟ').contains(&c)), "{c} {half}");
        }
    }

    #[test]
    fn numerals_offer_only_the_characters_that_exist() {
        for (keys, expected) in [
            ("0", &["⓪", "０", "〇"][..]),
            ("1", &["①", "１", "一", "Ⅰ", "ⅰ", "⑴"]),
            ("20", &["⑳", "２０", "二十", "⒇"]),
            ("21", &["㉑", "２１", "二十一"]),
            ("35", &["㉟", "３５", "三十五"]),
            ("36", &["㊱", "３６", "三十六"]),
            ("50", &["㊿", "５０", "五十"]),
            ("51", &["５１", "五十一"]),
            ("1110", &["１１１０", "千百十"]),
            ("2026", &["２０２６", "二千二十六"]),
            ("10000", &["１００００"]),
            ("01", &["０１"]),
            ("99999999999", &["９９９９９９９９９９９"]),
            ("1a", &[]),
            ("", &[]),
        ] {
            assert_eq!(numerals(keys), expected, "{keys}");
        }
    }

    #[test]
    fn cases_start_as_typed_and_do_not_repeat() {
        for (keys, expected) in [
            ("ime", &["ime", "IME", "Ime"][..]),
            ("IME", &["IME", "ime", "Ime"]),
            ("gitHub", &["gitHub", "github", "GITHUB", "Github"]),
            ("a", &["a", "A"]),
            ("12", &["12"]),
        ] {
            assert_eq!(cases(keys), expected);
        }
    }
}
