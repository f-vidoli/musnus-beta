#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export MUSNS_DATA="${MUSNS_DATA:-$(pwd)/data}"
export MUSNS_SITE="${MUSNS_SITE:-$MUSNS_DATA/modules/site}"
exec ./target/debug/musns-server --addr "${MUSNS_ADDR:-127.0.0.1:8787}" "$@"
