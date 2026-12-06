//! Text extraction and tokenization for full-text search
//! (spec: Full-text index → Tokenization).

use unicode_segmentation::UnicodeSegmentation;

use crate::normalize::NormProfile;

/// Tags that don't separate words ("ˈtrɪp<span>ə</span>l" stays one word).
const INLINE_TAGS: &[&str] = &[
    "a", "abbr", "b", "big", "cite", "code", "em", "font", "i", "kbd", "mark", "q", "s", "samp",
    "small", "span", "strike", "strong", "sub", "sup", "tt", "u", "var",
];

/// Appends the text of an HTML fragment to `out`: tags removed, script and
/// style contents and comments skipped, entities decoded. Attribute values
/// are not included.
pub fn html_to_text(html: &str, out: &mut String) {
    let b = html.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'<' => {
                if html[i..].starts_with("<!--") {
                    match html[i + 4..].find("-->") {
                        Some(e) => {
                            i = i + 4 + e + 3;
                            continue;
                        }
                        None => break,
                    }
                }
                let Some(rel) = html[i..].find('>') else { break };
                let end = i + rel;
                let tag = &html[i + 1..end];
                let closing = tag.starts_with('/');
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                i = end + 1;
                if !closing && (name == "script" || name == "style") && !tag.ends_with('/') {
                    let close = format!("</{name}");
                    match find_ascii_ci(&html[i..], &close) {
                        Some(p) => {
                            let after = i + p;
                            i = match html[after..].find('>') {
                                Some(q) => after + q + 1,
                                None => b.len(),
                            };
                        }
                        None => i = b.len(),
                    }
                    out.push(' ');
                    continue;
                }
                if !INLINE_TAGS.contains(&name.as_str()) {
                    out.push(' ');
                }
            }
            b'&' => {
                let rest = &html[i + 1..];
                let semi = rest.as_bytes().iter().take(12).position(|&c| c == b';');
                if let Some(s) = semi {
                    if let Some(c) = decode_entity(&rest[..s]) {
                        out.push(c);
                        i += s + 2;
                        continue;
                    }
                }
                out.push('&');
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len() && b[i] != b'<' && b[i] != b'&' {
                    i += 1;
                }
                out.push_str(&html[start..i]);
            }
        }
    }
}

fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&p| h[p..p + n.len()].eq_ignore_ascii_case(n))
}

/// The character of an HTML entity name without `&` and `;` (`amp`, `#233`, `#xE9`), for the
/// common named entities and every numeric one.
pub fn decode_entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let v = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(v);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "middot" => '·',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        _ => return None,
    })
}

/// Chinese, Japanese and Korean characters, indexed as overlapping pairs.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x2E80..=0x2FDF | 0x3040..=0x30FF | 0x3100..=0x312F | 0x3130..=0x318F
        | 0x31A0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7AF
        | 0xD7B0..=0xD7FF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x323AF)
}

/// Splits text into normalized terms: UAX #29 words, with runs of CJK
/// characters emitted as overlapping pairs (a lone CJK character is emitted
/// as itself). No stopwords are removed.
pub fn tokenize(text: &str, norm: &NormProfile, mut emit: impl FnMut(String)) {
    let mut run: Vec<char> = Vec::new();
    let mut run_end = usize::MAX;
    let flush = |run: &mut Vec<char>, emit: &mut dyn FnMut(String)| {
        match run.len() {
            0 => {}
            1 => {
                let n = norm.normalize(&run[0].to_string());
                if !n.is_empty() {
                    emit(n);
                }
            }
            _ => {
                let mut pair = String::with_capacity(8);
                for w in run.windows(2) {
                    pair.clear();
                    pair.push(w[0]);
                    pair.push(w[1]);
                    let n = norm.normalize(&pair);
                    if !n.is_empty() {
                        emit(n);
                    }
                }
            }
        }
        run.clear();
    };
    for (pos, seg) in text.split_word_bound_indices() {
        let mut chars = seg.chars();
        let first = chars.next().unwrap_or(' ');
        if is_cjk(first) && chars.all(is_cjk) {
            if pos != run_end {
                flush(&mut run, &mut emit);
            }
            run.extend(seg.chars());
            run_end = pos + seg.len();
            continue;
        }
        flush(&mut run, &mut emit);
        if seg.chars().any(|c| c.is_alphanumeric()) {
            let n = norm.normalize(seg);
            if !n.is_empty() {
                emit(n);
            }
        }
    }
    flush(&mut run, &mut emit);
}

pub fn tokens(text: &str, norm: &NormProfile) -> Vec<String> {
    let mut v = Vec::new();
    tokenize(text, norm, |t| v.push(t));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html() {
        let mut s = String::new();
        html_to_text(
            "<link href=x.css><script>var a='<b>';</script><div>Cold <b>wea</b>ther&amp;<!-- c --> rain</div>",
            &mut s,
        );
        let n = NormProfile::default();
        assert_eq!(tokens(&s, &n), vec!["cold", "weather", "rain"]);
    }

    #[test]
    fn cjk_pairs() {
        let n = NormProfile::default();
        assert_eq!(tokens("天气预报 rain 好", &n), vec!["天气", "气预", "预报", "rain", "好"]);
    }
}
