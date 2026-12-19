#!/usr/bin/env bash
# Build the Assembly Pro Engine command-line release for macOS, one architecture per run (arm64 =
# Apple silicon, x86_64 = Intel; run it twice with the same --out for both):
#
#   $OUT/assembly-engine-<version>-macos-<arch>.tar.gz             the engine CLI (works on its own)
#   $OUT/assembly-engine-3d-helper-<version>-macos-<arch>.tar.gz   the optional 3D scene helper
#   $OUT/*.sha256, $OUT/assembly-engine.rb (the Homebrew formula, filled in with every
#   architecture whose tarball is in $OUT), $OUT/sizes.txt (all architectures in $OUT)
#
# Both tarballs unpack to the same layout, so the helper can be unpacked or installed on top:
#
#   bin/assembly                                launcher (finds libexec even through symlinks)
#   libexec/assembly-engine/assembly            the engine binary
#   libexec/assembly-engine/capture/            capture tools for `replay` (Node; install.sh adds its packages)
#   libexec/assembly-engine/appa-scene-helper   3D helper (helper tarball only)
#   libexec/assembly-engine/vendor/             3D helper JavaScript libraries + the turntable example's model
#                                               (assets/Avocado.glb; helper tarball only)
#   share/doc/assembly-engine/                  licences, notices (both engines: packaging/license_docs.py)
#   share/assembly-engine/claude-code-plugin/   the Claude Code plugin (engine tarball only; quickstart step 2)
#   install.sh, install-check.sh
#
# The engine looks for the 3D helper next to its own (real) executable and for `vendor/` next to
# the helper (crates/scene/src/helper.rs: helper_exe, vendor_dir), which is why both live in
# libexec/assembly-engine and bin/ holds only a launcher.
#
# Usage: packaging/macos-cli/build-release.sh [--src DIR] [--out DIR] [--arch arm64|x86_64]
#                                             [--skip-build] [--no-helper] [--remap-paths]
#   --src DIR       appa-core source tree (default: the repo this script sits in)
#   --out DIR       output folder (default: $CARGO_TARGET_DIR/assembly-engine-dist)
#   --arch ARCH     arm64 or x86_64 (default: this shell's, `uname -m`). Either builds on an Apple
#                   silicon Mac (cargo --target); x86_64 needs `rustup target add x86_64-apple-darwin`.
#   --skip-build    package the binaries already in $CARGO_TARGET_DIR
#   --no-helper     skip the 3D helper tarball
#   --remap-paths   build with --remap-path-prefix so the binaries do not contain this machine's
#                   paths (home folder, source folder). Changes RUSTFLAGS: a full rebuild; use a
#                   target dir of its own.
#
# Env: CARGO_TARGET_DIR (default <src>/target; binaries in <target>/<triple>/release, the helper in
#      <target>/script-engine/<triple>/release),
#      ASSEMBLY_RELEASE_BASE_URL (download base written into the Homebrew formula; default
#      this version's GitHub release), MIN_FREE_GB (default 30: no cargo build below this much free disk).
#
# The result is unsigned (ad-hoc signature only). Signing and notarization: see README.md.
set -euo pipefail

BIN_NAME=assembly          # the command users type (placeholder name, not final)
PKG=assembly-engine        # package / folder name
HELPER_NAME=appa-scene-helper

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(cd "$HERE/../.." && pwd)"
OUT=""
SKIP_BUILD=0
HELPER=1
REMAP=0
ARCH="$(uname -m)"
while [ $# -gt 0 ]; do
  case "$1" in
    --src) SRC="$(cd "$2" && pwd)"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --arch) ARCH="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --no-helper) HELPER=0; shift ;;
    --remap-paths) REMAP=1; shift ;;
    -h | --help) sed -n '2,40p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SRC/target}"
# A public release: helper lookups never fall back to the build machine's folders (read at compile time).
export ASSEMBLY_PUBLIC_BUILD=1
OUT="${OUT:-$CARGO_TARGET_DIR/assembly-engine-dist}"
mkdir -p "$OUT" "$CARGO_TARGET_DIR" # df in check_disk needs the target dir to exist
OUT="$(cd "$OUT" && pwd)"

VERSION="$(awk '/^\[/ { p = ($0 == "[workspace.package]"); next } p && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }' "$SRC/Cargo.toml")"
[ -n "$VERSION" ] || { echo "error: no [workspace.package] version in $SRC/Cargo.toml" >&2; exit 1; }
case "$ARCH" in arm64 | aarch64) ARCH=arm64 TRIPLE=aarch64-apple-darwin ;; x86_64) TRIPLE=x86_64-apple-darwin ;; *) echo "unsupported arch $ARCH (arm64 or x86_64)" >&2; exit 1 ;; esac
GIT_SHA="$(git -C "$SRC" rev-parse --short HEAD 2>/dev/null || echo unknown)"
export MACOSX_DEPLOYMENT_TARGET=11.0

CLI_BUILT="$CARGO_TARGET_DIR/$TRIPLE/release/assembly"
HELPER_BUILT="$CARGO_TARGET_DIR/script-engine/$TRIPLE/release/$HELPER_NAME"
ENGINE_DIR="$PKG-$VERSION-macos-$ARCH"
HELPER_DIR="$PKG-3d-helper-$VERSION-macos-$ARCH"
STAGE="$OUT/stage"

echo "==> Assembly Pro Engine $VERSION (macos-$ARCH) from $SRC"

# ---- build -------------------------------------------------------------------------------------
free_gb() { df -g "$CARGO_TARGET_DIR" 2>/dev/null | awk 'NR == 2 { print $4 }'; }
check_disk() {
  local free
  free="$(free_gb)"
  if [ -n "$free" ] && [ "$free" -lt "${MIN_FREE_GB:-30}" ]; then
    echo "error: only ${free} GB free; not building (MIN_FREE_GB=${MIN_FREE_GB:-30})" >&2
    exit 1
  fi
}
CLI_SECS="-"
HELPER_SECS="-"
if [ "$SKIP_BUILD" = 0 ]; then
  if [ "$REMAP" = 1 ]; then
    # rustc applies the LAST matching prefix, so the broad home-folder rule goes first and the
    # specific ones after it. The source's parent covers the sibling motion engine checkout
    # (../effectcraft). Remapping covers file!() / panic locations only: env!("CARGO_MANIFEST_DIR")
    # strings keep the real build path, so for 0 home-folder paths build from a checkout and a
    # CARGO_HOME outside the home folder (build-public.sh does that).
    CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$CARGO_HOME_DIR=/cargo --remap-path-prefix=$CARGO_TARGET_DIR=/target --remap-path-prefix=$(dirname "$SRC")=/src"
    case "$SRC/" in "$HOME"/*) echo "warning: $SRC is inside the home folder; CARGO_MANIFEST_DIR paths will still name it (see build-public.sh)" >&2 ;; esac
  fi
  check_disk
  t0=$SECONDS
  (cd "$SRC" && cargo build --release --locked --target "$TRIPLE" -p assembly)
  CLI_SECS=$((SECONDS - t0))
  if [ "$HELPER" = 1 ]; then
    check_disk
    t0=$SECONDS
    (cd "$SRC/crates/script-engine" && cargo build --release --locked --target "$TRIPLE" --bin "$HELPER_NAME" --target-dir "$CARGO_TARGET_DIR/script-engine")
    HELPER_SECS=$((SECONDS - t0))
  fi
fi
[ -f "$CLI_BUILT" ] || { echo "error: $CLI_BUILT not built" >&2; exit 1; }
[ "$HELPER" = 0 ] || [ -f "$HELPER_BUILT" ] || { echo "error: $HELPER_BUILT not built" >&2; exit 1; }

# ---- stage -------------------------------------------------------------------------------------
# Fill the names into a template (install.sh, install-check.sh, the launcher).
fill() { sed -e "s/@BIN@/$BIN_NAME/g" -e "s/@PKG@/$PKG/g" -e "s/@VERSION@/$VERSION/g" -e "s/@ARCH@/$ARCH/g" "$1" > "$2"; chmod 755 "$2"; }
# strip invalidates the linker's ad-hoc signature; re-sign ad-hoc so Apple silicon runs it.
strip_sign() { strip -x "$1"; codesign --force --sign - --timestamp=none "$1"; }
common_files() {
  local d="$1"
  mkdir -p "$d/bin" "$d/libexec/$PKG" "$d/share/doc/$PKG"
  fill "$HERE/launcher.sh" "$d/bin/$BIN_NAME"
  fill "$HERE/install.sh" "$d/install.sh"
  fill "$HERE/install-check.sh" "$d/install-check.sh"
}

# Only this architecture's folders: a second run for the other architecture keeps the first's.
rm -rf "${STAGE:?}/$ENGINE_DIR" "${STAGE:?}/$HELPER_DIR"
mkdir -p "$STAGE"

E="$STAGE/$ENGINE_DIR"
common_files "$E"
cp "$CLI_BUILT" "$E/libexec/$PKG/$BIN_NAME"
strip_sign "$E/libexec/$PKG/$BIN_NAME"
# Licences + notices of both engines (the binary holds motion code too): see packaging/license_docs.py.
python3 -I "$SRC/packaging/license_docs.py" "$SRC" "$E/share/doc/$PKG"
# Capture tools for `replay` (code-first graphics -> native layers): the CLI looks for capture/ next
# to its real executable (apps/assembly/src/capture.rs). Node packages are installed by install.sh.
mkdir -p "$E/libexec/$PKG/capture"
cp "$SRC"/tools/capture/*.mjs "$SRC"/tools/capture/*.js "$SRC"/tools/capture/package.json "$SRC"/tools/capture/package-lock.json "$E/libexec/$PKG/capture/"
# The Claude Code plugin (the skill), so the quickstart's `claude plugin marketplace add` has a folder
# to point at after an install from the download (no repository checkout needed).
PLUGIN="$E/share/$PKG/claude-code-plugin"
mkdir -p "$PLUGIN/.claude-plugin"
cp "$SRC"/packaging/claude-code-plugin/.claude-plugin/plugin.json "$SRC"/packaging/claude-code-plugin/.claude-plugin/marketplace.json "$SRC"/packaging/claude-code-plugin/.claude-plugin/icon.png "$PLUGIN/.claude-plugin/"
cp "$SRC"/packaging/claude-code-plugin/README.md "$PLUGIN/"
ditto "$SRC/packaging/claude-code-plugin/skills" "$PLUGIN/skills"
# The fonts are compiled into the binary; their licences travel with it.
mkdir -p "$E/share/doc/$PKG/fonts"
cp "$SRC"/assets/fonts/*.txt "$SRC"/assets/fonts/emoji/*.txt "$SRC"/assets/fonts/library/*.txt "$E/share/doc/$PKG/fonts/"

if [ "$HELPER" = 1 ]; then
  H="$STAGE/$HELPER_DIR"
  common_files "$H"
  rm "$H/bin/$BIN_NAME" # the launcher comes with the engine
  cp "$HELPER_BUILT" "$H/libexec/$PKG/$HELPER_NAME"
  strip_sign "$H/libexec/$PKG/$HELPER_NAME"
  # Same set as packaging/macos/scene-helper.sh: vendor/assets holds test models, not runtime code.
  for lib in three appa opentype; do ditto "$SRC/crates/script-engine/vendor/$lib" "$H/libexec/$PKG/vendor/$lib"; done
  # The turntable example's default model (CC0, Khronos glTF sample): `scene3d.add example=turntable` reads
  # vendor/assets when no assets folder is given (scene3d_chat::example).
  mkdir -p "$H/libexec/$PKG/vendor/assets"
  cp "$SRC/crates/script-engine/vendor/assets/Avocado.glb" "$SRC/crates/script-engine/vendor/assets/Avocado.glb.attribution" "$H/libexec/$PKG/vendor/assets/"
  mkdir -p "$H/share/doc/$PKG/3d-helper"
  cp "$SRC/crates/script-engine/vendor/deno/LICENSE.md" "$H/share/doc/$PKG/3d-helper/LICENSE-deno.md"
  cp "$SRC/crates/script-engine/vendor/deno/ATTRIBUTION" "$H/share/doc/$PKG/3d-helper/ATTRIBUTION-deno"
fi

# ---- smoke check of the staged engine ----------------------------------------------------------
# Runs when this Mac can run the architecture: natively, or x86_64 under Rosetta 2 on Apple silicon.
if [ "$ARCH" = "$(uname -m)" ] || { [ "$ARCH" = x86_64 ] && arch -x86_64 /usr/bin/true 2>/dev/null; }; then
  "$E/bin/$BIN_NAME" --version
  "$E/bin/$BIN_NAME" --help > /dev/null
else
  echo "note: cannot run $ARCH binaries on this Mac (no Rosetta 2?); --version check skipped" >&2
fi

# ---- archives ----------------------------------------------------------------------------------
tarball() {
  local dir="$1" tgz="$OUT/$1.tar.gz"
  rm -f "$tgz"
  # COPYFILE_DISABLE + --no-mac-metadata + --no-xattrs: no ._ AppleDouble files or extended attributes
  # (com.apple.provenance would show up as LIBARCHIVE.xattr warnings in GNU tar). Owner root/0: no
  # build-machine user name or uid in the archive.
  (cd "$STAGE" && COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs --uid 0 --gid 0 --uname root --gname root -czf "$tgz" "$dir")
  (cd "$OUT" && shasum -a 256 "$dir.tar.gz" > "$dir.tar.gz.sha256")
}
t0=$SECONDS
tarball "$ENGINE_DIR"
[ "$HELPER" = 1 ] && tarball "$HELPER_DIR"
PACK_SECS=$((SECONDS - t0))

# The formula names both architectures; one not built (yet) in $OUT gets a zero hash.
sha_of() { if [ -f "$OUT/$1.tar.gz.sha256" ]; then cut -d' ' -f1 "$OUT/$1.tar.gz.sha256"; else printf '%064d' 0; fi; }
BASE_URL="${ASSEMBLY_RELEASE_BASE_URL:-https://github.com/Assembly-Pro/engine/releases/download/v$VERSION}"
sed -e "s|@VERSION@|$VERSION|g" -e "s|@BASE_URL@|$BASE_URL|g" \
  -e "s|@ENGINE_SHA256_ARM64@|$(sha_of "$PKG-$VERSION-macos-arm64")|g" \
  -e "s|@HELPER_SHA256_ARM64@|$(sha_of "$PKG-3d-helper-$VERSION-macos-arm64")|g" \
  -e "s|@ENGINE_SHA256_X86_64@|$(sha_of "$PKG-$VERSION-macos-x86_64")|g" \
  -e "s|@HELPER_SHA256_X86_64@|$(sha_of "$PKG-3d-helper-$VERSION-macos-x86_64")|g" \
  "$HERE/homebrew/$PKG.rb" > "$OUT/$PKG.rb"

# ---- sizes -------------------------------------------------------------------------------------
mb() { awk -v b="$1" 'BEGIN { printf "%.1f MB", b / 1e6 }'; }
bytes() { stat -f %z "$1"; }
unpacked() { find "$1" -type f -exec stat -f %z {} + | awk '{ s += $1 } END { print s }'; }
# Lowest macOS the binary says it runs on (LC_BUILD_VERSION minos).
minos() { otool -l "$1" | awk '/LC_BUILD_VERSION/ { b = 1 } b && $1 == "minos" { print $2; exit }'; }
{
  echo "Assembly Pro Engine $VERSION macos-$ARCH ($GIT_SHA, packaged $(date -u +%Y-%m-%d))"
  echo "engine tarball:    $(mb "$(bytes "$OUT/$ENGINE_DIR.tar.gz")") compressed, $(mb "$(unpacked "$E")") unpacked (binary $(mb "$(bytes "$E/libexec/$PKG/$BIN_NAME")") stripped, $(mb "$(bytes "$CLI_BUILT")") before strip)"
  if [ "$HELPER" = 1 ]; then
    echo "3D helper tarball: $(mb "$(bytes "$OUT/$HELPER_DIR.tar.gz")") compressed, $(mb "$(unpacked "$H")") unpacked (binary $(mb "$(bytes "$H/libexec/$PKG/$HELPER_NAME")") stripped, $(mb "$(bytes "$HELPER_BUILT")") before strip)"
  fi
  echo "cargo build: CLI ${CLI_SECS}s, helper ${HELPER_SECS}s ('-' = --skip-build); packaging ${PACK_SECS}s"
  # Local paths left in the shipped binaries (strings that contain this machine's home folder).
  for b in "$E/libexec/$PKG/$BIN_NAME" ${H:+"$H/libexec/$PKG/$HELPER_NAME"}; do
    echo "$(basename "$b"): $(lipo -archs "$b"), macOS $(minos "$b") or later; home-folder paths: $(strings -a "$b" | grep -c "$HOME/" || true)"
  done
} | tee "$OUT/sizes-$ARCH.txt"
cat "$OUT"/sizes-*.txt > "$OUT/sizes.txt"
echo "==> done: $OUT"
ls -l "$OUT"
