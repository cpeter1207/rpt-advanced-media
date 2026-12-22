use super::*;

#[test]
fn fragment_plan_restores_contextual_pauses_and_keeps_units_reusable() {
    let parts = fragments(
        "Ready. Node \u{2066}5,0,6,3,1,5\u{2069} at \u{2066}oh one\u{2063}oh five\u{2069}.",
    );
    let heard: Vec<_> = parts
        .iter()
        .map(|part| (part.text.as_str(), part.pause_ms))
        .collect();
    assert_eq!(
        heard,
        [
            ("Ready.", 0),
            ("Node", 200),
            ("5", 50),
            ("0", 100),
            ("6", 100),
            ("3", 100),
            ("1", 100),
            ("5", 100),
            ("at", 50),
            ("oh one", 50),
            ("oh five", 100),
        ]
    );
    assert_eq!(pause_samples(16_000, 200, 100), 3_200);
    assert!(pause_samples(16_000, 200, 75) > 3_200);
    assert!(pause_samples(16_000, 200, 125) < 3_200);
}

#[test]
fn clock_component_pauses_are_independent_of_time_cache_validity() {
    let components = "nine\u{2063}oh\u{2063}seven\u{2063}AM";
    for (text, period) in [
        (components.to_owned(), None),
        (format!("\u{2067}{components}\u{2069}"), Some(60)),
        (format!("\u{2068}{components}\u{2069}"), Some(1)),
    ] {
        let parts = fragments(&text);
        assert_eq!(
            parts
                .iter()
                .map(|p| (p.text.as_str(), p.pause_ms, p.period))
                .collect::<Vec<_>>(),
            [
                ("nine", 0, period),
                ("oh", 100, period),
                ("seven", 100, period),
                ("AM", 100, period)
            ]
        );
    }
    let plain = fragments("nine oh seven AM");
    assert_eq!(plain.len(), 1);
    assert_eq!(
        (plain[0].text.as_str(), plain[0].pause_ms, plain[0].period),
        ("nine oh seven AM", 0, None)
    );
}

#[test]
fn clock_audio_expires_at_the_wall_clock_boundary() {
    let valid_from = 120;
    let valid_until = 180;
    assert!(!valid_at(Some((valid_from, valid_until)), 119));
    assert!(valid_at(Some((valid_from, valid_until)), 120));
    assert!(valid_at(Some((valid_from, valid_until)), 179));
    assert!(!valid_at(Some((valid_from, valid_until)), 180));
    assert!(valid_at(None, i64::MAX));
}

#[test]
fn trims_cached_speech_without_modifying_internal_silence() {
    let mut trimmed = vec![0.0, 0.001, 0.15, 0.0, -0.18, 0.0];
    trim(&mut trimmed);
    assert_eq!(trimmed, [0.15, 0.0, -0.18]);

    // An all-quiet clip still owns its original timing.
    let quiet = vec![0.0, 0.001, -0.002, 0.0];
    let mut retained = quiet.clone();
    trim(&mut retained);
    assert_eq!(retained, quiet);
}

#[test]
fn numeric_meter_uses_static_cardinals_and_decimal_digits() {
    let parts = fragments("Battery. \u{2062}-123.09\u{2069} volts.");
    let names: Vec<_> = parts.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(
        names,
        [
            "Battery.", "minus", "one", "hundred", "23", "point", "zero", "nine", "volts."
        ]
    );
}

#[test]
fn a_finite_meter_value_outside_the_cardinal_range_remains_one_speech_fragment() {
    // This valid finite reading is exactly representable in f64 but exceeds the u64 cardinal table.
    let reading = format!("{:.0}", 2.0_f64.powi(64));
    let parts = fragments(&format!("Meter \u{2062}{reading}\u{2069} counts."));
    assert_eq!(
        parts
            .iter()
            .map(|p| (p.text.as_str(), p.pause_ms, p.period))
            .collect::<Vec<_>>(),
        [
            ("Meter", 0, None),
            ("18446744073709551616", 50, None),
            ("counts.", 50, None)
        ]
    );
}

#[test]
fn configured_station_identifiers_share_the_static_letter_and_digit_clips() {
    let parts = |value: &str| {
        fragments(value)
            .into_iter()
            .map(|part| part.text.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(parts("K G zero B P"), ["K", "G", "0", "B", "P"]);
    assert_eq!(parts("KG0BP"), ["K", "G", "0", "B", "P"]);
    assert_eq!(
        parts("K,G,0,B,P,/,R"),
        ["K", "G", "0", "B", "P", "slash", "R"]
    );
}

#[test]
fn countdown_uses_the_same_cardinal_clips_as_warm_static_speech() {
    let parts = fragments("Warning in \u{2068}1 minute, and 50 seconds\u{2069}.");
    let heard: Vec<_> = parts
        .iter()
        .map(|part| (part.text.as_str(), part.period))
        .collect();
    assert_eq!(
        heard,
        [
            ("Warning in", None),
            ("1", Some(1)),
            ("minute", Some(1)),
            ("and", Some(1)),
            ("50", Some(1)),
            ("seconds", Some(1))
        ]
    );
}

#[test]
fn speech_fragments_preserve_initial_countdown_and_legacy_node_digits() {
    let timed = fragments("\u{2068}5 seconds; 4 seconds\u{2069}");
    assert_eq!(
        timed
            .iter()
            .map(|part| (part.text.as_str(), part.pause_ms, part.period))
            .collect::<Vec<_>>(),
        [
            ("5", 0, Some(1)),
            ("seconds", 50, Some(1)),
            ("4", 50, Some(1)),
            ("seconds", 50, Some(1)),
        ]
    );

    let node = fragments("Connecting to node,5,0,6,3,1,5.");
    assert_eq!(
        node.iter()
            .map(|part| (part.text.as_str(), part.pause_ms))
            .collect::<Vec<_>>(),
        [
            ("Connecting to", 0),
            ("node", 0),
            ("5", 50),
            ("0", 100),
            ("6", 100),
            ("3", 100),
            ("1", 100),
            ("5", 100),
        ]
    );
}

#[test]
fn station_prefixes_add_a_pause_before_the_first_callsign() {
    let parts = fragments("Station KG0BP.");
    assert_eq!(parts[1].text.as_str(), "K");
    assert_eq!(parts[1].pause_ms, 50);
    assert_eq!(fragments("1 2 3").len(), 3);
    assert_eq!(fragments("left,right").len(), 1);
}
