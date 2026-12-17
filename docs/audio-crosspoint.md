# Shared audio crosspoint

Use the independent RPT Advanced media package, not a second mixer in a
gateway or another controller mode. Give each admitted audio source and
sink a prepared slot. An ordered, sparse route table describes the sources
that feed each sink. Build and validate plans on the control side; render
one completed plan per audio block without allocating, locking or waiting.

Initially model the existing route policy: receiver/transmitter per port,
directed link and phone endpoints, and the existing local-only/targeted
branches. A duplex endpoint's own incoming signal must be absent from its
send mix whenever current policy excludes it. Inactive sources are silent,
not sticky. Missing, stale or blocked sources never carry forward.
Ownership of admission, keying, tone, DTMF, telemetry, clipping protection,
configuration, codecs, jitter buffering and Asterisk channels stays where
it already is. Preserve existing floating-point order and gain placement at
host boundaries. Keep blocked sinks isolated from other destinations.

The matrix can share one link or phone patch across multiple ports and can
host future stream producers or sinks without another mixer. Do not enable
new routes, add streaming endpoints or configuration, or change console
behavior in this extraction.

## Stages
1. Pin fan-out, fan-in, ordered mixing, mix-minus by excluded route, idle
   sources, invalid-route rejection and per-sink buffer isolation in tests.
2. Offer a narrow versioned shared-library ABI and native Debian packages;
   validate external loading, bounds and no allocations on the render path.
3. Characterize real current Standalone and Asterisk paths: radio DSP,
   peer groups/keying, self-exclusion, telemetry scope, phone mute and
   prompt privacy, lifecycle and disconnect. Reuse existing fixtures and
   compare the new outputs against captured baseline, without keeping a
   shipped legacy mixer. Keep the AllStarLink local PCM transport distinct.
4. Replace proven paths incrementally in source with one published route
   path per behavior, then pass both architectures and measure real audio
   cost and comparable build/test time. Do not deploy to live nodes.

## Signal routing

Route current COS, CTCSS detect, VAD, and explicit, already-qualified PTT
requests as typed sideband state. A missing, disconnected or unadmitted
source asserts nothing. Fuse selected PTT requests without synthesizing one
from COS, CTCSS or VAD. Never qualify a receiver using signals combined across
different inputs. Host-specific direction, polarity, squelch, timeout and key
control remain in existing policy. A sink can use the same table as its PCM
or a different table when the current behavior intentionally differs. The
published transport must exchange each audio block and its signal state
under compatible generation and lifetime rules, with safe PTT release on
cutover, loss or teardown. Preserve existing timing of signal changes.

### Pin these operator-visible cases at the first controller integration

Reuse the pre-cutover alpha36 controller tests as the oracle. Do not reimplement
telemetry or DTMF policy inside the matrix.

- RF-only DTMF regeneration: `regeneration_replaces_rf_not_peer_program_or_parrot_capture`.
  RF sees [0.25, 0, 0.5, 0.5], including a deliberately keyed silent frame.
  Peer programme and parrot capture each keep [0.5, 0.5, 0.5, 0.5].
  `regeneration_gap_is_not_missing_pcm_and_media_keeps_advancing` distinguishes
  present zero PCM from absent input independently from output samples.
  Also keep the duplex/timeout and no-pseudo-CTCSS test.
- Identity-addressed reply: `addressed_reply_waits_for_local_receive_and_keeps_monitor_routes_scoped`.
  After local unkey, deliver only to the initiating monitor or grouped standby;
  confirm RF is silent and unkeyed and a foreign peer gets no private reply.
  In the real phone fixture also assert phone-only command replies stay off RF.
- If using a network-only hub, it has no RF producer or PTT sink. A fabricated
  silent RF producer would not be equivalent.

Assert each sink's PCM and PTT separately at the actual packaged boundary,
on both host paths where supported. Do not label isolated table tests as parity.

Use source-tagged signaling to qualify inputs independently. For example, one
receiver's COS and another's CTCSS cannot qualify either receiver. Supply only
current inputs per processing span; a missing or unrouted input emits no
update or PTT request. The controller still owns transmit admission.

### Shared provider and first controller migration

The Debian runtime package installs `librptadv_audio_crosspoint.so.1`; the SDK
installs the v1 C header, linker symlink, and ABI-1 pkg-config entry. The route
plan is owned by the control path; render sees only that call's currently
admitted audio and signal rows. Neither PCM nor PTT is retained. Signal levels
are output by source index. PTT is the OR only of explicitly requested, routed
demands and is independent of COS, CTCSS and VAD. The caller still enforces
generation, expiry and RF interlocks. Invalid selected frame counts clear the
selected output without contaminating any other sink.

First migrate the exact eligible selected peer sum going into the existing RF
controller. Keep announcement/privacy routing, parrot capture/regen and
destination-specific mix-minus in their original graphs for that parity
checkpoint. Do not ship only the first migration slice.

The appended v1 mix-minus operation takes an already-calculated program plane
and the exact exclusion plane for a sink. It does one subtraction per sample;
it does not re-sum all sources per destination. Add targeted/public telemetry
under the existing controller routing policy after this subtraction.
