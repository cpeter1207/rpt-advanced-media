//! The same projected and inherited forms through the installed descriptor types.
use super::*;

fn table() -> &'static rptadv_media_projection_descriptor {
    unsafe { &*super::super::projection::rptadv_media_projection_descriptor_v1() }
}

type Handle = *mut c_void;
const EMPTY_INPUT: rptadv_projection_input = rptadv_projection_input {
    locale: span("en-US"),
    current: rptadv_projection_messages {
        data: ptr::null(),
        count: 0,
    },
    inherited: rptadv_projection_messages {
        data: ptr::null(),
        count: 0,
    },
    media: ptr::null(),
    media_count: 0,
};
const EMPTY_ARGS: rptadv_projection_arguments = rptadv_projection_arguments {
    data: ptr::null(),
    count: 0,
};
const REQUEST: rptadv_projection_request = rptadv_projection_request {
    id: NONE,
    fragment: ptr::null(),
    spoken: 0,
    validate: 0,
    current: EMPTY_ARGS,
    inherited: EMPTY_ARGS,
    missing: ptr::null(),
    missing_count: 0,
};

fn bindings(list: &[rptadv_projection_binding]) -> rptadv_projection_bindings {
    rptadv_projection_bindings {
        data: list.as_ptr(),
        count: list.len(),
    }
}
fn reading(identity: &str) -> rptadv_projection_binding {
    rptadv_projection_binding {
        name: span("reading"),
        kind: RPTADV_PROJECTION_NUMBER,
        identity: span(identity),
    }
}
fn form(locale: &str, attribute: &str, pattern: Handle) -> rptadv_projection_form {
    rptadv_projection_form {
        locale: span(locale),
        attribute: span(attribute),
        pattern,
    }
}
fn message(
    id: &str,
    forms: &[rptadv_projection_form],
    aliases: &[rptadv_projection_binding],
) -> rptadv_projection_message {
    rptadv_projection_message {
        id: span(id),
        forms: forms.as_ptr(),
        count: forms.len(),
        aliases: bindings(aliases),
    }
}
fn messages(list: &[rptadv_projection_message]) -> rptadv_projection_messages {
    rptadv_projection_messages {
        data: list.as_ptr(),
        count: list.len(),
    }
}

struct Trial {
    catalog: Handle,
    patterns: Vec<Handle>,
    fragments: Vec<Handle>,
}
impl Drop for Trial {
    fn drop(&mut self) {
        unsafe {
            for entry in self.patterns.drain(..) {
                table().release_pattern.unwrap()(entry);
            }
            for entry in self.fragments.drain(..) {
                table().release_fragment.unwrap()(entry);
            }
            api().destroy.unwrap()(self.catalog);
        }
    }
}
impl Trial {
    fn new(language: &str) -> Self {
        let mut catalog = ptr::null_mut();
        assert_eq!(
            unsafe {
                api().from_sources.unwrap()(span(language), span(ENGLISH), NONE, &mut catalog)
            },
            0
        );
        Self {
            catalog,
            patterns: vec![],
            fragments: vec![],
        }
    }
    fn parse(&mut self, value: &str) -> Handle {
        let mut pattern = ptr::null_mut();
        assert_eq!(
            unsafe { table().parse.unwrap()(span(value), &mut pattern) },
            0
        );
        self.patterns.push(pattern);
        pattern
    }
    fn project(&mut self, input: &rptadv_projection_input) -> i32 {
        let status = unsafe { table().project.unwrap()(&mut self.catalog, input) };
        assert_eq!(self.catalog.is_null(), status != 0);
        status
    }
    fn compile(
        &mut self,
        pattern: *const c_void,
        declared: &[rptadv_projection_binding],
    ) -> Result<(Handle, u32), i32> {
        let mut morse = u32::MAX;
        let mut fragment = ptr::dangling_mut();
        let status = unsafe {
            table().compile.unwrap()(
                self.catalog,
                pattern,
                bindings(declared),
                &mut morse,
                &mut fragment,
            )
        };
        if status == 0 {
            self.fragments.push(fragment);
            Ok((fragment, morse))
        } else {
            assert!(fragment.is_null());
            Err(status)
        }
    }
    fn render(&self, request: &rptadv_projection_request) -> Result<[String; 3], i32> {
        let mut output: Vec<[String; 3]> = Vec::new();
        let status = unsafe {
            table().render.unwrap()(
                self.catalog,
                request,
                Some(collect),
                ptr::from_mut(&mut output).cast(),
            )
        };
        if status == 0 {
            assert_eq!(output.len(), 1);
            Ok(output.pop().unwrap())
        } else {
            assert!(output.is_empty());
            Err(status)
        }
    }
    fn inspect(&self, fragment: Handle) -> Result<Metadata, i32> {
        self.inspect_maps(fragment, true)
    }
    fn inspect_maps(&self, fragment: Handle, include_empty: bool) -> Result<Metadata, i32> {
        let mut metadata = Metadata::default();
        let visitor = rptadv_projection_visitor {
            context: ptr::from_mut(&mut metadata).cast(),
            named: Some(named),
            binding: Some(bound),
            rejected: Some(rejected),
            empty: include_empty.then_some(empty_map),
        };
        let status = unsafe { table().inspect.unwrap()(self.catalog, fragment, &visitor) };
        if status == 0 {
            Ok(metadata)
        } else {
            Err(status)
        }
    }
}

#[derive(Default)]
struct Metadata {
    empty: Vec<(String, u32)>,
    ids: Vec<String>,
    bindings: Vec<(String, u32, String, u32, String)>,
    rejected: Vec<(String, String, String, u32)>,
}
unsafe extern "C" fn empty_map(context: Handle, id: rptadv_catalog_text, scope: u32) {
    unsafe {
        (*context.cast::<Metadata>())
            .empty
            .push((text(&id).unwrap().into(), scope));
    }
}
unsafe extern "C" fn named(context: Handle, id: rptadv_catalog_text) {
    unsafe {
        (*context.cast::<Metadata>())
            .ids
            .push(text(&id).unwrap().to_owned());
    }
}
unsafe extern "C" fn bound(
    context: Handle,
    id: rptadv_catalog_text,
    scope: u32,
    source: rptadv_projection_binding,
) {
    unsafe {
        (*context.cast::<Metadata>()).bindings.push((
            text(&id).unwrap().into(),
            scope,
            text(&source.name).unwrap().into(),
            source.kind,
            text(&source.identity).unwrap().into(),
        ));
    }
}
unsafe extern "C" fn rejected(
    context: Handle,
    id: rptadv_catalog_text,
    locale: rptadv_catalog_text,
    attr: rptadv_catalog_text,
    flag: u32,
) {
    unsafe {
        (*context.cast::<Metadata>()).rejected.push((
            text(&id).unwrap().into(),
            text(&locale).unwrap().into(),
            text(&attr).unwrap().into(),
            flag,
        ));
    }
}

#[test]
fn port_and_inherited_readings_use_their_own_scopes_on_the_wire() {
    let api = table();
    assert_eq!(api.struct_size as usize, size_of_val(api));
    assert_eq!(api.abi_version, 1);
    assert_eq!(api.capability, *b"rptadv.project\0\0");
    let mut trial = Trial::new("en-US");
    let value = trial.parse("{ $reading }");
    let forms = ["text", "tts", "morse"].map(|a| form("en-US", a, value));
    let upper = [reading("sensor:port-room")];
    let lower = [reading("sensor:site-room")];
    let optional = [
        form("fr", "text", trial.parse("Aucune liaison")),
        form("fr", "morse", trial.parse("{ absent.text }")),
    ];
    let current = [
        message("reading-part", &forms, &upper),
        message("no-links", &optional, &[]),
    ];
    let inherited = [message("reading-part", &forms, &lower)];
    let media = span("site-time");
    let spec = rptadv_projection_input {
        locale: span("fr"),
        current: messages(&current),
        inherited: messages(&inherited),
        media: &media,
        media_count: 1,
    };
    assert_eq!(trial.project(&spec), 0);
    for pattern in trial.patterns.drain(..) {
        unsafe { api.release_pattern.unwrap()(pattern) }
    }
    let info = trial.inspect(ptr::null_mut()).unwrap();
    let sparse = trial.inspect_maps(ptr::null_mut(), false).unwrap();
    assert!(sparse.empty.is_empty());
    assert_eq!(sparse.bindings, info.bindings);
    assert!(
        info.empty
            .contains(&("no-links".into(), RPTADV_PROJECTION_CURRENT))
    );
    assert!(info.ids.iter().any(|id| id == "reading-part"));
    assert!(!info.ids.iter().any(|id| id == "site-time"));
    assert_eq!(
        info.rejected,
        [("no-links".into(), "fr".into(), "morse".into(), 0)]
    );
    let resolved = format(trial.catalog, "no-links", &[]).unwrap();
    assert_eq!(resolved, ["Aucune liaison", "No links", "NO LINKS"]);
    let phrase = trial.parse("ROOM { reading-part.text }");
    let (fragment, morse) = trial.compile(phrase, &[]).unwrap();
    assert_eq!(morse, 1);
    let inline = trial.inspect(fragment).unwrap();
    for (scope, source) in [
        (RPTADV_PROJECTION_CURRENT, "sensor:port-room"),
        (RPTADV_PROJECTION_INHERITED, "sensor:site-room"),
    ] {
        for (metadata, id) in [(&info, "reading-part"), (&inline, "")] {
            assert!(metadata.bindings.contains(&(
                id.into(),
                scope,
                "reading".into(),
                RPTADV_PROJECTION_NUMBER,
                source.into()
            )));
        }
    }
    let seven = rptadv_catalog_argument {
        name: span("reading"),
        kind: RPTADV_CATALOG_NUMBER,
        number: 7.0,
        forms: plain(""),
    };
    let missing = rptadv_projection_unavailable {
        name: span("reading"),
        label: span("Room"),
    };
    for (id, fragment, expected) in [
        (span("reading-part"), ptr::null_mut(), "7"),
        (NONE, fragment, "ROOM 7"),
    ] {
        let mut request = rptadv_projection_request {
            id,
            fragment,
            spoken: 1,
            ..REQUEST
        };
        request.inherited = rptadv_projection_arguments {
            data: &seven,
            count: 1,
        };
        assert_eq!(trial.render(&request).unwrap(), [expected; 3]);
        request.inherited = EMPTY_ARGS;
        request.missing = &missing;
        request.missing_count = 1;
        assert_eq!(trial.render(&request).unwrap()[1], "Room is unavailable.");
        request.current = rptadv_projection_arguments {
            data: &seven,
            count: 1,
        };
        request.validate = 1;
        assert_eq!(trial.render(&request).unwrap(), [expected; 3]);
    }
    let mut other = Trial::new("fr");
    assert_eq!(other.project(&EMPTY_INPUT), 0);
    assert!(matches!(other.inspect(fragment), Err(INVALID)));
    assert_eq!(
        other.render(&rptadv_projection_request {
            fragment,
            ..REQUEST
        }),
        Err(INVALID)
    );
}

#[test]
fn borrowed_inline_parts_compile_before_the_source_pattern_is_freed() {
    struct Parts<'a> {
        owner: &'a mut Trial,
        ordered: Vec<String>,
    }
    unsafe extern "C" fn part(context: Handle, name: rptadv_catalog_text, pattern: *const c_void) {
        let parts = unsafe { &mut *context.cast::<Parts<'_>>() };
        let label = if pattern.is_null() {
            unsafe { text(&name) }.unwrap().to_owned()
        } else {
            let time = rptadv_projection_binding {
                name: span("when"),
                kind: RPTADV_PROJECTION_STANDARD,
                identity: span("time"),
            };
            let mut copy = ptr::null_mut();
            assert_eq!(
                unsafe { table().clone_pattern.unwrap()(pattern, &mut copy) },
                0
            );
            assert_eq!(unsafe { table().pattern_eq.unwrap()(pattern, copy) }, 1);
            parts.owner.patterns.push(copy);
            let (fragment, _) = parts.owner.compile(copy, &[time]).unwrap();
            let argument = rptadv_catalog_argument {
                name: time.name,
                kind: RPTADV_CATALOG_FORMS,
                number: 0.0,
                forms: plain("10:45"),
            };
            let request = rptadv_projection_request {
                fragment,
                current: rptadv_projection_arguments {
                    data: &argument,
                    count: 1,
                },
                ..REQUEST
            };
            parts.owner.render(&request).unwrap()[0].trim().to_owned()
        };
        parts.ordered.push(label);
    }
    let mut trial = Trial::new("en-US");
    assert_eq!(trial.project(&EMPTY_INPUT), 0);
    let phrase = trial.parse("Before { tone } at { $when }");
    let mut parts = Parts {
        owner: &mut trial,
        ordered: vec![],
    };
    assert_eq!(
        unsafe { table().parts.unwrap()(phrase, Some(part), ptr::from_mut(&mut parts).cast()) },
        0
    );
    assert_eq!(parts.ordered, ["Before", "tone", "at 10:45"]);
    let request = rptadv_projection_request {
        id: span("peer-connected-local"),
        validate: 1,
        ..REQUEST
    };
    assert_eq!(trial.render(&request).unwrap()[0], "2000 connected");
}

#[test]
fn warmup_observes_only_live_generation_while_equality_compares_definitions() {
    unsafe extern "C" fn collect(ctx: Handle, cue: rptadv_catalog_text) {
        unsafe { (*ctx.cast::<Vec<String>>()).push(text(&cue).unwrap().into()) };
    }
    let t = table();
    let mut first = Trial::new("en-US");
    let mut second = Trial::new("en-US");
    let mut empty = ptr::null_mut();
    let warmup = |catalog: Handle, id: &str, fragment: Handle| {
        let mut cues = Vec::<String>::new();
        let status = unsafe {
            t.warmup.unwrap()(
                catalog,
                span(id),
                fragment,
                Some(collect),
                ptr::from_mut(&mut cues).cast(),
            )
        };
        (status, cues)
    };
    let clock = warmup(first.catalog, "", empty);
    assert_eq!(clock.0, 0);
    assert!(!clock.1.is_empty());
    assert_eq!(
        warmup(first.catalog, "no-links", empty),
        (0, vec!["No links".into()])
    );
    assert_eq!(warmup(first.catalog, "bad id", empty), (INVALID, vec![]));
    assert_eq!(warmup(empty, "", empty), (INVALID, vec![]));
    assert_eq!(first.project(&EMPTY_INPUT), 0);
    assert_eq!(second.project(&EMPTY_INPUT), 0);
    let ready = first.parse("Ready.");
    let other = second.parse("Ready.");
    let different = second.parse("Goodbye.");
    let a = first.compile(ready, &[]).unwrap().0;
    let b = second.compile(other, &[]).unwrap().0;
    let c = second.compile(different, &[]).unwrap().0;
    unsafe {
        assert_eq!(t.clone_pattern.unwrap()(ptr::null(), &mut empty), INVALID);
        assert!(empty.is_null());
        assert_eq!(t.pattern_eq.unwrap()(ready, other), 1);
        assert_eq!(t.pattern_eq.unwrap()(ready, different), 0);
        assert_eq!(t.pattern_eq.unwrap()(empty, empty), 0);
        assert_eq!(t.fragment_eq.unwrap()(a, b), 1);
        assert_eq!(t.fragment_eq.unwrap()(a, c), 0);
        assert_eq!(t.fragment_eq.unwrap()(a, empty), 0);
        assert_eq!(
            t.warmup.unwrap()(first.catalog, NONE, a, None, empty),
            INVALID
        );
    }
    assert_eq!(warmup(first.catalog, "", a), (0, vec!["Ready.".into()]));
    assert_eq!(warmup(first.catalog, "", b), (INVALID, vec![]));
    assert_eq!(warmup(first.catalog, "no-links", a), (INVALID, vec![]));
}

#[test]
fn invalid_candidates_are_consumed_without_replacing_the_live_generation() {
    let mut valid = Trial::new("en-US");
    let pattern = valid.parse("READY");
    assert_eq!(valid.compile(pattern, &[]), Err(INVALID));
    assert_eq!(valid.project(&EMPTY_INPUT), 0);
    let status = |input: &rptadv_projection_input| Trial::new("en-US").project(input);
    let name = span("alert");
    let item = message("alert", &[], &[]);
    let duplicate = [name, name];
    let entries = [item, item];
    for input in [
        rptadv_projection_input {
            locale: NONE,
            ..EMPTY_INPUT
        },
        rptadv_projection_input {
            media: duplicate.as_ptr(),
            media_count: 2,
            ..EMPTY_INPUT
        },
        rptadv_projection_input {
            media: &name,
            media_count: 1,
            current: messages(&entries[..1]),
            ..EMPTY_INPUT
        },
        rptadv_projection_input {
            current: messages(&entries),
            ..EMPTY_INPUT
        },
    ] {
        assert_eq!(status(&input), INVALID);
    }
    let form = form("en-US", "text", pattern);
    let source = reading("sensor:rack");
    let two_forms = [form, form];
    let wrong_attr = [rptadv_projection_form {
        attribute: span("unknown"),
        ..form
    }];
    let twice = [source, source];
    let empty = [reading("")];
    let unknown = [rptadv_projection_binding { kind: 99, ..source }];
    let reserved = [rptadv_projection_binding {
        kind: RPTADV_PROJECTION_STANDARD,
        identity: span("plant"),
        ..source
    }];
    for item in [
        message("alert", &two_forms, &[]),
        message("alert", &wrong_attr, &[]),
        message("alert", &[], &twice),
        message("alert", &[], &empty),
        message("alert", &[], &unknown),
        message("alert", &[], &reserved),
    ] {
        assert_eq!(
            status(&rptadv_projection_input {
                current: messages(&[item]),
                ..EMPTY_INPUT
            }),
            INVALID
        );
    }
    let (fragment, _) = valid.compile(pattern, &[]).unwrap();
    assert_eq!(
        valid
            .render(&rptadv_projection_request {
                fragment,
                ..REQUEST
            })
            .unwrap(),
        ["READY"; 3]
    );
    assert_eq!(valid.project(&EMPTY_INPUT), RPTADV_CATALOG_INVALID_MESSAGE);
}

#[test]
fn unprojected_named_rig_units_render_and_validate_with_numeric_values() {
    let trial = Trial::new("en-US");
    for (number, expected) in [(0.0, ""), (4.0, "DB")] {
        let units = rptadv_catalog_argument {
            name: span("units"),
            kind: RPTADV_CATALOG_NUMBER,
            number,
            forms: plain(""),
        };
        for validate in [0, 1] {
            let request = rptadv_projection_request {
                id: span("remote-unit"),
                current: rptadv_projection_arguments {
                    data: &units,
                    count: 1,
                },
                validate,
                ..REQUEST
            };
            assert_eq!(trial.render(&request).unwrap()[2], expected);
        }
    }
}

#[test]
fn malformed_patterns_and_mixed_targets_never_reach_the_sink() {
    unsafe extern "C" fn ignore(_: Handle, _: rptadv_catalog_text, _: *const c_void) {}
    let mut trial = Trial::new("en-US");
    let wrong = trial.parse(&format!("{{ {} }}", "a".repeat(64)));
    let t = table();
    let mut empty = ptr::null_mut();
    unsafe {
        t.release_pattern.unwrap()(ptr::null_mut());
        t.release_fragment.unwrap()(ptr::null_mut());
        assert_eq!(t.project.unwrap()(ptr::null_mut(), &EMPTY_INPUT), INVALID);
        assert_eq!(t.project.unwrap()(&mut empty, &EMPTY_INPUT), INVALID);
        assert_eq!(
            t.parse.unwrap()(span("{ bad"), &mut empty),
            RPTADV_CATALOG_INVALID_MESSAGE
        );
        assert!(empty.is_null());
        assert_eq!(t.parts.unwrap()(wrong, None, empty), INVALID);
        assert_eq!(
            t.parts.unwrap()(wrong, Some(ignore), empty),
            RPTADV_CATALOG_INVALID_MESSAGE
        );
        assert_eq!(
            t.inspect.unwrap()(trial.catalog, ptr::null(), ptr::null()),
            INVALID
        );
    }
    assert_eq!(trial.project(&EMPTY_INPUT), 0);
    let silent = trial.parse("");
    let (fragment, morse) = trial.compile(silent, &[]).unwrap();
    assert_eq!(morse, 0);
    let missing = [rptadv_projection_unavailable {
        name: span("reading"),
        label: span("Rack"),
    }; 2];
    for request in [
        rptadv_projection_request {
            fragment,
            id: span("no-links"),
            ..REQUEST
        },
        rptadv_projection_request {
            fragment,
            spoken: 2,
            ..REQUEST
        },
        rptadv_projection_request {
            fragment,
            validate: 2,
            ..REQUEST
        },
        rptadv_projection_request {
            id: span("no-links"),
            missing: missing.as_ptr(),
            missing_count: 2,
            ..REQUEST
        },
    ] {
        assert_eq!(trial.render(&request), Err(INVALID));
    }
}

#[test]
fn installed_fallback_exposes_its_own_standard_values_and_rejects_retired_fragments() {
    let mut trial = Trial::new("en-US");
    let pattern = trial.parse("{ $reading }");
    let forms = ["text", "tts", "morse"].map(|attribute| form("en-US", attribute, pattern));
    let upper = [reading("sensor:room")];
    let current = [message("site-time", &forms, &upper)];
    assert_eq!(
        trial.project(&rptadv_projection_input {
            current: messages(&current),
            ..EMPTY_INPUT
        }),
        0
    );
    let phrase = trial.parse("{ site-time.text }");
    let (fragment, _) = trial.compile(phrase, &[]).unwrap();
    let clock = rptadv_catalog_argument {
        name: span("time"),
        kind: RPTADV_CATALOG_FORMS,
        number: 0.0,
        forms: plain("10:45"),
    };
    for (handle, name) in [(ptr::null_mut(), "site-time"), (fragment, "")] {
        let metadata = trial.inspect(handle).unwrap();
        assert!(metadata.bindings.contains(&(
            name.into(),
            RPTADV_PROJECTION_FALLBACK,
            "time".into(),
            RPTADV_PROJECTION_STANDARD,
            "time".into()
        )));
        let request = rptadv_projection_request {
            id: span(name),
            fragment: handle,
            current: rptadv_projection_arguments {
                data: &clock,
                count: 1,
            },
            ..REQUEST
        };
        assert_eq!(trial.render(&request).unwrap()[0], "10:45");
    }
    unsafe { api().destroy.unwrap()(std::mem::replace(&mut trial.catalog, ptr::null_mut())) };
    let mut fresh = Trial::new("en-US");
    assert_eq!(fresh.project(&EMPTY_INPUT), 0);
    assert_eq!(
        fresh.render(&rptadv_projection_request {
            fragment,
            ..REQUEST
        }),
        Err(INVALID)
    );
}
