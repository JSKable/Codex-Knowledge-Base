//! Small text helpers shared by client and server.

/// Strip tags from the limited inline HTML stored in blocks and decode the common entities.
pub fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Fractional index between two positions (None = open end).
pub fn pos_between(a: Option<f64>, b: Option<f64>) -> f64 {
    match (a, b) {
        (None, None) => 1024.0,
        (Some(a), None) => a + 1024.0,
        (None, Some(b)) => b - 1024.0,
        (Some(a), Some(b)) => (a + b) / 2.0,
    }
}

/// Lowercased word tokens (alphanumeric runs) for search/summaries.
pub fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

pub const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it", "no", "not", "of",
    "on", "or", "such", "that", "the", "their", "then", "there", "these", "they", "this", "to", "was", "will", "with",
    "we", "our", "you", "your", "i", "me", "my", "what", "how", "why", "when", "where", "who", "which", "do", "does",
    "did", "has", "have", "had", "can", "could", "should", "would", "from", "about", "so", "than", "all", "any", "its",
];

pub fn is_stopword(w: &str) -> bool {
    STOPWORDS.contains(&w)
}

pub fn fmt_ago(now_ms: i64, at_ms: i64) -> String {
    let s = ((now_ms - at_ms) / 1000).max(0);
    if s < 45 {
        "just now".into()
    } else if s < 3600 {
        format!("{}m ago", (s + 30) / 60)
    } else if s < 86400 {
        format!("{}h ago", s / 3600)
    } else if s < 86400 * 30 {
        format!("{}d ago", s / 86400)
    } else {
        format!("{}mo ago", s / (86400 * 30))
    }
}

/// Case-insensitive search that returns byte offsets into `hay` itself (start, end).
///
/// Searching `hay.to_lowercase()` and slicing `hay` with the result is wrong: lowercasing
/// changes the byte length of some characters (e.g. 'İ' → "i̇"), so the offsets drift and
/// slicing can panic. This maps every byte of the lowered text back to the original.
pub fn find_ignore_case(hay: &str, needle: &str) -> Option<(usize, usize)> {
    let mut lowered = String::with_capacity(hay.len());
    let mut back = Vec::with_capacity(hay.len() + 1);
    for (i, c) in hay.char_indices() {
        for lc in c.to_lowercase() {
            lowered.push(lc);
            back.extend(std::iter::repeat_n(i, lc.len_utf8()));
        }
    }
    back.push(hay.len());
    let needle = needle.to_lowercase();
    let at = lowered.find(&needle)?;
    let start = back[at];
    // end: the original char boundary after the last matched lowered byte
    let end = if needle.is_empty() {
        start
    } else {
        let last = back[at + needle.len() - 1];
        last + hay[last..].chars().next().map(char::len_utf8).unwrap_or(0)
    };
    Some((start, end))
}

#[cfg(test)]
mod tests {

    #[test]
    fn find_ignore_case_maps_back_to_original_offsets() {
        let hay = "İİ Deploy";
        let (a, b) = find_ignore_case(hay, "deploy").unwrap();
        assert_eq!(&hay[a..b], "Deploy");
        assert_eq!(find_ignore_case("abc", "x"), None);
        let (a, b) = find_ignore_case("xİy", "i̇").unwrap();
        assert_eq!(&"xİy"[a..b], "İ");
    }

    use super::*;
    #[test]
    fn strips() {
        assert_eq!(strip_html("<b>Hi</b> &amp; you"), "Hi & you");
    }
    #[test]
    fn between() {
        assert_eq!(pos_between(Some(1.0), Some(2.0)), 1.5);
    }
}
