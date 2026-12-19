#!/usr/bin/env bash
# Build the Assembly Pro Engine for Windows x64 (command line only, no desktop app) on a Mac:
# an unsigned per-user MSI, a portable zip, a PC test kit, sha256 sums, and static checks.
# Windows: beta, untested (nothing here runs the result on Windows).
#
#   packaging/windows/build-engine-from-mac.sh
#
# Cross-compiles assembly.exe and the optional 3D helper appa-scene-helper.exe for
# x86_64-pc-windows-msvc with cargo-xwin (downloads the MSVC CRT + Windows SDK on first use and
# accepts Microsoft's licence for that download), stages the install folder (engine_layout.py),
# builds the MSI with wixl (msitools) and checks the result.
#
# Needs (build tools only, nothing here ships): cargo-xwin (`cargo install --locked cargo-xwin`),
# `rustup target add x86_64-pc-windows-msvc`, Homebrew llvm + lld (clang-cl, lld-link, llvm-lib,
# llvm-rc, llvm-readobj), msitools (wixl, msiextract, msibuild, msiinfo), ffmpeg (test-kit clip;
# macOS `sips` makes the kit's HEIC photo):
#   brew install llvm lld msitools ffmpeg
#
# No home-folder paths in the exes: --remap-path-prefix rewrites panic locations, but
# env!("CARGO_MANIFEST_DIR") dev fallbacks (capture tools, footage helpers, 3D helper target dir),
# option_env!("CARGO_TARGET_DIR") and the 3D helper's embedded script names keep the real build
# paths. So, like packaging/macos-cli/build-public.sh, the build runs from git worktrees of the
# given commits in a neutral build root outside the home folder (<root>/filmcraft and
# <root>/effectcraft: the manifests reach the motion engine as ../../../effectcraft), with
# CARGO_HOME and the cargo-xwin cache linked in there and the target dir inside it. The root is
# removed at the end unless KEEP_ROOT=1. Packaging scripts and docs come from this checkout.
#
# Environment:
#   DIST               output folder (default: <appa-core>/dist/windows-engine)
#   BUILD_ROOT         neutral build root (default /private/tmp/assembly-engine-winbuild; must be
#                      outside the home folder and must not exist, unless SKIP_BUILD=1 reuses a kept one)
#   CORE_REV           appa-core commit to build (default HEAD of this checkout)
#   MOTION_REV         appa-motion commit (default HEAD of MOTION_REPO)
#   MOTION_REPO        appa-motion checkout (default ../effectcraft next to this checkout)
#   KEEP_ROOT=1        keep the build root (and its ~15 GB target dir) for a later SKIP_BUILD=1 run
#   IN_PLACE=1         dev builds: build this checkout as it is, CARGO_TARGET_DIR (default
#                      <appa-core>/target/xwin); the exes then hold this machine's paths
#   XWIN_CACHE_DIR     where cargo-xwin keeps the CRT + SDK (about 1.1 GB)
#   CARGO_WRAP         command put in front of every cargo call (e.g. a build-slot wrapper)
#   SKIP_BUILD=1       reuse the exes already built (IN_PLACE=1 or a kept BUILD_ROOT)
#   NO_HELPER=1        leave the 3D helper out
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
HERE="$ROOT/packaging/windows"
T=x86_64-pc-windows-msvc
DIST=${DIST:-"$ROOT/dist/windows-engine"}
WRAP=${CARGO_WRAP:-}
LLVM=$(brew --prefix llvm 2>/dev/null || true)
LLD=$(brew --prefix lld 2>/dev/null || true)
export PATH="$LLVM/bin:$LLD/bin:$PATH"
for t in cargo-xwin clang-cl lld-link llvm-lib llvm-rc llvm-readobj wixl msiextract msibuild msiinfo ffmpeg sips python3 zip; do
  command -v $t >/dev/null || { echo "error: $t not found (see the header of $0)" >&2; exit 2; }
done

if [ "${IN_PLACE:-}" = 1 ]; then
  SRC="$ROOT"
  export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$ROOT/target/xwin"}
else
  BUILD_ROOT=${BUILD_ROOT:-/private/tmp/assembly-engine-winbuild}
  case "$BUILD_ROOT/" in "$HOME"/*) echo "error: BUILD_ROOT must be outside the home folder" >&2; exit 2 ;; esac
  SRC="$BUILD_ROOT/filmcraft"  # rename-keep: worktree folder names the manifests expect
  export CARGO_TARGET_DIR="$BUILD_ROOT/target"
  if [ "${SKIP_BUILD:-}" = 1 ]; then
    [ -d "$SRC" ] || { echo "error: SKIP_BUILD=1 needs a kept $BUILD_ROOT (KEEP_ROOT=1 on the earlier run)" >&2; exit 1; }
  else
    [ ! -e "$BUILD_ROOT" ] || { echo "error: $BUILD_ROOT exists; remove it or set BUILD_ROOT" >&2; exit 1; }
    MOTION_REPO=${MOTION_REPO:-"$(cd "$ROOT/.." && pwd)/effectcraft"}  # rename-keep
    mkdir -p "$BUILD_ROOT"
    cleanup() {
      [ "${KEEP_ROOT:-}" != 1 ] || return 0  # later: git worktree remove both, then delete the root
      git -C "$ROOT" worktree remove --force "$BUILD_ROOT/filmcraft" 2>/dev/null || true  # rename-keep
      git -C "$MOTION_REPO" worktree remove --force "$BUILD_ROOT/effectcraft" 2>/dev/null || true  # rename-keep
      rm -rf "$BUILD_ROOT"
    }
    trap cleanup EXIT
    git -C "$ROOT" worktree add --detach "$SRC" "${CORE_REV:-HEAD}"
    git -C "$MOTION_REPO" worktree add --detach "$BUILD_ROOT/effectcraft" "${MOTION_REV:-HEAD}"  # rename-keep
    ln -s "${CARGO_HOME:-$HOME/.cargo}" "$BUILD_ROOT/cargo-home"
    ln -s "${XWIN_CACHE_DIR:-$HOME/Library/Caches/cargo-xwin}" "$BUILD_ROOT/xwin-cache"  # cargo-xwin's default
  fi
  export CARGO_HOME="$BUILD_ROOT/cargo-home"
  export XWIN_CACHE_DIR="$BUILD_ROOT/xwin-cache"
fi
mkdir -p "$CARGO_TARGET_DIR"
free_gb=$(df -g "$CARGO_TARGET_DIR" | awk 'NR == 2 { print $4 }')
[ "${SKIP_BUILD:-}" = 1 ] || [ "$free_gb" -ge 25 ] || { echo "error: only $free_gb GB free (a build needs ~15 GB; stop under 25)" >&2; exit 1; }

VERSION=$(python3 -c "import re,sys;s=open(sys.argv[1]).read().split('[workspace.package]',1)[1];print(re.search(r'^version\s*=\s*\"([^\"]+)\"',s,re.M).group(1))" "$SRC/Cargo.toml")
MSI_VERSION=${VERSION%%-*}
BASE="assembly-engine-$VERSION-windows-x64"
echo "Assembly Pro Engine $VERSION for Windows x64 (beta, untested), from $(git -C "$SRC" rev-parse --short HEAD), built in $SRC"

# Static C runtime: no Visual C++ redistributable needed. Path remapping: no build-machine home
# folder in the binaries. Both scoped to the Windows target (build scripts run on the Mac).
# The later prefixes win (rustc applies the last match), as in macos-cli/build-release.sh.
REMAP="--remap-path-prefix=$HOME=~"
[ "${IN_PLACE:-}" = 1 ] || REMAP="$REMAP --remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$CARGO_TARGET_DIR=/target --remap-path-prefix=$(dirname "$SRC")=/src"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static $REMAP"
# apps/assembly/build.rs embeds VERSIONINFO + the icon with llvm-rc when cross-compiling.
export ASSEMBLY_REQUIRE_WINRES=1 ASSEMBLY_LLVM_RC="$(command -v llvm-rc)"
# A public release: helper lookups never fall back to the build machine's folders (read at compile time).
export ASSEMBLY_PUBLIC_BUILD=1

BIN="$CARGO_TARGET_DIR/$T/release"
SCENE_BIN="$CARGO_TARGET_DIR/script-engine/$T/release"
if [ "${SKIP_BUILD:-}" != 1 ]; then
  (cd "$SRC" && $WRAP cargo xwin build --release --locked -p assembly --target $T)
  if [ "${NO_HELPER:-}" != 1 ]; then
    # The 3D helper is its own workspace (V8 / C++: rusty_v8's prebuilt msvc archive).
    (cd "$SRC/crates/script-engine" && $WRAP cargo xwin build --release --locked --bin appa-scene-helper \
      --target $T --target-dir "$CARGO_TARGET_DIR/script-engine")
  fi
fi

WORK="$CARGO_TARGET_DIR/windows-engine-package"
STAGE="$WORK/Assembly Pro Engine"
BINS="$WORK/bin"
rm -rf "$WORK" && mkdir -p "$BINS" "$DIST"
cp "$BIN/assembly.exe" "$BINS/"
EXES=(assembly.exe)
if [ "${NO_HELPER:-}" != 1 ]; then cp "$SCENE_BIN/appa-scene-helper.exe" "$BINS/"; EXES+=(appa-scene-helper.exe); fi
python3 -I "$HERE/engine_layout.py" stage --root "$SRC" --bin "$BINS" --out "$STAGE"
python3 -I "$HERE/engine_layout.py" wxs --stage "$STAGE" --version "$MSI_VERSION" \
  --icon "$SRC/assets/app-icon/assembly-pro.ico" --out "$WORK/engine.wxs"

MSI="$DIST/$BASE-unsigned.msi"
ZIP="$DIST/$BASE-portable-unsigned.zip"
KIT="$DIST/assembly-engine-$VERSION-windows-pc-test-kit.zip"
rm -f "$MSI" "$ZIP" "$KIT"
wixl -a x64 -o "$MSI" "$WORK/engine.wxs"
# wixl drops the "-" (remove on uninstall) of Environment Action="set" Permanent="no"; with the
# [~]; prefix Windows Installer then removes only our appended PATH part on uninstall.
msibuild "$MSI" -q "UPDATE \`Environment\` SET \`Name\` = '=-PATH' WHERE \`Name\` = '=PATH'"
(cd "$WORK" && zip -qrX "$ZIP" "Assembly Pro Engine")

# PC test kit (not part of the install): the checklist script, a 6 s H.264 + AAC test clip made
# here (never committed), its transcript, a replay page, an old (pre-rename) project, and two
# photos made here: a 12 MP test card as HEIC (the system encoder stores it as a grid of tiles, as
# phones do) and as lossless JPEG XL (written by an example of the platform crate).
K="$WORK/pc-test-kit"
mkdir -p "$K/footage" "$K/transcripts" "$K/photos"
ffmpeg -v error -y -f lavfi -i "testsrc2=s=4032x3024:d=1" -frames:v 1 "$WORK/photo.png"
sips -s format heic "$WORK/photo.png" --out "$K/photos/photo.heic" >/dev/null
ffmpeg -v error -y -f lavfi -i "testsrc2=s=1600x1200:d=1" -frames:v 1 "$WORK/photo-small.png"
(cd "$SRC" && $WRAP cargo run --quiet --locked -p assembly-platform --example write_jxl -- "$WORK/photo-small.png" "$K/photos/photo.jxl")
cp "$HERE/pc-test/run-pc-test.ps1" "$HERE/pc-test/page.html" "$HERE/PC-TEST-CHECKLIST.md" "$K/"
cp "$HERE/pc-test/clip.json" "$K/transcripts/clip.json"
cp "$SRC/crates/engine/tests/fixtures/keyboard-short-v19.assembly" "$K/Old.fcproj"  # rename-keep: the kit tests an old-name file
ffmpeg -v error -y -f lavfi -i "testsrc2=s=640x360:r=30:d=6" -f lavfi -i "sine=f=440:d=6" \
  -c:v libx264 -pix_fmt yuv420p -b:v 300k -c:a aac -b:a 64k -shortest "$K/footage/clip.mp4"
(cd "$WORK" && zip -qrX "$KIT" pc-test-kit)

# ---- static checks (nothing runs on Windows) ---------------------------------------------------
fail() { echo "check failed: $*" >&2; exit 1; }
# 1. The MSI installs exactly the staged files (install.ps1 too: -SetupReplay after an MSI install),
#    and its Start-menu shortcut runs install.ps1 -SetupReplay.
(cd "$WORK" && rm -rf extract && msiextract -C extract "$MSI" >/dev/null)
diff <(cd "$STAGE" && find . -type f | sort) <(cd "$WORK/extract/Assembly Pro Engine" && find . -type f | sort) \
  || fail "MSI contents differ from the staged folder"
for exe in "${EXES[@]}"; do cmp -s "$STAGE/$exe" "$WORK/extract/Assembly Pro Engine/$exe" || fail "$exe differs inside the MSI"; done
msiinfo export "$MSI" Environment | grep -q '=-PATH' || fail "MSI PATH entry is not removed on uninstall"
msiinfo export "$MSI" Shortcut | grep -q 'install.ps1" -SetupReplay' || fail "MSI has no set-up-replay Start-menu shortcut"
# 2. x86-64 PE files, console programs.
for exe in "${EXES[@]}"; do
  info=$(file -b "$STAGE/$exe")
  case "$info" in PE32+*"(console)"*x86-64*) ;; *) fail "$exe is not a PE32+ x86-64 console program: $info" ;; esac
  echo "$exe: $info"
done
# 3. Imports: only DLLs every Windows 10/11 has (C runtime linked in: no vcruntime / msvcp /
#    api-ms-win-crt), and Media Foundation delay-loaded so Windows "N" editions start.
for exe in "${EXES[@]}"; do
  dlls=$(llvm-readobj --coff-imports "$STAGE/$exe" | awk '/^Import \{/ { on = 1 } /^DelayImport \{/ { on = 0 } on && $1 == "Name:" { print tolower($2) }' | sort -u)
  delayed=$(llvm-readobj --coff-imports "$STAGE/$exe" | awk '/^DelayImport \{/ { on = 1 } /^Import \{/ { on = 0 } on && $1 == "Name:" { print tolower($2) }' | sort -u)
  echo "$exe imports: $(echo $dlls)"
  [ -z "$delayed" ] || echo "$exe delay-loads: $(echo $delayed)"
  bad=$(echo "$dlls" | grep -E '^(vcruntime|msvcp|concrt|vccorlib|ucrtbase|api-ms-win-crt-|webview2loader|d3dcompiler_4[0-6]|mf|evr|ffmpeg|av)' || true)
  [ -z "$bad" ] || fail "$exe needs DLLs a stock Windows (or an N edition) may lack: $bad"
done
llvm-readobj --coff-imports "$STAGE/assembly.exe" | awk '/^DelayImport \{/ { on = 1 } /^Import \{/ { on = 0 } on && $1 == "Name:" { print tolower($2) }' | grep -qx mfplat.dll \
  || fail "assembly.exe does not delay-load mfplat.dll"
# 4. Version info in the engine.
llvm-readobj --coff-resources "$STAGE/assembly.exe" | grep -q 'Type: VERSIONINFO' || fail "assembly.exe has no VERSIONINFO"
python3 -I -c "import sys;sys.exit(0 if 'Assembly Pro Engine'.encode('utf-16-le') in open(sys.argv[1],'rb').read() else 1)" "$STAGE/assembly.exe" \
  || fail "assembly.exe VERSIONINFO has no product name"
# 5. No home-folder paths of the build machine (each occurrence counted, also inside longer strings).
for exe in "${EXES[@]}"; do
  home_hits=$( (strings -a "$STAGE/$exe" | grep -o "$HOME/" || true) | wc -l | tr -d ' ')
  echo "$exe: $home_hits occurrences of this machine's home folder"
  [ "${IN_PLACE:-}" = 1 ] || [ "$home_hits" = 0 ] || fail "$exe holds home-folder paths"
done

echo
echo "staged: $(find "$STAGE" -type f | wc -l | tr -d ' ') files, $(du -sh "$STAGE" | cut -f1)"
(cd "$DIST" && shasum -a 256 "$(basename "$MSI")" "$(basename "$ZIP")" "$(basename "$KIT")" > SHA256SUMS.txt && cat SHA256SUMS.txt)
for f in "$STAGE"/*.exe "$MSI" "$ZIP" "$KIT"; do
  printf '%-58s %12s bytes\n' "$(basename "$f")" "$(stat -f %z "$f")"
done
echo "unsigned: Windows SmartScreen will warn on first run. Windows: beta, untested."
