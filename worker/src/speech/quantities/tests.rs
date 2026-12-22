use super::quantity;

#[test]
fn signed_readings_use_cached_cardinals_and_decimal_digits() {
    for (input, expected) in [
        ("+0.05", &["plus", "zero", "point", "zero", "five"][..]),
        (
            "-1,060.7",
            &["minus", "one", "thousand", "60", "point", "seven"][..],
        ),
        (
            "307,802",
            &[
                "three", "hundred", "seven", "thousand", "eight", "hundred", "two",
            ][..],
        ),
        (
            "700,094",
            &["seven", "hundred", "thousand", "90", "four"][..],
        ),
        ("0", &["zero"][..]),
    ] {
        let parts = quantity(input).unwrap();
        let spoken: Vec<_> = parts.iter().map(|part| part.as_ref()).collect();
        assert_eq!(spoken, expected, "{input}");
    }
}

#[test]
fn identifiers_and_malformed_readings_remain_opaque() {
    for input in [
        "", "+", "-", "01", "0,123", "1234,000", "1,20", "1,2a0", "1,,200", "1.", ".1", "1.2.3",
        "1e5", "NaN", "−2", "١٥",
    ] {
        assert!(quantity(input).is_none(), "{input}");
    }
}

#[test]
fn grouped_readings_respect_the_same_unsigned_limit() {
    let maximum = quantity("18,446,744,073,709,551,615").unwrap();
    assert_eq!(quantity("18446744073709551615").unwrap(), maximum);
    assert_eq!(&maximum[..2], &["18", "quintillion"]);
    assert_eq!(&maximum[maximum.len() - 3..], &["six", "hundred", "15"]);
    for overflow in [
        "18446744073709551616",
        "18,446,744,073,709,551,616",
        "19,000,000,000,000,000,000",
    ] {
        assert!(quantity(overflow).is_none(), "{overflow}");
    }
}
