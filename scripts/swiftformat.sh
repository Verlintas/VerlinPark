#!/usr/bin/env bash
# Single source of truth for the SwiftFormat source list used by justfile, CI,
# and release preflight.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

MODE="${1:-lint}"
DIRECTORIES=(
  apps/macos/VerlinPark
  apps/macos/VerlinParkTests
  apps/macos/VerlinParkBrowserHelper
  apps/macos/VerlinParkBrowserHelperTests
  apps/macos/VerlinParkComputerHelper
  apps/macos/VerlinParkComputerHelperCore
  apps/macos/VerlinParkComputerHelperTests
)

case "$MODE" in
  lint)
    swiftformat --lint "${DIRECTORIES[@]}"
    ;;
  format)
    swiftformat "${DIRECTORIES[@]}"
    ;;
  *)
    echo "usage: $0 [lint|format]" >&2
    exit 2
    ;;
esac
