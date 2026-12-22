use super::*;

#[test]
fn recording_read_rejects_growth_or_truncation_from_the_observed_file_size() {
    let recording = b"recording";
    let size = recording.len() as u64;
    assert_eq!(
        read_at_file_size(&mut recording.as_slice(), size).unwrap(),
        recording
    );
    for changed in [size - 1, size + 1] {
        assert_eq!(
            read_at_file_size(&mut recording.as_slice(), changed)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn duration_rejects_unbounded_invalid_or_empty_audio() {
    for (rate, length) in [(7_999, 1), (192_001, 1), (16_000, 0), (8_000, 8_001)] {
        assert_eq!(duration(rate, &vec![0.1; length], 1), Err(Error::Invalid));
    }
    assert_eq!(duration(8_000, &[0.1; 8_000], 1), Ok(1000));
    assert_eq!(duration(192_000, &[0.1], 1), Ok(1));
}
