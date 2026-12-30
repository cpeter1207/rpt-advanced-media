use super::*;
use crate::messages::{MessageArgument, MessageForms};

fn localized(rows: &[(&str, &str, &str)]) -> LocalizedMessage {
    let mut def = LocalizedMessage::default();
    for (lang, form, pattern) in rows {
        def.locales
            .entry(lang.parse().unwrap())
            .or_default()
            .insert((*form).into(), NativePattern::parse(pattern).unwrap());
    }
    def
}

fn projected(
    defs: &BTreeMap<String, LocalizedMessage>,
    lang: &str,
) -> Result<(MessageCatalog, MessageBindings), CatalogError> {
    MessageCatalog::from_sources("en-US", super::super::ENGLISH, None)?
        .project_locales(&lang.parse().unwrap(), defs)
}

#[test]
fn french_unit_suffix_keeps_silent_morse_and_uses_english_speech() {
    let french = r#"
-implicit-unit = { "" }
-frequency-suffix = { -implicit-unit }
remote-unit =
    .morse = { $units ->
        [1] { -frequency-suffix }
        [2] MW
       *[other] { "" }
    }
"#;
    let text = "{ $units ->\n [1] Hz\n [2] mW\n *[other] { \"\" }\n}";
    let definitions = BTreeMap::from([("remote-unit".into(), localized(&[("fr", "text", text)]))]);
    let installed =
        MessageCatalog::from_sources("fr", super::super::ENGLISH, Some(french)).unwrap();
    let (catalog, _) = installed
        .project_locales(&"fr".parse().unwrap(), &definitions)
        .unwrap();

    for (units, text, speech, morse) in [(1.0, "Hz", "hertz", ""), (2.0, "mW", "milliwatts", "MW")]
    {
        let args = BTreeMap::from([("units".into(), MessageArgument::Number(units))]);
        let forms = catalog.format_named("remote-unit", &args).unwrap();
        assert_eq!(
            catalog
                .format_named_scoped("remote-unit", &args, &Default::default())
                .unwrap(),
            forms
        );
        assert_eq!(forms.text, text);
        assert_eq!(forms.tts, speech);
        assert_eq!(forms.morse, morse);
    }
}

#[test]
fn review35_morse_fallback_checks_english_and_optional_independently() {
    for (english, french, safe) in [("OK", "你好", true), ("你好", "OK", false)] {
        let defs = BTreeMap::from([(
            "custom".into(),
            localized(&[
                ("en-US", "text", "Text"),
                ("en-US", "tts", "Spoken"),
                ("en-US", "morse", english),
                ("fr", "morse", french),
            ]),
        )]);
        let result = projected(&defs, "fr");
        if safe {
            assert_eq!(
                result
                    .unwrap()
                    .0
                    .format_named("custom", &Default::default())
                    .unwrap()
                    .morse,
                "OK"
            );
        } else {
            assert!(result.is_err());
        }
    }
}
#[test]
fn review35_invalid_optional_leaf_is_repaired_before_valid_dependent() {
    let part = localized(&[
        ("en-US", "text", "EN PART"),
        ("en-US", "tts", "Part"),
        ("en-US", "morse", "PART"),
        ("fr", "text", "{ absent.text }"),
    ]);
    let notice = localized(&[
        ("en-US", "text", "NOTICE"),
        ("en-US", "tts", "Notice"),
        ("en-US", "morse", "NOTICE"),
        ("fr", "text", "Avis { part.text }"),
    ]);
    let defs = BTreeMap::from([("part".into(), part), ("notice".into(), notice)]);
    let previous = BTreeMap::from([("part".into(), localized(&[("fr", "text", "BON")]))]);
    let base = || {
        let mut catalog =
            MessageCatalog::from_sources("en-US", super::super::ENGLISH, None).unwrap();
        catalog.add_overlay("fr", "part =\n    .text = PAQUET");
        catalog
    };
    let locale = "fr".parse().unwrap();
    let (catalog, _, rejected) = base()
        .project_message_sources(&locale, &defs, &Default::default(), &previous)
        .unwrap();
    assert_eq!(
        catalog
            .format_named("notice", &Default::default())
            .unwrap()
            .text,
        "Avis BON"
    );
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].name, "part");
    assert!(rejected[0].inherited);

    let (catalog, _) = base().project_locales(&locale, &defs).unwrap();
    assert_eq!(
        catalog
            .format_named("notice", &BTreeMap::new())
            .unwrap()
            .text,
        "Avis PAQUET"
    );
}
#[test]
fn round_two_cyclic_installed_helper_restores_its_package() {
    let source = format!("{}\nhelper =\n    .text = valid", super::super::ENGLISH);
    let mut installed = MessageCatalog::from_sources("en-US", &source, None).unwrap();
    installed.add_overlay("en-US", "helper =\n    .text = { helper.text }");
    let authored = localized(&[
        ("en-US", "text", "notice { helper.text }"),
        ("en-US", "tts", "Notice"),
        ("en-US", "morse", "NOTICE"),
    ]);
    let (catalog, _) = installed
        .project_locales(
            &"en-US".parse().unwrap(),
            &BTreeMap::from([("notice".into(), authored)]),
        )
        .unwrap();
    assert_eq!(
        catalog
            .format_named("notice", &BTreeMap::new())
            .unwrap()
            .text,
        "notice valid"
    );
}

#[test]
fn an_optional_helper_cycle_keeps_the_dependent_announcement() {
    let source = format!(
        "{}\nhelper =\n    .text = Ready\nbridge =\n    .text = {{ helper.text }}",
        super::super::ENGLISH
    );
    let mut installed = MessageCatalog::from_sources("en-US", &source, None).unwrap();
    installed.add_overlay("en-US", "helper =\n    .text = { bridge.text }");
    let definitions = BTreeMap::from([(
        "notice".into(),
        localized(&[
            ("en-US", "text", "Net: { helper.text }"),
            ("en-US", "tts", "Net is ready"),
            ("en-US", "morse", "NET READY"),
        ]),
    )]);
    let (catalog, _) = installed
        .project_locales(&"en-US".parse().unwrap(), &definitions)
        .unwrap();
    assert_eq!(
        catalog
            .format_named("notice", &BTreeMap::new())
            .unwrap()
            .text,
        "Net: Ready"
    );
    assert_eq!(catalog.translation_warnings().len(), 1);
}

#[test]
fn unusable_rendered_translation_recovers_the_installed_attribute() {
    let too_long = format!(
        "{} {{ $node-name }}",
        "X".repeat(super::super::MAX_MESSAGE_BYTES - 1)
    );
    for pattern in [too_long.as_str(), r#"{ "\u0000" }"#] {
        let mut installed =
            MessageCatalog::from_sources("en-US", super::super::ENGLISH, None).unwrap();
        installed.add_overlay("fr", "no-links =\n    .text = Aucune liaison");
        let definitions =
            BTreeMap::from([("no-links".into(), localized(&[("fr", "text", pattern)]))]);
        let (catalog, _, rejected) = installed
            .project_message_sources(
                &"fr".parse().unwrap(),
                &definitions,
                &BTreeSet::new(),
                &BTreeMap::new(),
            )
            .unwrap();
        assert_eq!(rejected.len(), 1, "{pattern}");
        assert_eq!(rejected[0].name, "no-links");
        assert_eq!(rejected[0].form, "text");
        assert_eq!(
            catalog
                .format_named("no-links", &BTreeMap::new())
                .unwrap()
                .text,
            "Aucune liaison"
        );
    }
}

#[test]
fn installed_helper_forms_and_inherited_locales_agree_on_the_captured_sensor() {
    let en = "en-US".parse().unwrap();
    let fr = "fr".parse().unwrap();
    for second in ["north", "south"] {
        let sensor = |name: &str| BindingSource::Number(name.into());
        let reading = |name: &str| {
            let mut entry = localized(&[
                ("en-US", "text", "{ $reading }"),
                ("en-US", "tts", "{ $reading }"),
                ("en-US", "morse", "{ $reading }"),
                ("fr", "text", "{ $reading }"),
                ("fr", "tts", "{ $reading }"),
                ("fr", "morse", "{ $reading }"),
            ]);
            entry.bindings.insert("reading".into(), sensor(name));
            entry
        };
        let forms = BTreeMap::from([
            ("north-reading".into(), reading("north")),
            ("south-reading".into(), reading(second)),
        ]);
        let english = format!(
            "{}\nreading-summary =\n    .text = {{ north-reading.text }}\n    .tts = {{ south-reading.tts }}\n",
            super::super::ENGLISH
        );
        let result = MessageCatalog::from_sources("en-US", &english, None)
            .unwrap()
            .project_locales(&en, &forms);
        if second == "north" {
            let (_, bindings) = result.unwrap();
            assert_eq!(bindings["reading-summary"]["reading"], sensor("north"));
        } else {
            assert!(matches!(result, Err(CatalogError::InvalidMessage)));
        }

        let english = format!(
            "{}\nselected-reading = {{ north-reading.text }}\n",
            super::super::ENGLISH
        );
        let french = "selected-reading = { south-reading.text }";
        let (catalog, _, _) = MessageCatalog::from_sources("fr", &english, Some(french))
            .unwrap()
            .project_message_sources(&fr, &forms, &BTreeSet::new(), &forms)
            .unwrap();
        let fragment = catalog.compile_text(
            NativePattern::parse("ROOM { selected-reading }").unwrap(),
            &BTreeMap::new(),
            &forms,
        );
        if second == "north" {
            let text = fragment.unwrap();
            assert_eq!(text.bindings["reading"], sensor("north"));
            assert_eq!(text.inherited_bindings["reading"], sensor("north"));
        } else {
            assert!(matches!(fragment, Err(CatalogError::InvalidMessage)));
        }
    }
}

#[test]
fn inline_reading_uses_the_inherited_binding_when_the_port_value_is_absent() {
    let reading = |source| {
        let mut entry = localized(&[
            ("en-US", "text", "{ $reading }"),
            ("en-US", "tts", "{ $reading }"),
            ("en-US", "morse", "{ $reading }"),
        ]);
        entry.bindings.insert("reading".into(), source);
        BTreeMap::from([("reading-part".into(), entry)])
    };
    let current = reading(BindingSource::Number("port-room".into()));
    let previous = reading(BindingSource::Number("site-room".into()));
    let (catalog, _, _) = MessageCatalog::from_sources("en-US", super::super::ENGLISH, None)
        .unwrap()
        .project_message_sources(
            &"en-US".parse().unwrap(),
            &current,
            &BTreeSet::new(),
            &previous,
        )
        .unwrap();
    let fragment = catalog
        .compile_text(
            NativePattern::parse("ROOM { reading-part.text }").unwrap(),
            &BTreeMap::new(),
            &current,
        )
        .unwrap();
    assert_eq!(
        fragment.bindings["reading"],
        BindingSource::Number("port-room".into())
    );
    assert_eq!(
        fragment.inherited_bindings["reading"],
        BindingSource::Number("site-room".into())
    );
    let inherited = super::super::InheritedArguments {
        available: BTreeMap::from([("reading".into(), MessageArgument::Number(7.0))]),
        unavailable: BTreeMap::new(),
    };
    let rendered = catalog
        .format_text_scoped(&fragment, &BTreeMap::new(), Some(&inherited), true, false)
        .unwrap();
    assert_eq!(rendered.text, "ROOM 7");
    assert_eq!(rendered.morse, "ROOM 7");
    let named = |values| {
        catalog
            .format_named_scoped("reading-part", &Default::default(), values)
            .unwrap()
    };
    assert_eq!(named(&inherited).morse, "7");
    let missing = super::super::InheritedArguments {
        unavailable: BTreeMap::from([("reading".into(), "Room".into())]),
        ..Default::default()
    };
    assert_eq!(named(&missing).tts, "Room is unavailable.");
    let unavailable = catalog
        .format_text_scoped(&fragment, &BTreeMap::new(), Some(&missing), true, false)
        .unwrap();
    assert_eq!(unavailable.text, "Room unavailable");
    assert_eq!(unavailable.morse, "Room UNAVAILABLE");
    for (invalid, expected) in [
        ("x\0x".to_owned(), CatalogError::InvalidMessage),
        ("é".repeat(64), CatalogError::OutputTooLong),
    ] {
        let values = BTreeMap::from([(
            "reading".into(),
            MessageArgument::Forms(MessageForms {
                text: invalid,
                tts: "1".into(),
                morse: "1".into(),
            }),
        )]);
        assert_eq!(catalog.format_text(&fragment, &values), Err(expected));
        let forms = catalog
            .format_text_scoped(&fragment, &values, Some(&inherited), true, false)
            .unwrap();
        assert_eq!(forms.text, "ROOM 7");
        assert_eq!(forms.morse, "ROOM 1");
    }
    assert!(matches!(
        catalog.compile_text(
            NativePattern::parse("{ absent.text }").unwrap(),
            &BTreeMap::new(),
            &current,
        ),
        Err(CatalogError::InvalidMessage)
    ));
}
#[test]
fn installed_helper_is_repaired_before_authored_required_english_is_judged() {
    let source = format!("{}\nhelper =\n    .text = valid", super::super::ENGLISH);
    let mut installed = MessageCatalog::from_sources("en-US", &source, None).unwrap();
    installed.add_overlay("en-US", "helper =\n    .text = { unknown.text }");
    let authored = localized(&[
        ("en-US", "text", "notice { helper.text }"),
        ("en-US", "tts", "Notice"),
        ("en-US", "morse", "NOTICE"),
    ]);
    let (catalog, _) = installed
        .project_locales(
            &"en-US".parse().unwrap(),
            &BTreeMap::from([("notice".into(), authored)]),
        )
        .unwrap();
    assert_eq!(
        catalog
            .format_named("notice", &BTreeMap::new())
            .unwrap()
            .text,
        "notice valid"
    );
}
#[test]
fn review35_installed_native_standard_bindings_are_addressable() {
    let (_, bindings) = projected(&BTreeMap::new(), "en-US").unwrap();
    assert_eq!(
        bindings.get("site-time").and_then(|b| b.get("time")),
        Some(&BindingSource::Standard("time".into()))
    );
}

#[test]
fn a_recording_replaces_installed_text_under_the_same_id() {
    let source = format!(
        "{}\n### Local workshop label\n-name = Workshop\nnotice =\n    .text = {{ -name }}\n    .tts = Workshop\n    .morse = WORKSHOP",
        super::super::ENGLISH
    );
    let complete = parser::parse(source.clone()).unwrap();
    let runtime = parser::parse_runtime(source.clone()).unwrap();
    assert_eq!(installed_forms(complete), installed_forms(runtime));
    let installed = || MessageCatalog::from_sources("en-US", &source, None).unwrap();
    let locale = "en-US".parse().unwrap();
    let (text, _) = installed()
        .project_locales(&locale, &BTreeMap::new())
        .unwrap();
    assert!(text.named_ids().any(|id| id == "notice"));
    assert!(!text.named_ids().any(|id| id == "name"));

    let (catalog, _, _) = installed()
        .project_message_sources(
            &locale,
            &BTreeMap::new(),
            &BTreeSet::from(["notice".into()]),
            &BTreeMap::new(),
        )
        .unwrap();
    assert!(!catalog.named_ids().any(|id| id == "notice"));
    assert!(catalog.named_ids().any(|id| id == "no-links"));
    assert!(catalog.format_named("notice", &BTreeMap::new()).is_err());
}

#[test]
fn inline_fragment_uses_english_until_its_reference_is_translated() {
    let message = localized(&[
        ("en-US", "text", "Workshop"),
        ("en-US", "tts", "Workshop"),
        ("en-US", "morse", "WORKSHOP"),
    ]);
    let mut defs = BTreeMap::from([("notice".into(), message)]);
    let lookup = |defs: &BTreeMap<String, LocalizedMessage>, source: &str| {
        let (catalog, _) = projected(defs, "fr").unwrap();
        let fragment = catalog
            .compile_text(
                NativePattern::parse(source).unwrap(),
                &BTreeMap::new(),
                defs,
            )
            .unwrap();
        let forms = catalog.format_text(&fragment, &BTreeMap::new()).unwrap();
        (fragment, forms)
    };
    let source = "{ notice.text }";
    let (original, forms) = lookup(&defs, source);
    assert_eq!(forms.text, "Workshop");
    assert!(original.pattern_for(&"fr".parse().unwrap()).is_none());
    assert_eq!(original, lookup(&defs, source).0);
    assert_ne!(original, lookup(&defs, "Today: { notice.text }").0);
    assert_eq!(format!("{original:?}"), "CompiledText");

    defs.get_mut("notice").unwrap().locales.insert(
        "fr".parse().unwrap(),
        BTreeMap::from([("text".into(), NativePattern::parse("Atelier").unwrap())]),
    );
    let (translated, forms) = lookup(&defs, source);
    assert_eq!(forms.text, "Atelier");
    assert!(translated.pattern_for(&"fr".parse().unwrap()).is_some());
    assert_ne!(original, translated);
}

#[test]
fn review35_runtime_long_value_recovers_lower_same_locale() {
    let defs = BTreeMap::from([(
        "no-links".into(),
        localized(&[
            ("en-US", "text", "en { $node-name }"),
            ("fr", "text", "fr { $node-name }"),
        ]),
    )]);
    for lang in ["fr", "en-US"] {
        let mut catalog =
            MessageCatalog::from_sources("en-US", super::super::ENGLISH, None).unwrap();
        catalog.add_overlay(lang, "no-links =\n    .text = SHORT\n");
        let (catalog, _) = catalog
            .project_locales(&lang.parse().unwrap(), &defs)
            .unwrap();
        let long = MessageForms {
            text: "Z".repeat(126),
            tts: "Z".into(),
            morse: "Z".into(),
        };
        assert_eq!(
            catalog
                .format_named(
                    "no-links",
                    &BTreeMap::from([("node-name".into(), MessageArgument::Forms(long))])
                )
                .unwrap()
                .text,
            "SHORT"
        );
    }
}
#[test]
fn round_two_correlated_selects_preserve_feasible_variants() {
    for (form, x, y) in [
        ("text", "X".repeat(70), "Y".to_owned()),
        ("morse", "E".into(), "你好".into()),
    ] {
        let pattern = format!(
            "{{ $node-name ->\n [station] {x}\n *[other] {y}\n}}{{ $node-name ->\n [station] {y}\n *[other] {x}\n}}"
        );
        let custom = localized(&[
            ("en-US", "text", "OK"),
            ("en-US", "tts", "OK"),
            ("en-US", "morse", "OK"),
            ("en-US", form, &pattern),
        ]);
        let (catalog, _) =
            projected(&BTreeMap::from([("notice".into(), custom)]), "en-US").unwrap();
        for name in ["station", "other"] {
            let args = BTreeMap::from([(
                "node-name".into(),
                MessageArgument::Forms(MessageForms {
                    text: name.into(),
                    tts: name.into(),
                    morse: name.into(),
                }),
            )]);
            let result = catalog.format_named("notice", &args).unwrap();
            assert_eq!(result.attribute(form).len(), x.len() + y.len());
        }
    }
}

#[test]
fn review35_static_nondefault_selector_arm_is_checked() {
    for (attr, bad) in [("text", "X".repeat(128)), ("morse", "你好".to_owned())] {
        let pattern = format!("{{ $node-name ->\n [station] {bad}\n *[other] OK\n}}");
        let mut entry = localized(&[
            ("en-US", "text", "OK"),
            ("en-US", "tts", "OK"),
            ("en-US", "morse", "OK"),
        ]);
        entry
            .locales
            .get_mut(&"en-US".parse().unwrap())
            .unwrap()
            .insert(attr.into(), NativePattern::parse(&pattern).unwrap());
        assert!(projected(&BTreeMap::from([("custom".into(), entry)]), "en-US").is_err());
    }
}
#[test]
fn json_locale_native_links_resolve_in_the_effective_bundle_per_form() {
    let sub = localized(&[
        ("en-US", "text", "{ $peer-callsign }"),
        ("en-US", "tts", "{ $peer-callsign }"),
        ("en-US", "morse", "{ $peer-callsign }"),
        ("fr", "text", "FR { $peer-callsign }"),
    ]);
    let root = localized(&[
        ("en-US", "text", "EN { identity.text }"),
        ("en-US", "tts", "Say { identity.tts }"),
        ("en-US", "morse", "{ identity.morse }"),
        ("fr", "text", "{ identity.text }"),
        ("fr", "tts", "{ absent.tts }"),
    ]);
    let defs = BTreeMap::from([("identity".into(), sub), ("report".into(), root)]);
    let locale = "fr".parse().unwrap();
    let (catalog, bindings) = MessageCatalog::from_sources("en-US", super::super::ENGLISH, None)
        .unwrap()
        .project_locales(&locale, &defs)
        .unwrap();
    assert_eq!(
        bindings["report"]["peer-callsign"],
        BindingSource::standard_argument("peer-callsign").unwrap()
    );
    let values = BTreeMap::from([(
        "peer-callsign".into(),
        MessageArgument::Forms(MessageForms {
            text: "{ tone }".into(),
            tts: "one".into(),
            morse: "ONE".into(),
        }),
    )]);
    let forms = catalog.format_named("report", &values).unwrap();
    assert_eq!(forms.text, "FR { tone }");
    assert_eq!(forms.tts, "Say one");
    assert_eq!(forms.morse, "ONE");
    assert!(!catalog.translation_warnings().is_empty());
}

#[test]
fn rejects_invalid_authored_message_members_before_projection() {
    let forms = localized(&[
        ("en-US", "text", "Ready"),
        ("en-US", "tts", "Ready"),
        ("en-US", "morse", "READY"),
    ]);
    for name in ["2-meter-notice".to_owned(), "a".repeat(64)] {
        let definitions = BTreeMap::from([(name, forms.clone())]);
        assert!(matches!(
            projected(&definitions, "en-US"),
            Err(CatalogError::InvalidMessage)
        ));
    }
    let mut unsupported = forms.clone();
    unsupported
        .locales
        .values_mut()
        .next()
        .unwrap()
        .insert("caption".into(), NativePattern::parse("Ready").unwrap());
    assert!(matches!(
        projected(&BTreeMap::from([("notice".into(), unsupported)]), "en-US"),
        Err(CatalogError::InvalidMessage)
    ));

    let mut bad_alias = forms;
    bad_alias.bindings.insert(
        "s-meter reading".into(),
        BindingSource::Standard("time".into()),
    );
    assert!(matches!(
        projected(&BTreeMap::from([("notice".into(), bad_alias)]), "en-US"),
        Err(CatalogError::InvalidMessage)
    ));
}

#[test]
fn json_english_rejects_cycles_conflicts_and_unreachable_branch_errors() {
    let def = localized(&[
        ("en-US", "text", "ok"),
        ("en-US", "tts", "ok"),
        ("en-US", "morse", "ok"),
    ]);
    for text in [
        "{ report.text }",
        "{ $node-name ->\n [hidden] { missing.morse }\n *[other] ok\n}",
        "{ $unknown }",
    ] {
        let mut root = def.clone();
        root.locales
            .get_mut(&"en-US".parse::<LanguageIdentifier>().unwrap())
            .unwrap()
            .insert("text".into(), NativePattern::parse(text).unwrap());
        let defs = BTreeMap::from([("report".into(), root)]);
        assert!(
            MessageCatalog::from_sources("en-US", super::super::ENGLISH, None)
                .unwrap()
                .project_locales(&"en-US".parse().unwrap(), &defs)
                .is_err()
        );
    }
    let mut root = def;
    root.bindings
        .insert("node-name".into(), BindingSource::Standard("time".into()));
    assert!(
        MessageCatalog::from_sources("en-US", super::super::ENGLISH, None)
            .unwrap()
            .project_locales(
                &"en-US".parse().unwrap(),
                &BTreeMap::from([("report".into(), root)])
            )
            .is_err()
    );
}

#[test]
fn fragments_validate_english_first_and_never_reseed_a_projected_catalog() {
    let (catalog, _) = projected(
        &BTreeMap::from([(
            "no-links".into(),
            localized(&[("fr", "text", "Aucune liaison")]),
        )]),
        "fr",
    )
    .unwrap();
    assert!(!catalog.speech_is_english());
    let compile = |value: &str| {
        catalog.compile_text(
            NativePattern::parse(value).unwrap(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
    };
    assert_eq!(compile(&"x".repeat(128)), Err(CatalogError::InvalidMessage));
    assert_eq!(
        catalog
            .validate_fragment(&compile("").unwrap(), &BTreeMap::new(), false)
            .unwrap()
            .text,
        ""
    );
    let fragment = compile("{ no-links.text }").unwrap();
    assert_eq!(
        catalog
            .validate_fragment(&fragment, &BTreeMap::new(), true)
            .unwrap()
            .tts,
        "Aucune liaison"
    );
    assert_eq!(
        catalog
            .validate_named("peer-connected-local", &BTreeMap::new())
            .unwrap()
            .text,
        "2000 connected"
    );
    assert!(matches!(
        catalog.project_locales(&"fr".parse().unwrap(), &BTreeMap::new()),
        Err(CatalogError::InvalidMessage)
    ));
}

#[test]
fn unplayable_morse_is_rejected_per_attribute_at_render_time() {
    let definitions = BTreeMap::from([(
        "no-links".into(),
        localized(&[("fr", "morse", "{ $node-name }")]),
    )]);
    let (catalog, _) = projected(&definitions, "fr").unwrap();
    let args = BTreeMap::from([(
        "node-name".into(),
        MessageArgument::Forms(MessageForms {
            text: "x".into(),
            tts: "x".into(),
            morse: "你好".into(),
        }),
    )]);
    let forms = catalog
        .format_named_scoped("no-links", &args, &Default::default())
        .unwrap();
    assert_eq!(forms.morse, "NO LINKS");
}
