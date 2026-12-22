use super::*;
use std::{
    io::{Seek, SeekFrom},
    os::unix::fs::MetadataExt,
};

#[test]
fn staged_trial_keeps_the_checked_pair_private_and_cleans_both_leaves() {
    let source = Draft::new().unwrap();
    let input = |leaf: &str, data: &[u8]| {
        let path = source.0.join(leaf);
        fs::write(&path, data).unwrap();
        let mut file = File::open(path).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file
    };
    let model = input(MODEL, b"model");
    let config = input(CONFIG, b"sidecar");
    let draft = Draft::new().unwrap();
    let directory = draft.0.clone();
    let path = directory.join("voice.part.onnx");
    let sidecar = directory.join("voice.part.onnx.json");
    assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o700);
    draft.copy(MODEL, &model, 5, &|| false).unwrap();
    draft.copy(CONFIG, &config, 7, &|| false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"model");
    assert_eq!(fs::read(&sidecar).unwrap(), b"sidecar");
    for file in [path, sidecar] {
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
    }
    assert!(draft.copy(MODEL, &model, 5, &|| false).is_err());
    drop(draft);
    assert!(!directory.exists());
    let failed = Draft::new().unwrap();
    let directory = failed.0.clone();
    assert_eq!(
        failed.copy(MODEL, &model, 5, &|| true).unwrap_err().kind(),
        ErrorKind::Interrupted
    );
    assert_eq!(
        failed
            .copy(CONFIG, &config, 8, &|| false)
            .unwrap_err()
            .kind(),
        ErrorKind::UnexpectedEof
    );
    drop(failed);
    assert!(!directory.exists());
}

#[test]
fn voice_receipt_distinguishes_rejected_models_from_transient_process_failure() {
    use SpeechProbeStatus::{Invalid, Unavailable, Valid};
    assert_eq!(status(Ok(())), Valid);
    for error in [
        MediaError::InvalidRequest,
        MediaError::InvalidOutput,
        MediaError::Unavailable,
    ] {
        assert_eq!(status(Err(error)), Invalid);
    }
    for error in [
        MediaError::Io,
        MediaError::ProcessFailed,
        MediaError::Cancelled,
        MediaError::TimedOut,
        MediaError::IncompatibleAdapter,
    ] {
        assert_eq!(status(Err(error)), Unavailable);
    }
}
