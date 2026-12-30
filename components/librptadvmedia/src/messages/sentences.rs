//! Sentence boundaries shared by the Sherpa trial and its startup prewarm.

/// Borrow complete sentences from rendered text, with outer whitespace removed.
pub fn split(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    for (index, mark) in text.char_indices() {
        if !end_mark(mark) {
            continue;
        }
        let following = &text[index + mark.len_utf8()..];
        if following.starts_with(end_mark) {
            continue;
        }
        let following = following.trim_start_matches(['"', '\'', '”', '’', ')', ']', '»']);
        let attached = !following.starts_with(char::is_whitespace) && !following.is_empty();
        if attached && !matches!(mark, '。' | '！' | '？') {
            continue;
        }
        if mark == '.' && abbreviation(&text[start..index], following.trim_start()) {
            continue;
        }
        let end = text.len() - following.len();
        sentences.push(text[start..end].trim());
        start = end;
    }
    let remainder = text[start..].trim();
    if !remainder.is_empty() {
        sentences.push(remainder);
    }
    sentences
}

fn end_mark(mark: char) -> bool {
    matches!(mark, '.' | '!' | '?' | '…' | '。' | '！' | '？')
}

fn abbreviation(before: &str, following: &str) -> bool {
    let word = before
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric());
    if word.eq_ignore_ascii_case("No") {
        return following.starts_with(|ch: char| ch.is_ascii_digit());
    }
    if [
        "Mr", "Mrs", "Ms", "Dr", "Prof", "St", "Jr", "Sr", "Rev", "Capt", "Lt", "Col", "Gen",
        "etc", "vs",
    ]
    .iter()
    .any(|title| word.eq_ignore_ascii_case(title))
    {
        return true;
    }
    if word.contains('.') {
        return word
            .split('.')
            .all(|part| part.len() == 1 && part.as_bytes()[0].is_ascii_alphabetic());
    }
    word != "I" && word.len() == 1 && word.as_bytes()[0].is_ascii_uppercase()
}

#[cfg(test)]
#[path = "../tests/sentences.rs"]
mod tests;
