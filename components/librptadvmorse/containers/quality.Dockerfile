# syntax=docker/dockerfile:1.7
ARG BASE_IMAGE=ghcr.io/cpeter1207/rpt-advanced-quality-debian13:latest
FROM ${BASE_IMAGE}

ARG TARGETARCH
ARG RUSTUP_INIT_VERSION=1.28.2
ARG RUST_STABLE=1.85.0
ARG RUST_NIGHTLY=nightly-2025-02-20
ARG CARGO_LLVM_COV_VERSION=0.6.21

ENV RUSTUP_HOME=/opt/rustup
ENV CARGO_HOME=/opt/cargo
ENV PATH=/opt/cargo/bin:${PATH}

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
		ca-certificates cargo curl debhelper dpkg-dev pkg-config rustc && \
	rm -rf /var/lib/apt/lists/*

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

# Resolve the published tone ABI only through the signed public index.
RUN DEBIAN_FRONTEND=noninteractive apt-get update && \
	DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends gnupg && \
	curl -fL --proto '=https' --tlsv1.2 \
		https://cpeter1207.github.io/USBRadioPlus/usbradioplus-archive-keyring.gpg \
		-o /tmp/usbradioplus-archive-keyring.gpg && \
	fingerprint=$(gpg --batch --quiet --show-keys --with-colons \
		/tmp/usbradioplus-archive-keyring.gpg | awk -F: '$1 == "fpr" { print $10; exit }') && \
	test "$fingerprint" = A0D5A79E0F5C45E9E63679950951502BAC795E55 && \
	install -d -m 0755 /etc/apt/keyrings && \
	install -m 0644 /tmp/usbradioplus-archive-keyring.gpg /etc/apt/keyrings/usbradioplus.gpg && \
	rm -f /tmp/usbradioplus-archive-keyring.gpg && \
	printf 'deb [signed-by=/etc/apt/keyrings/usbradioplus.gpg] https://cpeter1207.github.io/USBRadioPlus trixie main\n' \
		> /etc/apt/sources.list.d/usbradioplus.list && \
	apt-get update && \
	DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
		librptadvtone1=0.1.0~alpha2-1 librptadvtone-dev=0.1.0~alpha2-1 && \
	rm -rf /var/lib/apt/lists/*

WORKDIR /workspace
