# Common endpoint contract for the combined controller cutover

This describes the host boundary, not a new protocol, connection manager, codec
or clock. AllStarLink, EchoLink, WebRTC, phone, and local radio feed the existing
controller-owned media graph. Transport-specific account and call admission
remain at their existing owners. The host publishes only a prepared, bounded
routing plan; the matrix does no blocking I/O or route discovery.

## Identity and lifetime

The admitted endpoint owner binds an immutable prepared route slot to one
station graph generation, one opaque service/physical source incarnation and
one endpoint generation. A renewed transport is a new incarnation, not the
old endpoint with a reused slot. Graph change and physical capture change are
independent: reuse existing stream identity where hardware stream continuity
was explicitly preserved, not across a replacement transport. Release revokes
authority to publish more work; old queued PCM, level updates, and key requests
never bind a new occupant. Atomically detach or recycle only after the old
callback is quiescent. Existing station mute and RF interlocks remain authoritative.

## PCM, time, and signals

- A current mono PCM block identifies exact half-open sample extent, owning
  stream/generation and rate. At the existing host admission boundary, use the
  current normalized controller sample clock and existing
  `SourcePosition { generation, sample, stream, born_ns }`. Preserve a valid
  source birth time when the provider established it; absence is not zero and
  is not permission to freshly restamp buffered media. A deadline has the
  existing owner-clock meaning. Keep negotiated transport rate and conversion
  outside the crosspoint, with no redundant audio buffer or resampler.
- A present zero-filled block is deliberate silence and can preserve timing.
  Missing data is absent, not an invented block. Explicit reset/end markers
  retain their current transport/clock meaning; PLC reset is not a missing
  interval. Audio availability does not imply key state.
- Keep timestamped level observations attributed to their own source. Track
  presence/validity separately from a false level. COS, CTCSS, and VAD are
  independent; never infer them from compound admission or another stream.
  Audio position is not the arrival time of a signaling update on a stale
  or VAD-delayed source. For USBRadioPlus use the negotiated native metadata,
  not a cached physical status snapshot. Keep DCS distinct.
- A gateway-originated key transition is an input fact. Only after existing
  station policy has admitted an explicit destination key request may the
  runtime map it to a PTT output. Missing/revoked sources leave no demand;
  authorities and interlocks remain the same. DTMF identity, native receipt,
  scheduling, privacy and conversion remain with their established owners.
- The hot crosspoint call uses prepared per-generation route indices and
  borrows current PCM/signal rows only for that call. Gate timestamps and
  generation before the allocation-free matrix boundary. Preserve original
  mixing order, common-program-minus-exclusion, and the private/public
  telemetry overlays; no per-destination re-mix of every source.

## Shared verification

Test one provenance/privacy/keying vector set on the Standalone controller and
reuse the fixtures for every provider rather than requiring identical protocols.
Verify exact active/retired source identities, absence versus deliberate
silence, preserved release/timing, private DTMF and phone mix-minus, bounded
callback/query results, and independent invalidation. Then require unchanged
operator-visible routes and native AMD64/ARM64 acceptance together. Do not
publish partial controller cutovers or install on real hardware until the
combined release passes its gates.
