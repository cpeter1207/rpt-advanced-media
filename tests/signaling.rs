use rptadv_audio_crosspoint::{Crosspoint, RouteError, SignalState};

#[test]
fn routes_cos_ctcss_vad_and_explicit_ptt_without_deriving_keying() {
    // One local receiver, one link, and one phone patch. The caller is not
    // connected back to its own send path. The fourth sink is isolated.
    let plan = Crosspoint::prepare(3, &[&[0, 1, 2], &[0, 2], &[0, 1], &[]]).unwrap();
    let local = SignalState {
        cos: true,
        ctcss: true,
        ..SignalState::default()
    };
    let link = SignalState {
        ptt_requested: true,
        ..SignalState::default()
    };
    let phone = SignalState {
        vad: true,
        ..SignalState::default()
    };
    let states = [Some(local), Some(link), Some(phone)];
    assert_eq!(
        plan.signals(0, &states),
        Ok(SignalState {
            cos: true,
            ctcss: true,
            vad: true,
            ptt_requested: true,
        })
    );
    assert_eq!(
        plan.signals(1, &states),
        Ok(SignalState { vad: true, ..local })
    );
    assert_eq!(
        plan.signals(2, &states),
        Ok(SignalState {
            ptt_requested: true,
            ..local
        })
    );
    assert_eq!(plan.signals(3, &states), Ok(SignalState::default()));
}

#[test]
fn absent_sources_release_ptt_and_a_missing_sink_reports_an_error() {
    let plan = Crosspoint::prepare(2, &[&[0, 1]]).unwrap();
    let key = Some(SignalState {
        ptt_requested: true,
        ..SignalState::default()
    });
    assert!(plan.signals(0, &[None, key]).unwrap().ptt_requested);
    assert!(plan.signals(0, &[key, None]).unwrap().ptt_requested);
    assert_eq!(plan.signals(0, &[None, None]), Ok(SignalState::default()));
    assert_eq!(plan.signals(0, &[]), Err(RouteError::UnknownSource));
    assert_eq!(plan.signals(1, &[None, None]), Err(RouteError::UnknownSink));
}

#[test]
fn preserves_signaling_source_identity_and_does_not_replay_a_lost_input() {
    let matrix = Crosspoint::prepare(3, &[&[2, 0, 1], &[0]]).unwrap();
    let cos = SignalState {
        cos: true,
        ..SignalState::default()
    };
    let ctcss = SignalState {
        ctcss: true,
        ..SignalState::default()
    };
    let vad = SignalState {
        vad: true,
        ..SignalState::default()
    };
    let mut visited = Vec::new();
    matrix
        .visit_signals(0, &[Some(cos), Some(ctcss), Some(vad)], |id, state| {
            visited.push((id, state));
        })
        .unwrap();
    assert_eq!(visited, [(2, vad), (0, cos), (1, ctcss)]);
    assert!(!visited.iter().any(|(_, state)| state.cos && state.ctcss));
    visited.clear();
    matrix
        .visit_signals(1, &[None, Some(ctcss), Some(vad)], |id, state| {
            visited.push((id, state));
        })
        .unwrap();
    assert!(visited.is_empty());
}
