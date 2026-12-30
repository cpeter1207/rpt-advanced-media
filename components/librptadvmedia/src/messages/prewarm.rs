//! Cache inputs from validated Fluent forms which need no runtime values.
use super::{
    CatalogLayer, Daypart, FluentArgs, MAX_MESSAGE_BYTES, Message, MessageCatalog,
    projection::CompiledText,
};
use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};
use std::collections::BTreeSet;

#[path = "sentences.rs"]
mod sentences;

impl MessageCatalog {
    fn warmup_layers(&self) -> impl Iterator<Item = &CatalogLayer> {
        self.overlays
            .iter()
            .rev()
            .chain(std::iter::once(&self.english))
            .flat_map(|layer| std::iter::once(layer).chain(layer.lower.iter().rev()))
    }

    fn warmup_pattern(&self, id: &str) -> Option<(&CatalogLayer, &Pattern<&str>)> {
        self.warmup_layers().find_map(|layer| {
            let message = layer.bundle.get_message(id)?;
            Some((layer, message.get_attribute("tts")?.value()))
        })
    }

    /// Resolve complete static TTS sentences in the preferred Fluent message.
    pub(crate) fn experimental_static_tts(&self, id: &str) -> Vec<String> {
        self.warmup_pattern(id)
            .map(|(layer, pattern)| static_sentences(layer, pattern))
            .unwrap_or_default()
    }

    /// Resolve complete static sentences in a checked inline speech expression.
    pub(crate) fn experimental_static_fragment(&self, fragment: &CompiledText) -> Vec<String> {
        self.warmup_layers()
            .find_map(|layer| {
                let pattern = fragment.pattern_for(layer.bundle.locales.first()?)?;
                Some(static_sentences(layer, pattern))
            })
            .unwrap_or_default()
    }

    /// Extract the fixed clock cue and independently resolved daypart sentences.
    pub(crate) fn clock_warmup(&self) -> Vec<String> {
        let elements = self
            .warmup_pattern("time-announcement")
            .map_or(&[][..], |(_, pattern)| pattern.elements.as_slice());
        let [
            greeting,
            PatternElement::TextElement { value },
            time,
            ending @ ..,
        ] = elements
        else {
            return Vec::new();
        };
        let variable_is = |element: &PatternElement<&str>, name: &str| {
            matches!(element, PatternElement::Placeable {
                expression: Expression::Inline(InlineExpression::VariableReference { id })
            } if id.name == name)
        };
        if !variable_is(greeting, "greeting_tts") || !variable_is(time, "time") {
            return Vec::new();
        }
        let Some((punctuation, cue)) = value.split_once(char::is_whitespace) else {
            return Vec::new();
        };
        if punctuation.is_empty() || !punctuation.chars().all(|c| matches!(c, '.' | '!' | '?')) {
            return Vec::new();
        }
        let mut forms = Vec::new();
        // The adapter only treats the stock cue as a separately reusable clock part.
        let clock_ending = ending.is_empty()
            || matches!(ending, [PatternElement::TextElement { value }] if value.trim() == ".");
        if cue.trim() == "The time is" && clock_ending {
            forms.push(cue.trim().to_owned());
        }
        forms.extend(
            [Daypart::Morning, Daypart::Afternoon, Daypart::Evening]
                .into_iter()
                .filter_map(|daypart| self.format(&Message::Greeting { daypart }).ok())
                .filter(|forms| !forms.tts.trim().is_empty())
                .map(|forms| format!("{}{punctuation}", forms.tts)),
        );
        forms
    }
}

// A missing runtime value is represented only while extracting cache candidates.
const VARIABLE: &str = "RPTADVVARIABLE\u{fffc}";

const MAX_DEPTH: usize = 16;
const MAX_FORMS: usize = 64;
const MAX_PATTERNS: usize = 512;

struct StaticSpeech<'a> {
    layer: &'a CatalogLayer,
    arguments: FluentArgs<'a>,
    trail: Vec<*const Pattern<&'a str>>,
    remaining: usize,
}

impl<'a> StaticSpeech<'a> {
    fn expand(&mut self, pattern: &'a Pattern<&'a str>) -> Vec<String> {
        let key = std::ptr::from_ref(pattern);
        if self.remaining == 0 || self.trail.len() == MAX_DEPTH || self.trail.contains(&key) {
            return vec![VARIABLE.into()];
        }
        self.remaining -= 1;
        self.trail.push(key);
        let mut forms = vec![String::new()];
        for element in &pattern.elements {
            let expression = match element {
                PatternElement::TextElement { value } => {
                    for form in &mut forms {
                        form.push_str(value);
                    }
                    continue;
                }
                PatternElement::Placeable { expression } => expression,
            };
            // Fluent stays authoritative for argument-free selects, terms and formatting.
            let isolated = Pattern {
                elements: vec![element.clone()],
            };
            let mut errors = Vec::new();
            let value =
                self.layer
                    .bundle
                    .format_pattern(&isolated, Some(&self.arguments), &mut errors);
            if errors.is_empty() {
                for form in &mut forms {
                    form.push_str(&value);
                }
            } else {
                let choices = self.unresolved(expression);
                forms = forms
                    .iter()
                    .flat_map(|prefix| choices.iter().map(|part| prefix.clone() + part))
                    .take(MAX_FORMS)
                    .collect();
            }
        }
        self.trail.pop();
        forms
    }

    fn unresolved(&mut self, expression: &'a Expression<&'a str>) -> Vec<String> {
        let reference = match expression {
            Expression::Select { variants, .. } => {
                return variants
                    .iter()
                    .flat_map(|variant| self.expand(&variant.value))
                    .take(MAX_FORMS)
                    .collect();
            }
            Expression::Inline(InlineExpression::Placeable { expression }) => {
                return self.unresolved(expression);
            }
            Expression::Inline(InlineExpression::MessageReference { id, attribute }) => {
                self.layer.bundle.get_message(id.name).and_then(|message| {
                    if let Some(attribute) = attribute {
                        message
                            .get_attribute(attribute.name)
                            .map(|attr| attr.value())
                    } else {
                        message.value()
                    }
                })
            }
            // A term attribute used as a selector belongs to the Select arm above.
            Expression::Inline(InlineExpression::TermReference { id, .. }) => {
                self.layer.resource.entries().find_map(|entry| match entry {
                    Entry::Term(term) if term.id.name == id.name => Some(&term.value),
                    _ => None,
                })
            }
            _ => None,
        };
        if let Some(pattern) = reference {
            self.expand(pattern)
        } else {
            vec![VARIABLE.into()]
        }
    }
}

fn static_sentences<'a>(layer: &'a CatalogLayer, pattern: &'a Pattern<&'a str>) -> Vec<String> {
    let forms = StaticSpeech {
        layer,
        arguments: FluentArgs::new(),
        trail: Vec::new(),
        remaining: MAX_PATTERNS,
    }
    .expand(pattern);
    let mut unique = BTreeSet::new();
    forms
        .iter()
        .flat_map(|rendered| rendered.split(VARIABLE))
        .flat_map(sentences::split)
        .filter(|fragment| {
            !fragment.contains('\0')
                && fragment.len() <= MAX_MESSAGE_BYTES
                && fragment.chars().any(char::is_alphanumeric)
                && unique.insert(*fragment)
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
#[path = "../tests/prewarm.rs"]
mod tests;
