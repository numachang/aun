use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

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

fn first_kana(keys: &str) -> Option<Kana> {
    let n_starts_a_syllable = keys
        .strip_prefix("nn")
        .is_some_and(|after| after.starts_with(['a', 'i', 'u', 'e', 'o', 'y']));
    let mut found = kana_at(keys, 0).into_iter();
    if n_starts_a_syllable {
        found.find(|kana| kana.key_count == 1)
    } else {
        found.max_by_key(|kana| kana.key_count)
    }
}

pub(crate) fn read(mut keys: &str) -> Option<String> {
    let mut text = String::new();
    while !keys.is_empty() {
        let kana = first_kana(keys)?;
        text.push_str(kana.text);
        keys = &keys[kana.key_count..];
    }
    Some(text)
}

/// `keys`を`reading`と読むときの、かな1つごとの終わりの位置。そう読めなければ`None`。
pub(crate) fn kana_ends(keys: &str, reading: &str) -> Option<Vec<usize>> {
    let ends = both_ends(keys, reading)?;
    Some(ends.into_iter().map(|(end, _)| end).collect())
}

/// `keys`を`reading`と読むときに、最後の1文字を消した読みになる打鍵。
/// 先頭から何打鍵が元のままかも返す。そう読めなければ`None`。
pub(crate) fn without_last_char(keys: &str, reading: &str) -> Option<(String, usize)> {
    let mut ends = both_ends(keys, reading)?;
    let (_, read) = ends.pop()?;
    let start = |ends: &[(usize, usize)]| ends.last().copied().unwrap_or((0, 0));
    let (mut kept, before) = start(&ends);
    let mut left = reading[before..read].to_owned();
    left.pop();
    let mut spelled = if left.is_empty() {
        // 後ろの子音がなくなると、1打鍵の「っ」は読めなくなる。
        let mut count = 0;
        while let Some((end, read)) = ends.pop() {
            let (from, before) = start(&ends);
            if end - from > 1 || &reading[before..read] != "っ" {
                break;
            }
            kept = from;
            count += 1;
        }
        "xtu".repeat(count)
    } else {
        spell(&left, &keys[kept..])?
    };
    spelled.insert_str(0, &keys[..kept]);
    Some((spelled, kept))
}

/// `kana`の打ち方のうち、`typed`に最も近いもの。
fn spell(kana: &str, typed: &str) -> Option<String> {
    let shared = |keys: &String| {
        let pairs = keys.chars().zip(typed.chars());
        pairs.take_while(|(key, typed)| key == typed).count()
    };
    ROWS.iter()
        .flat_map(|(consonant, row)| row.iter().zip("aiueo".chars()).map(move |k| (consonant, k)))
        .filter(|(_, (text, _))| **text == kana)
        .map(|(consonant, (_, vowel))| format!("{consonant}{vowel}"))
        .max_by_key(|keys| (shared(keys), Reverse(keys.len())))
}

/// かな1つごとの、`keys`と`reading`での終わりの位置。
fn both_ends(keys: &str, reading: &str) -> Option<Vec<(usize, usize)>> {
    // 読み終えた長さごとに、最後のかなの始まりを覚える。
    let mut reached: BTreeMap<(usize, usize), (usize, usize)> = BTreeMap::new();
    let mut waiting = BTreeSet::from([(0, 0)]);
    while let Some((at, read)) = waiting.pop_first() {
        for kana in kana_at(keys, at) {
            let next = (at + kana.key_count, read + kana.text.len());
            if reading[read..].starts_with(kana.text) && !reached.contains_key(&next) {
                reached.insert(next, (at, read));
                waiting.insert(next);
            }
        }
    }
    let mut ends = Vec::new();
    let mut state = (keys.len(), reading.len());
    while state != (0, 0) {
        ends.push(state);
        state = *reached.get(&state)?;
    }
    ends.reverse();
    Some(ends)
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
    fn reads_keys_the_ordinary_way() {
        for (keys, text) in [
            ("konna", "こんな"),
            ("kinnen", "きんねん"),
            ("honn", "ほん"),
            ("hon", "ほん"),
            ("konnya", "こんにゃ"),
            ("kinen", "きねん"),
            ("matcha", "まっちゃ"),
            ("make", "まけ"),
            ("", ""),
        ] {
            assert_eq!(read(keys).as_deref(), Some(text), "{keys}");
        }
        for keys in ["PR", "merg", "git status"] {
            assert_eq!(read(keys), None, "{keys}");
        }
    }

    #[test]
    fn removes_the_last_character_of_a_reading() {
        for (keys, reading, left, kept) in [
            ("kore", "これ", "ko", 2),
            ("ka", "か", "", 0),
            ("korette", "これって", "korextu", 4),
            ("korextu", "これっ", "kore", 4),
            ("matcha", "まっちゃ", "matchi", 3),
            ("matchi", "まっち", "maxtu", 2),
            ("akkka", "あっっか", "axtuxtu", 1),
            ("konna", "こんな", "kon", 3),
            ("konn", "こん", "ko", 2),
            ("kinen", "きんえん", "kine", 4),
            ("kyo", "きょ", "ki", 0),
            ("sha", "しゃ", "shi", 0),
            ("sya", "しゃ", "si", 0),
            ("tya", "ちゃ", "ti", 0),
            ("ja", "じゃ", "ji", 0),
            ("thi", "てぃ", "te", 0),
            ("fa", "ふぁ", "fu", 0),
            ("we", "うぇ", "u", 0),
            ("posuta-", "ぽすたー", "posuta", 6),
        ] {
            let expected = Some((left.to_owned(), kept));
            assert_eq!(without_last_char(keys, reading), expected, "{keys}");
        }
        assert_eq!(without_last_char("PR", "ぴーあーる"), None);
        assert_eq!(without_last_char("", ""), None);
    }

    #[test]
    fn every_kana_of_two_characters_can_lose_the_last_one() {
        for (consonant, row) in ROWS {
            for (kana, vowel) in row.iter().zip("aiueo".chars()) {
                if kana.chars().count() == 2 {
                    let keys = format!("{consonant}{vowel}");
                    let (left, _) = without_last_char(&keys, kana).unwrap();
                    let first: String = kana.chars().take(1).collect();
                    assert_eq!(read(&left), Some(first), "{keys}");
                }
            }
        }
    }

    #[test]
    fn rejects_what_is_not_romaji() {
        assert!(readings("PR").is_empty());
        assert!(readings("merg").is_empty());
    }

    #[test]
    fn finds_where_each_kana_ends_in_a_given_reading() {
        assert_eq!(kana_ends("kinen", "きねん"), Some(vec![2, 4, 5]));
        assert_eq!(kana_ends("kinen", "きんえん"), Some(vec![2, 3, 4, 5]));
        assert_eq!(kana_ends("kinnen", "きんえん"), Some(vec![2, 4, 5, 6]));
        assert_eq!(kana_ends("matcha", "まっちゃ"), Some(vec![2, 3, 6]));
        assert_eq!(kana_ends("kinen", "きね"), None);
        assert_eq!(kana_ends("PR", "ぴーあーる"), None);
        let long = "n".repeat(300);
        assert_eq!(kana_ends(&long, &"ん".repeat(300)).unwrap().len(), 300);
        assert_eq!(kana_ends(&long, &"ん".repeat(301)), None);
    }
}
