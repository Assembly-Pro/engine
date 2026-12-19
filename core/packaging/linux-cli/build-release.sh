#!/usr/bin/env bash
# Build the Assembly Pro Engine command-line release for Linux (beta), one architecture per run
# (x86_64 or aarch64; run it twice with the same --out for both). Cross-compiles from a Mac (or
# builds on Linux) with cargo-zigbuild, so no Linux machine or admin rights are needed:
#
#   $OUT/assembly-engine-<version>-linux-<arch>.tar.gz             the engine CLI (works on its own)
#   $OUT/assembly-engine-3d-helper-<version>-linux-<arch>.tar.gz   the optional 3D scene helper (--helper)
#   $OUT/*.sha256, $OUT/sizes-<arch>.txt
#
# Same layout as the macOS tarballs (packaging/macos-cli/build-release.sh), so the quickstart steps
# are the same: unpack, ./install.sh (into ~/.local, no sudo), PATH, skill, `assembly doctor`.
#
#   bin/assembly                                launcher (packaging/macos-cli/launcher.sh, POSIX sh)
#   libexec/assembly-engine/assembly            the engine binary
#   libexec/assembly-engine/capture/            capture tools for `replay` (Node; install.sh --setup-replay)
#   share/doc/assembly-engine/                  licences, notices, font licences
#   share/assembly-engine/claude-code-plugin/   the Claude Code plugin (quickstart step 2)
#   install.sh, install-check.sh                Linux versions (this folder)
#
# Usage: packaging/linux-cli/build-release.sh [--src DIR] [--out DIR] [--arch x86_64|aarch64]
#                                             [--skip-build] [--helper] [--remap-paths]
#   --arch ARCH     x86_64 or aarch64 (default x86_64)
#   --helper        also build the 3D helper tarball (off by default: not yet built or tested on Linux)
#   --remap-paths   as in the macOS script (no home-folder paths from file!() / panics)
#
# Needs: llvm-strip (`brew install llvm`; optional, strips the binaries), cargo-zigbuild (`cargo install --locked cargo-zigbuild`), zig (`brew install zig`), and
# `rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu`.
# Env: CARGO_TARGET_DIR (default <src>/target), GLIBC (oldest glibc the binary needs; default 2.31 =
#      Ubuntu 20.04, Debian 11, RHEL 9 or newer), MIN_FREE_GB (default 30).
set -euo pipefail
BIN_NAME=assembly
PKG=assembly-engine
HELPER_NAME=appa-scene-helper
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(cd "$HERE/../.." && pwd)"
OUT=""
SKIP_BUILD=0
HELPER=0
REMAP=0
ARCH=x86_64
while [ $# -gt 0 ]; do
  case "$1" in
    --src) SRC="$(cd "$2" && pwd)"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --arch) ARCH="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --helper) HELPER=1; shift ;;
    --no-helper) HELPER=0; shift ;;
    --remap-paths) REMAP=1; shift ;;
    -h | --help) sed -n '2,30p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$ARCH" in x86_64 | amd64) ARCH=x86_64 ;; aarch64 | arm64) ARCH=aarch64 ;; *) echo "unsupported arch $ARCH (x86_64 or aarch64)" >&2; exit 1 ;; esac
TRIPLE="$ARCH-unknown-linux-gnu"
GLIBC="${GLIBC:-2.31}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SRC/target}"
# A public release: helper lookups never fall back to the build machine's folders (read at compile time).
export ASSEMBLY_PUBLIC_BUILD=1
OUT="${OUT:-$CARGO_TARGET_DIR/assembly-engine-dist}"
mkdir -p "$OUT" "$CARGO_TARGET_DIR"
OUT="$(cd "$OUT" && pwd)"
VERSION="$(awk '/^\[/ { p = ($0 == "[workspace.package]"); next } p && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }' "$SRC/Cargo.toml")"
[ -n "$VERSION" ] || { echo "error: no [workspace.package] version in $SRC/Cargo.toml" >&2; exit 1; }
GIT_SHA="$(git -C "$SRC" rev-parse --short HEAD 2>/dev/null || echo unknown)"
CLI_BUILT="$CARGO_TARGET_DIR/$TRIPLE/release/$BIN_NAME"
HELPER_BUILT="$CARGO_TARGET_DIR/script-engine/$TRIPLE/release/$HELPER_NAME"
ENGINE_DIR="$PKG-$VERSION-linux-$ARCH"
HELPER_DIR="$PKG-3d-helper-$VERSION-linux-$ARCH"
STAGE="$OUT/stage"
echo "==> Assembly Pro Engine $VERSION (linux-$ARCH, glibc $GLIBC+) from $SRC"

free_gb() { df -Pk "$CARGO_TARGET_DIR" 2>/dev/null | awk 'NR == 2 { print int($4 / 1048576) }'; }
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
    CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$CARGO_HOME_DIR=/cargo --remap-path-prefix=$CARGO_TARGET_DIR=/target --remap-path-prefix=$(dirname "$SRC")=/src"
  fi
  check_disk
  t0=$SECONDS
  (cd "$SRC" && cargo zigbuild --release --locked --target "$TRIPLE.$GLIBC" -p assembly)
  CLI_SECS=$((SECONDS - t0))
  if [ "$HELPER" = 1 ]; then
    check_disk
    t0=$SECONDS
    (cd "$SRC/crates/script-engine" && cargo zigbuild --release --locked --target "$TRIPLE.$GLIBC" --bin "$HELPER_NAME" --target-dir "$CARGO_TARGET_DIR/script-engine")
    HELPER_SECS=$((SECONDS - t0))
  fi
fi
[ -f "$CLI_BUILT" ] || { echo "error: $CLI_BUILT not built" >&2; exit 1; }
[ "$HELPER" = 0 ] || [ -f "$HELPER_BUILT" ] || { echo "error: $HELPER_BUILT not built" >&2; exit 1; }

# ---- stage -------------------------------------------------------------------------------------
# Strip symbols (the binaries are ELF, so the Mac's own strip cannot): llvm-strip (Homebrew llvm on a
# Mac), else strip on a Linux build host. Without either the binaries ship unstripped (larger, same code).
STRIP="$(command -v llvm-strip || ls "$(brew --prefix llvm 2>/dev/null)/bin/llvm-strip" 2>/dev/null || { [ "$(uname -s)" = Linux ] && command -v strip; } || true)"
strip_elf() { if [ -n "$STRIP" ]; then "$STRIP" --strip-all "$1"; else echo "note: no llvm-strip/strip; $1 left unstripped" >&2; fi; }
fill() { sed -e "s/@BIN@/$BIN_NAME/g" -e "s/@PKG@/$PKG/g" -e "s/@VERSION@/$VERSION/g" -e "s/@ARCH@/$ARCH/g" "$1" > "$2"; chmod 755 "$2"; }
common_files() {
  local d="$1"
  mkdir -p "$d/bin" "$d/libexec/$PKG" "$d/share/doc/$PKG"
  fill "$SRC/packaging/macos-cli/launcher.sh" "$d/bin/$BIN_NAME"
  fill "$HERE/install.sh" "$d/install.sh"
  fill "$HERE/install-check.sh" "$d/install-check.sh"
}
rm -rf "${STAGE:?}/$ENGINE_DIR" "${STAGE:?}/$HELPER_DIR"
mkdir -p "$STAGE"
E="$STAGE/$ENGINE_DIR"
common_files "$E"
cp "$CLI_BUILT" "$E/libexec/$PKG/$BIN_NAME"
chmod 755 "$E/libexec/$PKG/$BIN_NAME"
strip_elf "$E/libexec/$PKG/$BIN_NAME"
# Licences + notices of both engines (the binary holds motion code too): see packaging/license_docs.py.
python3 -I "$SRC/packaging/license_docs.py" "$SRC" "$E/share/doc/$PKG"
cp "$HERE/README.md" "$E/share/doc/$PKG/README-LINUX.md"
mkdir -p "$E/libexec/$PKG/capture"
cp "$SRC"/tools/capture/*.mjs "$SRC"/tools/capture/*.js "$SRC"/tools/capture/package.json "$SRC"/tools/capture/package-lock.json "$E/libexec/$PKG/capture/"
PLUGIN="$E/share/$PKG/claude-code-plugin"
mkdir -p "$PLUGIN/.claude-plugin"
cp "$SRC"/packaging/claude-code-plugin/.claude-plugin/plugin.json "$SRC"/packaging/claude-code-plugin/.claude-plugin/marketplace.json "$SRC"/packaging/claude-code-plugin/.claude-plugin/icon.png "$PLUGIN/.claude-plugin/"
cp "$SRC"/packaging/claude-code-plugin/README.md "$PLUGIN/"
cp -R "$SRC/packaging/claude-code-plugin/skills" "$PLUGIN/skills"
mkdir -p "$E/share/doc/$PKG/fonts"
cp "$SRC"/assets/fonts/*.txt "$SRC"/assets/fonts/emoji/*.txt "$SRC"/assets/fonts/library/*.txt "$E/share/doc/$PKG/fonts/"

if [ "$HELPER" = 1 ]; then
  H="$STAGE/$HELPER_DIR"
  common_files "$H"
  rm "$H/bin/$BIN_NAME"
  cp "$HELPER_BUILT" "$H/libexec/$PKG/$HELPER_NAME"
  strip_elf "$H/libexec/$PKG/$HELPER_NAME"
  for lib in three appa opentype; do mkdir -p "$H/libexec/$PKG/vendor" && cp -R "$SRC/crates/script-engine/vendor/$lib" "$H/libexec/$PKG/vendor/$lib"; done
  mkdir -p "$H/libexec/$PKG/vendor/assets"
  cp "$SRC/crates/script-engine/vendor/assets/Avocado.glb" "$SRC/crates/script-engine/vendor/assets/Avocado.glb.attribution" "$H/libexec/$PKG/vendor/assets/"
  mkdir -p "$H/share/doc/$PKG/3d-helper"
  cp "$SRC/crates/script-engine/vendor/deno/LICENSE.md" "$H/share/doc/$PKG/3d-helper/LICENSE-deno.md"
  cp "$SRC/crates/script-engine/vendor/deno/ATTRIBUTION" "$H/share/doc/$PKG/3d-helper/ATTRIBUTION-deno"
fi

# ---- archives ----------------------------------------------------------------------------------
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi; }
tarball() {
  local dir="$1" tgz="$OUT/$1.tar.gz"
  rm -f "$tgz"
  # macOS tar: no ._ AppleDouble files or extended attributes; GNU tar ignores COPYFILE_DISABLE.
  if tar --version 2>/dev/null | grep -q bsdtar; then
    (cd "$STAGE" && COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs --uid 0 --gid 0 --uname root --gname root -czf "$tgz" "$dir")
  else
    (cd "$STAGE" && tar --owner=0 --group=0 -czf "$tgz" "$dir")
  fi
  (cd "$OUT" && sha256 "$dir.tar.gz" > "$dir.tar.gz.sha256")
}
t0=$SECONDS
tarball "$ENGINE_DIR"
[ "$HELPER" = 1 ] && tarball "$HELPER_DIR"
PACK_SECS=$((SECONDS - t0))

# ---- sizes + static checks ---------------------------------------------------------------------
mb() { awk -v b="$1" 'BEGIN { printf "%.1f MB", b / 1e6 }'; }
bytes() { wc -c < "$1" | tr -d ' '; }
{
  echo "Assembly Pro Engine $VERSION linux-$ARCH ($GIT_SHA, packaged $(date -u +%Y-%m-%d))"
  echo "engine tarball: $(mb "$(bytes "$OUT/$ENGINE_DIR.tar.gz")") compressed (binary $(mb "$(bytes "$E/libexec/$PKG/$BIN_NAME")"))"
  [ "$HELPER" = 1 ] && echo "3D helper tarball: $(mb "$(bytes "$OUT/$HELPER_DIR.tar.gz")") compressed"
  echo "cargo build: CLI ${CLI_SECS}s, helper ${HELPER_SECS}s ('-' = skipped); packaging ${PACK_SECS}s"
  for b in "$E/libexec/$PKG/$BIN_NAME" ${H:+"$H/libexec/$PKG/$HELPER_NAME"}; do
    echo "$(basename "$b"): $(file -b "$b" | cut -d, -f1-2); home-folder paths: $(strings -a "$b" | grep -c "$HOME/" || true)"
  done
} | tee "$OUT/sizes-$ARCH.txt"
echo "==> done: $OUT"
ls -l "$OUT"
