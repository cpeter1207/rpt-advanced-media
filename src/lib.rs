//! A prepared PCM crosspoint. Endpoint policy and DSP belong to its caller.
mod abi;

/// A route could not be prepared, or inputs did not match the prepared plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    UnknownSource,
    UnknownSink,
    DuplicateRoute,
    FrameCount,
}

/// Level signals from one admitted, current input. Consumers must qualify
/// each input independently before requesting PTT: merged COS from one input
/// and CTCSS from another must never qualify either input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignalState {
    pub cos: bool,
    pub ctcss: bool,
    pub vad: bool,
    pub ptt_requested: bool,
}

/// Immutable per-sink source lists, in the caller's original mixing order.
pub struct Crosspoint {
    source_count: usize,
    offsets: Vec<usize>,
    routes: Vec<usize>,
}

impl Crosspoint {
    /// Prepare control-side routing. Sources may feed any number of sinks.
    /// An empty route renders silence. Duplicate routes to one sink are errors.
    pub fn prepare(source_count: usize, sinks: &[&[usize]]) -> Result<Self, RouteError> {
        let mut offsets = vec![0];
        let mut routes = Vec::new();
        let mut seen = vec![false; source_count];
        for sources in sinks {
            for &source in *sources {
                let member = seen.get_mut(source).ok_or(RouteError::UnknownSource)?;
                if *member {
                    return Err(RouteError::DuplicateRoute);
                }
                *member = true;
                routes.push(source);
            }
            for &source in *sources {
                seen[source] = false;
            }
            offsets.push(routes.len());
        }
        Ok(Self {
            source_count,
            offsets,
            routes,
        })
    }

    /// Render a sink without allocating or locking. Absent sources are silent.
    /// Do not clip, scale or include sources that are not explicitly routed.
    /// On a bad input or sink, clear this sink without affecting other sinks.
    pub fn render(
        &self,
        sink: usize,
        sources: &[Option<&[f32]>],
        output: &mut [f32],
    ) -> Result<(), RouteError> {
        output.fill(0.0);
        let selected = self.selected(sink, sources.len())?;
        if selected
            .iter()
            .filter_map(|&source| sources[source])
            .any(|input| input.len() != output.len())
        {
            return Err(RouteError::FrameCount);
        }
        for input in selected.iter().filter_map(|&source| sources[source]) {
            add_samples(output, input);
        }
        Ok(())
    }

    /// Deliver each live signal with its source identity, in route order. This
    /// preserves per-source COS/CTCSS/VAD qualification and does not allocate.
    pub fn visit_signals(
        &self,
        sink: usize,
        sources: &[Option<SignalState>],
        mut visit: impl FnMut(usize, SignalState),
    ) -> Result<(), RouteError> {
        for &source in self.selected(sink, sources.len())? {
            if let Some(state) = sources[source] {
                visit(source, state);
            }
        }
        Ok(())
    }

    /// Route live level signals and explicit PTT requests from selected inputs.
    /// Missing inputs assert nothing. COS, CTCSS and VAD never generate PTT.
    /// Route one signal table for audio and signaling, or prepare a different
    /// table when an existing route intentionally carries only one of them.
    pub fn signals(
        &self,
        sink: usize,
        sources: &[Option<SignalState>],
    ) -> Result<SignalState, RouteError> {
        let mut combined = SignalState::default();
        self.visit_signals(sink, sources, |_, input| {
            combined.cos |= input.cos;
            combined.ctcss |= input.ctcss;
            combined.vad |= input.vad;
            combined.ptt_requested |= input.ptt_requested;
        })?;
        Ok(combined)
    }

    fn selected(&self, sink: usize, source_count: usize) -> Result<&[usize], RouteError> {
        if source_count != self.source_count {
            return Err(RouteError::UnknownSource);
        }
        if sink >= self.offsets.len() - 1 {
            return Err(RouteError::UnknownSink);
        }
        Ok(&self.routes[self.offsets[sink]..self.offsets[sink + 1]])
    }
}

fn add_samples(output: &mut [f32], input: &[f32]) {
    for (sample, addition) in output.iter_mut().zip(input) {
        *sample += addition;
    }
}
