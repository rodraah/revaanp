#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PROFILE=release
CARGO_ARGS=()
if [[ "${1:-}" == "--debug" ]]; then
  PROFILE=debug
  CARGO_ARGS+=(--profile dev)
else
  CARGO_ARGS+=(--release)
fi

cargo build -p revaanp-plugin "${CARGO_ARGS[@]}"

SRC="$ROOT/target/$PROFILE/librevaanp_plugin.so"
BUNDLE="$ROOT/target/$PROFILE/bundled/revaanp-plugin.vst3"
DST="$BUNDLE/Contents/x86_64-linux/revaanp-plugin.so"

test -f "$SRC"
mkdir -p "$(dirname "$DST")"
install -m 755 "$SRC" "$DST"

echo "VST3 bundle criado: $BUNDLE"
echo "Instale em ~/.vst3/ com: cp -a '$BUNDLE' ~/.vst3/"
