use crate::rescore::katakana;

/// ファンクションキーで直す先の字の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// F6
    Hiragana,
    /// F7
    Katakana,
    /// F8
    HalfKatakana,
    /// F9
    WideLetters,
    /// F10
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

/// 同じキーを押すたびに替える、大文字と小文字の並び。打ったとおりのものから始める。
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

fn wide(c: char) -> char {
    match c {
        ' ' => '\u{3000}',
        '!'..='~' => char::from_u32(u32::from(c) + 0xfee0).unwrap_or(c),
        _ => c,
    }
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
