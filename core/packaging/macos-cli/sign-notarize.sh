#!/usr/bin/env bash
# Sign (Developer ID, hardened runtime) and notarize the release folders that build-release.sh
# left in <dist>/stage, then rebuild the tarballs, their .sha256 files and the filled-in formula.
# One command once the Apple Developer account exists (see README.md "Signing and notarization"
# for the one-time certificate and notary-profile setup):
#
#   packaging/macos-cli/sign-notarize.sh <dist> --identity "Developer ID Application: <Name> (<TEAMID>)" \
#       --profile assembly-notary
#
#   --identity ID     codesign identity (name or SHA-1). "-" = ad-hoc: exercises the same steps
#                     without an account (no timestamp, no notarization); for testing only.
#   --profile NAME    notarytool keychain profile (xcrun notarytool store-credentials NAME ...)
#   --no-notarize     sign and repack only
#
# Bare binaries and tarballs cannot carry a stapled ticket: Gatekeeper checks the ticket online
# on first run. Exit status: 0 = signed (and accepted by the notary service unless --no-notarize).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST="$(cd "${1:?usage: $0 <dist> --identity ID [--profile NAME] [--no-notarize]}" && pwd)"
shift
IDENTITY="" PROFILE="" NOTARIZE=1
while [ $# -gt 0 ]; do
  case "$1" in
    --identity) IDENTITY="$2"; shift 2 ;;
    --profile) PROFILE="$2"; shift 2 ;;
    --no-notarize) NOTARIZE=0; shift ;;
    -h | --help) sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$IDENTITY" ] || { echo "error: --identity is required" >&2; exit 2; }
[ "$IDENTITY" != "-" ] || NOTARIZE=0
[ "$NOTARIZE" = 0 ] || [ -n "$PROFILE" ] || { echo "error: --profile is required to notarize" >&2; exit 2; }
STAGE="$DIST/stage"
[ -d "$STAGE" ] || { echo "error: no $STAGE (run build-release.sh first)" >&2; exit 1; }
CLI_ENT="$HERE/../macos/cli-entitlements.plist" # media.transcribe loads the downloaded ONNX Runtime
HELPER_ENT="$HERE/../macos/scene-helper-entitlements.plist"
HELPER_ENT_X86_64="$HERE/../macos/scene-helper-entitlements-x86_64.plist"
TS=--timestamp
[ "$IDENTITY" != "-" ] || TS=--timestamp=none

sign() { # <binary> [entitlements]
  codesign --force --options runtime "$TS" --sign "$IDENTITY" ${2:+--entitlements "$2"} "$1"
  codesign --verify --strict --verbose=2 "$1"
  echo "signed $(basename "$1") ($(lipo -archs "$1"))"
}
# Every architecture build-release.sh staged (arm64 = Apple silicon, x86_64 = Intel) is signed,
# notarized and repacked; warn when one is missing so a release does not ship half.
for a in arm64 x86_64; do
  ls -d "$STAGE"/*-macos-"$a" > /dev/null 2>&1 || echo "warning: no macos-$a folders in $STAGE" >&2
done

for dir in "$STAGE"/*/; do
  dir="${dir%/}"
  name="$(basename "$dir")"
  echo "==> sign $name"
  [ -f "$dir/libexec/assembly-engine/assembly" ] && sign "$dir/libexec/assembly-engine/assembly" "$CLI_ENT"
  # The Intel helper needs one more entitlement (see scene-helper-entitlements-x86_64.plist).
  h="$dir/libexec/assembly-engine/appa-scene-helper"
  if [ -f "$h" ]; then
    if [ "$(lipo -archs "$h")" = x86_64 ]; then sign "$h" "$HELPER_ENT_X86_64"; else sign "$h" "$HELPER_ENT"; fi
  fi
  if [ "$NOTARIZE" = 1 ]; then
    echo "==> notarize $name (waits for Apple; a few minutes)"
    zip="$DIST/$name.notarize.zip"
    ditto -c -k --keepParent "$dir" "$zip"
    xcrun notarytool submit "$zip" --keychain-profile "$PROFILE" --wait | tee "$DIST/$name.notarize.log"
    rm -f "$zip"
    grep -q "status: Accepted" "$DIST/$name.notarize.log" || {
      echo "error: notarization not accepted; details: xcrun notarytool log <id> --keychain-profile $PROFILE" >&2
      exit 1
    }
  fi
  # Repack from the same signed folder (the ticket belongs to the binaries' code hashes).
  old="$(cut -d' ' -f1 "$DIST/$name.tar.gz.sha256")"
  (cd "$STAGE" && COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs --uid 0 --gid 0 --uname root --gname root -czf "$DIST/$name.tar.gz" "$name")
  (cd "$DIST" && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
  new="$(cut -d' ' -f1 "$DIST/$name.tar.gz.sha256")"
  [ ! -f "$DIST/assembly-engine.rb" ] || sed -i '' "s/$old/$new/" "$DIST/assembly-engine.rb"
done
echo "==> done. Check: spctl -a -vv -t install <binary> (expects: accepted, source=Notarized Developer ID)"
