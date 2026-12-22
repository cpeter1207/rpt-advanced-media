.DEFAULT_GOAL := all
ARCH := $(shell dpkg --print-architecture)
TARGET ?= target
CARGO_TARGET_DIR ?= $(TARGET)
export CARGO_TARGET_DIR
# The crosspoint and the worker workspace have separate Cargo.lock files.
# Keep both namespaces distinct even when the runner supplies a target path.
WORKER = $(MAKE) -C worker CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))/worker"
PACKAGE_VERSION ?= 0.1.3
SOURCE := rpt-advanced-media-$(PACKAGE_VERSION)
DIST_FILES := AGENTS.md Cargo.lock Cargo.toml Doxyfile Makefile build.rs \
    .github containers debian docs include scripts src tests \
    worker/AGENTS.md worker/QUALITY.md worker/COPYING worker/README.md worker/Cargo.toml \
    worker/Cargo.lock worker/build.rs worker/rust-toolchain.toml worker/Makefile worker/Doxyfile \
    worker/containers worker/src worker/rust worker/tests worker/tools worker/systemd
QUALITY_INPUTS := $(DIST_FILES) quality-fixtures/file quality-fixtures/speech worker/examples/checked_speech
WITH_PROVIDER = bash quality-fixtures/file/with-provider.sh "$(ARCH)" $(WORKER)
REPORTS := build/coverage/verified.sha256 build/coverage/worker/verified.sha256 build/coverage/fixture-digests.txt
COVERAGE_TOOLCHAIN ?= nightly-2025-06-24
export COVERAGE_TOOLCHAIN
export RUSTFLAGS ?= -Dwarnings
export RUSTDOCFLAGS ?= -Dwarnings
export PYTHONDONTWRITEBYTECODE := 1
export PYTHONOPTIMIZE :=
export CARGO_NET_OFFLINE := true

.PHONY: all crosspoint crosspoint-test quality lint static-analysis docs test install-check platform-verify coverage dist debian-package-check
crosspoint:
	cargo build --locked --offline

all: crosspoint
	+$(WORKER) all

quality: lint static-analysis docs

lint:
	cargo fmt --all -- --check
	shellcheck scripts/*.sh quality-fixtures/file/*.sh quality-fixtures/speech/build-checked.sh quality-fixtures/speech/verify-pair.sh
	shellcheck -ax -P quality-fixtures/speech quality-fixtures/speech/*/supervisor.sh
	+$(WORKER) lint

static-analysis:
	cargo clippy --locked --offline --all-targets -- -D warnings
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude -fsyntax-only tests/abi_smoke.c
	cppcheck --force --check-level=exhaustive --enable=warning,style,performance,portability \
	    --error-exitcode=1 --std=c11 -Iinclude tests/abi_smoke.c
	+$(WORKER) static-analysis

docs:
	cargo doc --locked --offline --no-deps
	mkdir -p build/docs
	doxygen Doxyfile
	+$(WORKER) docs

crosspoint-test: crosspoint
	cargo test --locked --offline --all-targets
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi_smoke.c -ldl -o "$(CARGO_TARGET_DIR)/abi_smoke"
	"$(CARGO_TARGET_DIR)/abi_smoke" "$(abspath $(CARGO_TARGET_DIR))/debug/librptadv_audio_crosspoint.so"

test: crosspoint-test
	+$(WORKER) test

install-check:
	+$(WORKER) install-check

# Run once on a fresh AMD64 workspace before handing the instrumented objects
# to the isolated guest launcher. Only platform-verify runs the worker suite.
.PHONY: checked-speech-pair
checked-speech-pair:
	test "$(ARCH)" = amd64 && test "$$(dpkg --print-architecture)" = amd64
	rm -f build/coverage/paired.sha256
	+$(WITH_PROVIDER) coverage-pair

# Confirm the real fixtures before consuming a full native test attempt.
# Explicit fixture approval must come from the isolated runner.
platform-verify:
	rm -f build/coverage/paired.sha256
	test "$(ARCH)" = "$$(dpkg --print-architecture)"
	case "$(ARCH)" in amd64|arm64) ;; *) exit 1 ;; esac
	+$(WORKER) fixture-check
ifeq ($(ARCH),amd64)
	+$(WITH_PROVIDER) coverage-run
	sh scripts/coverage.sh --run $(QUALITY_INPUTS)
else
	+$(WITH_PROVIDER) test
	+$(MAKE) crosspoint-test
endif
	+$(MAKE) debian-package-check
ifeq ($(ARCH),amd64)
	sh scripts/coverage.sh --verify $(QUALITY_INPUTS)
	+$(WORKER) coverage
	sha256sum $(REPORTS) > build/coverage/paired.sha256
endif

# Only a completed platform run can produce the paired receipt.
coverage:
	sha256sum $(REPORTS) | cmp - build/coverage/paired.sha256
	sh scripts/coverage.sh --verify $(QUALITY_INPUTS)
	+$(WORKER) coverage

dist:
	test "$(PACKAGE_VERSION)" = "$$(dpkg-parsechangelog -S Version)"
	mkdir -p build
	tar --exclude=__pycache__ --transform 's,^,$(SOURCE)/,' -czf "build/$(SOURCE).tar.gz" $(DIST_FILES)

debian-package-check: dist
	sh scripts/package-check.sh "build/$(SOURCE).tar.gz" "$(SOURCE)"
