.DEFAULT_GOAL := all
PACKAGE := rpt-advanced-media
MULTIARCH := $(shell dpkg-architecture -qDEB_HOST_MULTIARCH)
CARGO_TARGET_DIR ?= $(CURDIR)/target
export CARGO_TARGET_DIR
export RUSTFLAGS ?= -Dwarnings
export RUSTDOCFLAGS ?= -Dwarnings
export RUST_TEST_THREADS := 1
export PYTHONDONTWRITEBYTECODE := 1
export PYTHONOPTIMIZE :=
export CARGO_NET_OFFLINE := true
COVERAGE_TOOLCHAIN ?= nightly-2025-06-24

export RPTADV_ADAPTER_DIR ?= /usr/lib/$(MULTIARCH)/rpt_advanced
export LD_LIBRARY_PATH := $(RPTADV_ADAPTER_DIR)$(if $(LD_LIBRARY_PATH),:$(LD_LIBRARY_PATH))
.PHONY: all fixture-check quality lint static-analysis docs test coverage-run coverage install install-built install-check platform-verify debian-package-check dist clean
all:
	cargo build --locked --offline --release -p $(PACKAGE) --bin $(PACKAGE)
	# Locate the private adapters without exporting a loader path to helpers.
	cargo rustc --locked --offline --release -p $(PACKAGE) --bin rpt-advanced-speech -- \
		-C link-arg=-Wl,--enable-new-dtags,-rpath,/usr/lib/$(MULTIARCH)/rpt_advanced

quality: lint static-analysis docs

lint:
	cargo fmt --all -- --check
	ruff check tests
	ruff format --check tests
	shellcheck tests/*.sh tools/run-in-quality-container.sh
	python3 tests/test_coverage_export.py
	python3 tests/test_intake_speech_profiles.py
	python3 tests/test_check_speech_export.py
	python3 tests/test_protocol_scope.py
	sh tests/test-installed-pair.sh

static-analysis:
	cargo clippy --workspace --offline --locked --all-targets -- -D warnings

docs:
	mkdir -p build
	doxygen Doxyfile
	cargo doc --workspace --offline --no-deps --locked

test:
	cargo test --offline --locked --workspace --all-targets --no-fail-fast
	cargo build --offline --locked -p $(PACKAGE) --bins
	python3 tests/worker.py "$(CARGO_TARGET_DIR)/debug/$(PACKAGE)"

# Keep the worker report inside the shared AMD64 artifact root.
coverage-dir := ../build/coverage/worker
coverage-inputs = find src rust tests tools systemd examples/checked_speech ../quality-fixtures/speech \
    Cargo.toml Cargo.lock Makefile build.rs rust-toolchain.toml -type f ! -name '*.pyc' -print0 | LC_ALL=C sort -z | xargs -0 sha256sum

fixture-check:
	test "$$(id -u)" != 0 && test "$$(id -g)" != 0
	test "$$RPTADV_TEST_OFFLINE_PUBLIC_AMY_ONLY" = approved
	test -r /usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx
	test -r /usr/share/rpt-advanced/voices/amy-low/tokens.txt
	test -x /usr/bin/ffmpeg && test -x /usr/bin/python3
	case " $$DEB_BUILD_OPTIONS " in *" nocheck "*) exit 1 ;; esac

# The trusted launcher runs the three disposable PID1 guests between the
# instrumented build and the ordinary suite. The unprivileged build side has
# no system bus. Keep the executable pair and raw returns outside release files.
speech-dir := $(abspath ../build/checked-speech)
coverage-env = set -eu; export RUSTUP_TOOLCHAIN=$(COVERAGE_TOOLCHAIN); \
	export CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))/llvm-cov-target"; \
	export CARGO_LLVM_COV_TARGET_DIR="$$CARGO_TARGET_DIR"; \
	export RUSTFLAGS="$$RUSTFLAGS -C link-arg=-Wl,--enable-new-dtags,-rpath,/usr/lib/$(MULTIARCH)/rpt_advanced"; \
	settings=$$(cargo llvm-cov show-env --branch --export-prefix); \
	eval "$$settings"; test -n "$$LLVM_PROFILE_FILE"

.PHONY: coverage-pair
coverage-pair: fixture-check
	test "$$(dpkg --print-architecture)" = amd64
	mkdir -p $(coverage-dir)
	rm -f $(coverage-dir)/verified.sha256 $(coverage-dir)/rust.json
	mkdir "$(speech-dir)"
	$(coverage-inputs) > "$(speech-dir)/inputs.sha256"
	$(coverage-env); \
		cargo llvm-cov clean --workspace; \
		bash ../quality-fixtures/speech/build-checked.sh "$(speech-dir)/pair"
	$(coverage-inputs) | cmp - "$(speech-dir)/inputs.sha256"

coverage-run:
	test "$$(dpkg --print-architecture)" = amd64
	mkdir -p $(coverage-dir)
	rm -f $(coverage-dir)/verified.sha256 $(coverage-dir)/rust.json
	$(coverage-inputs) > $(coverage-dir)/inputs.sha256
	cmp "$(speech-dir)/inputs.sha256" $(coverage-dir)/inputs.sha256
	$(coverage-env); \
		bash ../quality-fixtures/speech/verify-pair.sh "$(speech-dir)/pair"; \
		python3 tests/intake_speech_profiles.py "$(speech-dir)/return" \
		  "$${RPTADV_SPEECH_RETURN_SHA256:?}" "$${RPTADV_SPEECH_REQUEST_SHA256:?}"; \
		sha256sum "$$CARGO_TARGET_DIR"/worker-checked-*.profraw > "$(speech-dir)/admitted.sha256"; \
		cargo test --offline --locked --workspace --all-targets --no-fail-fast; \
		bash ../quality-fixtures/speech/verify-pair.sh "$(speech-dir)/pair"; \
		cargo build --offline --locked -p $(PACKAGE) --bins; \
		python3 tests/worker.py "$$CARGO_TARGET_DIR/debug/$(PACKAGE)"; \
		bash ../quality-fixtures/speech/verify-pair.sh "$(speech-dir)/pair"; \
		sha256sum -c --strict --quiet "$(speech-dir)/admitted.sha256"; \
		python3 tests/export_rust_coverage.py cargo llvm-cov report \
		  --ignore-filename-regex '(/tests[/.]|_tests\.rs$$|/build\.rs$$)' \
		  --json --output-path $(coverage-dir)/rust.json; \
		python3 tests/check_speech_export.py $(coverage-dir)/rust.commands.log
	python3 tests/coverage_gate.py $(coverage-dir)/rust.json
	$(coverage-inputs) | cmp - $(coverage-dir)/inputs.sha256
	sha256sum $(coverage-dir)/inputs.sha256 $(coverage-dir)/rust.json > $(coverage-dir)/verified.sha256

coverage:
	test "$$(dpkg --print-architecture)" = amd64
	sha256sum --strict --quiet -c $(coverage-dir)/verified.sha256
	$(coverage-inputs) | cmp - $(coverage-dir)/inputs.sha256
	python3 tests/coverage_gate.py $(coverage-dir)/rust.json

install: all
	$(MAKE) install-built

install-built:
	install -Dm755 "$(CARGO_TARGET_DIR)/release/$(PACKAGE)" "$(DESTDIR)/usr/libexec/$(PACKAGE)"
	install -Dm755 "$(CARGO_TARGET_DIR)/release/rpt-advanced-speech" "$(DESTDIR)/usr/libexec/rpt-advanced-speech"
	install -d "$(DESTDIR)/usr/lib/systemd/system/"
	sed 's|@MULTIARCH@|$(MULTIARCH)|g' systemd/$(PACKAGE).service >"$(DESTDIR)/usr/lib/systemd/system/$(PACKAGE).service"
	chmod 0644 "$(DESTDIR)/usr/lib/systemd/system/$(PACKAGE).service"
	install -m644 systemd/rpt-advanced-speech.service "$(DESTDIR)/usr/lib/systemd/system/"

install-check: all
	+set -eu; stage=$$(mktemp -d); trap 'rm -rf "$$stage"' EXIT; \
		$(MAKE) DESTDIR="$$stage" install-built; sh tests/installed.sh "$$stage"

# One source package, release and architecture gate for both components.
dist debian-package-check platform-verify:
	env -u CARGO_TARGET_DIR $(MAKE) -C .. $@

clean:
	cargo clean --target-dir "$(CURDIR)/target"
