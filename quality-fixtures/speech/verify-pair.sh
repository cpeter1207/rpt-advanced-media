#!/bin/bash
# A later Cargo invocation must not replace an object or provider under a
# profile collected before the ordinary tests.
set -euo pipefail
pair=$1
(cd "$pair" && sha256sum --strict --quiet -c pair.sha256)
for role in client companion; do
    case $role in
        client) binary=$CARGO_TARGET_DIR/debug/examples/checked_speech ;;
        companion) binary=$CARGO_TARGET_DIR/debug/rpt-advanced-speech ;;
    esac
    gzip -cd "$pair/$role.gz" | cmp - "$binary"
done
gzip -cd "$pair/file.gz" | cmp - "$RPTADV_ADAPTER_DIR/librptadv_file_adapter.so.2"
sha256sum --strict --quiet -c "$pair/providers.sha256"
