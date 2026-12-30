.DEFAULT_GOAL := all

CARGO ?= cargo
CARGO_FMT ?= cargo fmt
CARGO_CLIPPY ?= cargo clippy
CARGO_LLVM_COV ?= cargo llvm-cov
DOXYGEN ?= doxygen
SHELLCHECK ?= shellcheck
CPPCHECK ?= cppcheck
READELF ?= readelf
CC ?= cc
PYTHON ?= python3
PKG_CONFIG ?= pkg-config

PACKAGE := librptadvmedia
CRATE := rptadvmedia
PACKAGE_VERSION ?= 0.1.0-alpha.3
SOVERSION := 1
PREFIX ?= /usr/local
DESTDIR ?=
LIBDIR ?= $(PREFIX)/lib
CARGO_TARGET_DIR ?= target
TARGET_RELEASE := $(CARGO_TARGET_DIR)/release
LIBRARY_BASENAME := lib$(CRATE)
TARGET_LIBRARY := $(TARGET_RELEASE)/$(LIBRARY_BASENAME).so
LIBRARY_VERSIONED := build/$(LIBRARY_BASENAME).so.$(SOVERSION).$(PACKAGE_VERSION)
LIBRARY_SONAME := build/$(LIBRARY_BASENAME).so.$(SOVERSION)
LIBRARY_LINK := build/$(LIBRARY_BASENAME).so
HEADER := include/rptadvmedia/rptadvmedia.h
CATALOG_HEADER := include/rptadvmedia/rptadvmedia_catalog.h
PROJECTION_HEADER := include/rptadvmedia/rptadvmedia_projection.h
PUBLIC_HEADERS := $(HEADER) $(CATALOG_HEADER) $(PROJECTION_HEADER)
RUST_SOURCES := build.rs $(PUBLIC_HEADERS) $(wildcard src/*.rs src/messages/*.rs src/catalog/*.rs)
ADAPTER_LIBDIR ?= /usr/lib/$(shell dpkg-architecture -qDEB_HOST_MULTIARCH)/rpt_advanced
ADAPTER_FLAGS = -L$(ADAPTER_LIBDIR) -lrptadv_file_adapter -lrptadv_speech_adapter -ldl
export LIBRARY_PATH := $(ADAPTER_LIBDIR)$(if $(LIBRARY_PATH),:$(LIBRARY_PATH))
export LD_LIBRARY_PATH := $(ADAPTER_LIBDIR)$(if $(LD_LIBRARY_PATH),:$(LD_LIBRARY_PATH))
PC_TEMPLATE := rptadvmedia.pc.in
PC_FILE := build/rptadvmedia.pc
C_SMOKE_SOURCE := tests/descriptor_smoke.c
C_SMOKE_BINARY := build/descriptor-smoke
CATALOG_SMOKE_SOURCE := tests/catalog_smoke.c
CATALOG_SMOKE_BINARY := build/catalog-smoke
RPTADV_TEST_PACKAGE_DIR ?= /usr/share/rpt-advanced/messages/v1
ENGLISH := $(RPTADV_TEST_PACKAGE_DIR)/en-US.ftl
DEBIAN_VERSION = $(shell dpkg-parsechangelog -S Version)
DEBIAN_ARCH = $(shell dpkg-architecture -qDEB_HOST_ARCH)
DEBIAN_MULTIARCH = $(shell dpkg-architecture -qDEB_HOST_MULTIARCH)
DEBIAN_SOURCE_PARENT = build/debian-source
DEBIAN_OUTPUT_DIR = $(abspath $(DEBIAN_SOURCE_PARENT))
DEBIAN_RUNTIME_DEB = $(DEBIAN_OUTPUT_DIR)/librptadvmedia$(SOVERSION)_$(DEBIAN_VERSION)_$(DEBIAN_ARCH).deb
DEBIAN_DEV_DEB = $(DEBIAN_OUTPUT_DIR)/librptadvmedia-dev_$(DEBIAN_VERSION)_$(DEBIAN_ARCH).deb
DEBIAN_STAGE = build/debian-package-stage
COVERAGE_TOOLCHAIN ?= nightly-2025-06-24
COVERAGE_DIR = build/coverage
COVERAGE_TARGET_DIR = build/llvm-cov-target
COVERAGE_JSON = $(COVERAGE_DIR)/coverage.json
RPTADV_INCLUDE_DIR ?= /usr/include
COVERAGE_STAMP = $(PYTHON) tools/coverage_stamp.py
COVERAGE_INPUTS = "$(COVERAGE_TOOLCHAIN)" "$(COVERAGE_JSON)" \
	"$(ADAPTER_LIBDIR)/librptadv_file_adapter.so" "$(ADAPTER_LIBDIR)/librptadv_file_adapter.so.2" \
	"$(ADAPTER_LIBDIR)/librptadv_speech_adapter.so" "$(ADAPTER_LIBDIR)/librptadv_speech_adapter.so.2" \
	"$(RPTADV_INCLUDE_DIR)/rpt_advanced/file/rptadv_file_adapter.h" \
	"$(RPTADV_INCLUDE_DIR)/rpt_advanced/file/rptadv_media_types.h" \
	"$(RPTADV_INCLUDE_DIR)/rpt_advanced/speech/rptadv_speech_adapter.h" \
	"$(RPTADV_INCLUDE_DIR)/rpt_advanced/speech/rptadv_media_types.h" \
	"$(ENGLISH)" "$$(command -v ffmpeg)" "$$(command -v cc)"
PACKAGE_BUILD_OPTIONS = $(DEB_BUILD_OPTIONS)
export PYTHONDONTWRITEBYTECODE := 1
QUALITY_BASE_IMAGE ?= ghcr.io/cpeter1207/rpt-advanced-quality-debian13:latest
QUALITY_IMAGE ?= $(PACKAGE)-quality:local
QUALITY_LAUNCHER = tools/run-in-quality-container.sh

# Rust emits the ABI-major SONAME while this Makefile creates conventional
# versioned and linker symlinks for Debian and pkg-config consumers.
SONAME_RUSTFLAGS = $(RUSTFLAGS) -C link-arg=-Wl,-soname,$(LIBRARY_BASENAME).so.$(SOVERSION)

.PHONY: all quality lint static-analysis docs rustdoc test test-c-abi coverage coverage-generate coverage-host install install-check \
	debian-package-check dist distcheck platform-verify ci quality-image container-coverage clean FORCE

all: $(LIBRARY_VERSIONED) $(LIBRARY_SONAME) $(LIBRARY_LINK)

build:
	mkdir -p $@

$(TARGET_LIBRARY): Makefile Cargo.toml Cargo.lock $(RUST_SOURCES)
	RUSTFLAGS="$(SONAME_RUSTFLAGS)" $(CARGO) build --release --locked

$(LIBRARY_VERSIONED): $(TARGET_LIBRARY) | build
	cp $(TARGET_LIBRARY) $@
	$(READELF) -d $@ | grep -F '$(LIBRARY_BASENAME).so.$(SOVERSION)'
	! $(READELF) -d $@ | grep -E 'librptadv_(file|speech)_adapter|libstd-|\((RPATH|RUNPATH)\)'

$(LIBRARY_SONAME): $(LIBRARY_VERSIONED)
	ln -sf $(notdir $<) $@

$(LIBRARY_LINK): $(LIBRARY_SONAME)
	ln -sf $(notdir $<) $@

$(PC_FILE): $(PC_TEMPLATE) FORCE | build
	sed -e 's|@PREFIX@|$(PREFIX)|' -e 's|@LIBDIR@|$(LIBDIR)|' \
		-e 's|@VERSION@|$(PACKAGE_VERSION)|' -e 's|@ABI_VERSION@|$(SOVERSION)|' $< > $@

quality: lint static-analysis docs

lint:
	$(CARGO_FMT) --check
	$(SHELLCHECK) tools/run-in-quality-container.sh
	ruff check tests tools
	ruff format --check tests tools
	$(PYTHON) tests/test_coverage_stamp.py

static-analysis:
	$(CARGO_CLIPPY) --all-targets --all-features -- -D warnings
	$(CPPCHECK) --force --check-level=exhaustive --enable=warning,style,performance,portability \
		--error-exitcode=1 --std=c11 -Iinclude $(C_SMOKE_SOURCE) $(CATALOG_SMOKE_SOURCE) \
		tests/readonly_fd_provider.c

docs: rustdoc | build
	$(DOXYGEN) Doxyfile
	test ! -s build/doxygen-warnings.log

rustdoc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --no-deps --locked --document-private-items

test:
	$(CARGO) test --all-targets --locked
	+$(MAKE) test-c-abi

test-c-abi: $(C_SMOKE_BINARY) $(CATALOG_SMOKE_BINARY)
	LD_LIBRARY_PATH="$(CURDIR)/build:$$LD_LIBRARY_PATH" ./$(C_SMOKE_BINARY)
	LD_LIBRARY_PATH="$(CURDIR)/build:$$LD_LIBRARY_PATH" ./$(CATALOG_SMOKE_BINARY) "$(ENGLISH)"

$(CATALOG_SMOKE_BINARY): $(CATALOG_SMOKE_SOURCE) $(CATALOG_HEADER) $(PROJECTION_HEADER) $(LIBRARY_LINK) | build
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude $< -Lbuild \
		-l$(CRATE) -Wl,-rpath,'$$ORIGIN' -o $@

$(C_SMOKE_BINARY): $(C_SMOKE_SOURCE) $(HEADER) $(LIBRARY_LINK) | build
	$(CC) -std=c11 -Wall -Wextra -Werror -Iinclude $< -Lbuild \
		-l$(CRATE) $(ADAPTER_FLAGS) -Wl,-rpath,'$$ORIGIN' -o $@

# Keep the source and fixture identity from before instrumentation. A failed
# suite or an incomplete production report must not leave a reusable stamp.
coverage-host:
	test "$(DEBIAN_ARCH)" = amd64
	test "$$(dpkg --print-architecture)" = amd64

coverage-generate: coverage-host
	rm -rf $(COVERAGE_DIR) $(COVERAGE_TARGET_DIR)
	mkdir -p $(COVERAGE_DIR)
	set -eu; inputs_hash=$$($(COVERAGE_STAMP) inputs $(COVERAGE_INPUTS)); \
		RUSTUP_TOOLCHAIN=$(COVERAGE_TOOLCHAIN) CARGO_LLVM_COV_TARGET_DIR=$(abspath $(COVERAGE_TARGET_DIR)) \
		$(CARGO_LLVM_COV) --all-targets --locked --branch --json --output-path $(COVERAGE_JSON); \
		$(COVERAGE_STAMP) record $(COVERAGE_INPUTS) "$$inputs_hash"

# Keep simultaneous goals ordered even when make runs recipes in parallel.
ifneq (,$(filter platform-verify ci,$(MAKECMDGOALS)))
coverage: platform-verify
else ifneq (,$(filter coverage-generate,$(MAKECMDGOALS)))
coverage: coverage-generate
endif
coverage: coverage-host
	$(COVERAGE_STAMP) verify $(COVERAGE_INPUTS)

quality-image:
	docker image pull $(QUALITY_BASE_IMAGE)
	docker build --pull --build-arg BASE_IMAGE=$(QUALITY_BASE_IMAGE) --tag $(QUALITY_IMAGE) \
		--file containers/quality.Dockerfile containers

container-coverage: quality-image
	RPTADV_CONTAINER_PULL=0 sh $(QUALITY_LAUNCHER) $(QUALITY_IMAGE) $(MAKE) coverage-generate

install: all $(PC_FILE)
	install -d $(DESTDIR)$(LIBDIR) $(DESTDIR)$(PREFIX)/include/rptadvmedia \
		$(DESTDIR)$(LIBDIR)/pkgconfig
	install -m 0755 $(LIBRARY_VERSIONED) $(DESTDIR)$(LIBDIR)/
	ln -sf $(notdir $(LIBRARY_VERSIONED)) $(DESTDIR)$(LIBDIR)/$(notdir $(LIBRARY_SONAME))
	ln -sf $(notdir $(LIBRARY_SONAME)) $(DESTDIR)$(LIBDIR)/$(notdir $(LIBRARY_LINK))
	install -m 0644 $(PUBLIC_HEADERS) $(DESTDIR)$(PREFIX)/include/rptadvmedia/
	install -m 0644 $(PC_FILE) $(DESTDIR)$(LIBDIR)/pkgconfig/

# The standalone validator needs neither file nor speech provider symbols.
# $(1) is the installed root and $(2) is its architecture-specific library directory.
define check_interfaces
	cmp $(HEADER) $(1)/usr/include/rptadvmedia/$(notdir $(HEADER))
	$(READELF) --dyn-syms --wide $(2)/$(notdir $(LIBRARY_SONAME)) | grep -w rptadv_media_open_readonly_fd_v1
	cmp $(CATALOG_HEADER) $(1)/usr/include/rptadvmedia/$(notdir $(CATALOG_HEADER))
	cmp $(PROJECTION_HEADER) $(1)/usr/include/rptadvmedia/$(notdir $(PROJECTION_HEADER))
	$(READELF) --dyn-syms --wide $(2)/$(notdir $(LIBRARY_SONAME)) | grep -w rptadv_media_catalog_descriptor_v1
	$(READELF) --dyn-syms --wide $(2)/$(notdir $(LIBRARY_SONAME)) | grep -w rptadv_media_projection_descriptor_v1
	$(CC) -std=c11 -Wall -Wextra -Werror -I$(1)/usr/include $(CATALOG_SMOKE_SOURCE) \
		-L$(2) -l$(CRATE) -o $(1)/catalog-smoke
	LD_LIBRARY_PATH="$(2):$$LD_LIBRARY_PATH" $(1)/catalog-smoke "$(ENGLISH)"
endef

install-check: all
	rm -rf build/stage
	$(MAKE) DESTDIR=$(CURDIR)/build/stage PREFIX=/usr LIBDIR=/usr/lib install
	test -f build/stage/usr/lib/$(notdir $(LIBRARY_VERSIONED))
	test -L build/stage/usr/lib/$(notdir $(LIBRARY_SONAME))
	test -L build/stage/usr/lib/$(notdir $(LIBRARY_LINK))
	test ! -e build/stage/usr/lib/$(LIBRARY_BASENAME).a
	$(READELF) -d build/stage/usr/lib/$(notdir $(LIBRARY_VERSIONED)) | grep -F '$(LIBRARY_BASENAME).so.$(SOVERSION)'
	$(READELF) --dyn-syms --wide build/stage/usr/lib/$(notdir $(LIBRARY_VERSIONED)) | grep -w 'rptadv_media_descriptor_v1'
	! $(READELF) -d build/stage/usr/lib/$(notdir $(LIBRARY_VERSIONED)) | grep -E 'res_usbradio.so|libportaudio.so|libasound.so|libhamlib.so|libavfilter.so'
	test -f build/stage/usr/include/rptadvmedia/$(notdir $(HEADER))
	test -f build/stage/usr/lib/pkgconfig/rptadvmedia.pc
	test "$$(PKG_CONFIG_PATH=$(CURDIR)/build/stage/usr/lib/pkgconfig $(PKG_CONFIG) --modversion rptadvmedia)" = '$(PACKAGE_VERSION)'
	test "$$(PKG_CONFIG_PATH=$(CURDIR)/build/stage/usr/lib/pkgconfig $(PKG_CONFIG) --variable=abi_version rptadvmedia)" = '$(SOVERSION)'
	PKG_CONFIG_PATH=$(CURDIR)/build/stage/usr/lib/pkgconfig \
		PKG_CONFIG_SYSROOT_DIR=$(CURDIR)/build/stage $(CC) -std=c11 -Wall -Wextra -Werror \
		$(C_SMOKE_SOURCE) $$(PKG_CONFIG_PATH=$(CURDIR)/build/stage/usr/lib/pkgconfig PKG_CONFIG_SYSROOT_DIR=$(CURDIR)/build/stage $(PKG_CONFIG) --cflags --libs rptadvmedia) \
		$(ADAPTER_FLAGS) -Wl,-rpath,$(CURDIR)/build/stage/usr/lib -o build/stage/descriptor-smoke
	LD_LIBRARY_PATH="$(CURDIR)/build/stage/usr/lib:$$LD_LIBRARY_PATH" build/stage/descriptor-smoke
	$(call check_interfaces,$(CURDIR)/build/stage,$(CURDIR)/build/stage/usr/lib)

debian-package-check: dist
	rm -rf $(DEBIAN_SOURCE_PARENT) $(DEBIAN_STAGE)
	mkdir -p $(DEBIAN_SOURCE_PARENT)
	set -eu; build_root=$$(mktemp -d); \
	trap 'rm -rf "$$build_root"' EXIT; \
	tar -C "$$build_root" -xzf build/$(PACKAGE)-$(PACKAGE_VERSION).tar.gz; \
	source_dir="$$build_root/$(PACKAGE)-$(PACKAGE_VERSION)"; \
	chmod 0644 "$$source_dir"/debian/changelog "$$source_dir"/debian/control \
		"$$source_dir"/debian/copyright "$$source_dir"/debian/*.docs \
		"$$source_dir"/debian/*.install "$$source_dir"/debian/*.symbols "$$source_dir"/debian/source/*; \
	chmod 0755 "$$source_dir"/debian/rules; \
	cd "$$source_dir" && DEB_BUILD_OPTIONS="$(PACKAGE_BUILD_OPTIONS)" dpkg-buildpackage -us -uc -b; \
	cp "$$build_root"/*.deb "$(DEBIAN_OUTPUT_DIR)/"
	test -f "$(DEBIAN_RUNTIME_DEB)"
	test -f "$(DEBIAN_DEV_DEB)"
	dpkg-deb --ctrl-tarfile "$(DEBIAN_RUNTIME_DEB)" | tar -xOf - ./symbols | cmp debian/librptadvmedia1.symbols -
	rm -rf $(DEBIAN_STAGE)
	mkdir -p $(DEBIAN_STAGE)
	dpkg-deb --extract "$(DEBIAN_RUNTIME_DEB)" $(DEBIAN_STAGE)
	dpkg-deb --extract "$(DEBIAN_DEV_DEB)" $(DEBIAN_STAGE)
	version='$(DEBIAN_VERSION)'; test "$$(PKG_CONFIG_PATH=$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/pkgconfig $(PKG_CONFIG) --modversion rptadvmedia)" = "$${version%-*}"
	test "$$(PKG_CONFIG_PATH=$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/pkgconfig $(PKG_CONFIG) --variable=abi_version rptadvmedia)" = '$(SOVERSION)'
	test ! -e "$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/$(LIBRARY_BASENAME).a"
	test -L "$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/$(LIBRARY_BASENAME).so"
	$(READELF) -d "$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/$(LIBRARY_BASENAME).so.$(SOVERSION)" | grep -F '$(LIBRARY_BASENAME).so.$(SOVERSION)'
	! $(READELF) -d "$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/$(LIBRARY_BASENAME).so.$(SOVERSION)" | grep -E 'res_usbradio.so|libportaudio.so|libasound.so|libhamlib.so|libavfilter.so'
	PKG_CONFIG_PATH=$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/pkgconfig \
		PKG_CONFIG_SYSROOT_DIR=$(CURDIR)/$(DEBIAN_STAGE) $(CC) -std=c11 -Wall -Wextra -Werror \
		$(C_SMOKE_SOURCE) $$(PKG_CONFIG_PATH=$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH)/pkgconfig PKG_CONFIG_SYSROOT_DIR=$(CURDIR)/$(DEBIAN_STAGE) $(PKG_CONFIG) --cflags --libs rptadvmedia) \
		$(ADAPTER_FLAGS) -Wl,-rpath,$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH) -o $(DEBIAN_STAGE)/descriptor-smoke
	LD_LIBRARY_PATH="$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH):$$LD_LIBRARY_PATH" $(DEBIAN_STAGE)/descriptor-smoke
	$(call check_interfaces,$(CURDIR)/$(DEBIAN_STAGE),$(CURDIR)/$(DEBIAN_STAGE)/usr/lib/$(DEBIAN_MULTIARCH))

dist: | build
	rm -rf build/dist
	mkdir -p build/dist/$(PACKAGE)-$(PACKAGE_VERSION)
	tar --exclude=.git --exclude=.work --exclude=build --exclude=target --exclude=__pycache__ \
		--exclude=debian/.debhelper --exclude=debian/debhelper-build-stamp \
		--exclude=debian/files --exclude=debian/tmp \
		--exclude=debian/librptadvmedia1 --exclude=debian/librptadvmedia-dev \
		--exclude='debian/*.substvars' --exclude='debian/*.debhelper.log' \
		--transform='s|^|$(PACKAGE)-$(PACKAGE_VERSION)/|' -czf build/$(PACKAGE)-$(PACKAGE_VERSION).tar.gz \
		.dockerignore AGENTS.md build.rs Cargo.lock Cargo.toml COPYING LICENSE Doxyfile Makefile QUALITY.md README.md \
		rptadvmedia.pc.in rust-toolchain.toml containers debian include src tests tools

distcheck: dist
	! tar -tzf build/$(PACKAGE)-$(PACKAGE_VERSION).tar.gz | \
		grep -E '/debian/(\.debhelper/|debhelper-build-stamp$$|files$$|tmp/|librptadvmedia([0-9]+|-dev)/|.*\.(substvars|debhelper\.log)$$)'
	rm -rf build/dist-unpacked
	mkdir -p build/dist-unpacked
	tar -C build/dist-unpacked -xzf build/$(PACKAGE)-$(PACKAGE_VERSION).tar.gz
	$(MAKE) -C build/dist-unpacked/$(PACKAGE)-$(PACKAGE_VERSION) install-check

ifeq ($(DEBIAN_ARCH),amd64)
platform-verify: coverage-generate
	+$(MAKE) test-c-abi
else
platform-verify: test
endif
	# Only the nested package build has already passed its native suite.
	+$(MAKE) PACKAGE_BUILD_OPTIONS="nocheck $(DEB_BUILD_OPTIONS)" install-check debian-package-check distcheck

ci: quality platform-verify

clean:
	rm -rf build target

FORCE:
