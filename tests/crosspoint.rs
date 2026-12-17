use rptadv_audio_crosspoint::{Crosspoint, RouteError};

#[test]
fn any_source_fans_out_and_destinations_get_distinct_mix_minus() {
    // Receiver, received link, phone caller; transmitter, link send, caller send.
    let plan = Crosspoint::prepare(3, &[&[0, 1, 2][..], &[0, 2], &[0, 1], &[]]).unwrap();
    let sources: [Option<&[f32]>; 3] = [
        Some(&[0.125, 0.25]),
        Some(&[0.25, -0.125]),
        Some(&[0.5, 0.125]),
    ];
    for (sink, expected) in [
        (0, [0.875, 0.25]),
        (1, [0.625, 0.375]),
        (2, [0.375, 0.125]),
        (3, [0.0, 0.0]),
    ] {
        let mut output = [9.0; 2];
        assert_eq!(plan.render(sink, &sources, &mut output), Ok(()));
        assert_eq!(output, expected);
    }
}

#[test]
fn missing_sources_are_silent_without_blocking_healthy_outputs() {
    let plan = Crosspoint::prepare(2, &[&[0][..], &[1], &[0, 1]]).unwrap();
    let mut output = [9.0; 2];
    let sources: [Option<&[f32]>; 2] = [None, Some(&[0.5, 0.25])];
    assert_eq!(plan.render(0, &sources, &mut output), Ok(()));
    assert_eq!(output, [0.0; 2]);
    assert_eq!(plan.render(2, &sources, &mut output), Ok(()));
    assert_eq!(output, [0.5, 0.25]);
    let sources: [Option<&[f32]>; 2] = [Some(&[1.0]), Some(&[0.5, 0.25])];
    assert_eq!(
        plan.render(2, &sources, &mut output),
        Err(RouteError::FrameCount)
    );
    assert_eq!(output, [0.0; 2]);
    assert_eq!(plan.render(1, &sources, &mut output), Ok(()));
    assert_eq!(output, [0.5, 0.25]);
}

#[test]
fn invalid_routes_are_rejected_and_wrong_output_is_silent() {
    assert_eq!(
        Crosspoint::prepare(2, &[&[2]]).err(),
        Some(RouteError::UnknownSource)
    );
    assert_eq!(
        Crosspoint::prepare(2, &[&[0, 0]]).err(),
        Some(RouteError::DuplicateRoute)
    );
    let plan = Crosspoint::prepare(1, &[&[0]]).unwrap();
    let mut output = [7.0];
    assert_eq!(
        plan.render(1, &[None], &mut output),
        Err(RouteError::UnknownSink)
    );
    assert_eq!(output, [0.0]);
    output = [7.0];
    assert_eq!(
        plan.render(0, &[], &mut output),
        Err(RouteError::UnknownSource)
    );
    assert_eq!(output, [0.0]);
}

#[test]
fn render_preserves_explicit_mix_order_without_clipping() {
    let plan = Crosspoint::prepare(3, &[&[0, 1, 2], &[0, 2, 1]]).unwrap();
    let sources: [Option<&[f32]>; 3] =
        [Some(&[1.0, 0.75]), Some(&[-1.0, 0.75]), Some(&[1e-8, 0.75])];
    let mut output = [0.0; 2];
    plan.render(0, &sources, &mut output).unwrap();
    assert_eq!(output, [1e-8, 2.25]);
    plan.render(1, &sources, &mut output).unwrap();
    assert_eq!(output, [0.0, 2.25]);
}
