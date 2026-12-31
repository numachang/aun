use std::ops::Range;

const MARKERS: [char; 3] = ['@', '$', '/'];

pub(crate) fn is_name_key(key: char) -> bool {
    key.is_ascii_alphanumeric() || matches!(key, '-' | '_')
}

fn boundary(c: char) -> bool {
    c.is_whitespace() || ",;()[]{}<>\"'、。「」：".contains(c)
}

pub(crate) fn ranges(context: &str, keys: &str) -> impl Iterator<Item = Range<usize>> {
    let mut marker = context
        .strip_suffix(MARKERS)
        .filter(|before| before.is_empty() || before.ends_with(boundary))
        .and_then(|_| context.chars().next_back());
    let mut start = 0;
    keys.split_inclusive(boundary).filter_map(move |chunk| {
        let at = start;
        start += chunk.len();
        let token = chunk
            .trim_end_matches(boundary)
            .trim_end_matches(['.', '?', '!']);
        let prefix = marker.take().or_else(|| token.chars().next());
        let len = match prefix {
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
            _ if address_or_path(token) => token.len(),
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
