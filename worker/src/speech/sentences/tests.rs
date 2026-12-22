use super::*;

#[test]
fn preserves_abbreviations_decimal_points_and_call_signs() {
    assert_eq!(
        split("  Dr. A. Lee checked W1.XYZ at 445.975 MHz.  Node 524951 is ready. "),
        [
            "Dr. A. Lee checked W1.XYZ at 445.975 MHz.",
            "Node 524951 is ready."
        ]
    );
    assert_eq!(
        split("Read the U.S. band plan, e.g. the FM section. Host is 192.168.0.102. Available."),
        [
            "Read the U.S. band plan, e.g. the FM section.",
            "Host is 192.168.0.102.",
            "Available."
        ]
    );
}

#[test]
fn preserves_punctuation_and_avoids_empty_sentences() {
    assert_eq!(
        split("  “Ready?”  Wait!\r\n Continue...\n  No links"),
        ["“Ready?”", "Wait!", "Continue...", "No links"]
    );
    assert!(split(" \t\n  ").is_empty());
    assert_eq!(split("No. Let No. 5 speak."), ["No.", "Let No. 5 speak."]);
    assert_eq!(
        split("准备好了吗？！请发送。"),
        ["准备好了吗？！", "请发送。"]
    );
    assert_eq!(
        split("I did, and so did I. We are finished."),
        ["I did, and so did I.", "We are finished."]
    );
}
