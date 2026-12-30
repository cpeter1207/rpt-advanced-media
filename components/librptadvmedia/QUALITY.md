# Quality checks

`make quality` runs formatting, strict Clippy, ShellCheck, Ruff, evidence
tests, C smoke-source analysis, Doxygen and warning-free Rustdoc. Use
`make test` for a standalone Rust and C ABI run outside qualification.

Run `make platform-verify` once on each native Debian 13 architecture.
AMD64 runs the complete Rust suite under branch instrumentation and checks
100% production line and branch coverage. ARM64 runs the ordinary Rust suite.
Both run the C clients and the staged, packaged and source archive checks.
Only the nested Debian build uses `nocheck` after its suite has passed.
An independent Debian build keeps its usual test behavior.

On AMD64 follow with `make coverage` in the same workspace. This rechecks
the production inventory and totals against the report and its recorded
inputs without invoking Cargo. Missing, modified or mismatched evidence
fails verification. For a separate instrumented Rust run use
`make coverage-generate`. That target replaces the previous evidence.

The required GitHub pull request gate runs those checks through the shared
workflow. Run local targeted checks in the project-owned labeled container
using `tools/run-in-quality-container.sh` and a freshly pulled quality image.

## Provider requirements

Use the Debian 13 signed project archive. Install
`librptadv-file-adapter-dev` and `librptadv-speech-adapter-dev` at
0.1.0~alpha30-1 or newer, plus libclang-dev. The component quality
Dockerfile checks the archive primary fingerprint and uses one signed
index for the four development and runtime packages. Rust bindings
are generated from their installed public headers.

The transfer covers Product's NativeMediaPreparer::from_descriptors,
Context, ProviderStream, status mapping and source-rate checks.
The original tests for incompatible or incomplete tables, second-create
rollback, malformed provider output and retained speech stream lifetime
are in src/tests. The real WAV test verifies the same 2,205 source samples
at 22,050 Hz and the original host-reaper counters. The controller's
separate conversion check still expects 4,800 output samples at 48 kHz.

The C smoke test exercises both installed DSOs through the same public
v1 descriptor before installation, after staging, and in the built Debian
packages. Production accepts the caller's tables and has no static copy
of either adapter.

## Read-only file descriptors

Run `cargo test --locked --lib -- readonly_fd_` with both signed adapter
libraries on the test link and loader paths. The installed File provider
without this operation must return `RPTADV_MEDIA_INCOMPATIBLE_ADAPTER`.
A capable provider must honor cancellation. Both outcomes leave the caller's
descriptor open at its original offset. Also reject a table whose callbacks
belong to different libraries.

The native Rust test compiles [a private ABI 3 provider](tests/readonly_fd_provider.c)
with `cc` and loads it locally. It checks PCM from an unlinked file, owner
retirement and stream closure independently of the installed adapter's
capabilities. Verify actual decoding separately with the matched File
provider. The staged and packaged C checks exercise the new export using
the installed headers and retain the original descriptor checks.

## Fluent contract

The source-owned image also installs the signed
`rpt-advanced-lang-en-us` package (`>= 1.0.0-1`, `<< 2~`) for tests. The
host using installed sources retains the runtime dependency. Neither the
runtime nor development library package owns a language file. Rust tests
include the external fixture only in test builds. An isolated build can
set `RPTADV_TEST_PACKAGE_DIR` to the absolute v1 directory from an extracted
package. Production always reads the standard versioned directory.

The transferred tests cover the full built-in contract, partial overlays,
typed values, duration bounds, invalid forms, generation retention, wording
replacement and rollback. The pattern and projection tests preserve native
reference validation, cycle checks, inherited argument scopes and fallback.
The separate C fixture links only the media library. The test, staged install,
Debian and distribution checks compile it against the corresponding headers
and render the supplied language pack without relying on its exact wording.
Staging checks the pkg-config version. The Debian check also compares the
packaged symbols file with the declared minimum versions for the original
media descriptor and the two new interfaces.

The projection table uses the same prepared catalog ownership contract. Its
ABI tests exercise current, inherited and installed fallback bindings, invalid
and duplicate inputs, per-attribute rejection, unavailable readings, ordered
composition callbacks, validation and generation retirement. The independent
C fixture also compiles and renders a fragment after releasing its pattern.

Controller warmup and sentence-boundary tests now live under `src/tests`.
Descriptor cases check long incoming text, duration joins, timeouts and
scheduled warnings against their respective byte limits. They also exercise
independent authored locales, empty binding scopes, retained inline patterns
and generation checks when comparing and warming fragments.
