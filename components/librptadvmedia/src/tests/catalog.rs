//! Drive the public table with the same checked language package as the renderer tests.
use super::*;
use crate::messages::ENGLISH;

fn api() -> &'static rptadv_media_catalog_descriptor {
    // SAFETY: the immutable descriptor lives for the lifetime of this executable.
    unsafe { &*rptadv_media_catalog_descriptor_v1() }
}

const NONE: rptadv_catalog_text = rptadv_catalog_text {
    data: ptr::null(),
    len: 0,
};
const fn span(value: &str) -> rptadv_catalog_text {
    rptadv_catalog_text {
        data: value.as_ptr(),
        len: value.len(),
    }
}
fn plain(value: &str) -> rptadv_catalog_forms {
    rptadv_catalog_forms {
        text: span(value),
        tts: span(value),
        morse: span(value),
    }
}
unsafe extern "C" fn collect(context: *mut c_void, forms: rptadv_catalog_forms) {
    // SAFETY: tests supply an exclusive vector and copy all bytes before returning.
    let values = unsafe { &mut *context.cast::<Vec<[String; 3]>>() };
    values.push([forms.text, forms.tts, forms.morse].map(|s| {
        let bytes = unsafe { std::slice::from_raw_parts(s.data, s.len) };
        std::str::from_utf8(bytes).unwrap().to_owned()
    }));
}
fn format(
    catalog: *const c_void,
    id: &str,
    args: &[rptadv_catalog_argument],
) -> Result<[String; 3], i32> {
    render(catalog, id, args, false)
}
fn render(
    catalog: *const c_void,
    id: &str,
    args: &[rptadv_catalog_argument],
    composed: bool,
) -> Result<[String; 3], i32> {
    let operation = if composed {
        api().format_bounded_attributes
    } else {
        api().format
    };
    let mut output: Vec<[String; 3]> = Vec::new();
    let code = unsafe {
        operation.unwrap()(
            catalog,
            span(id),
            args.as_ptr(),
            args.len(),
            Some(collect),
            ptr::from_mut(&mut output).cast(),
        )
    };
    if code == RPTADV_CATALOG_OK {
        assert_eq!(output.len(), 1);
        Ok(output.pop().unwrap())
    } else {
        assert!(output.is_empty());
        Err(code)
    }
}

#[test]
fn composed_forms_allow_only_their_own_inputs_and_one_literal() {
    let mut slot = ptr::null_mut();
    let prepare = |slot: &mut *mut c_void, source: &str| {
        assert_eq!(
            unsafe { api().from_sources.unwrap()(span("en-US"), span(source), NONE, slot) },
            0
        );
    };
    prepare(&mut slot, ENGLISH);
    let arg = |name: &str, value: &str| rptadv_catalog_argument {
        name: span(name),
        kind: RPTADV_CATALOG_FORMS,
        number: 0.0,
        forms: plain(value),
    };
    let body = "é".repeat(2048);
    let mut source = arg("source", "2000");
    source.forms.tts = span("2,0,0,0");
    let args = [source, arg("kind", "node"), arg("body", &body)];
    assert_eq!(
        format(slot, "incoming-text", &args),
        Err(RPTADV_CATALOG_TOO_LONG)
    );
    let text = render(slot, "incoming-text", &args, true).unwrap();
    assert_eq!(text[1], format!("Node 2,0,0,0 says: {body}"));
    let piece = "x".repeat(127);
    let mut head = arg("head", &piece);
    head.forms.tts = span("one");
    let tail = arg("tail", "second");
    let more = [head, tail, arg("position", "more")];
    let duration = render(slot, "duration-join", &more, true).unwrap();
    assert!(duration[0].len() > 127);
    let mut joined = arg("duration", &duration[0]);
    joined.forms.tts = span(&duration[1]);
    joined.forms.morse = span(&duration[2]);
    let timeout = render(slot, "repeater-timed-out", &[joined], true).unwrap();
    assert_eq!(
        timeout[0],
        format!("Repeater timed out after {}.", duration[0])
    );
    assert_eq!(
        timeout[1],
        format!("Repeater timed out after {}.", duration[1])
    );
    joined.name = span("time_remaining");
    let mut warning = [arg("target", &piece), arg("direction", "connect"), joined];
    assert!(render(slot, "scheduled-link-change", &warning, true).unwrap()[0].contains(&piece));
    warning[0].forms.tts = span(&body);
    assert_eq!(
        render(slot, "scheduled-link-change", &warning, true),
        Err(RPTADV_CATALOG_TOO_LONG)
    );
    assert_eq!(render(slot, "no-links", &[], true), Err(INVALID));
    assert_eq!(render(slot, "repeater-timed-out", &[], true), Err(INVALID));
    let mut wrong = arg("duration", "");
    wrong.kind = RPTADV_CATALOG_NUMBER;
    assert_eq!(
        render(slot, "repeater-timed-out", &[wrong], true),
        Err(INVALID)
    );
    unsafe { api().destroy.unwrap()(slot) };
    let oversized = ENGLISH.replace(
        "*[more] { $head }, { $tail }",
        &format!("*[more] {}", "E".repeat(512)),
    );
    prepare(&mut slot, &oversized);
    assert_eq!(
        render(slot, "duration-join", &more, true),
        Err(RPTADV_CATALOG_TOO_LONG)
    );
    unsafe { api().destroy.unwrap()(slot) };
}

#[test]
fn catalog_descriptor_prepares_independent_generations_and_reports_optional_warnings() {
    let a = api();
    assert_eq!(a.struct_size as usize, size_of_val(a));
    assert_eq!(a.abi_version, 1);
    assert_eq!(a.capability, *b"rptadv.catalog\0\0");
    let mut snapshot = ptr::null_mut();
    let mut english = ptr::null_mut();
    let mut fallback = ptr::null_mut();
    unsafe {
        assert_eq!(a.capture.unwrap()(&mut snapshot), 0);
        assert!(!snapshot.is_null());
        assert_eq!(a.prepare.unwrap()(snapshot, span("en-US"), &mut english), 0);
        assert_eq!(
            a.prepare.unwrap()(snapshot, span("fr-CA"), &mut fallback),
            0
        );
        a.release.unwrap()(snapshot);
        let mut info = rptadv_catalog_info {
            speech_is_english: 0,
            warning_count: usize::MAX,
        };
        assert_eq!(a.inspect.unwrap()(english, &mut info), 0);
        assert_eq!(info.warning_count, 0);
        assert_eq!(info.speech_is_english, 1);
        assert_eq!(a.inspect.unwrap()(fallback, &mut info), 0);
        assert_eq!(info.warning_count, 1);
        let mut diagnostic = NONE;
        assert_eq!(a.warning.unwrap()(fallback, 0, &mut diagnostic), 0);
        assert_eq!(
            std::slice::from_raw_parts(diagnostic.data, diagnostic.len),
            b"catalog unavailable"
        );
        let baseline = format(english, "no-links", &[]).unwrap();
        a.destroy.unwrap()(english);
        assert_eq!(format(fallback, "no-links", &[]).unwrap(), baseline);
        a.destroy.unwrap()(fallback);
    }
}

#[test]
fn supplied_pack_is_independent_and_retains_numeric_and_separate_audience_arguments() {
    let mut catalog = ptr::null_mut();
    let mut info = rptadv_catalog_info {
        speech_is_english: 1,
        warning_count: 0,
    };
    let custom = String::from("voice-unread =\n    .text = { $callsign } : { $count }");
    let a = api();
    unsafe {
        assert_eq!(
            a.from_sources.unwrap()(span("fr-CA"), span(ENGLISH), span(&custom), &mut catalog),
            0
        );
        drop(custom);
        assert_eq!(a.inspect.unwrap()(catalog, &mut info), 0);
        assert_eq!(info.speech_is_english, 0);
        assert!(info.warning_count > 0);
    }
    let person = rptadv_catalog_argument {
        name: span("callsign"),
        kind: RPTADV_CATALOG_FORMS,
        number: 0.0,
        forms: rptadv_catalog_forms {
            text: span("{ $count }"),
            tts: span("K,1,A,B,C"),
            morse: span("K1ABC"),
        },
    };
    let count = rptadv_catalog_argument {
        name: span("count"),
        kind: RPTADV_CATALOG_NUMBER,
        number: 1.0,
        forms: plain(""),
    };
    let mut args = [person, count];
    for n in [1, 3] {
        args[1].number = f64::from(n);
        let forms = format(catalog, "voice-unread", &args).unwrap();
        assert_eq!(forms[0], format!("{{ $count }} : {n}"));
        let label = if n == 1 {
            "one new message."
        } else {
            "3 new messages."
        };
        assert_eq!(forms[1], format!("K,1,A,B,C has {label}"));
        assert_eq!(forms[2], format!("K1ABC has {label}"));
    }
    unsafe { a.destroy.unwrap()(catalog) };
}

#[test]
fn rejected_input_never_publishes_a_catalog_or_calls_a_sink() {
    let a = api();
    const INVALID: i32 = RPTADV_CATALOG_INVALID_REQUEST;
    let blank = ptr::null_mut();
    let bad = rptadv_catalog_text { len: 1, ..NONE };
    let invalid_utf8 = rptadv_catalog_text {
        data: b"\xff".as_ptr(),
        len: 1,
    };
    let oversized = rptadv_catalog_text {
        len: usize::MAX,
        ..span("x")
    };
    let mut slot = ptr::dangling_mut();
    let locale = span("en-US");
    let mut info = rptadv_catalog_info {
        speech_is_english: 0,
        warning_count: 0,
    };
    let mut diagnostic = NONE;
    unsafe {
        assert_eq!(a.capture.unwrap()(ptr::null_mut()), INVALID);
        assert_eq!(
            a.from_sources.unwrap()(locale, span(ENGLISH), NONE, ptr::null_mut()),
            INVALID
        );
        let mut snapshot = ptr::null_mut();
        assert_eq!(a.capture.unwrap()(&mut snapshot), 0);
        assert_eq!(
            a.prepare.unwrap()(snapshot, invalid_utf8, &mut slot),
            INVALID
        );
        assert!(slot.is_null());
        a.release.unwrap()(snapshot);
        assert_eq!(
            a.from_sources.unwrap()(locale, invalid_utf8, NONE, &mut slot),
            RPTADV_CATALOG_INVALID_ENGLISH
        );
        assert!(slot.is_null());
        a.release.unwrap()(blank);
        a.destroy.unwrap()(blank);
        assert_eq!(a.prepare.unwrap()(blank, locale, &mut slot), INVALID);
        assert!(slot.is_null());
        for invalid in [bad, invalid_utf8, oversized] {
            slot = ptr::dangling_mut();
            assert_eq!(
                a.from_sources.unwrap()(invalid, span(ENGLISH), NONE, &mut slot),
                INVALID
            );
            assert!(slot.is_null());
        }
        assert_eq!(
            a.from_sources.unwrap()(locale, span(ENGLISH), bad, &mut slot),
            INVALID
        );
        assert_eq!(
            a.from_sources.unwrap()(locale, NONE, NONE, &mut slot),
            RPTADV_CATALOG_INVALID_ENGLISH
        );
        assert!(slot.is_null());
        assert_eq!(
            a.from_sources.unwrap()(locale, span(ENGLISH), NONE, &mut slot),
            0
        );
        assert_eq!(a.inspect.unwrap()(blank, &mut info), INVALID);
        assert_eq!(a.inspect.unwrap()(slot, ptr::null_mut()), INVALID);
        assert_eq!(a.warning.unwrap()(blank, 0, &mut diagnostic), INVALID);
        assert_eq!(a.warning.unwrap()(slot, 0, ptr::null_mut()), INVALID);
        assert_eq!(a.warning.unwrap()(slot, 0, &mut diagnostic), INVALID);
        assert_eq!(
            a.format.unwrap()(slot, span("no-links"), ptr::null(), 0, None, blank),
            INVALID
        );
        assert_eq!(
            a.format.unwrap()(slot, span("no-links"), ptr::null(), 1, Some(collect), blank),
            INVALID
        );
    }
    let peer = rptadv_catalog_argument {
        name: span("peer"),
        kind: RPTADV_CATALOG_FORMS,
        number: 0.0,
        forms: plain("1000"),
    };
    assert_eq!(format(blank, "no-links", &[]), Err(INVALID));
    assert_eq!(format(slot, "bad id", &[]), Err(INVALID));
    assert_eq!(
        format(slot, "unknown", &[]),
        Err(RPTADV_CATALOG_INVALID_MESSAGE)
    );
    assert_eq!(
        format(slot, "peer-connected-local", &[peer, peer]),
        Err(INVALID)
    );
    for wrong in [
        rptadv_catalog_argument {
            name: span(""),
            ..peer
        },
        rptadv_catalog_argument { kind: 42, ..peer },
        rptadv_catalog_argument {
            kind: RPTADV_CATALOG_NUMBER,
            number: f64::NAN,
            ..peer
        },
        rptadv_catalog_argument {
            forms: rptadv_catalog_forms {
                morse: invalid_utf8,
                ..peer.forms
            },
            ..peer
        },
    ] {
        assert_eq!(format(slot, "peer-connected-local", &[wrong]), Err(INVALID));
    }
    let long = "x".repeat(128);
    let long_peer = rptadv_catalog_argument {
        forms: plain(&long),
        ..peer
    };
    assert_eq!(
        format(slot, "peer-connected-local", &[long_peer]),
        Err(RPTADV_CATALOG_TOO_LONG)
    );
    unsafe { a.destroy.unwrap()(slot) };
}

#[path = "projection_abi.rs"]
mod linking;
