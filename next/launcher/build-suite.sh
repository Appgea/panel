#!/bin/zsh
set -euo pipefail
root="${0:A:h}"
for product in panel projects fleet; do
  PANEL_PRIVATE=1 PANEL_PRODUCT="$product" "$root/build-app.sh" "${1:-$HOME/Applications}"
done
