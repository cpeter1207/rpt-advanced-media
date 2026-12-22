# Verification

Run focused cases first. Both workflows select the same pinned native
media profile. Build the dependency image from the committed manifests
and record the digest. Use the maintained launcher offline as a non-root
user without a Docker socket. Clean only labeled project containers. Before pushing, run make lint static-analysis without
rewriting source. Fast checks run on pushes. Pull requests require make
quality once, make platform-verify on native Debian 13 amd64 and arm64
and make coverage on amd64. Require 100% production line and branch
coverage. Test-only code stays out of production totals.

Warnings are errors. Rustfmt, Clippy, Ruff and generated documentation
must pass. The crosspoint ABI probe also requires Cppcheck. Debian
12 is manual only. A release can package only a previously verified main
revision. Keep the controller selected until the separate integration,
fallback, restart and rollback gates pass.

## Combined package verification

Run the required commands from the repository root. The crosspoint and the
worker workspace have independent lockfiles, target directories and coverage
reports. Prepare both locked Cargo caches before the offline run. The worker
fixtures require the approved public Amy model, FFmpeg, an unprivileged test
account, and the paired provider runtime that can open a read-only descriptor.
The runner must establish the isolation and supply explicit fixture approval.

On AMD64, start from a clean workspace. Run `make checked-speech-pair`
once with the approved public Amy fixture. Keep the worker target and
`build/checked-speech` private to that attempt. The launcher must run
the three guest cases below, using the exact instrumented client,
companion and File fixture. Keep runtime and command output hashes,
the role and PID receipts, and a fresh nonce per case. The killed
companion contributes an exit receipt only.

The launcher returns the three case directories, `run.tsv` and
`SHA256SUMS` under `build/checked-speech/return`. It supplies
`RPTADV_SPEECH_REQUEST_SHA256` from the pre-boot run manifest and
`RPTADV_SPEECH_RETURN_SHA256` from the verified return manifest.
Missing or stale input must stop the gate before the worker suite.
The hosted launcher still needs this handoff before a hosted media run.
Never publish raw profiles or the transfer directory with the packages.

Run `make platform-verify` once per native architecture. On AMD64 this
instruments both Rust suites. The Debian build uses the tested source with
`nocheck` scoped to that build. It compares the final staged worker tree with
the extracted package, checks the installed libraries, units and executables,
and starts one packaged general worker. The smoke checks mapped providers,
speech refusal, exact sealed-upload PCM and clean shutdown. The ordinary
stream still requires the separate native File fixture. Direct install-check
keeps its full protocol run. Release jobs keep the package-only nocheck path.
Verify that both extracted debug packages match the build IDs of all
three shipped binaries. Require DWARF information and decoded Rust source
lines for the crosspoint library and each worker.
Retain `build/coverage` and its worker subdirectory for `make coverage`. It
checks the source and both saved reports without compiling or running tests.

Upgrade the samplerate development package and runtime together. The
base image can carry the previous SDK with an exact runtime dependency.
The build needs matching librptadvmedia-dev and librptadvmedia1 packages
at 0.1.0~alpha3-1 or newer. Check their installed linker alias and named FD
export. The inactive package can link against the signed File and Speech
alpha36 SDKs. The sealed-file protocol and the ordinary stream are distinct.
The three ordinary-file decoder cases require the real additive File runtime
even when the sealed-file cases pass. Record the exact tested File revision
and library digest. Keep test-only loader paths out of the Debian build.
Activation requires the matched Standalone release and a verified FD-capable
File adapter. This package must install both workers without enabling either.

## Speech acceptance

The unprivileged native suite checks the general socket refusal, real Amy
synthesis, reuse of unscaled fragments at a different gain, literal speech
and file decoding. It runs without a system bus. Preserve the two lockfile
digests and the identities of the actual File and Speech libraries used in
the worker checks. A staged installation must use the package libraries.

Separately use disposable Debian 13 systemd guests for the checked service
pair. Run a fixed station test client and the real speech companion under
the expected accounts and unit names. Use a fresh snapshot for each case.

1. Verify selected and retired voices, audible PCM, prewarm, cancellation
   by matching job UUID and refusal of an unrelated cancellation. Restart
   the companion and verify the recovered disk entry.
2. With the synthesis helper absent, verify a known disk hit, an unavailable
   miss and a second hit without replacing the cached audio.
3. Select memory caching and interrupt the companion after receiving an
   audible block while the helper still has data pending. Verify peer loss,
   rejection of the previous grant and success with a new selection.

These checks do not measure the installed controller, physical PTT or
automatic recovery. Exercise those separately. Keep the full native
production coverage requirement in force.
