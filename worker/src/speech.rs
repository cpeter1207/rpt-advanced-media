//! Worker-owned speech fragment planning and source-rate PCM cache.

pub(super) use rptadv_media_ipc::Speech as Request;
pub(super) use rptadv_media_storage::{Clip, DiskCache, Key, SpeechCache};
use zeroize::Zeroizing;

mod quantities;
mod sentences;

/// Rendered Fluent variable boundaries. Embedded separators are removed before synthesis.
const QUANTITY_START: char = '\u{2062}';
const VARIABLE_START: char = '\u{2066}';
const VARIABLE_END: char = '\u{2069}';
const TIMED_START: char = '\u{2067}';
const SECOND_START: char = '\u{2068}';
const TIME_PART: char = '\u{2063}';
const SENTENCE_PAUSE_MS: u16 = 200;

pub(super) struct Fragment {
    pub(super) text: Zeroizing<String>,
    pub(super) pause_ms: u16,
    pub(super) period: Option<i64>,
}

fn append(parts: &mut Vec<Fragment>, text: &str, pause_ms: &mut u16) {
    let text = text.trim_matches(|ch: char| ch.is_whitespace() || [',', ';'].contains(&ch));
    if text.chars().any(char::is_alphanumeric) {
        parts.push(Fragment {
            text: Zeroizing::new(text.to_owned()),
            pause_ms: if parts.is_empty() { 0 } else { *pause_ms },
            period: None,
        });
        *pause_ms = 0;
    }
}

fn literal(parts: &mut Vec<Fragment>, text: &str, pause_ms: &mut u16) {
    for sentence in sentences::split(text) {
        let first = parts.len();
        let without_quotes = sentence.trim_end_matches(['"', '\'', '”', '’', ')', ']', '»']);
        let body = without_quotes.trim_end_matches(['.', '!', '?', '…', '。', '！', '？']);
        let sentence_end = body.len() != without_quotes.len();
        let whitespace_spelling = body.split_whitespace().count() > 1
            && body.split_whitespace().all(|glyph| {
                glyph == "zero"
                    || glyph.as_bytes().first().is_some_and(|byte| {
                        glyph.len() == 1 && (byte.is_ascii_digit() || byte.is_ascii_uppercase())
                    })
            });
        if whitespace_spelling {
            for glyph in body.split_whitespace() {
                append(parts, if glyph == "zero" { "0" } else { glyph }, pause_ms);
                *pause_ms = 100;
            }
            *pause_ms = 50;
        } else {
            let mut start = 0;
            for word in sentence.split_whitespace() {
                let token = word.trim_matches(|ch: char| ".,!?;:".contains(ch));
                let body = token.strip_prefix("node,").unwrap_or(token);
                let spelled = body.contains(',')
                    && body.split(',').all(|glyph| {
                        let [byte] = glyph.as_bytes() else {
                            return false;
                        };
                        byte.is_ascii_alphanumeric() || *byte == b'/'
                    });
                let callsign = body.bytes().any(|byte| byte.is_ascii_uppercase())
                    && body.bytes().any(|byte| byte.is_ascii_digit())
                    && body.bytes().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'/'
                    });
                if !spelled && !callsign {
                    continue;
                }
                let index = word.as_ptr() as usize - sentence.as_ptr() as usize;
                append(parts, &sentence[start..index], pause_ms);
                if token.starts_with("node,") {
                    append(parts, "node", pause_ms);
                    *pause_ms = 50;
                } else if !parts.is_empty() && *pause_ms == 0 {
                    *pause_ms = 50;
                }
                let digits = body.split(',').flat_map(|part| part.as_bytes());
                for byte in digits {
                    let fragment = std::str::from_utf8(std::slice::from_ref(byte))
                        .expect("checked ASCII identity");
                    append(
                        parts,
                        if fragment == "/" { "slash" } else { fragment },
                        pause_ms,
                    );
                    *pause_ms = 100;
                }
                *pause_ms = 50;
                start = index + word.len();
            }
            append(parts, &sentence[start..], pause_ms);
        }
        if sentence_end && parts.len() > first {
            *pause_ms = SENTENCE_PAUSE_MS;
        }
    }
}

fn timed_component(parts: &mut Vec<Fragment>, text: &str, pause: &mut u16) {
    fn units(parts: &mut Vec<Fragment>, text: &str, pause: &mut u16) {
        for word in text.split([',', ';']) {
            if !word.trim().is_empty() {
                literal(parts, word, pause);
                *pause = 50;
            }
        }
    }
    let mut prefix = 0;
    for word in text.split_whitespace() {
        let number = word.trim_end_matches([',', '.', ';']);
        if !number.parse::<u8>().is_ok_and(|value| value < 60) {
            continue;
        }
        let index = word.as_ptr() as usize - text.as_ptr() as usize;
        units(parts, &text[prefix..index], pause);
        append(parts, number, pause);
        *pause = 50;
        prefix = index + word.len();
    }
    units(parts, &text[prefix..], pause);
}

pub(super) fn fragments(mut text: &str) -> Vec<Fragment> {
    let mut parts = Vec::new();
    let mut pause = 0;
    while let Some((index, marker)) = text.char_indices().find(|(_, marker)| {
        matches!(
            *marker,
            VARIABLE_START | TIMED_START | SECOND_START | QUANTITY_START
        )
    }) {
        literal(&mut parts, &text[..index], &mut pause);
        let rest = &text[index + marker.len_utf8()..];
        let (variable, after) = rest.split_once(VARIABLE_END).unwrap_or((rest, ""));
        let first = parts.len();
        pause = pause.max(50);
        if marker == QUANTITY_START
            && let Some(numbers) = quantities::quantity(variable)
        {
            for number in numbers {
                append(&mut parts, &number, &mut pause);
                pause = 50;
            }
        } else {
            for component in variable.split(TIME_PART) {
                if marker == SECOND_START {
                    timed_component(&mut parts, component, &mut pause);
                } else {
                    literal(&mut parts, component, &mut pause);
                }
                pause = 100;
            }
        }
        for fragment in &mut parts[first..] {
            fragment.period = match marker {
                TIMED_START => Some(60),
                SECOND_START => Some(1),
                _ => None,
            };
        }
        pause = 50;
        text = after;
    }
    for component in text.split(TIME_PART) {
        literal(&mut parts, component, &mut pause);
        pause = 100;
    }
    parts
}

pub(super) fn pause_samples(rate: u32, milliseconds: u16, speed: u32) -> usize {
    (u64::from(rate) * u64::from(milliseconds) / (10 * u64::from(speed.max(1)))) as usize
}

#[cfg(test)]
fn valid_at(validity: Option<rptadv_media_storage::Validity>, now: i64) -> bool {
    validity.is_none_or(|(from, until)| from <= now && now < until)
}

pub(super) fn trim(samples: &mut Vec<f32>) {
    const AUDIBLE: f32 = 0.003_162;
    let Some(first) = samples.iter().position(|sample| sample.abs() >= AUDIBLE) else {
        return;
    };
    let last = samples
        .iter()
        .rposition(|sample| sample.abs() >= AUDIBLE)
        .unwrap();
    samples.truncate(last + 1);
    samples.drain(..first);
}

#[cfg(test)]
mod tests;
