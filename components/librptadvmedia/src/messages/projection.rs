//! Resolve native JSON attributes in the same Fluent bundle as their dependencies.

use super::patterns::{NativePattern, NativeReference, PatternDependencies, identifier};
use super::{
    ATTRIBUTES, CatalogError, CatalogLayer, MessageCatalog, REQUIRED_IDS, parse_bundle,
    required_sample_args,
};
use fluent_syntax::{ast, parser, serializer};
use std::collections::{BTreeMap, BTreeSet};
use unic_langid::LanguageIdentifier;

/// Identity of a value resolved and authorized by the caller. Numeric identities
/// must include their namespace so distinct input sources cannot alias each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingSource {
    /// A fixed, public Fluent argument name.
    Standard(String),
    /// Caller-defined numeric value, represented by its opaque identity.
    Number(String),
}

impl BindingSource {
    /// The portable argument vocabulary. Resolving names to values belongs to the caller.
    pub fn standard_argument(name: &str) -> Option<Self> {
        const STANDARD: &[&str] = &[
            "node-key",
            "node-name",
            "node-callsign",
            "allstarlink-node-number",
            "allstarlink-callsign",
            "echolink-node-number",
            "echolink-callsign",
            "peer-node-number",
            "peer-callsign",
            "peer-protocol",
            "event-kind",
            "date",
            "time",
            "time-with-seconds",
            "day-of-week",
            "greeting",
            "link-status",
            "time-remaining",
        ];
        STANDARD
            .contains(&name)
            .then(|| Self::Standard(name.to_owned()))
    }
}

/// JSON-localized public entry after field-specific configuration inheritance.
#[derive(Clone, Debug, Default)]
pub struct LocalizedMessage {
    /// Canonical language IDs and their individually parsed attributes.
    pub locales: BTreeMap<LanguageIdentifier, BTreeMap<String, NativePattern>>,
    /// Checked flat aliases declared by this message.
    pub bindings: BTreeMap<String, BindingSource>,
}

/// Required sources collected through every native reference of a message.
pub type MessageBindings = BTreeMap<String, BTreeMap<String, BindingSource>>;

/// Source of a rejected optional form, without any authored text.
pub struct RejectedAttribute {
    /// Message identifier.
    pub name: String,
    /// Language of the rejected attribute.
    pub language: LanguageIdentifier,
    /// Audience attribute name.
    pub form: String,
    /// Whether this came from the lower-precedence declaration.
    pub inherited: bool,
}

type Forms = BTreeMap<NativeReference, NativePattern>;
pub(super) type Dependencies = BTreeMap<NativeReference, PatternDependencies>;

fn dependencies(forms: &Forms) -> Dependencies {
    forms
        .iter()
        .map(|(key, pattern)| (key.clone(), pattern.dependencies()))
        .collect()
}

fn key(name: &str, attribute: Option<&str>, term: bool) -> NativeReference {
    NativeReference {
        term,
        name: name.into(),
        attribute: attribute.map(str::to_owned),
    }
}

fn installed_forms(resource: ast::Resource<String>) -> Forms {
    let mut forms = Forms::new();
    for entry in resource.body {
        let (term, id, value, attributes) = match entry {
            ast::Entry::Message(m) => (false, m.id.name, m.value, m.attributes),
            ast::Entry::Term(t) => (true, t.id.name, Some(t.value), t.attributes),
            _ => continue,
        };
        if let Some(value) = value {
            forms.insert(key(&id, None, term), NativePattern(value));
        }
        for attribute in attributes {
            forms.insert(
                key(&id, Some(&attribute.id.name), term),
                NativePattern(attribute.value),
            );
        }
    }
    forms
}

fn bundle(locale: &LanguageIdentifier, forms: Forms) -> Result<CatalogLayer, CatalogError> {
    let mut entries = BTreeMap::<
        (bool, String),
        (Option<ast::Pattern<String>>, Vec<ast::Attribute<String>>),
    >::new();
    for (form, pattern) in forms {
        let pattern = if pattern.0.elements.is_empty() {
            ast::Pattern {
                elements: vec![ast::PatternElement::Placeable {
                    expression: ast::Expression::Inline(ast::InlineExpression::StringLiteral {
                        value: String::new(),
                    }),
                }],
            }
        } else {
            pattern.0
        };
        let (value, attributes) = entries.entry((form.term, form.name)).or_default();
        if let Some(name) = form.attribute {
            attributes.push(ast::Attribute {
                id: ast::Identifier { name },
                value: pattern,
            });
        } else {
            *value = Some(pattern);
        }
    }
    let mut body = Vec::new();
    for ((term, name), (value, attributes)) in entries {
        let id = ast::Identifier { name };
        body.push(if term {
            ast::Entry::Term(ast::Term {
                id,
                value: value.ok_or(CatalogError::InvalidMessage)?,
                attributes,
                comment: None,
            })
        } else {
            ast::Entry::Message(ast::Message {
                id,
                value,
                attributes,
                comment: None,
            })
        });
    }
    let source = serializer::serialize(&ast::Resource { body });
    parse_bundle(&locale.to_string(), &source).map_err(|_| CatalogError::InvalidMessage)
}

fn bind(
    bindings: &mut BTreeMap<String, BindingSource>,
    name: &str,
    source: &BindingSource,
) -> Result<(), CatalogError> {
    if !identifier(name)
        || BindingSource::standard_argument(name).is_some_and(|s| &s != source)
        || bindings
            .insert(name.to_owned(), source.clone())
            .is_some_and(|s| &s != source)
    {
        return Err(CatalogError::InvalidMessage);
    }
    Ok(())
}

fn closure(
    root: &NativeReference,
    graph: &Dependencies,
    messages: &BTreeMap<String, LocalizedMessage>,
    inline: Option<(&PatternDependencies, &BTreeMap<String, BindingSource>)>,
) -> Result<BTreeMap<String, BindingSource>, CatalogError> {
    let mut bindings = BTreeMap::new();
    let mut arguments = BTreeSet::new();
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    // Native terms resolve their own parameters. Traverse all branches for references/cycles
    // while keeping term-local variables out of the enclosing message's argument map.
    let mut work = vec![(root.clone(), false, false)];
    while let Some((form, term_scope, finish)) = work.pop() {
        let state = (form.clone(), term_scope);
        if finish {
            visiting.remove(&form);
            complete.insert(state);
            continue;
        }
        if complete.contains(&state) {
            continue;
        }
        if !visiting.insert(form.clone()) {
            return Err(CatalogError::InvalidMessage);
        }
        let fragment = inline.filter(|_| &form == root);
        let deps = fragment
            .map(|(deps, _)| deps)
            .or_else(|| graph.get(&form))
            .ok_or(CatalogError::InvalidMessage)?;
        if deps.functions.iter().any(|name| name != "NUMBER") {
            return Err(CatalogError::InvalidMessage);
        }
        if !term_scope {
            arguments.extend(deps.arguments.iter().cloned());
            if let Some(declared) = fragment
                .map(|(_, declared)| declared)
                .or_else(|| messages.get(&form.name).map(|m| &m.bindings))
            {
                for (name, source) in declared {
                    bind(&mut bindings, name, source)?;
                }
            }
        }
        work.push((form, term_scope, true));
        work.extend(
            deps.references
                .iter()
                .map(|next| (next.clone(), term_scope || next.term, false)),
        );
    }
    let builtin = REQUIRED_IDS
        .contains(&root.name.as_str())
        .then(|| required_sample_args(&root.name));
    for name in &arguments {
        if let Some(source) = BindingSource::standard_argument(name) {
            bind(&mut bindings, name, &source)?;
        } else if !bindings.contains_key(name)
            && builtin
                .as_ref()
                .is_none_or(|args| args.get(name.clone()).is_none())
        {
            return Err(CatalogError::InvalidMessage);
        }
    }
    bindings.retain(|name, _| arguments.contains(name));
    Ok(bindings)
}

// Isolate a failing dependency before invalidating roots which refer to it.
// Walk native helper values/terms too, since they need not be public roots themselves.
fn repair_first(invalid: &BTreeSet<NativeReference>, graph: &Dependencies) -> NativeReference {
    let mut current = invalid.iter().next().expect("nonempty failures").clone();
    let mut followed = BTreeSet::new();
    loop {
        followed.insert(current.clone());
        let mut seen = BTreeSet::from([current.clone()]);
        let mut work = vec![current.clone()];
        let mut dependency = None;
        while let Some(form) = work.pop() {
            for next in graph.get(&form).into_iter().flat_map(|d| &d.references) {
                if !seen.insert(next.clone()) {
                    continue;
                }
                if invalid.contains(next) && !followed.contains(next) {
                    dependency = Some(next.clone());
                    break;
                }
                work.push(next.clone());
            }
            if dependency.is_some() {
                break;
            }
        }
        let Some(next) = dependency else {
            return current;
        };
        current = next;
    }
}

fn cyclic(form: &NativeReference, graph: &Dependencies) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![form];
    while let Some(node) = work.pop() {
        for next in graph.get(node).into_iter().flat_map(|d| &d.references) {
            if next == form {
                return true;
            }
            if seen.insert(next) {
                work.push(next);
            }
        }
    }
    false
}

fn playable_attribute(attribute: &str, output: &str) -> bool {
    output.len() <= super::MAX_MESSAGE_BYTES
        && !output.contains('\0')
        && (attribute != "morse" || super::audible_morse(output))
}

impl MessageCatalog {
    /// Add effective JSON forms above installed assets, preparing each reference inside its
    /// actual locale bundle. Return the one argument map needed by each named format call.
    pub fn project_locales(
        self,
        locale: &LanguageIdentifier,
        messages: &BTreeMap<String, LocalizedMessage>,
    ) -> Result<(Self, MessageBindings), CatalogError> {
        self.project_message_sources(locale, messages, &BTreeSet::new(), &BTreeMap::new())
            .map(|(catalog, bindings, _)| (catalog, bindings))
    }

    /// Remove replaced media/composition IDs from the native text namespace before link checks.
    pub fn project_message_sources(
        mut self,
        locale: &LanguageIdentifier,
        messages: &BTreeMap<String, LocalizedMessage>,
        media: &BTreeSet<String>,
        previous: &BTreeMap<String, LocalizedMessage>,
    ) -> Result<(Self, MessageBindings, Vec<RejectedAttribute>), CatalogError> {
        // A projected layer contains a candidate's authored messages; only pristine installed
        // resources may seed the next candidate. Dependency graphs are installed on projection.
        if self.english.dependencies.get().is_some() {
            return Err(CatalogError::InvalidMessage);
        }
        let english: LanguageIdentifier = "en-US".parse().expect("English locale");
        let mut bindings = MessageBindings::new();
        let mut layers = Vec::new();
        let mut rejected = Vec::new();
        // Check optional locales even when a different port language is currently selected.
        let languages = messages
            .values()
            .flat_map(|m| m.locales.keys().cloned())
            .chain([locale.clone()])
            .filter(|lang| lang != &english)
            .collect::<BTreeSet<_>>();
        let roots = messages
            .keys()
            .map(String::as_str)
            .chain(REQUIRED_IDS.iter().copied())
            .collect::<BTreeSet<_>>();
        for lang in std::iter::once(&english).chain(languages.iter()) {
            let required = lang == &english;
            let mut forms = Forms::new();
            let mut fallback = BTreeMap::<NativeReference, Vec<NativePattern>>::new();
            let mut lower = Vec::new();
            let mut authored = BTreeSet::new();
            let mut dropped = BTreeSet::new();
            for layer in std::iter::once(&self.english)
                .chain(&self.overlays)
                .filter(|layer| layer.bundle.locales.first() == Some(lang))
            {
                if !forms.is_empty() {
                    lower.push((forms.clone(), false));
                }
                let resource = parser::parse_runtime(layer.resource.source().to_owned())
                    .map_err(|_| CatalogError::InvalidMessage)?;
                for (form, pattern) in installed_forms(resource) {
                    if !form.term && media.contains(&form.name) {
                        continue;
                    }
                    if let Some(previous) = forms.insert(form.clone(), pattern) {
                        fallback.entry(form).or_default().push(previous);
                    }
                }
            }
            if !forms.is_empty() {
                lower.push((forms.clone(), false));
            }
            let mut inherited_forms = forms.clone();
            for (name, message) in previous {
                if let Some(translations) = message.locales.get(lang) {
                    for (attribute, pattern) in translations {
                        inherited_forms.insert(key(name, Some(attribute), false), pattern.clone());
                    }
                }
            }
            if !previous.is_empty() {
                lower.push((inherited_forms, true));
            }
            for (id, message) in messages {
                if !identifier(id) {
                    return Err(CatalogError::InvalidMessage);
                }
                for (name, source) in &message.bindings {
                    bind(&mut BTreeMap::new(), name, source)?;
                }
                if let Some(translations) = message.locales.get(lang) {
                    for (attribute, pattern) in translations {
                        if !ATTRIBUTES.contains(&attribute.as_str()) {
                            return Err(CatalogError::InvalidMessage);
                        }
                        let form = key(id, Some(attribute), false);
                        authored.insert(form.clone());
                        if let Some(old) = previous
                            .get(id)
                            .and_then(|m| m.locales.get(lang))
                            .and_then(|m| m.get(attribute))
                            && old != pattern
                        {
                            if let Some(asset) = forms.insert(form.clone(), old.clone()) {
                                fallback.entry(form.clone()).or_default().push(asset);
                            }
                        }
                        if let Some(previous) = forms.insert(form.clone(), pattern.clone()) {
                            fallback.entry(form).or_default().push(previous);
                        }
                    }
                }
            }
            let mut graph = dependencies(&forms);
            loop {
                let checked_layer = bundle(lang, forms.clone())?;
                let mut invalid = BTreeSet::new();
                let mut attempt = bindings.clone();
                for &id in &roots {
                    for attribute in ATTRIBUTES {
                        let root = key(id, Some(attribute), false);
                        if !required && !forms.contains_key(&root) {
                            continue;
                        }
                        let checked = closure(&root, &graph, messages, None).and_then(|sources| {
                            let mut args = required_sample_args(id);
                            for (name, source) in &sources {
                                if matches!(source, BindingSource::Number(_)) {
                                    args.set(name.clone(), 1.0);
                                } else {
                                    args.set(name.clone(), "X");
                                }
                            }
                            if forms.get(&root).is_none_or(|pattern| {
                                // The shipped unit suffix intentionally yields an empty fragment for no units.
                                !pattern.static_forms_fit(
                                    attribute == "morse"
                                        && (id != "remote-unit" || authored.contains(&root)),
                                )
                            }) || super::format_attribute(
                                &checked_layer.bundle,
                                id,
                                attribute,
                                &args,
                            )
                            .is_none_or(|output| {
                                let empty_suffix = id == "remote-unit"
                                    && output.is_empty()
                                    && !authored.contains(&root);
                                !(empty_suffix || playable_attribute(attribute, &output))
                            }) {
                                return Err(CatalogError::InvalidMessage);
                            }
                            if required || lang == locale {
                                let target = attempt.entry(id.to_owned()).or_default();
                                for (name, source) in sources {
                                    bind(target, &name, &source)?;
                                }
                            }
                            Ok(())
                        });
                        if checked.is_err() {
                            invalid.insert(root);
                        }
                    }
                }
                if invalid.is_empty() {
                    bindings = attempt;
                    break;
                }
                // Non-public native helpers can themselves be optional admin overrides.
                // A missing attribute in such a helper is repaired at its defining form.
                let mut pending = invalid.iter().cloned().collect::<Vec<_>>();
                let mut seen = BTreeSet::new();
                while let Some(form) = pending.pop() {
                    if !seen.insert(form.clone()) {
                        continue;
                    }
                    let Some(deps) = graph.get(&form) else {
                        continue;
                    };
                    if fallback.get(&form).is_some_and(|rows| !rows.is_empty())
                        && (deps.references.iter().any(|next| !graph.contains_key(next))
                            || deps.functions.iter().any(|name| name != "NUMBER")
                            || cyclic(&form, &graph))
                    {
                        invalid.insert(form.clone());
                    }
                    pending.extend(deps.references.iter().cloned());
                }
                // Required authored English may depend on an optional package/admin overlay.
                // Repair the latter first and validate the original English source again.
                if required {
                    invalid.retain(|form| {
                        !authored.contains(form)
                            && fallback.get(form).is_some_and(|lower| !lower.is_empty())
                    });
                    if invalid.is_empty() {
                        return Err(CatalogError::InvalidEnglish);
                    }
                }
                {
                    let form = repair_first(&invalid, &graph);
                    if let Some(previous) = fallback.get_mut(&form).and_then(Vec::pop) {
                        graph.insert(form.clone(), previous.dependencies());
                        forms.insert(form.clone(), previous);
                    } else {
                        forms.remove(&form);
                        graph.remove(&form);
                    }
                    if authored.remove(&form) {
                        dropped.insert(form);
                    }
                    self.translation_warnings
                        .push("invalid optional Fluent attribute; using catalog fallback".into());
                }
            }
            for form in dropped {
                let name = form.name.clone();
                let attribute = form.attribute.as_ref().expect("JSON attribute").clone();
                let inherited = previous
                    .get(&name)
                    .and_then(|m| m.locales.get(lang))
                    .and_then(|m| m.get(&attribute))
                    .is_some_and(|p| Some(p) == forms.get(&form));
                rejected.push(RejectedAttribute {
                    name,
                    language: lang.clone(),
                    form: attribute,
                    inherited,
                });
            }
            if required || lang == locale {
                // Installed ordinary entries may use approved aliases without a JSON member.
                // Other installed helpers keep their caller-specific argument contract.
                for form in forms.keys().filter(|f| {
                    !f.term
                        && f.attribute
                            .as_deref()
                            .is_some_and(|a| ATTRIBUTES.contains(&a))
                        && !roots.contains(f.name.as_str())
                }) {
                    if let Ok(sources) = closure(form, &graph, messages, None) {
                        for (name, source) in sources {
                            bind(
                                bindings.entry(form.name.clone()).or_default(),
                                &name,
                                &source,
                            )?;
                        }
                    }
                }
                let mut layer = bundle(lang, forms.clone())?;
                let _ = layer.dependencies.set(graph);
                for (state, inherited) in lower
                    .into_iter()
                    .filter(|(state, inherited)| *inherited || state != &forms)
                {
                    let graph = dependencies(&state);
                    for form in state.keys().filter(|form| {
                        !form.term
                            && form
                                .attribute
                                .as_deref()
                                .is_some_and(|attr| ATTRIBUTES.contains(&attr))
                    }) {
                        if let Ok(sources) = closure(
                            form,
                            &graph,
                            if inherited { previous } else { messages },
                            None,
                        ) {
                            let fallback = (if inherited {
                                &mut self.inherited_bindings
                            } else {
                                &mut self.fallback_bindings
                            })
                            .entry(form.name.clone())
                            .or_default();
                            for (name, source) in sources {
                                bind(fallback, &name, &source)?;
                            }
                        }
                    }
                    let mut lower = bundle(lang, state)?;
                    lower.inherited = inherited;
                    let _ = lower.dependencies.set(graph);
                    layer.lower.push(lower);
                }
                layers.push(layer);
            }
        }
        self.inherited_definitions = previous
            .iter()
            .map(|(id, m)| {
                (
                    id.clone(),
                    LocalizedMessage {
                        bindings: m.bindings.clone(),
                        ..Default::default()
                    },
                )
            })
            .collect();
        self.english = layers.remove(0);
        self.overlays = layers;
        Ok((self, bindings, rejected))
    }
}

#[cfg(test)]
#[path = "../tests/projection.rs"]
mod tests;

/// A separately compiled text-only fragment and its checked per-attempt argument sources.
#[derive(Clone)]
pub struct CompiledText {
    resource: std::sync::Arc<fluent_bundle::FluentResource>,
    languages: BTreeSet<LanguageIdentifier>,
    /// Whether every static choice is suitable for Morse.
    pub static_morse: bool,
    /// Dependencies of lower installed forms.
    pub fallback_bindings: BTreeMap<String, BindingSource>,
    /// Dependencies in the supplied inherited declaration.
    pub inherited_bindings: BTreeMap<String, BindingSource>,
    /// Sources reached by this fragment's native references.
    pub bindings: BTreeMap<String, BindingSource>,
}

impl CompiledText {
    /// Return the checked inline pattern in an eligible catalog language.
    pub(super) fn pattern_for(&self, language: &LanguageIdentifier) -> Option<&ast::Pattern<&str>> {
        if !self.languages.contains(language) {
            return None;
        }
        self.resource
            .get_entry(0)
            .and_then(message_entry)
            .and_then(|message| message.value.as_ref())
    }
}

fn message_entry<S>(entry: &ast::Entry<S>) -> Option<&ast::Message<S>> {
    match entry {
        ast::Entry::Message(message) => Some(message),
        _ => None,
    }
}

impl std::fmt::Debug for CompiledText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CompiledText")
    }
}
impl PartialEq for CompiledText {
    fn eq(&self, other: &Self) -> bool {
        self.resource.source() == other.resource.source()
            && self.languages == other.languages
            && self.bindings == other.bindings
            && self.fallback_bindings == other.fallback_bindings
            && self.inherited_bindings == other.inherited_bindings
    }
}
impl Eq for CompiledText {}

impl MessageCatalog {
    /// Materialized English messages with all three native attributes.
    pub fn named_ids(&self) -> impl Iterator<Item = &str> {
        self.english
            .resource
            .entries()
            .filter_map(message_entry)
            .filter_map(|message| {
                ATTRIBUTES
                    .iter()
                    .all(|attr| message.attributes.iter().any(|a| a.id.name == *attr))
                    .then_some(message.id.name)
            })
    }

    /// Compile an ordinary textual part against the projected English and selected-locale
    /// bundles. A missing optional native reference can use the whole English form.
    pub fn compile_text(
        &self,
        pattern: NativePattern,
        declared: &BTreeMap<String, BindingSource>,
        messages: &BTreeMap<String, LocalizedMessage>,
    ) -> Result<CompiledText, CatalogError> {
        if !pattern.static_forms_fit(false) {
            return Err(CatalogError::InvalidMessage);
        }
        let mut bindings = BTreeMap::new();
        let deps = pattern.dependencies();
        let mut fallback_bindings = BTreeMap::new();
        let mut inherited_bindings = BTreeMap::new();
        let mut languages = BTreeSet::new();
        let root = key("", None, false);
        for (index, layer) in std::iter::once(&self.english)
            .chain(&self.overlays)
            .enumerate()
        {
            let graph = layer
                .dependencies
                .get()
                .ok_or(CatalogError::InvalidMessage)?;
            for previous in &layer.lower {
                let old = previous.dependencies.get().expect("projected fallback");
                if let Ok(sources) = closure(
                    &root,
                    old,
                    if previous.inherited {
                        &self.inherited_definitions
                    } else {
                        messages
                    },
                    Some((&deps, declared)),
                ) {
                    for (name, source) in sources {
                        bind(
                            if previous.inherited {
                                &mut inherited_bindings
                            } else {
                                &mut fallback_bindings
                            },
                            &name,
                            &source,
                        )?;
                    }
                }
            }
            match closure(&root, graph, messages, Some((&deps, declared))) {
                Ok(sources) => {
                    for (name, source) in &sources {
                        bind(&mut bindings, name, source)?;
                    }
                    languages.extend(layer.bundle.locales.first().cloned());
                }
                Err(e) if index == 0 => return Err(e),
                Err(_) => {}
            }
        }
        let static_morse = pattern.static_forms_fit(true);
        let mut value = pattern.0;
        if value.elements.is_empty() {
            value.elements.push(ast::PatternElement::Placeable {
                expression: ast::Expression::Inline(ast::InlineExpression::StringLiteral {
                    value: String::new(),
                }),
            });
        }
        let source = serializer::serialize(&ast::Resource {
            body: vec![ast::Entry::Message(ast::Message {
                id: ast::Identifier {
                    name: "fragment".into(),
                },
                value: Some(value),
                attributes: Vec::new(),
                comment: None,
            })],
        });
        let resource = fluent_bundle::FluentResource::try_new(source)
            .map_err(|_| CatalogError::InvalidMessage)?;
        Ok(CompiledText {
            resource: std::sync::Arc::new(resource),
            languages,
            static_morse,
            fallback_bindings,
            inherited_bindings,
            bindings,
        })
    }

    /// Format a native part in the existing catalog. Its bytes never enter a parser.
    pub fn format_text(
        &self,
        fragment: &CompiledText,
        args: &BTreeMap<String, super::MessageArgument>,
    ) -> Result<super::MessageForms, CatalogError> {
        self.format_text_for(fragment, args, false)
    }

    /// Render a fragment with optional spoken-form checks.
    pub fn format_text_for(
        &self,
        fragment: &CompiledText,
        args: &BTreeMap<String, super::MessageArgument>,
        spoken: bool,
    ) -> Result<super::MessageForms, CatalogError> {
        self.format_text_scoped(fragment, args, None, spoken, false)
    }

    /// Validate the English rendering before considering any translation.
    pub fn validate_fragment(
        &self,
        fragment: &CompiledText,
        args: &BTreeMap<String, super::MessageArgument>,
        spoken: bool,
    ) -> Result<super::MessageForms, CatalogError> {
        self.format_text_scoped(fragment, args, None, spoken, true)?;
        self.format_text_for(fragment, args, spoken)
    }

    /// Resolve each fallback with the arguments of its declaration scope.
    pub fn format_text_scoped(
        &self,
        fragment: &CompiledText,
        current: &BTreeMap<String, super::MessageArgument>,
        inherited: Option<&super::InheritedArguments>,
        spoken: bool,
        english_only: bool,
    ) -> Result<super::MessageForms, CatalogError> {
        self.format_candidates(
            english_only,
            |_| super::MAX_MESSAGE_BYTES,
            |layer, attribute| {
                let args = super::named_arguments(
                    if layer.inherited {
                        inherited.map_or(current, |site| &site.available)
                    } else {
                        current
                    },
                    attribute,
                );
                let bundle = &layer.bundle;
                let pattern = fragment.pattern_for(bundle.locales.first()?)?;
                super::format_candidate_pattern(
                    bundle,
                    pattern,
                    &args,
                    inherited.filter(|_| layer.inherited),
                    |text| !spoken || attribute != "morse" || super::audible_morse(text),
                )
            },
        )
    }
}
