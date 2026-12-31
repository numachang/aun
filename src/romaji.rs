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

/// `keys`を`reading`と読むときの、最後のかなを消した打鍵と読み。「きょ」は1つのかなとして消す。
/// そう読めなければ`None`。
pub(crate) fn without_last_kana<'a>(keys: &str, reading: &'a str) -> Option<(String, &'a str)> {
    let mut ends = both_ends(keys, reading)?;
    ends.pop()?;
    let (end, read) = ends.last().copied().unwrap_or((0, 0));
    let reading = &reading[..read];
    Some((keep_last_tsu(&keys[..end], reading), reading))
}

/// 後ろの子音が消えると、末尾の「っ」は1打鍵では読めなくなる。読める打鍵に替える。
pub(crate) fn keep_last_tsu(keys: &str, reading: &str) -> String {
    let count = reading
        .chars()
        .rev()
        .take_while(|&kana| kana == 'っ')
        .count();
    (0..=count.min(keys.len()))
        .map(|count| keys[..keys.len() - count].to_owned() + &"xtu".repeat(count))
        .find(|keys| kana_ends(keys, reading).is_some())
        .unwrap_or_else(|| keys.to_owned())
}

/// `keys`を`reading`と読むときの、かな1つごとの終わりの位置。そう読めなければ`None`。
pub(crate) fn kana_ends(keys: &str, reading: &str) -> Option<Vec<usize>> {
    let ends = both_ends(keys, reading)?;
    Some(ends.into_iter().map(|(end, _)| end).collect())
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
    fn removes_the_last_kana() {
        for (keys, reading, left_keys, left) in [
            ("kore", "これ", "ko", "こ"),
            ("ka", "か", "", ""),
            ("eikyou", "えいきょう", "eikyo", "えいきょ"),
            ("eikyo", "えいきょ", "ei", "えい"),
            ("korette", "これって", "korextu", "これっ"),
            ("korextu", "これっ", "kore", "これ"),
            ("matcha", "まっちゃ", "maxtu", "まっ"),
            ("akkka", "あっっか", "axtuxtu", "あっっ"),
            ("konna", "こんな", "kon", "こん"),
            ("konn", "こん", "ko", "こ"),
            ("kinen", "きんえん", "kine", "きんえ"),
            ("posuta-", "ぽすたー", "posuta", "ぽすた"),
        ] {
            let expected = Some((left_keys.to_owned(), left));
            assert_eq!(without_last_kana(keys, reading), expected, "{keys}");
        }
        assert_eq!(without_last_kana("PR", "ぴーあーる"), None);
        assert_eq!(without_last_kana("", ""), None);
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
