// Assertions shared by the fixed station role in the disposable guest.
use rptadv_media_ipc::{OnAirScope, PCM_CHUNK, Speech};
use std::{future::Future, io};
use zeroize::Zeroizing;

pub trait Literal {
    fn rate(&self) -> u32;
    fn read(
        &mut self,
        out: &mut [f32; PCM_CHUNK],
    ) -> impl Future<Output = io::Result<Option<usize>>>;
}
pub trait PairedSpeech {
    type Stream: Literal;
    // Publish on the one live verified control stream and await exact ACK.
    fn replace(
        &mut self,
        update: u64,
        selected: &[OnAirScope],
    ) -> impl Future<Output = io::Result<()>>;
    // Positive streaming with checked channel owner retained until terminal.
    fn literal(
        &mut self,
        scope: OnAirScope,
        text: Speech,
    ) -> impl Future<Output = io::Result<Self::Stream>>;
    // Existing typed whole job, requires exactly authenticated warmed terminal.
    fn warm(&mut self, scope: OnAirScope, text: Speech) -> impl Future<Output = io::Result<()>>;
    // Return true only if real job connection was cut before the worker
    // greeting; do not count arbitrary I/O error, provider error, or timeout.
    fn refused_before_job(&mut self, scope: OnAirScope) -> impl Future<Output = io::Result<bool>>;
}

fn request(text: &str, literal: bool, prewarm: bool) -> Speech {
    Speech {
        text: Zeroizing::new(text.to_owned()),
        speed_percent: 100,
        level_db: 0,
        prewarm,
        literal,
        valid_from: None,
    }
}

async fn require_clip(stream: &mut impl Literal) {
    assert_eq!(stream.rate(), 16_000);
    let mut pcm = [0.0; PCM_CHUNK];
    let first = stream
        .read(&mut pcm)
        .await
        .unwrap()
        .expect("useful native speech began");
    assert!(first > 0 && first <= PCM_CHUNK);
    assert!(pcm[..first].iter().all(|sample| sample.is_finite()));
    let mut count = first;
    let mut audible = pcm[..first].iter().any(|sample| sample.abs() > 0.001);
    while let Some(n) = stream.read(&mut pcm).await.unwrap() {
        assert!(n > 0 && n <= PCM_CHUNK);
        assert!(pcm[..n].iter().all(|sample| sample.is_finite()));
        audible |= pcm[..n].iter().any(|sample| sample.abs() > 0.001);
        count += n;
        assert!(count <= 160_000);
    }
    assert!(audible && count > first, "finite multi-chunk useful audio");
    assert!(
        stream.read(&mut pcm).await.is_err(),
        "terminal cannot be reused"
    );
}

pub async fn paired_cycle(
    client: &mut impl PairedSpeech,
    first: OnAirScope,
    replacement: OnAirScope,
    expect_restarted_provider: bool,
) {
    assert_eq!(first.port, replacement.port);
    assert_ne!(first.catalog, replacement.catalog);
    assert!(first.generation < replacement.generation);
    assert!(client.refused_before_job(first).await.unwrap());
    client.replace(1, &[first]).await.unwrap();
    let mut clip = client
        .literal(
            first,
            request("Station ready. This verifies speech.", true, false),
        )
        .await
        .unwrap();
    require_clip(&mut clip).await;
    println!("SPEECH_MATCHED_AMY_16000_PCM_FINITE_EOF");
    client
        .warm(
            first,
            request("This phrase must stay in memory.", false, true),
        )
        .await
        .unwrap();
    println!("SPEECH_MATCHED_COMPOSED_PREWARM_TERMINAL");
    client.replace(2, &[replacement]).await.unwrap();
    assert!(
        client.refused_before_job(first).await.unwrap(),
        "old genuine generation selected earlier"
    );
    client
        .warm(
            replacement,
            request("The next station generation is ready.", false, true),
        )
        .await
        .unwrap();
    if expect_restarted_provider {
        println!("SPEECH_MATCHED_FRESH_PROVIDER_SCOPE_AFTER_RESTART");
    }
    println!("SPEECH_MATCHED_REPLACED_GENERATION_REFUSED_BEFORE_JOB");
}
