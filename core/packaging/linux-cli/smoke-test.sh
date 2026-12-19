#!/usr/bin/env bash
# rename-keep-file: names the old `.fcproj` extension and tag on purpose (old-project test).
# Test the release tarballs the way a user gets them: unpack into an empty scratch folder, run
# with a minimal environment (PATH=/usr/bin:/bin, no cargo variables), check --version / --help,
# run install-check.sh from the unpacked engine, install engine + 3D helper into a scratch prefix,
# check again from there (the helper must be found in the prefix, not in a source tree), then
# run `doctor`, build a tiny motion graphic and render one still, open an old `.fcproj` project
# (a real file from an earlier build) and render a still from it without changing the file, then
# (with Node) replay a small HTML graphic as native layers and render one still of it, then
# uninstall and check nothing is left in the prefix. Stills only; no video export. The engine's
# data folder points into the scratch folder (ASSEMBLY_DATA_DIR), so a real one is never touched.
#
# Linux copy of packaging/macos-cli/smoke-test.sh (run it ON Linux). The package tested is the one for
# this machine's architecture (`uname -m`). Adds one throwaway 1-second MP4 export of the test graphic
# (checked with ffprobe when it is installed, then deleted).
#
# Usage: packaging/linux-cli/smoke-test.sh <dist dir from build-release.sh> [scratch dir]
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OLD_FIXTURE="$HERE/../../crates/engine/tests/fixtures/keyboard-short-v19.assembly" # "format":"filmcraft.project"
BIN_NAME=assembly
PKG=assembly-engine
DIST="$(cd "${1:?usage: $0 <dist dir> [scratch dir]}" && pwd)"
SCRATCH="${2:-$(mktemp -d "${TMPDIR:-/tmp}/assembly-smoke.XXXXXX")}"
mkdir -p "$SCRATCH"
SCRATCH="$(cd "$SCRATCH" && pwd)"
ARCH="$(uname -m)"; case "$ARCH" in arm64) ARCH=aarch64 ;; amd64) ARCH=x86_64 ;; esac
ENGINE_TGZ="$(ls "$DIST"/$PKG-[0-9]*-linux-"$ARCH".tar.gz | head -n 1)"
HELPER_TGZ="$(ls "$DIST"/$PKG-3d-helper-*-linux-"$ARCH".tar.gz 2>/dev/null | head -n 1 || true)"
echo "==> testing the linux-$ARCH package ($(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-unknown distro}"), glibc $(getconf GNU_LIBC_VERSION 2>/dev/null | cut -d" " -f2))"
run() { env -i HOME="$HOME" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="$SCRATCH/tmp" ASSEMBLY_DATA_DIR="$SCRATCH/data" "$@"; }
mkdir -p "$SCRATCH/unpacked" "$SCRATCH/tmp" "$SCRATCH/work"

echo "==> unpack into $SCRATCH/unpacked"
tar -xzf "$ENGINE_TGZ" -C "$SCRATCH/unpacked"
E_DIR="$SCRATCH/unpacked/$(basename "$ENGINE_TGZ" .tar.gz)"
file -b "$E_DIR/libexec/$PKG/$BIN_NAME" | grep -q "$( [ "$ARCH" = aarch64 ] && echo aarch64 || echo x86-64)" || { echo "FAIL: engine binary is not $ARCH" >&2; exit 1; }
run "$E_DIR/bin/$BIN_NAME" --version
run "$E_DIR/bin/$BIN_NAME" --help | head -n 3
echo "==> install-check (unpacked engine, no helper)"
run "$E_DIR/install-check.sh"

PREFIX="$SCRATCH/prefix"
echo "==> install into $PREFIX"
run "$E_DIR/install.sh" --prefix "$PREFIX"
if [ -n "$HELPER_TGZ" ]; then
  tar -xzf "$HELPER_TGZ" -C "$SCRATCH/unpacked"
  file -b "$SCRATCH/unpacked/$(basename "$HELPER_TGZ" .tar.gz)/libexec/$PKG/appa-scene-helper" | grep -q "$( [ "$ARCH" = aarch64 ] && echo aarch64 || echo x86-64)" ||
    { echo "FAIL: 3D helper binary is not $ARCH" >&2; exit 1; }
  run "$SCRATCH/unpacked/$(basename "$HELPER_TGZ" .tar.gz)/install.sh" --prefix "$PREFIX"
fi
# The quickstart's step 2 points Claude Code at the plugin folder the install leaves behind.
for f in .claude-plugin/marketplace.json .claude-plugin/plugin.json skills/assembly-engine/SKILL.md; do
  [ -f "$PREFIX/share/$PKG/claude-code-plugin/$f" ] || { echo "FAIL: installed Claude Code plugin has no $f" >&2; exit 1; }
done
# A symlink to the launcher (how Homebrew-style bin folders link it) must still find libexec.
ln -sf "$PREFIX/bin/$BIN_NAME" "$SCRATCH/work/$BIN_NAME-link"
run "$SCRATCH/work/$BIN_NAME-link" --version
echo "==> install-check (installed)"
out="$(run "$PREFIX/libexec/$PKG/install-check.sh")"
echo "$out"
if [ -n "$HELPER_TGZ" ]; then
  echo "$out" | grep -q "3D helper: $PREFIX/libexec/$PKG/appa-scene-helper" || { echo "FAIL: helper not found in the prefix" >&2; exit 1; }
  echo "$out" | grep -q "vendor $PREFIX/libexec/$PKG/vendor" || { echo "FAIL: helper vendor folder not the installed one" >&2; exit 1; }
  [ -f "$PREFIX/libexec/$PKG/vendor/assets/Avocado.glb" ] || { echo "FAIL: the turntable example's model is not installed" >&2; exit 1; }
fi

echo "==> doctor"
run "$PREFIX/bin/$BIN_NAME" --compact doctor > "$SCRATCH/work/doctor.json"
grep -q '"engine":"assembly ' "$SCRATCH/work/doctor.json" || { cat "$SCRATCH/work/doctor.json" >&2; echo "FAIL: doctor" >&2; exit 1; }
head -c 400 "$SCRATCH/work/doctor.json"; echo

echo "==> tiny motion graphic + one still"
cd "$SCRATCH/work"
cat > build.jsonl <<'JSONL'
{"id":"file.newSequence","params":{"name":"Smoke","width":1920,"height":1080,"fps":30}}
{"id":"podcast.graphic.new","params":{"name":"Smoke","duration":2,"commands":[{"id":"layer.newSolid","params":{"name":"Bg","color":"#1b2430"}},{"id":"layer.newShape","params":{"name":"Plate","kind":"rounded","size":[1100,240],"position":[960,540],"fill":"#2f6fed"}},{"id":"layer.newText","params":{"name":"Title","text":"Assembly Pro Engine","position":[960,575],"size":96,"fill":"#ffffff","style":"Bold"}}]}}
{"id":"podcast.graphic.command","params":{"compact":true,"commands":[{"id":"prop.animate","params":{"layers":["Plate"],"path":"transform/scale","keys":[[0,[0,100]],[0.5,[100,100]]],"ease":"easy"}}]}}
JSONL
run "$PREFIX/bin/$BIN_NAME" --compact --save-as "$SCRATCH/work/smoke.assembly" run build.jsonl
run "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/smoke.assembly" render --seconds 1 --scale 0.5 --out "$SCRATCH/work/smoke.png"
[ -s "$SCRATCH/work/smoke.png" ] || { echo "FAIL: no still" >&2; exit 1; }
echo "==> throwaway 1-second MP4 export (deleted after the check)"
run "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/smoke.assembly" export "$SCRATCH/work/smoke.mp4" --start 0 --end 1 > "$SCRATCH/work/export.json"
[ -s "$SCRATCH/work/smoke.mp4" ] || { cat "$SCRATCH/work/export.json" >&2; echo "FAIL: no export" >&2; exit 1; }
if command -v ffprobe >/dev/null 2>&1; then
  ffprobe -v error -select_streams v:0 -count_frames -show_entries stream=codec_name,width,height,nb_read_frames -of csv=p=0 "$SCRATCH/work/smoke.mp4"
fi
rm -f "$SCRATCH/work/smoke.mp4"
echo "==> old .fcproj project opens (unchanged) and renders a still"
cp "$OLD_FIXTURE" "$SCRATCH/work/Old.fcproj"
before="$(sha256sum "$SCRATCH/work/Old.fcproj" | cut -d' ' -f1)"
run "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/Old.fcproj" inspect project > "$SCRATCH/work/old-inspect.json"
head -c 200 "$SCRATCH/work/old-inspect.json"; echo
run "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/Old.fcproj" render --seconds 1 --scale 0.25 --out "$SCRATCH/work/old.png" > /dev/null
[ -s "$SCRATCH/work/old.png" ] || { echo "FAIL: no still from the old project" >&2; exit 1; }
[ "$(sha256sum "$SCRATCH/work/Old.fcproj" | cut -d' ' -f1)" = "$before" ] || { echo "FAIL: opening changed the old file" >&2; exit 1; }
# A page replays with nothing installed: the engine's own page renderer, no Node and no browser (the PATH has
# neither, and the capture tools are out of reach).
echo "==> replay a small HTML/CSS graphic with nothing installed"
cat > "$SCRATCH/work/card0.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;width:1920px;height:1080px;background:#101820;overflow:hidden}
#t{position:absolute;left:160px;top:460px;font:bold 120px sans-serif;color:#fff;animation:in 1s ease-out both}
@keyframes in{from{opacity:0;transform:translateY(60px)}to{opacity:1;transform:none}}
</style></head><body><div id="t">Edit video</div></body></html>
HTML
run env -i HOME="$HOME" PATH=/usr/bin:/bin APPA_CAPTURE_TOOLS="$SCRATCH/no-capture-tools" APPA_NODE=/nonexistent \
  "$PREFIX/bin/$BIN_NAME" --compact --save-as "$SCRATCH/work/nonode.assembly" replay "$SCRATCH/work/card0.html" --seconds 1.5 --fps 10 > "$SCRATCH/work/replay0.json"
grep -q '"clips":\[[0-9]' "$SCRATCH/work/replay0.json" || { cat "$SCRATCH/work/replay0.json" >&2; echo "FAIL: replay with nothing installed" >&2; exit 1; }
# Code-first graphic -> native layers (`replay`), with the capture tools from the install (not the
# source tree: APPA_CAPTURE_TOOLS points at the installed copy). Needs Node; skipped without it.
NODE_BIN="$(command -v node || true)"
if [ -n "$NODE_BIN" ] && [ -f "$PREFIX/libexec/$PKG/capture/capture.mjs" ]; then
  echo "==> replay a small HTML/CSS graphic as native layers"
  # the one-step set-up from the installed copy of install.sh (npm ci, browser, doctor says ready)
  "$PREFIX/libexec/$PKG/install.sh" --setup-replay --prefix "$PREFIX" > "$SCRATCH/work/setup-replay.log" 2>&1 ||
    { cat "$SCRATCH/work/setup-replay.log" >&2; echo "FAIL: install.sh --setup-replay" >&2; exit 1; }
  cat > "$SCRATCH/work/card.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;width:1920px;height:1080px;background:#101820;overflow:hidden}
#t{position:absolute;left:160px;top:460px;font:bold 120px sans-serif;color:#fff;animation:in 1s ease-out both}
@keyframes in{from{opacity:0;transform:translateY(60px)}to{opacity:1;transform:none}}
</style></head><body><div id="t">Edit video</div></body></html>
HTML
  run env PATH="$(dirname "$NODE_BIN"):/usr/bin:/bin" APPA_CAPTURE_TOOLS="$PREFIX/libexec/$PKG/capture" \
    "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/smoke.assembly" --save replay "$SCRATCH/work/card.html" --seconds 1.5 --fps 10 > "$SCRATCH/work/replay.json"
  grep -q '"clips":\[[0-9]' "$SCRATCH/work/replay.json" || { cat "$SCRATCH/work/replay.json" >&2; echo "FAIL: replay" >&2; exit 1; }
  run "$PREFIX/bin/$BIN_NAME" --compact --project "$SCRATCH/work/smoke.assembly" render --seconds 1.2 --scale 0.5 --out "$SCRATCH/work/replay.png"
  [ -s "$SCRATCH/work/replay.png" ] || { echo "FAIL: no replay still" >&2; exit 1; }
else
  echo "==> replay skipped (no Node on PATH)"
fi

echo "==> uninstall"
run "$E_DIR/install.sh" --uninstall --prefix "$PREFIX"
left="$(find "$PREFIX" -type f | head -n 5)"
[ -z "$left" ] || { echo "$left" >&2; echo "FAIL: uninstall left files" >&2; exit 1; }
echo "==> smoke test passed; still: $SCRATCH/work/smoke.png"
