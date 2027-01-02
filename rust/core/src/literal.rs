//! 打ったまま残す、パス、URL、メールアドレス、`$`で始まる名前。

use std::ops::Range;

use crate::convert::FILE_EXTENSIONS;

const SEPARATORS: [char; 2] = ['/', '\\'];
const MARKERS: [char; 4] = ['/', '\\', '$', '@'];
const SCHEMES: [&str; 4] = ["https", "http", "file", "ftp"];
const DOMAINS: [&str; 8] = ["com", "jp", "net", "org", "dev", "io", "info", "edu"];
/// 空白を打たずに、パスなどの後ろへ続ける助詞の打ち始め。
const PARTICLES: [&str; 10] = ["wo", "ni", "no", "de", "ha", "ga", "to", "mo", "ka", "he"];

fn is_boundary(c: char) -> bool {
    c == ' ' || ",;()[]{}<>\"'`".contains(c)
}

fn is_name_key(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

/// `keys`の中で、打ったまま残す範囲。`context`が`/`などで終わっていれば、そこから続く綴りとみなす。
pub(crate) fn ranges(
    context: &str,
    keys: &str,
    is_word: impl Fn(&str) -> bool,
) -> Vec<Range<usize>> {
    let is_typed = |c: char| matches!(c, '!'..='~') && !is_boundary(c);
    let before = context.trim_end_matches(is_typed);
    let typed = &context[before.len()..];
    let typed = if typed.ends_with(MARKERS) { typed } else { "" };
    let follows_word = !typed.is_empty() && before.ends_with(char::is_alphabetic);
    let text = format!("{typed}{keys}");
    let mut found = Vec::new();
    let mut start = 0;
    for part in text.split_inclusive(is_boundary) {
        let token = part.trim_end_matches(is_boundary);
        let token = token.trim_end_matches(['.', '?', '!']);
        if let Some(range) = literal(token, start == 0 && follows_word, &is_word) {
            let end = (start + range.end).saturating_sub(typed.len());
            let start = (start + range.start).saturating_sub(typed.len());
            if start < end {
                found.push(start..end);
            }
        }
        start += part.len();
    }
    found
}

fn literal(
    token: &str,
    follows_word: bool,
    is_word: impl Fn(&str) -> bool,
) -> Option<Range<usize>> {
    if let Some(at) = token.find("://") {
        let scheme = SCHEMES.iter().find(|scheme| token[..at].ends_with(*scheme));
        return Some(at - scheme.map_or(at, |scheme| scheme.len())..whole(token));
    }
    let path = token.strip_prefix('@').unwrap_or(token);
    let start = token.len() - path.len();
    if !follows_word && is_rooted(path) {
        return Some(start..start + whole(path));
    }
    if !follows_word && let Some(name) = token.strip_prefix('$') {
        let len = name
            .find(|c| !is_name_key(c) || c == '-')
            .unwrap_or(name.len());
        return name
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            .then_some(0..1 + len);
    }
    if let Some(end) = address(token) {
        return Some(0..end);
    }
    let (first, _) = path.split_once(SEPARATORS)?;
    let last = path.rfind(SEPARATORS)? + 1;
    let end = match ending(&path[last..], FILE_EXTENSIONS) {
        Some(end) => last + end,
        None if !path[..last - 1].contains(SEPARATORS) => return None,
        // 「朝/昼/夜」のような並びは、パスとみなさない。
        None if !path[..last].split(SEPARATORS).any(ends_in_consonant) => return None,
        None if is_word(&path[last..]) => path.len(),
        None => last,
    };
    // `korehasrc/`のように、日本語から続けて打った綴りは、変換に任せる。
    let is_first_kept = is_word(first) || !ends_in_consonant(first);
    Some(
        if is_first_kept {
            start
        } else {
            start + first.len()
        }..start + end,
    )
}

fn is_rooted(path: &str) -> bool {
    let starts_name =
        |rest: &str| rest.starts_with(|c: char| c.is_ascii_alphabetic() || ".~_".contains(c));
    match path.as_bytes() {
        [b'~', b'/' | b'\\', ..] | [b'.', b'/' | b'\\', ..] | [b'.', b'.', b'/' | b'\\', ..] => {
            true
        }
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        [b'$', ..] => starts_name(&path[1..]) && path.contains(SEPARATORS),
        [b'/', ..] => starts_name(&path[1..]),
        _ => false,
    }
}

/// メールアドレスや`git@github.com:`の終わり。「会議@渋谷」と分けるために、ドメインの終わりまで打ってから認める。
fn address(token: &str) -> Option<usize> {
    let (name, rest) = token.split_once('@')?;
    let is_name = |c| is_name_key(c) || matches!(c, '.' | '+');
    if name.is_empty() || !name.chars().all(is_name) {
        return None;
    }
    let host = &rest[..rest.find([':', '/']).unwrap_or(rest.len())];
    let end = ending(host, &DOMAINS)?;
    let end = end + country(&host[end..]);
    let is_path = end == host.len() && host.len() < rest.len();
    Some(if is_path {
        whole(token)
    } else {
        name.len() + 1 + end
    })
}

/// `.com.au`のように、ドメインの後ろに続く国の2文字の長さ。「.com.ありがとう」と分けるために、2文字で終わるものだけを認める。
fn country(rest: &str) -> usize {
    let label = rest.strip_prefix('.').unwrap_or_default();
    let len = label.find(|c| !is_name_key(c)).unwrap_or(label.len());
    if len == 2 && label[..len].chars().all(|c| c.is_ascii_alphabetic()) {
        1 + len
    } else {
        0
    }
}

/// 全部を残す綴りの終わり。拡張子かドメインの後ろに助詞が続いていれば、その手前まで。
fn whole(token: &str) -> usize {
    let last = token.rfind(SEPARATORS).map_or(0, |at| at + 1);
    let ends = [FILE_EXTENSIONS, &DOMAINS].map(|known| ending(&token[last..], known));
    let end = last + ends.into_iter().flatten().max().unwrap_or_default();
    if end > last && starts_with_particle(&token[end..]) {
        end
    } else {
        token.len()
    }
}

/// `name`の中の、最後の`known`の終わり。
fn ending(name: &str, known: &[&str]) -> Option<usize> {
    name.rmatch_indices('.').find_map(|(dot, _)| {
        let after = &name[dot + 1..];
        let is_end = |known: &&&str| {
            after.strip_prefix(**known).is_some_and(|rest| {
                !rest.starts_with(is_name_key) || (known.len() > 1 && starts_with_particle(rest))
            })
        };
        let longest = known.iter().filter(is_end).map(|known| known.len()).max()?;
        Some(dot + 1 + longest)
    })
}

fn starts_with_particle(rest: &str) -> bool {
    PARTICLES.iter().any(|particle| rest.starts_with(particle))
}

/// ローマ字の読みとしては終わらない綴りか。
fn ends_in_consonant(name: &str) -> bool {
    name.ends_with(|c: char| c.is_ascii_alphabetic() && !"aiueonAIUEON".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(context: &str, keys: &str) -> Vec<String> {
        let is_word = |word: &str| ["make", "sake", "windows", "core"].contains(&word);
        let ranges = ranges(context, keys, is_word).into_iter();
        ranges.map(|range| keys[range].to_owned()).collect()
    }

    #[test]
    fn paths_urls_and_addresses_are_kept() {
        for keys in [
            "/make",
            "/home/tanaka",
            "./sake",
            "../sake/make",
            "~/sake",
            r"C:\src\tanaka\main.rs",
            "$sake",
            "$HOME/src/tanaka",
            "https://example.com/sake",
            "https://example.com/sake?q=tanaka&n=1",
            "tanaka@example.com",
            "tanaka+work@example.co.jp",
            "tanaka@example.com.au",
            "git@example.com.au:tanaka/sake.git",
            "git@github.com:tanaka/sake.git",
            "tanaka/main.rs",
            "make/src/sake",
        ] {
            assert_eq!(kept("", keys), [keys], "{keys}");
            assert_eq!(kept("", &format!("a {keys} desu.")), [keys], "{keys}");
            assert_eq!(kept("", &format!("({keys}).")), [keys], "{keys}");
        }
    }

    #[test]
    fn japanese_around_a_path_is_left_to_the_conversion() {
        for (keys, expected) in [
            ("src/tanaka/main.rswohiraku.", "/tanaka/main.rs"),
            ("korehasrc/tanaka/main.rs", "/tanaka/main.rs"),
            ("~/memo.txtnikaku", "~/memo.txt"),
            ("~/app.config", "~/app.config"),
            ("tanaka@example.comniokuru", "tanaka@example.com"),
            ("tanaka@example.com.arigatou", "tanaka@example.com"),
            ("shousaihahttps://example.com", "https://example.com"),
            ("windows/mac/linuxdeugoku", "windows/mac/"),
            ("@src/tanaka/app.ts", "/tanaka/app.ts"),
            ("@/tanaka/app.ts", "/tanaka/app.ts"),
        ] {
            assert_eq!(kept("", keys), [expected], "{keys}");
        }
    }

    #[test]
    fn ordinary_slashes_and_at_signs_are_not_paths() {
        for keys in [
            "@tanaka",
            "nomikai@shibuya",
            "kaigi@zoomde",
            "tanaka@",
            "hai/iie",
            "hai/iie.chanto",
            "asa/hiru/yoru",
            "2027/1/2",
            "//memo",
            "/",
            "$100",
            "tanaka$sake",
            "make",
            "main.py",
        ] {
            assert_eq!(kept("", keys), [""; 0], "{keys}");
        }
    }

    #[test]
    fn a_marker_passed_to_the_app_continues_into_the_input() {
        for (context, keys, expected) in [
            ("/", "make", "make"),
            ("宛先 $", "sake desu", "sake"),
            ("「/", "make", "make"),
            ("https://example.com/", "sake", "sake"),
            ("tanaka@", "example.com", "example.com"),
        ] {
            assert_eq!(kept(context, keys), [expected], "{context}|{keys}");
        }
        for (context, keys) in [
            ("はい/", "iie"),
            ("@", "tanaka"),
            ("/make", "wotsukau"),
            ("//", "memo"),
            ("", "make"),
        ] {
            assert_eq!(kept(context, keys), [""; 0], "{context}|{keys}");
        }
    }
}
