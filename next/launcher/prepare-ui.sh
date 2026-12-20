#!/bin/bash
# Shared dependency setup for development and release builds: on the first run, and again whenever
# package-lock.json is newer than the install npm recorded. Why: 2026-12-20, a PC built once, then failed
# for missing @appgea/editor after the lock gained it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UI="$ROOT/apps/desktop/ui"
if [[ ! -x "$UI/node_modules/.bin/vite" || ! -x "$UI/node_modules/.bin/tsc" \
      || "$UI/package-lock.json" -nt "$UI/node_modules/.package-lock.json" ]]; then
  echo "installing frontend deps"
  npm --prefix "$UI" ci --engine-strict
fi
