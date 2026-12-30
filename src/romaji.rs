const ROWS: &[(&str, [&str; 5])] = &[
    ("", ["あ", "い", "う", "え", "お"]),
    ("k", ["か", "き", "く", "け", "こ"]),
    ("g", ["が", "ぎ", "ぐ", "げ", "ご"]),
    ("s", ["さ", "し", "す", "せ", "そ"]),
    ("z", ["ざ", "じ", "ず", "ぜ", "ぞ"]),
    ("t", ["た", "ち", "つ", "て", "と"]),
    ("d", ["だ", "ぢ", "づ", "で", "ど"]),
    ("n", ["な", "に", "ぬ", "ね", "の"]),
    ("h", ["は", "ひ", "ふ", "へ", "ほ"]),
    ("b", ["ば", "び", "ぶ", "べ", "ぼ"]),
    ("p", ["ぱ", "ぴ", "ぷ", "ぺ", "ぽ"]),
    ("m", ["ま", "み", "む", "め", "も"]),
    ("y", ["や", "", "ゆ", "いぇ", "よ"]),
    ("r", ["ら", "り", "る", "れ", "ろ"]),
    ("w", ["わ", "うぃ", "", "うぇ", "を"]),
    ("v", ["ゔぁ", "ゔぃ", "ゔ", "ゔぇ", "ゔぉ"]),
    ("f", ["ふぁ", "ふぃ", "ふ", "ふぇ", "ふぉ"]),
    ("j", ["じゃ", "じ", "じゅ", "じぇ", "じょ"]),
    ("sh", ["しゃ", "し", "しゅ", "しぇ", "しょ"]),
    ("ch", ["ちゃ", "ち", "ちゅ", "ちぇ", "ちょ"]),
    ("ts", ["つぁ", "つぃ", "つ", "つぇ", "つぉ"]),
    ("th", ["てゃ", "てぃ", "てゅ", "てぇ", "てょ"]),
    ("dh", ["でゃ", "でぃ", "でゅ", "でぇ", "でょ"]),
    ("ky", ["きゃ", "", "きゅ", "", "きょ"]),
    ("gy", ["ぎゃ", "", "ぎゅ", "", "ぎょ"]),
    ("sy", ["しゃ", "", "しゅ", "しぇ", "しょ"]),
    ("zy", ["じゃ", "", "じゅ", "じぇ", "じょ"]),
    ("jy", ["じゃ", "", "じゅ", "じぇ", "じょ"]),
    ("ty", ["ちゃ", "", "ちゅ", "ちぇ", "ちょ"]),
    ("dy", ["ぢゃ", "", "ぢゅ", "ぢぇ", "ぢょ"]),
    ("ny", ["にゃ", "", "にゅ", "", "にょ"]),
    ("hy", ["ひゃ", "", "ひゅ", "", "ひょ"]),
    ("by", ["びゃ", "", "びゅ", "", "びょ"]),
    ("py", ["ぴゃ", "", "ぴゅ", "", "ぴょ"]),
    ("my", ["みゃ", "", "みゅ", "", "みょ"]),
    ("ry", ["りゃ", "", "りゅ", "", "りょ"]),
    ("x", ["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"]),
    ("l", ["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"]),
    ("xy", ["ゃ", "", "ゅ", "", "ょ"]),
    ("ly", ["ゃ", "", "ゅ", "", "ょ"]),
    ("xt", ["", "", "っ", "", ""]),
    ("lt", ["", "", "っ", "", ""]),
];

#[derive(Clone, Copy)]
pub(crate) struct Kana {
    pub text: &'static str,
    pub key_count: usize,
}

pub(crate) fn kana_at(keys: &str, at: usize) -> Vec<Kana> {
    let rest = &keys[at..];
    let mut found = Vec::new();
    let mut push = |text, key_count| found.push(Kana { text, key_count });
    if rest.starts_with('-') {
        push("ー", 1);
    }
    if rest.starts_with('n') {
        push("ん", 1);
    }
    if rest.starts_with("nn") {
        push("ん", 2);
    }
    if is_geminate(rest) {
        push("っ", 1);
    }
    for (consonant, kana) in ROWS {
        let Some(vowel) = rest
            .strip_prefix(consonant)
            .and_then(|after| after.chars().next())
            .and_then(|key| "aiueo".find(key))
        else {
            continue;
        };
        if !kana[vowel].is_empty() {
            push(kana[vowel], consonant.len() + 1);
        }
    }
    found
}

fn is_geminate(rest: &str) -> bool {
    let mut keys = rest.chars();
    let (Some(first), Some(second)) = (keys.next(), keys.next()) else {
        return false;
    };
    let doubled = first == second && first.is_ascii_lowercase() && !"aiueon".contains(first);
    doubled || rest.starts_with("tch")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readings(keys: &str) -> Vec<String> {
        if keys.is_empty() {
            return vec![String::new()];
        }
        let mut all: Vec<String> = kana_at(keys, 0)
            .into_iter()
            .flat_map(|Kana { text, key_count }| {
                readings(&keys[key_count..])
                    .into_iter()
                    .map(move |rest| format!("{text}{rest}"))
            })
            .collect();
        all.sort();
        all
    }

    #[test]
    fn reads_romaji() {
        assert_eq!(readings("kyou"), ["きょう"]);
        assert_eq!(readings("kekka"), ["けっか"]);
        assert_eq!(readings("matcha"), ["まっちゃ"]);
        assert_eq!(readings("posuta-"), ["ぽすたー"]);
        assert_eq!(readings("kaxtu"), ["かっ"]);
    }

    #[test]
    fn keeps_every_reading_of_n() {
        assert_eq!(readings("kinen"), ["きねん", "きんえん"]);
        assert_eq!(readings("konna"), ["こんあ", "こんな", "こんんあ"]);
        assert!(readings("kinnen").contains(&"きんえん".to_owned()));
        assert!(readings("kinnen").contains(&"きんねん".to_owned()));
        assert!(readings("hon").contains(&"ほん".to_owned()));
        assert!(readings("honn").contains(&"ほん".to_owned()));
    }

    #[test]
    fn rejects_what_is_not_romaji() {
        assert!(readings("PR").is_empty());
        assert!(readings("merg").is_empty());
    }
}
