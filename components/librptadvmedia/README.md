# Media preparation

`librptadvmedia1` validates an installed pair of file and speech providers,
owns their contexts and checks source-rate PCM events. This is the initial
preparation boundary from [Product at 5751f384](https://github.com/cpeter1207/rpt_advanced/blob/5751f384/rust/product/src/media.rs).
The existing providers own decoding and synthesis. Product still selects
the providers, supervises work, converts source audio through the shared
ring, caches speech and admits prepared playback.

## Using the library

Install `librptadvmedia-dev` and use `pkg-config --cflags --libs rptadvmedia`.
The development package depends on the published ABI 3 file and speech
headers. The consumer must retain its chosen provider libraries for the
lifetime of every open context and stream.

1. Obtain `rptadv_media_descriptor_v1()`. Verify size, ABI version 1, the
   NUL-padded `rptadv.media` capability and all six functions.
2. Call `create` with both provider tables and literal executable path
   bytes. Supply both host reaper callbacks or neither. The first context
   is released if the second fails. A provider mismatch returns -8.
3. Call `open_file` or `open_speech` on a lifecycle worker. Keep the
   cancellation callback available during each synchronous call.
4. Call `step_stream` with a nonempty PCM buffer. Only a successful samples
   event makes that prefix readable. The stream reports format before
   samples and accepts finite normalized mono audio at 8–192 kHz.
   Pending carries no audio. A valid end follows at least one sample.
5. Close every returned stream once, including on cancellation or error.
   Stop new opens before destroying the owner. A live stream retains its
   own provider context until closed. Keep these calls off audio callbacks.

The [header](include/rptadvmedia/rptadvmedia.h) defines the ABI. The
[C smoke test](tests/descriptor_smoke.c) links the two installed adapters.
[Quality checks](QUALITY.md) cover the original provider admission,
rollback, file decoding, stream and error cases.

## Preparing an open file

The additional `rptadv_media_open_readonly_fd_v1` symbol requires
`librptadvmedia-dev` and `librptadvmedia1` version `0.1.0~alpha3-1` or newer.
The v1 table and SONAME are unchanged. Existing callers can keep using
their original APIs.

Pass a fresh, authorized read-only descriptor for a regular file on a
preparation worker. The caller owns the descriptor and may close it once
the call returns. Leave the shared offset untouched until the stream
closes. Use the original table for stepping and closing the stream.

The selected File provider must also export
`rptadv_file_adapter_open_readonly_fd_v1` from the library that owns its
callbacks. Clients requiring this operation must depend on a capable File
provider. An older provider can still open ordinary paths. A descriptor
request it cannot serve returns `RPTADV_MEDIA_INCOMPATIBLE_ADAPTER`
without trying a pathname.

## Fluent catalog callers

The [catalog header](include/rptadvmedia/rptadvmedia_catalog.h) adds a separate
table to the same `librptadvmedia.so.1`. The v1 media descriptor, provider
tables, SONAME and Debian package names are unchanged. Check the new
`rptadv_media_catalog_descriptor_v1()` symbol, full table size, version 1,
NUL-padded `rptadv.catalog` capability and all nine functions before use.
The catalog and projection tables require `librptadvmedia-dev` and
`librptadvmedia1` version `0.1.0~alpha2-1` or newer. Debian tracks
the minimum version of each linked symbol. Hosts that resolve either
new symbol at runtime must declare that minimum dependency explicitly.
Clients using only the original media descriptor remain compatible with alpha1.

* The host captures installed sources once on the control plane. Prepare each
  locale from that snapshot, including on configuration reload. Release the
  snapshot after the final preparation. A catalog remains valid independently.
* The required `rpt-advanced-lang-en-us` package owns
  `/usr/share/rpt-advanced/messages/v1/en-US.ftl`. Check English before
  applying any other file. For each language the package has lowest precedence,
  followed by `/etc/asterisk/rpt_advanced/messages` and then
  `/etc/rpt_advanced/messages`. New file contents take effect at the next
  capture. A failed preparation returns no catalog and leaves prior handles intact.
* An offline validator uses `from_sources` with the candidate English bytes
  and an optional translation. It needs no existing pack, station or audio
  provider at runtime. The [C fixture](tests/catalog_smoke.c) demonstrates this.
* Supply an approved message ID with named finite numbers or separate display,
  speech and Morse values. Each form falls back independently. Copy the three
  UTF-8 spans before returning from the synchronous sink. Inspect optional
  translation diagnostics while their catalog is live.
* Use `format` for ordinary fragments. Use `format_bounded_attributes`
  only for the four existing compositions. Each form may add 127 literal
  bytes to its own inputs. A duration join counts head and tail, a timeout
  counts duration, and a scheduled warning counts target and time remaining.
  Keep every target form within 127 bytes. Incoming text uses the spelled
  speech source and the literal body for the original common limit. The
  host bounds the source and body before calling the library.
* Quiesce each catalog before destroying it. Keep rendering, translation
  checks, allocation and file access off audio callbacks. The host selects
  locale, field inheritance, binding identities and values, and admits or
  rejects a complete generation.

## Linking resolved message definitions

The [projection header](include/rptadvmedia/rptadvmedia_projection.h)
adds a separate table for callers preparing authored declarations and
composition fragments. Obtain both tables from the same DSO. Verify
`rptadv_media_projection_descriptor_v1()`, size, version 1, the NUL-padded
`rptadv.project` capability and all twelve functions.

1. Parse each authored pattern once. The host chooses the effective and
   inherited declarations, approved aliases and IDs replaced by media.
   Numeric sources need a stable, namespaced identity. For example, keep
   `sensor:room` distinct from `input:room`. Use the standard Fluent argument
   name for a fixed source.
2. Prepare a fresh catalog using the catalog table. Give `project` its
   exclusive handle slot, resolved inputs and required authored locale.
   This locale can differ from the one used to prepare the installed
   catalog. The call consumes the candidate
   and returns the projected handle in that slot. Failure clears the slot.
   Keep the active generation separate. Both the supplied locale and the
   packaged English baseline are maintained when the optional pack is absent.
3. Inspect the projected catalog for available names, rejected attributes and
   separate current, fallback and inherited argument maps. Supply the optional
   `empty` visitor to distinguish an empty map from an absent one. Compile a whole
   text pattern or visit its composition parts in order. A named part belongs
   to the host's composition compiler. Compile a borrowed inline part inside
   its callback or retain an owned copy with `clone_pattern` before returning.
   Each compiled fragment reports static Morse eligibility
   and has its own inspectable binding maps.
4. Validate each segment with sample arguments. For playback preparation
   resolve its arguments in the appropriate scope, including labels for
   missing inherited readings, and render through the same three-form sink.
   A fragment is valid only with the catalog that compiled it. Use
   `fragment_eq` and `pattern_eq` to compare definitions across generations.
5. For idle speech preparation, `warmup` visits static sentences for a
   message ID or a compiled fragment. An empty ID and null fragment select
   clock cues. Copy each cue inside the callback. The host decides when to
   synthesize, cancel and cache these cues.
6. Release owned patterns after linking and compilation. Return each
   compiled fragment with `release_fragment` and each projected catalog
   with the original catalog table's `destroy` after quiescence.
