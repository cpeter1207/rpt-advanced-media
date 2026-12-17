.DEFAULT_GOAL := all
ARCH := $(shell dpkg --print-architecture)
TARGET ?= target
PACKAGE_VERSION ?= 0.1.1
SOURCE := rpt-advanced-media-$(PACKAGE_VERSION)
COVERAGE_TOOLCHAIN ?= nightly-2025-06-24
export COVERAGE_TOOLCHAIN
export RUSTFLAGS ?= -Dwarnings
export RUSTDOCFLAGS ?= -Dwarnings

.PHONY: all quality lint static-analysis docs test platform-verify coverage dist debian-package-check
all:
	cargo build --locked --offline

quality: lint static-analysis docs

lint:
	cargo fmt --all -- --check
	shellcheck scripts/*.sh

static-analysis:
	cargo clippy --locked --offline --all-targets -- -D warnings
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude -fsyntax-only tests/abi_smoke.c

docs:
	cargo doc --locked --offline --no-deps
	mkdir -p build/docs
	doxygen Doxyfile

test: all
	cargo test --locked --offline --all-targets
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi_smoke.c -ldl -o $(TARGET)/abi_smoke
	$(TARGET)/abi_smoke "$(CURDIR)/$(TARGET)/debug/librptadv_audio_crosspoint.so"

platform-verify:
ifeq ($(ARCH),amd64)
	sh scripts/coverage.sh --run
else
	$(MAKE) test
endif
	+$(MAKE) debian-package-check

coverage:
	sh scripts/coverage.sh --verify

dist:
	test "$(PACKAGE_VERSION)" = "$$(dpkg-parsechangelog -S Version)"
	mkdir -p build
	tar --transform 's,^,$(SOURCE)/,' -czf "build/$(SOURCE).tar.gz" \
	    AGENTS.md Cargo.lock Cargo.toml Doxyfile Makefile build.rs \
	    .github containers debian docs include scripts src tests

debian-package-check: dist
	sh scripts/package-check.sh "build/$(SOURCE).tar.gz" "$(SOURCE)"
