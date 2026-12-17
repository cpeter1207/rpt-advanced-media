# RPT Advanced shared media provider

Use the project shared quality workflow and the pinned Debian 13 quality
environment. Keep formatting, lint, analysis and documentation independent;
run one Rust test suite per native platform, with production coverage
instrumentation on AMD64. Check all production lines and branches, exact
Debian package metadata and the extracted versioned SDK/runtime. Do not skip
or repeat a completed suite on the same source, build and provider inputs.
Local verification is AMD64 only. Neither local work nor the quality workflow
publishes a release or deploys to a node.

Do not move station authority, interlocks, or the application of COS/CTCSS/VAD
policy into the crosspoint. Do not add buffering or allocation to render.
