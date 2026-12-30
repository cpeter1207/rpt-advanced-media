//! Independent control-plane Fluent ABI. No provider handle or callback is retained.
use crate::{
    ffi::*,
    messages::{
        CatalogError, InstalledMessageSources, MessageArgument, MessageCatalog, MessageForms,
        patterns::identifier,
    },
};
use std::{collections::BTreeMap, ffi::c_void, ptr, slice, str};

#[cfg(test)]
#[path = "tests/catalog.rs"]
mod tests;

mod projection;

/// One opaque catalog v1 handle, optionally linked to authored forms.
struct Catalog {
    renderer: MessageCatalog,
    linked: Option<projection::Linked>,
}

impl Catalog {
    fn prepared(renderer: Result<MessageCatalog, CatalogError>) -> Result<Self, i32> {
        Ok(Self {
            renderer: renderer.map_err(code)?,
            linked: None,
        })
    }
}

const INVALID: i32 = RPTADV_CATALOG_INVALID_REQUEST;

fn code(error: CatalogError) -> i32 {
    match error {
        CatalogError::InvalidEnglish => RPTADV_CATALOG_INVALID_ENGLISH,
        CatalogError::OutputTooLong => RPTADV_CATALOG_TOO_LONG,
        CatalogError::InvalidMessage | CatalogError::InvalidSymbol => {
            RPTADV_CATALOG_INVALID_MESSAGE
        }
    }
}

/// Borrow a caller-provided array, accepting a null pointer only with zero length.
unsafe fn borrowed<'a, T>(data: *const T, len: usize) -> Result<&'a [T], i32> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() || len > isize::MAX as usize / size_of::<T>() {
        return Err(INVALID);
    }
    // SAFETY: nonempty input is one aligned, initialized allocation live for the call.
    Ok(unsafe { slice::from_raw_parts(data, len) })
}

unsafe fn text(view: &rptadv_catalog_text) -> Result<&str, i32> {
    // SAFETY: all input text spans use the array lifetime contract above.
    str::from_utf8(unsafe { borrowed(view.data, view.len)? }).map_err(|_| INVALID)
}

fn view(text: &str) -> rptadv_catalog_text {
    rptadv_catalog_text {
        data: text.as_ptr(),
        len: text.len(),
    }
}

/// Publish a complete handle or clear the caller's slot even on validation failure.
unsafe fn transfer<T>(out: *mut *mut c_void, create: impl FnOnce() -> Result<T, i32>) -> i32 {
    if out.is_null() {
        return INVALID;
    }
    // SAFETY: the slot is exclusive, writable and separate from all inputs.
    unsafe { out.write(ptr::null_mut()) };
    match create() {
        Ok(value) => {
            // SAFETY: ownership passes to the caller, which must use the matching destructor.
            unsafe { out.write(Box::into_raw(Box::new(value)).cast()) };
            RPTADV_CATALOG_OK
        }
        Err(code) => code,
    }
}

unsafe extern "C" fn capture(out: *mut *mut c_void) -> i32 {
    // SAFETY: the host supplies one exclusive slot for a snapshot.
    unsafe { transfer(out, || Ok(InstalledMessageSources::capture())) }
}

unsafe extern "C" fn release(snapshot: *mut c_void) {
    if !snapshot.is_null() {
        // SAFETY: only a quiescent snapshot from capture may be returned here, once.
        drop(unsafe { Box::from_raw(snapshot.cast::<InstalledMessageSources>()) });
    }
}

unsafe extern "C" fn prepare(
    snapshot: *const c_void,
    locale: rptadv_catalog_text,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the host borrows a live snapshot and its chosen locale until return.
    unsafe {
        transfer(out, || {
            let sources = snapshot
                .cast::<InstalledMessageSources>()
                .as_ref()
                .ok_or(INVALID)?;
            let locale = text(&locale)?;
            Catalog::prepared(sources.catalog(locale))
        })
    }
}

unsafe extern "C" fn from_sources(
    locale: rptadv_catalog_text,
    english: rptadv_catalog_text,
    translation: rptadv_catalog_text,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the three input spans remain valid until the owned catalog has been prepared.
    unsafe {
        transfer(out, || {
            let english = str::from_utf8(borrowed(english.data, english.len)?)
                .map_err(|_| RPTADV_CATALOG_INVALID_ENGLISH)?;
            let optional = text(&translation)?;
            let locale = text(&locale)?;
            Catalog::prepared(MessageCatalog::from_sources(
                locale,
                english,
                (!translation.data.is_null()).then_some(optional),
            ))
        })
    }
}

unsafe extern "C" fn destroy(catalog: *mut c_void) {
    if !catalog.is_null() {
        // SAFETY: one quiescent catalog from prepare or from_sources is returned exactly once.
        drop(unsafe { Box::from_raw(catalog.cast::<Catalog>()) });
    }
}

unsafe extern "C" fn inspect(catalog: *const c_void, out: *mut rptadv_catalog_info) -> i32 {
    if catalog.is_null() || out.is_null() {
        return INVALID;
    }
    // SAFETY: the catalog is borrowed and the exclusive result slot is writable.
    let catalog = unsafe { &(*catalog.cast::<Catalog>()).renderer };
    unsafe {
        out.write(rptadv_catalog_info {
            warning_count: catalog.translation_warnings().len(),
            speech_is_english: u32::from(catalog.speech_is_english()),
        })
    };
    RPTADV_CATALOG_OK
}

unsafe extern "C" fn warning(
    catalog: *const c_void,
    index: usize,
    out: *mut rptadv_catalog_text,
) -> i32 {
    if catalog.is_null() || out.is_null() {
        return INVALID;
    }
    // SAFETY: diagnostics are immutable and live as long as the borrowed catalog.
    let catalog = unsafe { &(*catalog.cast::<Catalog>()).renderer };
    let Some(message) = catalog.translation_warnings().get(index) else {
        return INVALID;
    };
    // SAFETY: out addresses one exclusive text slot.
    unsafe { out.write(view(message)) };
    RPTADV_CATALOG_OK
}

/// Convert the selected argument payload. Never interpret a value as a pattern.
unsafe fn argument(arg: &rptadv_catalog_argument) -> Result<MessageArgument, i32> {
    match arg.kind {
        RPTADV_CATALOG_NUMBER if arg.number.is_finite() => Ok(MessageArgument::Number(arg.number)),
        // SAFETY: a forms argument provides three valid spans for this call.
        RPTADV_CATALOG_FORMS => unsafe {
            Ok(MessageArgument::Forms(MessageForms {
                text: text(&arg.forms.text)?.into(),
                tts: text(&arg.forms.tts)?.into(),
                morse: text(&arg.forms.morse)?.into(),
            }))
        },
        _ => Err(INVALID),
    }
}

unsafe fn arguments(
    args: *const rptadv_catalog_argument,
    count: usize,
) -> Result<BTreeMap<String, MessageArgument>, i32> {
    // SAFETY: the array and all selected spans are borrowed for this call.
    let mut values = BTreeMap::new();
    for arg in unsafe { borrowed(args, count)? } {
        let key = unsafe { text(&arg.name)? };
        if !identifier(key)
            || values
                .insert(key.into(), unsafe { argument(arg)? })
                .is_some()
        {
            return Err(INVALID);
        }
    }
    Ok(values)
}

/// Only recognized, previously bounded inputs increase the literal budget.
/// Selector values such as direction or position never enlarge it.
fn compose(
    renderer: &MessageCatalog,
    id: &str,
    args: &BTreeMap<String, MessageArgument>,
) -> Result<MessageForms, i32> {
    use crate::messages::{MAX_MESSAGE_BYTES, named_arguments};
    let forms = |name: &str| match args.get(name) {
        Some(MessageArgument::Forms(value)) => Ok(value),
        _ => Err(INVALID),
    };
    let (left, right) = match id {
        "incoming-text" => {
            let budget = MAX_MESSAGE_BYTES + forms("source")?.tts.len() + forms("body")?.text.len();
            return renderer
                .format_bounded_attributes(
                    id,
                    |attribute| named_arguments(args, attribute),
                    |_| budget,
                )
                .map_err(code);
        }
        "duration-join" => (forms("head")?, Some(forms("tail")?)),
        "repeater-timed-out" => (forms("duration")?, None),
        "scheduled-link-change" => {
            let target = forms("target")?;
            if [&target.text, &target.tts, &target.morse]
                .iter()
                .any(|v| v.len() > MAX_MESSAGE_BYTES)
            {
                return Err(RPTADV_CATALOG_TOO_LONG);
            }
            (target, Some(forms("time_remaining")?))
        }
        _ => return Err(INVALID),
    };
    renderer
        .format_bounded_attributes(
            id,
            |attribute| named_arguments(args, attribute),
            |attribute| {
                MAX_MESSAGE_BYTES
                    + left.attribute(attribute).len()
                    + right.map_or(0, |value| value.attribute(attribute).len())
            },
        )
        .map_err(code)
}

unsafe extern "C" fn format(
    catalog: *const c_void,
    id: rptadv_catalog_text,
    args: *const rptadv_catalog_argument,
    count: usize,
    sink: rptadv_catalog_sink,
    context: *mut c_void,
) -> i32 {
    // SAFETY: the caller retains the inputs and sink through this synchronous call.
    unsafe { render(catalog, id, args, count, sink, context, false) }
}

unsafe extern "C" fn format_bounded_attributes(
    catalog: *const c_void,
    id: rptadv_catalog_text,
    args: *const rptadv_catalog_argument,
    count: usize,
    sink: rptadv_catalog_sink,
    context: *mut c_void,
) -> i32 {
    // SAFETY: same borrowing contract as ordinary format.
    unsafe { render(catalog, id, args, count, sink, context, true) }
}

unsafe fn render(
    catalog: *const c_void,
    id: rptadv_catalog_text,
    args: *const rptadv_catalog_argument,
    count: usize,
    sink: rptadv_catalog_sink,
    context: *mut c_void,
    composed: bool,
) -> i32 {
    // SAFETY: the catalog, inputs and callback remain live for this call.
    unsafe {
        deliver(sink, context, || {
            let catalog = catalog.cast::<Catalog>().as_ref().ok_or(INVALID)?;
            let id = text(&id)?;
            if !identifier(id) {
                return Err(INVALID);
            }
            let values = arguments(args, count)?;
            if composed {
                compose(&catalog.renderer, id, &values)
            } else {
                catalog.renderer.format_named(id, &values).map_err(code)
            }
        })
    }
}

/// Copy all three forms through one borrowed callback only on success.
unsafe fn deliver(
    sink: rptadv_catalog_sink,
    context: *mut c_void,
    render: impl FnOnce() -> Result<MessageForms, i32>,
) -> i32 {
    let Some(sink) = sink else {
        return INVALID;
    };
    match render() {
        Err(code) => code,
        Ok(forms) => {
            // SAFETY: the caller supplied the callback/context pair. All three spans
            // are borrowed only until the callback returns.
            unsafe {
                sink(
                    context,
                    rptadv_catalog_forms {
                        text: view(&forms.text),
                        tts: view(&forms.tts),
                        morse: view(&forms.morse),
                    },
                )
            };
            RPTADV_CATALOG_OK
        }
    }
}

static API: rptadv_media_catalog_descriptor = rptadv_media_catalog_descriptor {
    struct_size: size_of::<rptadv_media_catalog_descriptor>() as u32,
    abi_version: RPTADV_MEDIA_CATALOG_ABI_VERSION,
    capability: *b"rptadv.catalog\0\0",
    capture: Some(capture),
    release: Some(release),
    prepare: Some(prepare),
    from_sources: Some(from_sources),
    destroy: Some(destroy),
    inspect: Some(inspect),
    warning: Some(warning),
    format: Some(format),
    format_bounded_attributes: Some(format_bounded_attributes),
};

/// Borrow the immutable catalog descriptor until the dynamic library is unloaded.
#[unsafe(no_mangle)]
pub extern "C" fn rptadv_media_catalog_descriptor_v1() -> *const rptadv_media_catalog_descriptor {
    ptr::addr_of!(API)
}
