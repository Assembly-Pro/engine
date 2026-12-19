#!/usr/bin/env bash
# Put the 3D scene helper into a macOS app bundle and sign it:
#
#   <App>.app/Contents/MacOS/appa-scene-helper        release build of crates/script-engine, stripped
#   <App>.app/Contents/Resources/scene-vendor/        three.js + appa + opentype.js (no test assets)
#
# The app finds both there (assembly_scene::helper_exe / vendor_dir). package.sh calls this before
# it signs the bundle; other packagers (the Assembly Pro app scripts) call it on a finished bundle.
#
# Usage: packaging/macos/scene-helper.sh <App.app> [--skip-build]
#
# Env: MACOS_SIGN_IDENTITY (default "-" = ad-hoc), MACOS_KEYCHAIN, CARGO_TARGET_DIR (the helper is
# built in $CARGO_TARGET_DIR/script-engine), RUSTY_V8_ARCHIVE (optional prebuilt V8, see rusty_v8).
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/macos"

APP="${1:-}"
[ -d "$APP/Contents/MacOS" ] || { echo "usage: $0 <App.app> [--skip-build]" >&2; exit 2; }
SKIP_BUILD=0
[ "${2:-}" = "--skip-build" ] && SKIP_BUILD=1
IDENTITY="${MACOS_SIGN_IDENTITY:--}"
ENGINE="$ROOT/crates/script-engine"
HELPER_TARGET="$CARGO_TARGET_DIR/script-engine"
HELPER="$HELPER_TARGET/release/appa-scene-helper"

# ponytail: host architecture only. A universal helper needs an x86_64 V8 archive and a second
# 75 MB build; add it when an Intel build ships. On other Macs, Help > 3D Scene Self-Test says
# the helper is missing and 3D clips show their placeholder.
if [ "$SKIP_BUILD" = 0 ]; then
  (cd "$ENGINE" && cargo build --release --locked --bin appa-scene-helper --target-dir "$HELPER_TARGET")
fi
[ -f "$HELPER" ] || { echo "error: $HELPER not built" >&2; exit 1; }

echo "==> adding the 3D scene helper to $APP"
cp "$HELPER" "$APP/Contents/MacOS/appa-scene-helper"
strip -x "$APP/Contents/MacOS/appa-scene-helper" # ~75 MB -> ~58 MB; local symbols only
VENDOR="$APP/Contents/Resources/scene-vendor"
rm -rf "$VENDOR"
mkdir -p "$VENDOR"
# vendor/assets holds Step 1 test models, not runtime code; clips read only their own assets folder.
for lib in three appa opentype; do ditto "$ENGINE/vendor/$lib" "$VENDOR/$lib"; done

kc=()
[ -n "${MACOS_KEYCHAIN:-}" ] && kc=(--keychain "$MACOS_KEYCHAIN")
ts=(--timestamp)
[ "$IDENTITY" = "-" ] && ts=(--timestamp=none)
# Nested code first, with its own entitlements (V8 JIT), then reseal the bundle keeping the main
# executable's existing entitlements and flags.
codesign --force --sign "$IDENTITY" ${kc[@]+"${kc[@]}"} "${ts[@]}" --options runtime \
  --entitlements "$HERE/scene-helper-entitlements.plist" "$APP/Contents/MacOS/appa-scene-helper"
codesign --force --sign "$IDENTITY" ${kc[@]+"${kc[@]}"} "${ts[@]}" \
  --preserve-metadata=entitlements,requirements,flags,runtime "$APP"
codesign --verify --strict --deep --verbose=1 "$APP"
