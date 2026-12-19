#!/usr/bin/env bash
# Build the public macOS release with no home-folder paths in the binaries.
#
# --remap-path-prefix rewrites file!() / panic locations, but env!("CARGO_MANIFEST_DIR") strings
# (dev fallbacks such as the capture tools or the 3D helper folder) keep the real build path. So
# this script checks out the engine and the sibling motion engine at the given commits into a
# neutral build root outside the home folder, points CARGO_HOME there through a symlink (registry
# crates are compiled from it), and runs build-release.sh --remap-paths with a target dir of its
# own under that root, once per architecture (Apple silicon and Intel by default; both build on an
# Apple silicon Mac). CI does not need this (its paths are not a person's home folder).
#
# Usage: packaging/macos-cli/build-public.sh --out DIR [--root DIR] [--core REV] [--motion REV]
#                                            [--motion-repo DIR] [--arch ARCH] [--no-helper] [--keep]
#   --out DIR          where the tarballs go (required)
#   --root DIR         build root (default /private/tmp/assembly-engine-build); removed at the end
#                      unless --keep (the target dir in it is large: ~10 GB)
#   --core REV         appa-core commit (default HEAD of this repo)
#   --motion REV       appa-motion commit (default HEAD of ../effectcraft next to this repo)
#   --motion-repo DIR  appa-motion checkout to take the commit from (default ../effectcraft)
#   --arch ARCH        arm64 or x86_64 only (default: both, arm64 first)
#   --linux            the Linux (beta) tarballs instead (packaging/linux-cli/build-release.sh,
#                      cross-compiled with cargo-zigbuild); --arch x86_64 or aarch64 (default: both)
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CORE_REPO="$(cd "$HERE/../.." && pwd)"
MOTION_REPO="$(cd "$CORE_REPO/.." && pwd)/effectcraft"
ROOT=/private/tmp/assembly-engine-build
OUT="" CORE_REV=HEAD MOTION_REV=HEAD KEEP=0 EXTRA=() ARCHS="" BUILD="$HERE/build-release.sh"
while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="$2"; shift 2 ;;
    --root) ROOT="$2"; shift 2 ;;
    --core) CORE_REV="$2"; shift 2 ;;
    --motion) MOTION_REV="$2"; shift 2 ;;
    --motion-repo) MOTION_REPO="$(cd "$2" && pwd)"; shift 2 ;;
    --arch) ARCHS="$2"; shift 2 ;;
    --no-helper) EXTRA+=(--no-helper); shift ;;
    --keep) KEEP=1; shift ;;
    --linux) BUILD="$HERE/../linux-cli/build-release.sh"; shift ;;
    -h | --help) sed -n '2,23p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$OUT" ] || { echo "error: --out DIR is required" >&2; exit 2; }
if [ -z "$ARCHS" ]; then case "$BUILD" in */linux-cli/*) ARCHS="x86_64 aarch64" ;; *) ARCHS="arm64 x86_64" ;; esac; fi
case "$ROOT/" in "$HOME"/*) echo "error: --root must be outside the home folder" >&2; exit 2 ;; esac
[ ! -e "$ROOT" ] || { echo "error: $ROOT exists; remove it or pass another --root" >&2; exit 1; }

# Folder names must stay filmcraft / effectcraft: the engine's manifests reach (rename-keep) the motion engine
# as ../../../effectcraft (the public export renames both).
mkdir -p "$ROOT"
cleanup() {
  git -C "$CORE_REPO" worktree remove --force "$ROOT/filmcraft" 2>/dev/null || true
  git -C "$MOTION_REPO" worktree remove --force "$ROOT/effectcraft" 2>/dev/null || true
  [ "$KEEP" = 1 ] || rm -rf "$ROOT"
}
trap cleanup EXIT
git -C "$CORE_REPO" worktree add --detach "$ROOT/filmcraft" "$CORE_REV"
git -C "$MOTION_REPO" worktree add --detach "$ROOT/effectcraft" "$MOTION_REV"
ln -s "${CARGO_HOME:-$HOME/.cargo}" "$ROOT/cargo-home"

# The packaging scripts come from this checkout (they are not compiled in). One target dir: the two
# architectures build into <target>/<triple>/ and share the build scripts.
for arch in $ARCHS; do
  CARGO_HOME="$ROOT/cargo-home" CARGO_TARGET_DIR="$ROOT/target" \
    "$BUILD" --src "$ROOT/filmcraft" --out "$OUT" --arch "$arch" --remap-paths ${EXTRA[@]+"${EXTRA[@]}"}
done
