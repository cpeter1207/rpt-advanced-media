# RPT Advanced media preparation

Two independent services prepare audio. The station decides what to play
and when to key the transmitter. Neither service controls the radio.

## File preparation

Use `rptadv-media-ipc` from `rust/media-ipc` in the station’s preparation
tasks. The general service, `rpt-advanced-media`, accepts file requests on
`/run/rpt-advanced-media/prepare.sock`. Authenticate the expected local UID
in both directions. The socket group controls who can reach the worker.

- Send a sealed file with its exact byte count and one `SCM_RIGHTS`
  descriptor beside marker `F`. Uploads are limited to 704 KiB. Other
  snapshots are limited to 128 MiB. `Input::local_file` copies a station
  file in 64 KiB blocks with cancellation and size checks.
- For ordinary file playback use `Input::OrdinaryFile` in streaming mode.
  Marker `L` accompanies the open read-only regular file. The descriptor
  shares the caller’s file position. The File adapter must support direct
  descriptor input. The worker does not need access to the original path.
- A valid speech request on the general socket receives `unavailable`
  before it can reserve a job slot. The worker does not own a speech cache.

## Speech preparation

Use `rpt-advanced-speech` on `/run/rpt-advanced-speech/prepare.sock`.
The station and its speech companion run under the station account. Before
sending speech, negotiate a checked channel with the expected service role.
That check uses a peer process descriptor and systemd service identity.
The speech companion requires support for both operations.

Open a memory or disk control session and publish the active per-port
voice selections. For disk caching the station passes the selected
directory descriptor. Wait for acknowledgement before using a selection.
Retire it before replacing a model. After a restart publish the current
selection again. A stale scope or model must never authorize a job.

Prewarm reusable speech without keying the station. Apply gain to the
playback copy. Literal speech can stream and does not populate the cache.
Streaming speech must be a literal request without prewarming.

## Job lifetime

Each connection negotiates station IPC version 1 and a worker nonce.
Submit one job with its station and catalog generations, a fresh job UUID
and a `CLOCK_MONOTONIC` deadline. Closing the stream revokes the job.
An explicit `cancel` frame identifies the job UUID. Recheck the generation
and deadline before station admission.

A complete prepared result echoes the grant, sample rate and count.
Marker `P` carries a sealed descriptor containing at most 120 seconds
of normalized mono float32 LE at 8–192 kHz. For incremental playback
consume the bounded PCM frames as they arrive. Discard malformed, late
or superseded results. A successful prewarm returns no audio.

`busy` reports a full queue. `unavailable` reports an unavailable provider,
an unsupported request, an I/O error or an allocation failure. `failed`
preserves an upload validation failure. None carries audio.

## Verification

The package installs both services inactive. Activate them with a compatible
Standalone station and its matching providers. See [QUALITY.md](QUALITY.md)
for the native release checks and the separate systemd acceptance checks.
