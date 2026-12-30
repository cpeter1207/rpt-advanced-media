use super::*;
#[test]
fn top_level_parts_keep_every_nested_native_expression_as_text() {
    let parts = NativePattern::parse(
        "{ siren } { $count ->\n [one] { label.tts }\n *[other] { NUMBER($count) }\n} { sign_off }",
    )
    .unwrap()
    .composition()
    .unwrap();
    assert_eq!(parts.len(), 3);
    assert!(matches!(&parts[0],CompositionPart::Named(id) if id=="siren"));
    assert!(matches!(&parts[2],CompositionPart::Named(id) if id=="sign_off"));
    let CompositionPart::Text(pattern) = &parts[1] else {
        panic!()
    };
    let deps = pattern.dependencies();
    assert!(deps.arguments.contains("count"));
    assert!(deps.functions.contains("NUMBER"));
    assert!(deps.references.contains(&NativeReference {
        term: false,
        name: "label".into(),
        attribute: Some("tts".into())
    }));
    assert!(NativePattern::parse("x\n.other = injected").is_err());
    assert!(NativePattern::parse("\0").is_err());
}

#[test]
fn literal_size_uses_unicode_characters_and_nested_placeables_retain_arguments() {
    let limit = "é".repeat(65_536);
    assert!(NativePattern::parse(&limit).is_ok());
    assert!(matches!(
        NativePattern::parse(&(limit + "é")),
        Err(PatternError::InvalidText)
    ));
    let nested = NativePattern::parse("{ { $temperature } }").unwrap();
    assert!(nested.dependencies().arguments.contains("temperature"));
}

#[test]
fn composition_keeps_surrounding_text_and_rejects_oversized_names() {
    let parts = NativePattern::parse("Before { notice } after")
        .unwrap()
        .composition()
        .unwrap();
    assert!(
        matches!(&parts[..],[CompositionPart::Text(_),CompositionPart::Named(name),CompositionPart::Text(_)] if name=="notice")
    );
    let invalid = NativePattern::parse(&format!("{{ {} }}", "a".repeat(64))).unwrap();
    assert_eq!(invalid.composition(), Err(PatternError::Identifier));
}
