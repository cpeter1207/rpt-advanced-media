//! Opaque pattern and fragment lifetimes over the same validated catalog as v1.
use super::*;
use crate::messages::{
    InheritedArguments,
    patterns::{CompositionPart, NativePattern},
    projection::{
        BindingSource, CompiledText, LocalizedMessage, MessageBindings, RejectedAttribute,
    },
};
use std::{collections::BTreeSet, sync::Arc};

type Aliases = BTreeMap<String, BindingSource>;
type Declarations = BTreeMap<String, LocalizedMessage>;

/// Effective declarations are already selected by the caller. Retain their
/// aliases for compiling subsequent fragments against the linked resources.
pub(super) struct Linked {
    generation: Arc<()>,
    declarations: Declarations,
    bindings: MessageBindings,
    rejected: Vec<RejectedAttribute>,
}

struct Fragment {
    generation: Arc<()>,
    text: CompiledText,
}

impl Catalog {
    fn projection(&self) -> Result<&Linked, i32> {
        self.linked.as_ref().ok_or(INVALID)
    }

    fn fragment<'a>(&self, fragment: &'a Fragment) -> Result<&'a CompiledText, i32> {
        // A retained token prevents address reuse even after the original
        // catalog is destroyed. Identical wording does not confer ownership.
        if !Arc::ptr_eq(&self.projection()?.generation, &fragment.generation) {
            return Err(INVALID);
        }
        Ok(&fragment.text)
    }
}

unsafe extern "C" fn parse(source: rptadv_catalog_text, out: *mut *mut c_void) -> i32 {
    // SAFETY: the input span and separate output slot are borrowed for this call.
    unsafe {
        transfer(out, || {
            NativePattern::parse(text(&source)?).map_err(|_| RPTADV_CATALOG_INVALID_MESSAGE)
        })
    }
}

unsafe extern "C" fn release_pattern(pattern: *mut c_void) {
    if !pattern.is_null() {
        // SAFETY: the caller returns one quiescent, owned pattern from parse.
        drop(unsafe { Box::from_raw(pattern.cast::<NativePattern>()) });
    }
}

unsafe extern "C" fn parts(
    pattern: *const c_void,
    sink: rptadv_projection_part_sink,
    context: *mut c_void,
) -> i32 {
    // SAFETY: the host borrows a live pattern and callback until return.
    let (Some(pattern), Some(sink)) = (unsafe { pattern.cast::<NativePattern>().as_ref() }, sink)
    else {
        return INVALID;
    };
    let Ok(parts) = pattern.clone().composition() else {
        return RPTADV_CATALOG_INVALID_MESSAGE;
    };
    for part in &parts {
        let (name, text) = match part {
            CompositionPart::Named(name) => (name.as_str(), ptr::null()),
            CompositionPart::Text(pattern) => ("", ptr::from_ref(pattern).cast()),
        };
        // SAFETY: parts and names remain borrowed for the synchronous visit.
        unsafe { sink(context, view(name), text) };
    }
    RPTADV_CATALOG_OK
}

unsafe fn key(value: &rptadv_catalog_text) -> Result<&str, i32> {
    // SAFETY: the caller lends initialized UTF-8 input for the duration of this call.
    let name = unsafe { text(value)? };
    identifier(name).then_some(name).ok_or(INVALID)
}

unsafe fn aliases(input: rptadv_projection_bindings) -> Result<Aliases, i32> {
    let mut result = Aliases::new();
    // SAFETY: names and identities are borrowed along with the input array.
    for binding in unsafe { borrowed(input.data, input.count)? } {
        let name = unsafe { key(&binding.name)? };
        let identity = unsafe { text(&binding.identity)? };
        let source = match binding.kind {
            RPTADV_PROJECTION_STANDARD => {
                BindingSource::standard_argument(identity).ok_or(INVALID)?
            }
            RPTADV_PROJECTION_NUMBER if !identity.is_empty() => {
                BindingSource::Number(identity.into())
            }
            _ => return Err(INVALID),
        };
        if result.insert(name.into(), source).is_some() {
            return Err(INVALID);
        }
    }
    Ok(result)
}

unsafe fn decode_messages(input: rptadv_projection_messages) -> Result<Declarations, i32> {
    let mut result = Declarations::new();
    // SAFETY: the host lends complete arrays and live patterns. All values
    // kept for linking are cloned before the call returns.
    for message in unsafe { borrowed(input.data, input.count)? } {
        let id = unsafe { key(&message.id)? };
        let mut item = LocalizedMessage {
            bindings: unsafe { aliases(message.aliases)? },
            ..Default::default()
        };
        for form in unsafe { borrowed(message.forms, message.count)? } {
            let locale = unsafe { text(&form.locale)? }
                .parse()
                .map_err(|_| INVALID)?;
            let attribute = unsafe { text(&form.attribute)? };
            if !matches!(attribute, "text" | "tts" | "morse") {
                return Err(INVALID);
            }
            let pattern =
                unsafe { form.pattern.cast::<NativePattern>().as_ref() }.ok_or(INVALID)?;
            if item
                .locales
                .entry(locale)
                .or_default()
                .insert(attribute.into(), pattern.clone())
                .is_some()
            {
                return Err(INVALID);
            }
        }
        if result.insert(id.into(), item).is_some() {
            return Err(INVALID);
        }
    }
    Ok(result)
}

unsafe fn link(candidate: Catalog, input: &rptadv_projection_input) -> Result<Catalog, i32> {
    // SAFETY: the authored language span lives through this call. It may differ
    // from the language originally selected for the installed resources.
    let locale = unsafe { text(&input.locale)? }
        .parse()
        .map_err(|_| INVALID)?;
    // SAFETY: both declaration scopes and the removed IDs stay live through linking.
    let mut declarations = unsafe { decode_messages(input.current)? };
    let inherited = unsafe { decode_messages(input.inherited)? };
    let mut media = BTreeSet::new();
    for id in unsafe { borrowed(input.media, input.media_count)? } {
        let id = unsafe { key(id)? };
        if declarations.contains_key(id) || !media.insert(id.into()) {
            return Err(INVALID);
        }
    }
    let (renderer, bindings, rejected) = candidate
        .renderer
        .project_message_sources(&locale, &declarations, &media, &inherited)
        .map_err(code)?;
    // Compiled resources now own the patterns. Future closure checks require
    // only the authorized binding identities for each declaration.
    for item in declarations.values_mut() {
        item.locales.clear();
    }
    Ok(Catalog {
        renderer,
        linked: Some(Linked {
            generation: Arc::new(()),
            declarations,
            bindings,
            rejected,
        }),
    })
}

unsafe extern "C" fn project(slot: *mut *mut c_void, input: *const rptadv_projection_input) -> i32 {
    // SAFETY: the caller exclusively transfers an unshared v1 candidate. Clear
    // its slot before linking so failures leave no dangling owner.
    let Some(slot) = (unsafe { slot.as_mut() }) else {
        return INVALID;
    };
    let candidate = *slot;
    if candidate.is_null() {
        return INVALID;
    }
    unsafe {
        transfer(slot, || {
            let owned = *Box::from_raw(candidate.cast::<Catalog>());
            link(owned, input.as_ref().ok_or(INVALID)?)
        })
    }
}

fn binding(name: &str, source: &BindingSource) -> rptadv_projection_binding {
    let (kind, identity) = match source {
        BindingSource::Standard(id) => (RPTADV_PROJECTION_STANDARD, id),
        BindingSource::Number(id) => (RPTADV_PROJECTION_NUMBER, id),
    };
    rptadv_projection_binding {
        name: view(name),
        kind,
        identity: view(identity),
    }
}

unsafe fn visit(
    catalog: &Catalog,
    fragment: Option<&Fragment>,
    visitor: &rptadv_projection_visitor,
) -> Result<(), i32> {
    let linked = catalog.projection()?;
    let emit = visitor.binding.ok_or(INVALID)?;
    let context = visitor.context;
    let send = |id: &str, scope, items: &Aliases| {
        for (name, source) in items {
            // SAFETY: callback inputs borrow immutable catalog or fragment data.
            unsafe { emit(context, view(id), scope, binding(name, source)) };
        }
    };
    if let Some(fragment) = fragment {
        let text = catalog.fragment(fragment)?;
        send("", RPTADV_PROJECTION_CURRENT, &text.bindings);
        send("", RPTADV_PROJECTION_FALLBACK, &text.fallback_bindings);
        send("", RPTADV_PROJECTION_INHERITED, &text.inherited_bindings);
    } else {
        let named = visitor.named.ok_or(INVALID)?;
        let rejected = visitor.rejected.ok_or(INVALID)?;
        for id in catalog.renderer.named_ids() {
            // SAFETY: the visitor borrows the message identifier until return.
            unsafe { named(context, view(id)) };
        }
        for (scope, messages) in [
            (RPTADV_PROJECTION_CURRENT, &linked.bindings),
            (
                RPTADV_PROJECTION_FALLBACK,
                &catalog.renderer.fallback_bindings,
            ),
            (
                RPTADV_PROJECTION_INHERITED,
                &catalog.renderer.inherited_bindings,
            ),
        ] {
            for (id, items) in messages {
                if items.is_empty()
                    && let Some(empty) = visitor.empty
                {
                    // SAFETY: the visitor borrows the identifier only until return.
                    unsafe { empty(context, view(id), scope) };
                }
                send(id, scope, items);
            }
        }
        for item in &linked.rejected {
            // SAFETY: the temporary language string lives through this callback.
            unsafe {
                rejected(
                    context,
                    view(&item.name),
                    view(&item.language.to_string()),
                    view(&item.form),
                    item.inherited.into(),
                )
            };
        }
    }
    Ok(())
}

unsafe extern "C" fn inspect(
    catalog: *const c_void,
    fragment: *const c_void,
    visitor: *const rptadv_projection_visitor,
) -> i32 {
    // SAFETY: non-null handles and callback table remain live throughout the visit.
    let (Some(catalog), Some(visitor)) = (unsafe { catalog.cast::<Catalog>().as_ref() }, unsafe {
        visitor.as_ref()
    }) else {
        return INVALID;
    };
    unsafe { visit(catalog, fragment.cast::<Fragment>().as_ref(), visitor) }
        .map_or_else(|e| e, |()| RPTADV_CATALOG_OK)
}

unsafe extern "C" fn compile(
    catalog: *const c_void,
    pattern: *const c_void,
    declared: rptadv_projection_bindings,
    morse: *mut u32,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: catalog and pattern are borrowed, and the host provides two
    // separate, exclusively writable outputs. Retain no borrowed addresses.
    unsafe {
        transfer(out, || {
            let morse = morse.as_mut().ok_or(INVALID)?;
            *morse = 0;
            let catalog = catalog.cast::<Catalog>().as_ref().ok_or(INVALID)?;
            let linked = catalog.projection()?;
            let pattern = pattern.cast::<NativePattern>().as_ref().ok_or(INVALID)?;
            let text = catalog
                .renderer
                .compile_text(pattern.clone(), &aliases(declared)?, &linked.declarations)
                .map_err(code)?;
            *morse = text.static_morse.into();
            Ok(Fragment {
                generation: linked.generation.clone(),
                text,
            })
        })
    }
}

unsafe extern "C" fn release_fragment(fragment: *mut c_void) {
    if !fragment.is_null() {
        // SAFETY: the host returns exactly one owned fragment from compile.
        drop(unsafe { Box::from_raw(fragment.cast::<Fragment>()) });
    }
}

unsafe fn inherited(input: &rptadv_projection_request) -> Result<InheritedArguments, i32> {
    // SAFETY: arguments and labels remain borrowed until the request completes.
    let available = unsafe { arguments(input.inherited.data, input.inherited.count)? };
    let mut unavailable = BTreeMap::new();
    for missing in unsafe { borrowed(input.missing, input.missing_count)? } {
        let name = unsafe { key(&missing.name)? };
        let label = unsafe { text(&missing.label)? };
        if unavailable.insert(name.into(), label.into()).is_some() {
            return Err(INVALID);
        }
    }
    Ok(InheritedArguments {
        available,
        unavailable,
    })
}

unsafe fn resolve(
    catalog: &Catalog,
    input: &rptadv_projection_request,
) -> Result<MessageForms, i32> {
    // Installed names work before linking. Fragments still require the owning generation.
    if input.spoken > 1 || input.validate > 1 {
        return Err(INVALID);
    }
    // SAFETY: all argument spans, IDs and any fragment are borrowed until return.
    let current = unsafe { arguments(input.current.data, input.current.count)? };
    let validate = input.validate == 1;
    let spoken = input.spoken == 1;
    let renderer = &catalog.renderer;
    if let Some(fragment) = unsafe { input.fragment.cast::<Fragment>().as_ref() } {
        if input.id.len != 0 {
            return Err(INVALID);
        }
        let fragment = catalog.fragment(fragment)?;
        if validate {
            renderer.validate_fragment(fragment, &current, spoken)
        } else {
            let inherited = unsafe { inherited(input)? };
            renderer.format_text_scoped(fragment, &current, Some(&inherited), spoken, false)
        }
    } else {
        let id = unsafe { key(&input.id)? };
        if validate {
            renderer.validate_named(id, &current)
        } else {
            let inherited = unsafe { inherited(input)? };
            renderer.format_named_scoped(id, &current, &inherited)
        }
    }
    .map_err(code)
}

unsafe extern "C" fn render(
    catalog: *const c_void,
    input: *const rptadv_projection_request,
    sink: rptadv_catalog_sink,
    context: *mut c_void,
) -> i32 {
    // SAFETY: the host keeps the immutable request, catalog and callback pair live.
    unsafe {
        deliver(sink, context, || {
            resolve(
                catalog.cast::<Catalog>().as_ref().ok_or(INVALID)?,
                input.as_ref().ok_or(INVALID)?,
            )
        })
    }
}

unsafe extern "C" fn clone_pattern(borrowed: *const c_void, out: *mut *mut c_void) -> i32 {
    // SAFETY: the caller retains the pattern during the call and owns the output slot.
    unsafe {
        transfer(out, || {
            borrowed
                .cast::<NativePattern>()
                .as_ref()
                .cloned()
                .ok_or(INVALID)
        })
    }
}

unsafe extern "C" fn pattern_eq(left: *const c_void, right: *const c_void) -> u32 {
    // SAFETY: both non-null patterns are borrowed until return.
    let pair = unsafe {
        left.cast::<NativePattern>()
            .as_ref()
            .zip(right.cast::<NativePattern>().as_ref())
    };
    pair.is_some_and(|(a, b)| a == b).into()
}

unsafe extern "C" fn fragment_eq(left: *const c_void, right: *const c_void) -> u32 {
    // SAFETY: both non-null fragments are borrowed until return. Equality
    // compares definitions. It cannot relax the generation check on use.
    let pair = unsafe {
        left.cast::<Fragment>()
            .as_ref()
            .zip(right.cast::<Fragment>().as_ref())
    };
    pair.is_some_and(|(a, b)| a.text == b.text).into()
}

unsafe extern "C" fn warmup(
    catalog: *const c_void,
    id: rptadv_catalog_text,
    fragment: *const c_void,
    sink: Option<unsafe extern "C" fn(*mut c_void, rptadv_catalog_text)>,
    context: *mut c_void,
) -> i32 {
    // SAFETY: the caller retains both handles, any ID and the sink until return.
    let (Some(catalog), Some(sink)) = (unsafe { catalog.cast::<Catalog>().as_ref() }, sink) else {
        return INVALID;
    };
    let cues = match (id.len, unsafe { fragment.cast::<Fragment>().as_ref() }) {
        (0, None) => catalog.renderer.clock_warmup(),
        (0, Some(fragment)) => {
            let Ok(text) = catalog.fragment(fragment) else {
                return INVALID;
            };
            catalog.renderer.experimental_static_fragment(text)
        }
        (_, None) => {
            let Ok(id) = (unsafe { key(&id) }) else {
                return INVALID;
            };
            catalog.renderer.experimental_static_tts(id)
        }
        (_, Some(_)) => return INVALID,
    };
    for cue in cues {
        // SAFETY: each borrowed UTF-8 span lives through the callback.
        unsafe { sink(context, view(&cue)) };
    }
    RPTADV_CATALOG_OK
}

static API: rptadv_media_projection_descriptor = rptadv_media_projection_descriptor {
    struct_size: size_of::<rptadv_media_projection_descriptor>() as u32,
    abi_version: RPTADV_MEDIA_PROJECTION_ABI_VERSION,
    capability: *b"rptadv.project\0\0",
    parse: Some(parse),
    release_pattern: Some(release_pattern),
    parts: Some(parts),
    project: Some(project),
    inspect: Some(inspect),
    compile: Some(compile),
    release_fragment: Some(release_fragment),
    render: Some(render),
    fragment_eq: Some(fragment_eq),
    warmup: Some(warmup),
    clone_pattern: Some(clone_pattern),
    pattern_eq: Some(pattern_eq),
};

/// Borrow the immutable projection table while the library is loaded.
#[unsafe(no_mangle)]
pub extern "C" fn rptadv_media_projection_descriptor_v1()
-> *const rptadv_media_projection_descriptor {
    ptr::addr_of!(API)
}
