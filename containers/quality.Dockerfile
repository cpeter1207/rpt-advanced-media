# syntax=docker/dockerfile:1.7
FROM ghcr.io/cpeter1207/rpt-advanced-quality-debian13@sha256:c3800ed0094d0d01284b70481d3189a76044042b2900594115db2e2a41f2d0fa
ARG MEDIA_UID
ARG MEDIA_GID
# Use the same immutable SDK and runtime cohort on the native quality
# and release jobs. The release image has no development File replacement.
RUN --mount=type=bind,source=containers/media-packages.tsv,target=/media-packages.tsv <<'APT'
#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends --no-remove \
    ca-certificates curl debhelper dpkg-dev git gpg pkg-config libclang-dev \
    dh-sequence-installsysusers libsystemd-dev libopus0 ffmpeg python3
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT
chmod 0755 "$temporary"
cd "$temporary"
repository=https://raw.githubusercontent.com/cpeter1207/USBRadioPlus/862fa5f1d360d145af302e3c2d42d956b899eea2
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
arch=$(dpkg --print-architecture)
case "$arch:$(uname -m)" in amd64:x86_64|arm64:aarch64) ;; *) exit 1 ;; esac
declare -A versions hashes
while IFS=$'\t' read -r package version native digest; do
    [[ $native == "$arch" ]] || continue
    [[ $digest =~ ^[[:xdigit:]]{64}$ && -z ${versions[$package]+x} ]]
    versions[$package]=$version
    hashes[$package]=$digest
done < /media-packages.tsv
# The base may already include an SDK with an exact runtime dependency.
packages=(librptadv-file-adapter2 librptadv-file-adapter-dev
          librptadv-speech-adapter2 librptadv-speech-adapter-dev
          librptadvmedia1 librptadvmedia-dev
          librptadv-samplerate-adapter2 librptadv-samplerate-adapter-dev
          librate-adjusting-pcm-ring3 librate-adjusting-pcm-ring3-dev)
[[ ${#versions[@]} == ${#packages[@]} ]]
requests=()
for package in "${packages[@]}"; do
    requests+=("$package:$arch=${versions[$package]}")
done
apt-get "${options[@]}" -o APT::Get::AllowUnauthenticated=false download "${requests[@]}"
archives=()
for package in "${packages[@]}"; do
    files=(./"$package"_*_"$arch".deb)
    [[ ${#files[@]} == 1 && -f ${files[0]} ]]
    archive=${files[0]}
    printf '%s  %s\n' "${hashes[$package]}" "$archive" | sha256sum --strict -c -
    [[ $(dpkg-deb -f "$archive" Package) == "$package" ]]
    [[ $(dpkg-deb -f "$archive" Architecture) == "$arch" ]]
    [[ $(dpkg-deb -f "$archive" Version) == "${versions[$package]}" ]]
    archives+=("$archive")
done
apt-get install -y --no-install-recommends --no-remove --reinstall "${archives[@]}"
for package in "${requests[@]}"; do
    [[ $(dpkg-query -W -f='${Version}' "${package%=*}") == "${package#*=}" ]]
done
cmp /usr/include/rpt_advanced/{file,speech}/rptadv_media_types.h
rm -rf /var/lib/apt/lists/*
[[ $MEDIA_UID =~ ^[1-9][0-9]*$ && $MEDIA_GID =~ ^[1-9][0-9]*$ ]]
groupadd -g "$MEDIA_GID" media-check
useradd -m -u "$MEDIA_UID" -g "$MEDIA_GID" -s /usr/sbin/nologin media-check
APT
USER media-check
ENV HOME=/home/media-check CARGO_HOME=/home/media-check/.cargo
# Fetch both exact dependency graphs while network access is available.
# The context is read-only. No project build scripts execute during staging.
RUN --mount=type=bind,target=/input <<'LOCKS'
#!/bin/bash
set -euo pipefail
for path in /input /input/worker; do
    cargo +1.88.0 fetch --manifest-path "$path/Cargo.toml" --locked
done
LOCKS
ENV CARGO_NET_OFFLINE=true
RUN --network=none --mount=type=bind,target=/input <<'READY'
#!/bin/bash
set -euo pipefail
for path in /input /input/worker; do
    cargo +1.88.0 metadata --manifest-path "$path/Cargo.toml" --offline --locked --format-version 1 >/dev/null
done
test "$(id -u)" != 0
test "$(id -g)" != 0
test -x "/usr/lib/$(dpkg-architecture -qDEB_HOST_MULTIARCH)/rpt_advanced/sherpa/sherpa-speech"
cd /usr/share/rpt-advanced/voices
test "$(ls -A)" = amy-low
cd amy-low
test -r amy-low.sherpa.onnx.json
sha256sum --strict --check <<'AMY'
8275b02c37c4ce6483b26a91704807e6de0c3f0bf8068e5d3b3598ab0da4253e  amy-low.sherpa.onnx
42d1a69ed2b91a51928a711aa228ed9f3dc021c6d359a3e9c4f37eb1d20f80bd  tokens.txt
AMY
READY
