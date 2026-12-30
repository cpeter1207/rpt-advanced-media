# syntax=docker/dockerfile:1.7
ARG BASE_IMAGE=ghcr.io/cpeter1207/rpt-advanced-quality-debian13:latest
FROM ${BASE_IMAGE}

ARG TARGETARCH
ARG RUSTUP_INIT_VERSION=1.28.2
ARG RUST_STABLE=1.88.0
ARG RUST_NIGHTLY=nightly-2025-06-24
ARG CARGO_LLVM_COV_VERSION=0.6.21

ENV RUSTUP_HOME=/opt/rustup
ENV CARGO_HOME=/opt/cargo
ENV PATH=/opt/cargo/bin:${PATH}

# Use the controller's signed APT feed for both ABI 3 providers. Resolve
# the SDKs and test catalog from one authenticated index on the native target.
RUN <<'APT'
#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    ca-certificates cargo curl debhelper dpkg-dev gpg libclang-dev pkg-config rustc
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT
chmod 0755 "$temporary"
cd "$temporary"
repository=https://cpeter1207.github.io/USBRadioPlus
curl --fail --location --silent --show-error --retry 3 --retry-all-errors \
    "$repository/usbradioplus-archive-keyring.gpg" --output key.gpg
fingerprints=$(gpg --batch --quiet --show-keys --with-colons key.gpg |
    awk -F: '$1 == "pub" { primary = 1; next }
        $1 == "fpr" && primary { print $10; primary = 0 }')
test "$fingerprints" = A0D5A79E0F5C45E9E63679950951502BAC795E55
printf 'deb [signed-by=%s] %s trixie main\n' "$temporary/key.gpg" "$repository" > sources.list
mkdir lists
options=(-o "Dir::Etc::sourcelist=$temporary/sources.list"
    -o Dir::Etc::sourceparts=- -o "Dir::State::lists=$temporary/lists"
    -o Acquire::http::No-Cache=true -o Acquire::https::No-Cache=true)
apt-get "${options[@]}" update
apt-get "${options[@]}" -o APT::Get::AllowUnauthenticated=false download \
    librptadv-file-adapter-dev librptadv-file-adapter2 \
    librptadv-speech-adapter-dev librptadv-speech-adapter2 rpt-advanced-lang-en-us
apt-get install -y --no-install-recommends ./*.deb
for provider in file speech; do
    version=$(dpkg-query -W -f='${Version}' "librptadv-$provider-adapter-dev")
    dpkg --compare-versions "$version" ge 0.1.0~alpha30-1
done
locale_version=$(dpkg-query -W -f='${Version}' rpt-advanced-lang-en-us)
dpkg --compare-versions "$locale_version" ge 1.0.0-1
dpkg --compare-versions "$locale_version" lt 2~
test -s /usr/share/rpt-advanced/messages/v1/en-US.ftl
cmp /usr/include/rpt_advanced/{file,speech}/rptadv_media_types.h
rm -rf /var/lib/apt/lists/*
APT

RUN case "${TARGETARCH}" in \
		amd64) rustup_host=x86_64-unknown-linux-gnu; rustup_sha=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c ;; \
		arm64) rustup_host=aarch64-unknown-linux-gnu; rustup_sha=e3853c5a252fca15252d07cb23a1bdd9377a8c6f3efa01531109281ae47f841c ;; \
		*) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
	esac; \
	curl --proto '=https' --tlsv1.2 --fail --silent --show-error \
		"https://static.rust-lang.org/rustup/archive/${RUSTUP_INIT_VERSION}/${rustup_host}/rustup-init" \
		--output /tmp/rustup-init; \
	echo "${rustup_sha}  /tmp/rustup-init" | sha256sum --check --status; \
	chmod 0755 /tmp/rustup-init; \
	/tmp/rustup-init -y --no-modify-path --default-toolchain none; \
	rm -f /tmp/rustup-init

RUN rustup toolchain install "${RUST_STABLE}" --profile minimal --component clippy --component rustfmt && \
	rustup toolchain install "${RUST_NIGHTLY}" --profile minimal --component llvm-tools-preview && \
	rustup default "${RUST_STABLE}" && \
	cargo +"${RUST_NIGHTLY}" install cargo-llvm-cov --version "${CARGO_LLVM_COV_VERSION}" --locked && \
	cargo +"${RUST_NIGHTLY}" llvm-cov --version

WORKDIR /workspace
