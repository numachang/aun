use std::collections::HashSet;

pub struct List<'a> {
    /// `読み<Tab>左の品詞<Tab>右の品詞<Tab>コスト<Tab>表記`の行。品詞は、どの行も`0000`。
    pub text: &'a str,
    pub assigned_part_of_speech: u16,
    pub cost_penalty: u32,
    pub min_reading_chars: usize,
}

pub fn missing_from(words: &str, lists: &[List]) -> String {
    let mut known: HashSet<(&str, &str)> = words
        .lines()
        .filter_map(columns)
        .map(|(reading, _, surface)| (reading, surface))
        .collect();
    let mut lines = String::new();
    for list in lists {
        for (reading, cost, surface) in list.text.lines().filter_map(columns) {
            if reading.chars().count() >= list.min_reading_chars
                && reading.chars().all(is_hiragana)
                && surface.contains(is_kanji_or_katakana)
                && known.insert((reading, surface))
            {
                let part_of_speech = list.assigned_part_of_speech;
                let cost = cost + list.cost_penalty;
                lines +=
                    &format!("{reading}\t{part_of_speech}\t{part_of_speech}\t{cost}\t{surface}\n");
            }
        }
    }
    lines
}

fn columns(line: &str) -> Option<(&str, u32, &str)> {
    let mut columns = line.split('\t');
    let reading = columns.next()?;
    let cost = columns.nth(2)?.parse().ok()?;
    Some((reading, cost, columns.next()?))
}

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
}

fn is_kanji_or_katakana(c: char) -> bool {
    matches!(c, '一'..='鿿' | '々' | 'ァ'..='ヺ')
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = "いとう\t1922\t1922\t5000\t伊藤\n";

    fn list(text: &str) -> List<'_> {
        List {
            text,
            assigned_part_of_speech: 1920,
            cost_penalty: 1000,
            min_reading_chars: 3,
        }
    }

    #[test]
    fn a_missing_word_is_added_with_the_given_part_of_speech_and_a_higher_cost() {
        let names = list("いけえりかこ\t0000\t0000\t8000\t池江璃花子\n");
        assert_eq!(
            missing_from(WORDS, &[names]),
            "いけえりかこ\t1920\t1920\t9000\t池江璃花子\n"
        );
    }

    #[test]
    fn a_word_is_added_only_once() {
        let known = "いとう\t0\t0\t8000\t伊藤\n";
        assert_eq!(missing_from(WORDS, &[list(known)]), "");
        let twice = "いとう\t0\t0\t8000\t伊東\nいとう\t0\t0\t8500\t伊東\n";
        let added = missing_from(WORDS, &[list(twice), list(twice)]);
        assert_eq!(added, "いとう\t1920\t1920\t9000\t伊東\n");
    }

    #[test]
    fn words_that_would_get_in_the_way_are_left_out() {
        for line in [
            "めい\t0\t0\t8000\t芽衣",
            "るなそる\t0\t0\t8000\tLUNASOL",
            "はたらく\t0\t0\t8000\tはたらく",
            "ルナソル\t0\t0\t8000\tルナソル",
        ] {
            assert_eq!(missing_from(WORDS, &[list(line)]), "", "{line}");
        }
    }
}
