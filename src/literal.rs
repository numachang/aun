use std::ops::Range;

const MARKERS: [char; 3] = ['@', '$', '/'];

pub(crate) fn is_name_key(key: char) -> bool {
    key.is_ascii_alphanumeric() || matches!(key, '-' | '_')
}

fn boundary(c: char) -> bool {
    c.is_whitespace() || ",;()[]{}<>\"'、。「」：".contains(c)
}

fn token_len(rest: &str) -> usize {
    let scheme = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "+-.".contains(c));
    if scheme.len() == rest.len() || !scheme.starts_with("://") {
        return rest.find(boundary).unwrap_or(rest.len());
    }
    let mut brackets = 0;
    let mut parens = 0;
    for (at, c) in rest.char_indices() {
        match c {
            '[' => brackets += 1,
            ']' if brackets > 0 => brackets -= 1,
            '(' => parens += 1,
            ')' if parens > 0 => parens -= 1,
            ',' | ';' => {}
            _ if boundary(c) => return at,
            _ => {}
        }
    }
    rest.len()
}

fn tokens(keys: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = keys;
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches(boundary);
        if rest.is_empty() {
            return None;
        }
        let at = keys.len() - rest.len();
        let (token, tail) = rest.split_at(token_len(rest));
        rest = tail;
        Some((at, token.trim_end_matches(['.', '?', '!', ',', ';'])))
    })
}

pub(crate) fn ranges(context: &str, keys: &str) -> impl Iterator<Item = Range<usize>> {
    let marker = context
        .strip_suffix(MARKERS)
        .filter(|before| before.is_empty() || before.ends_with(boundary))
        .and_then(|_| context.chars().next_back());
    tokens(keys).filter_map(move |(at, token)| {
        let prefix = marker.filter(|_| at == 0).or_else(|| token.chars().next());
        let len = match prefix {
            _ if address_or_path(token) => token.len(),
            Some('$' | '@') if token.contains(['/', '\\']) => token.len(),
            Some(symbol @ ('@' | '$')) => {
                let name = token.strip_prefix(['@', '$']).unwrap_or(token);
                let valid = |c| is_name_key(c) || (symbol == '@' && c == '.');
                let end = name.find(|c| !valid(c)).unwrap_or(name.len());
                if end == 0 {
                    return None;
                }
                token.len() - name.len() + end
            }
            Some('/') => token.len(),
            _ => return None,
        };
        (len > 0).then_some(at..at + len)
    })
}

fn address_or_path(token: &str) -> bool {
    if let Some((first, rest)) = token.split_once(['/', '\\']) {
        return matches!(first, "." | ".." | "~")
            || first.ends_with(':')
            || rest.contains(['/', '\\', '.']);
    }
    if let Some((name, host)) = token.split_once('@') {
        let valid = |c| is_name_key(c) || c == '.';
        return !name.is_empty()
            && name.chars().all(|c| valid(c) || c == '+')
            && host.chars().all(valid);
    }
    false
}
