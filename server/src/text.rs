//! Name analysis shared by indexing and querying, so both sides always agree.

use unicode_normalization::UnicodeNormalization;

/// Fold one character: lowercase + strip diacritics ("É" -> "e", "đ" -> "d").
pub fn fold_char(c: char) -> char {
    match c {
        'đ' | 'Đ' => return 'd',
        'ß' => return 's',
        'ø' | 'Ø' => return 'o',
        'ł' | 'Ł' => return 'l',
        _ => {}
    }
    let lower = c.to_lowercase().next().unwrap_or(c);
    if lower.is_ascii() {
        return lower;
    }
    // NFD-decompose and keep the base character.
    lower
        .to_string()
        .nfd()
        .find(|ch| !is_combining(*ch))
        .unwrap_or(lower)
}

fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

pub fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// Split a file name into folded words on separators, camelCase and letter/digit
/// boundaries: "MyReport_2024-final.PDF" -> ["my", "report", "2024", "final", "pdf"].
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let boundary = (p.is_lowercase() && c.is_uppercase())
                || (p.is_alphabetic() && c.is_numeric())
                || (p.is_numeric() && c.is_alphabetic());
            if boundary && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.push(fold_char(c));
        prev = Some(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Alphanumeric-only folded form: "My Report-v2.pdf" -> "myreportv2pdf".
pub fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(fold_char)
        .collect()
}

pub const MAX_PREFIX: usize = 15;

/// Edge n-grams (1..=15 chars) of every word and of the compact form of the stem.
pub fn prefixes(name: &str) -> String {
    let mut set: Vec<String> = Vec::new();
    let mut push_prefixes = |w: &str| {
        let chars: Vec<char> = w.chars().collect();
        for n in 1..=chars.len().min(MAX_PREFIX) {
            set.push(chars[..n].iter().collect());
        }
    };
    for w in words(name) {
        push_prefixes(&w);
    }
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    push_prefixes(&compact(stem));
    set.sort();
    set.dedup();
    set.join(" ")
}

/// Character trigrams of the compact form, used for infix ("contains") matching.
pub fn trigrams_of(s: &str) -> Vec<String> {
    let chars: Vec<char> = compact(s).chars().collect();
    if chars.len() < 3 {
        return vec![];
    }
    let mut v: Vec<String> = chars.windows(3).map(|w| w.iter().collect()).collect();
    v.sort();
    v.dedup();
    v
}

/// Ranges (in Unicode scalar indices) of `name` matched by any of the folded `tokens`.
pub fn highlight(name: &str, tokens: &[String]) -> Vec<[usize; 2]> {
    let folded: Vec<char> = name.chars().map(fold_char).collect();
    let mut mask = vec![false; folded.len()];
    for t in tokens {
        let t: Vec<char> = t.chars().collect();
        if t.is_empty() || t.len() > folded.len() {
            continue;
        }
        let mut i = 0;
        while i + t.len() <= folded.len() {
            if folded[i..i + t.len()] == t[..] {
                mask[i..i + t.len()].iter_mut().for_each(|m| *m = true);
                i += t.len();
            } else {
                i += 1;
            }
        }
    }
    let mut out = Vec::new();
    let mut start = None;
    for (i, m) in mask.iter().enumerate() {
        match (m, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push([s, i]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push([s, mask.len()]);
    }
    out
}

/// Natural ("logical") ordering like Explorer: "file2" < "file10", case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = fold_char(x).cmp(&fold_char(y));
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words() {
        assert_eq!(
            words("MyReport_2024-final.PDF"),
            vec!["my", "report", "2024", "final", "pdf"]
        );
        assert_eq!(words("Tài liệu Đẹp"), vec!["tai", "lieu", "dep"]);
    }

    #[test]
    fn highlights() {
        assert_eq!(highlight("Report.pdf", &["rep".into()]), vec![[0, 3]]);
        assert_eq!(highlight("Báo cáo", &["bao".into()]), vec![[0, 3]]);
    }

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), std::cmp::Ordering::Less);
        assert_eq!(natural_cmp("A", "b"), std::cmp::Ordering::Less);
    }
}
