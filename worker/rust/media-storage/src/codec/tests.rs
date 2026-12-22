use super::*;

#[test]
fn provider_failures_do_not_publish_or_play_incomplete_audio() {
    use std::{env, fs, process::Command};

    const SELECTOR: &str =
        "codec::tests::provider_failures_do_not_publish_or_play_incomplete_audio";
    const FAULT: &str = "RPTADV_TEST_STORAGE_OPUS_FAULT";
    if let Ok(fault) = env::var(FAULT) {
        let encoded = encode_clip(CLOCK as u32, &[0.1; 600]);
        match fault.as_str() {
            "packet" => assert_eq!(encoded, Err(Error::Invalid)),
            "pcm" => assert!(matches!(
                decode_clip(&encoded.unwrap(), CLOCK),
                Err(Error::Invalid)
            )),
            _ => assert_eq!(encoded, Err(Error::Unavailable)),
        }
        return;
    }

    // Replace the codec only in fresh test processes, leaving the real
    // library loaded by other recording and playback tests unchanged.
    let directory = env::temp_dir().join(format!("rpt-opus-fault-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&directory).unwrap();
    let source = directory.join("codec.c");
    let provider = directory.join("libopus.so.0");
    fs::write(
        &source,
        r#"
#include <math.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>

static int fixture_encoder, fixture_decoder;

void *opus_encoder_create(int rate, int channels, int app, int *error) {
    return &fixture_encoder;
}
void *opus_decoder_create(int rate, int channels, int *error) {
    return &fixture_decoder;
}
void opus_encoder_destroy(void *encoder) {}
void opus_decoder_destroy(void *decoder) {}

int opus_encoder_ctl(void *encoder, int request, ...) {
    if (request == atoi(getenv("RPTADV_TEST_STORAGE_OPUS_FAULT"))) return -1;
    if (request == 4027) {
        va_list args;
        va_start(args, request);
        *va_arg(args, int *) = 312;
        va_end(args);
    }
    return 0;
}
int opus_encode_float(void *encoder, const float *pcm, int frames,
                      unsigned char *packet, int max_bytes) {
    if (strcmp(getenv("RPTADV_TEST_STORAGE_OPUS_FAULT"), "packet") == 0) return 0;
    packet[0] = 0xf8;
    return 1;
}
int opus_decode_float(void *decoder, const unsigned char *packet, int bytes,
                      float *pcm, int frames, int fec) {
    memset(pcm, 0, (size_t)frames * sizeof(float));
    pcm[0] = NAN;
    return frames;
}
"#,
    )
    .unwrap();
    let compile = Command::new("cc")
        .args(["-shared", "-fPIC"])
        .arg(&source)
        .arg("-o")
        .arg(&provider)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let prior = env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let paths = env::join_paths(
        std::iter::once(directory.clone())
            .chain(env::split_paths(&prior).filter(|path| !path.as_os_str().is_empty())),
    )
    .unwrap();
    let executable = env::current_exe().unwrap();
    let receipts = ["4002", "4006", "4020", "4027", "packet", "pcm"].map(|fault| {
        let result = Command::new(&executable)
            .args(["--exact", SELECTOR])
            .env("LD_LIBRARY_PATH", &paths)
            .env(FAULT, fault)
            .output()
            .unwrap();
        (fault, result)
    });
    fs::remove_dir_all(directory).unwrap();
    for (fault, result) in receipts {
        let output = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && output.contains("1 passed; 0 failed"),
            "{fault}: {output}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn rejects_damaged_recording_pages_before_playback() {
    let original = encode_clip(CLOCK as u32, &vec![0.1; 840]).unwrap();
    let mut offset = 0;
    let mut pages = Vec::new();
    while offset < original.len() {
        let start = offset;
        Page::read(&original, &mut offset).unwrap();
        pages.push(start..offset);
    }
    let [head, comments, audio] = pages.try_into().unwrap();

    assert_eq!(decode_clip(&original, CLOCK).unwrap().samples.len(), 840);

    // Keep the checksum valid so each damaged field reaches its own check.
    let rejected = |name: &str, page: &std::ops::Range<usize>, field, bytes: &[u8]| {
        let mut damaged = original.clone();
        let start = page.start + field;
        damaged[start..start + bytes.len()].copy_from_slice(bytes);
        let checksum = crc(&damaged[page.clone()]);
        damaged[page.start + 22..page.start + 26].copy_from_slice(&checksum.to_le_bytes());
        assert!(
            matches!(decode_clip(&damaged, CLOCK), Err(Error::Invalid)),
            "{name}"
        );
    };
    for (name, page, field, value) in [
        ("capture pattern", &head, 0, b'X'),
        ("unsupported continued packet", &head, 27, 255),
        ("head sequence", &head, 18, 1),
        ("head flags", &head, 5, 0),
        ("head granule", &head, 6, 1),
        ("head version", &head, 28 + 8, 2),
        ("head gain", &head, 28 + 16, 1),
        (
            "comments serial",
            &comments,
            14,
            original[comments.start + 14] ^ 1,
        ),
        ("comments sequence", &comments, 18, 2),
        ("comments flags", &comments, 5, 2),
        ("comments granule", &comments, 6, 1),
        ("audio serial", &audio, 14, original[audio.start + 14] ^ 1),
        ("audio sequence", &audio, 18, 5),
        ("audio flags", &audio, 5, 2),
        ("missing end flag", &audio, 5, 0),
    ] {
        rejected(name, page, field, &[value]);
    }
    for (name, granule) in [
        ("no audio positions", 0u64),
        ("last frame wholly discarded", CLOCK_FRAME as u64),
        (
            "last frame extends past packet",
            (2 * CLOCK_FRAME + 1) as u64,
        ),
    ] {
        rejected(name, &audio, 6, &granule.to_le_bytes());
    }
    assert!(matches!(
        decode_clip(&original[..audio.start], CLOCK),
        Err(Error::Invalid)
    ));

    // Ogg Opus may trim only the final page. A storage recording must reject
    // an interior page that claims fewer decoded samples than its packets carry.
    let samples = vec![0.1; FRAMES_PER_PAGE * CLOCK_FRAME + 840];
    let mut recording = encode_clip(CLOCK as u32, &samples).unwrap();
    let mut offset = 0;
    for _ in 0..2 {
        Page::read(&recording, &mut offset).unwrap();
    }
    let start = offset;
    let first = Page::read(&recording, &mut offset).unwrap();
    assert_eq!(first.flags, 0);
    assert_eq!(
        decode_clip(&recording, samples.len())
            .unwrap()
            .samples
            .len(),
        samples.len()
    );
    let granule = (first.granule - 1) as u64;
    recording[start + 6..start + 14].copy_from_slice(&granule.to_le_bytes());
    let checksum = crc(&recording[start..offset]);
    recording[start + 22..start + 26].copy_from_slice(&checksum.to_le_bytes());
    assert!(matches!(
        decode_clip(&recording, samples.len()),
        Err(Error::Invalid)
    ));
}

#[test]
fn storage_decoder_rejects_unsupported_packet_layouts() {
    let samples = [0.1; 840];
    let source = encode_clip(CLOCK as u32, &samples).unwrap();
    let mut offset = 0;
    let head = Page::read(&source, &mut offset).unwrap();
    let head_end = offset;
    let comments = Page::read(&source, &mut offset).unwrap();
    let comments_end = offset;
    let audio = Page::read(&source, &mut offset).unwrap();
    let audio_packet = audio.body[..usize::from(audio.sizes[0])].to_vec();

    let rejected = |name, page: &Page<'_>, start, end, packets: Vec<Vec<u8>>| {
        let mut recording = source[..start].to_vec();
        append_page(
            &mut recording,
            page.serial,
            page.sequence,
            page.flags,
            page.granule,
            &packets,
        );
        recording.extend_from_slice(&source[end..]);
        assert!(
            matches!(decode_clip(&recording, CLOCK), Err(Error::Invalid)),
            "{name}"
        );
    };

    rejected(
        "split header",
        &head,
        0,
        head_end,
        vec![head.body[..10].to_vec(), head.body[10..].to_vec()],
    );
    rejected(
        "short header",
        &head,
        0,
        head_end,
        vec![head.body[..18].to_vec()],
    );
    rejected(
        "split comment",
        &comments,
        head_end,
        comments_end,
        vec![comments.body[..8].to_vec(), comments.body[8..].to_vec()],
    );
    for (name, packets) in [
        ("empty audio page", Vec::new()),
        (
            "too many audio packets",
            vec![audio_packet.clone(); FRAMES_PER_PAGE + 1],
        ),
        ("empty audio packet", vec![Vec::new(), audio_packet.clone()]),
        (
            "audio packet above the bit-rate cap",
            vec![vec![0; MAX_PACKET + 1], audio_packet],
        ),
    ] {
        rejected(name, &audio, comments_end, offset, packets);
    }
    assert_eq!(
        decode_clip(&source, CLOCK).unwrap().samples.len(),
        samples.len()
    );
}

#[test]
fn recording_playback_skips_complete_pre_roll_frames() {
    let source: [f32; 2 * CLOCK_FRAME] =
        std::array::from_fn(|index| 0.125 * (std::f32::consts::TAU * index as f32 / 96.0).sin());
    let recording = encode_clip(CLOCK as u32, &source).unwrap();
    let mut offset = 0;
    let head = Page::read(&recording, &mut offset).unwrap();
    let lookahead = u16::from_le_bytes(head.body[10..12].try_into().unwrap());
    let trim = |additional: usize| {
        let mut header = head.body.to_vec();
        let skip = lookahead + u16::try_from(additional).unwrap();
        header[10..12].copy_from_slice(&skip.to_le_bytes());
        let mut trimmed = Vec::new();
        append_page(&mut trimmed, head.serial, 0, 2, 0, &[header]);
        trimmed.extend_from_slice(&recording[offset..]);
        trimmed
    };

    let playable = decode_clip(&trim(CLOCK_FRAME), CLOCK).unwrap();
    assert_eq!(playable.samples.len(), CLOCK_FRAME);
    assert!(playable.samples.iter().any(|sample| sample.abs() > 0.05));
    assert!(matches!(
        decode_clip(&trim(source.len()), CLOCK),
        Err(Error::Invalid)
    ));
}

#[test]
fn stored_audio_requires_complete_twenty_millisecond_packets() {
    let samples = [0.125f32; CLOCK_FRAME / 2];
    let api = Api::load().unwrap();
    // SAFETY: the native rate and mono channel count are supported.
    let pointer = unsafe { (api.create_encoder)(CLOCK as i32, 1, APPLICATION_AUDIO, null_mut()) };
    let encoder = Instance {
        handle: NonNull::new(pointer).unwrap(),
        destroy: api.destroy_encoder,
    };
    let mut packet = vec![0u8; MAX_PACKET];
    let size = unsafe {
        (api.encode)(
            encoder.handle.as_ptr(),
            samples.as_ptr(),
            samples.len() as i32,
            packet.as_mut_ptr(),
            MAX_PACKET as i32,
        )
    };
    assert!((1..=MAX_PACKET as i32).contains(&size));
    packet.truncate(size as usize);

    let clip = encode_clip(CLOCK as u32, &samples).unwrap();
    let mut offset = 0;
    let head = Page::read(&clip, &mut offset).unwrap();
    Page::read(&clip, &mut offset).unwrap();
    let mut short = clip[..offset].to_vec();
    append_page(&mut short, head.serial, 2, 4, samples.len(), &[packet]);
    assert!(matches!(decode_clip(&short, CLOCK), Err(Error::Invalid)));
}

#[test]
fn speech_cache_rejects_positions_between_native_samples() {
    let key = [19; 32];
    let samples = [0.1; 160];
    let source = encode_cache(16_000, &samples, &key).unwrap();
    let decoded = decode_cache(&source, CLOCK, &key).unwrap();
    assert_eq!(
        (decoded.rate, decoded.samples.len()),
        (16_000, samples.len())
    );

    let mut offset = 0;
    let head = Page::read(&source, &mut offset).unwrap();
    let head_end = offset;
    Page::read(&source, &mut offset).unwrap();
    let audio_start = offset;
    let audio = Page::read(&source, &mut offset).unwrap();
    let skip = u16::from_le_bytes(head.body[10..12].try_into().unwrap());
    let granule = audio.granule as u64;
    assert_eq!((u64::from(skip) % 3, granule % 3), (0, 0));
    let unaligned_skip = (skip + 1).to_le_bytes();
    let unaligned_granule = (granule + 1).to_le_bytes();

    for (start, end, field, value) in [
        (0, head_end, 28 + 10, unaligned_skip.as_slice()),
        (audio_start, offset, 6, unaligned_granule.as_slice()),
    ] {
        let mut recording = source.clone();
        let begin = start + field;
        recording[begin..begin + value.len()].copy_from_slice(value);
        let checksum = crc(&recording[start..end]);
        recording[start + 22..start + 26].copy_from_slice(&checksum.to_le_bytes());
        assert!(matches!(
            decode_cache(&recording, CLOCK, &key),
            Err(Error::Invalid)
        ));
    }
}

#[test]
fn maximum_duration_cache_audio_fits_the_disk_read_limit() {
    // Every accepted rate represents at most MAX_SECONDS at the Ogg clock;
    // conversion to 48 kHz rounds up only to the next whole sample.
    let rate = 8_000;
    let samples: Vec<f32> = (0..rate * MAX_SECONDS)
        .map(|i| if i % 20 < 10 { 0.25 } else { -0.25 })
        .collect();
    let record = encode_cache(rate as u32, &samples, &[7; 32]).unwrap();
    let mut offset = 0;
    let head = Page::read(&record, &mut offset).unwrap();
    let tags = Page::read(&record, &mut offset).unwrap();
    assert!(head.body.starts_with(b"OpusHead"));
    assert!(tags.body.starts_with(b"OpusTags"));
    let headers = offset;

    // The pre-skip field is u16. Each capped packet uses one lacing byte;
    // the encoder packs FRAMES_PER_PAGE packets into each 27-byte Ogg header.
    let frames = (MAX_SECONDS * CLOCK + usize::from(u16::MAX)).div_ceil(CLOCK_FRAME);
    let bound = headers + frames * (MAX_PACKET + 1) + frames.div_ceil(FRAMES_PER_PAGE) * 27;
    assert!(record.len() <= bound);
    assert!(bound <= crate::disk::MAX_RECORD_BYTES);
    let mut packets = 0;
    while offset < record.len() {
        let page = Page::read(&record, &mut offset).unwrap();
        assert!(
            page.sizes
                .iter()
                .all(|&size| (1..=MAX_PACKET).contains(&usize::from(size)))
        );
        if offset < record.len() {
            assert_eq!(page.sizes.len(), FRAMES_PER_PAGE);
        } else {
            assert!((1..=FRAMES_PER_PAGE).contains(&page.sizes.len()));
        }
        packets += page.sizes.len();
    }
    assert!((MAX_SECONDS * 50..=frames).contains(&packets));
}

#[test]
fn generated_ogg_crc_table_matches_the_reference_checksum() {
    // Run the compile-time table generator at runtime in the optimized test.
    let generate = std::hint::black_box(crc_table as fn() -> [u32; 256]);
    let table = generate();
    let checksum = b"123456789".iter().fold(0u32, |crc, &byte| {
        (crc << 8) ^ table[usize::from((crc >> 24) as u8 ^ byte)]
    });
    assert_eq!(checksum, 0x89a1_897f);
}

#[test]
fn stores_mono_bounded_vbr_and_round_trips_exact_duration() {
    let input: Vec<_> = (0..7177)
        .map(|i| {
            if i < 2000 {
                0.0
            } else {
                (i as f32 * 0.071).sin() * 0.4
            }
        })
        .collect();
    let encoded = encode_clip(16_000, &input).unwrap();
    let mut sizes = std::collections::BTreeSet::new();
    let mut offset = 0;
    while offset < encoded.len() {
        let page = Page::read(&encoded, &mut offset).unwrap();
        if page.sequence > 1 {
            assert!(page.sizes.iter().all(|&size| size > 0 && size <= 160));
            sizes.extend(page.sizes.iter().copied());
        }
    }
    assert!(sizes.len() > 1);
    let decoded = decode_clip(&encoded, 22_000).unwrap();
    assert_eq!(decoded.rate, 48_000);
    assert_eq!(decoded.samples.len(), input.len() * 3);
    assert!(
        decoded
            .samples
            .iter()
            .all(|s| s.is_finite() && s.abs() <= 1.0)
    );
    assert!(decoded.samples.iter().any(|s| s.abs() > 0.2));
    assert!(decode_clip(&encoded, decoded.samples.len() - 1).is_err());
    assert!(decode_clip(&encoded[..encoded.len() - 1], 22_000).is_err());
}

#[test]
fn stores_non_native_voice_rates_at_the_controller_playout_rate() {
    for (source_rate, frames) in [(22_050, 221_usize), (44_100, 8_820)] {
        let source: Vec<_> = (0..frames)
            .map(|frame| (frame as f32 * 0.071).sin() * 0.45)
            .collect();
        let playout_frames = (frames * 48_000).div_ceil(source_rate as usize);
        let voicemail = encode_clip(source_rate, &source).unwrap();
        let cache_key = [0x42; 32];
        let speech = encode_cache(source_rate, &source, &cache_key).unwrap();

        for decoded in [
            decode_clip(&voicemail, playout_frames).unwrap(),
            decode_cache(&speech, playout_frames, &cache_key).unwrap(),
        ] {
            assert_eq!(decoded.rate, 48_000);
            assert_eq!(decoded.samples.len(), playout_frames);
            assert!(decoded.samples.iter().all(|sample| sample.abs() <= 1.0));
            assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.2));
        }
        assert!(decode_cache(&speech, playout_frames, &[0; 32]).is_err());
    }
}
