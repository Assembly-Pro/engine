#!/bin/sh
# Check an Assembly Pro Engine install: the binary runs, its version, the GPU (or the CPU
# fallback), the optional 3D helper, fonts, and one test still rendered in a temporary folder.
#
#   ./install-check.sh [path/to/@BIN@]
#
# Without a path it checks, in order: the engine next to this script (installed copy in
# libexec/@PKG@), bin/@BIN@ in this folder (unpacked package), then `@BIN@` on PATH.
# Exit status: 0 = ready (warnings are optional parts), 1 = something required failed.
# Template: build-release.sh fills in @BIN@ / @PKG@.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
E="${1:-}"
if [ -z "$E" ]; then
  for c in "$HERE/@BIN@" "$HERE/bin/@BIN@" "$(command -v @BIN@ 2>/dev/null || true)"; do
    if [ -n "$c" ] && [ -x "$c" ]; then E=$c; break; fi
  done
fi
FAIL=0
ok() { printf 'ok    %s\n' "$*"; }
warn() { printf 'warn  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; FAIL=1; }
# Value of a top-level "key":value in compact JSON (strings unquoted). Enough for these replies.
field() { printf '%s' "$1" | sed -nE "s/.*\"$2\":(\"[^\"]*\"|[^,}]*).*/\1/p" | head -n 1 | tr -d '"'; }

echo "Assembly Pro Engine install check"
if [ -z "$E" ] || [ ! -x "$E" ]; then
  fail "engine not found (pass its path, or put @BIN@ on PATH)"
  exit 1
fi
ok "engine: $E"

if v=$("$E" --version 2>&1); then ok "runs: $v"; else fail "does not run: $v"; exit 1; fi
if "$E" --help >/dev/null 2>&1; then ok "--help works"; else fail "--help failed"; fi

eng=$(lipo -archs "$(dirname "$E")/../libexec/@PKG@/@BIN@" 2>/dev/null || lipo -archs "$E" 2>/dev/null)
eng=${eng:+; engine built for $eng}
if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
  case "$eng" in *x86_64*) ok "CPU: Apple silicon ($(sysctl -n hw.ncpu) cores$eng: runs under Rosetta 2; the arm64 package is faster)" ;;
    *) ok "CPU: Apple silicon ($(sysctl -n hw.ncpu) cores$eng)" ;; esac
else
  ok "CPU: Intel $(uname -m) ($(sysctl -n hw.ncpu) cores$eng)"
fi
gpu=$(system_profiler SPDisplaysDataType 2>/dev/null | awk -F': ' '/Chipset Model/ { n = $2 } /Metal( Support| Family)?:/ { m = $2 } END { if (n != "") print n (m != "" ? " (" m ")" : "") }')
if [ -n "$gpu" ]; then ok "GPU: $gpu; the engine uses it when an export can, else the CPU renderer"
else warn "GPU: no Metal GPU found; the engine renders on the CPU (same results, slower)"; fi

fonts=$("$E" --compact exec fonts.list system=false 2>/dev/null)
nb=$(printf '%s' "$fonts" | grep -o '"family"' | wc -l | tr -d ' ')
if printf '%s' "$fonts" | grep -q '"family":"Inter"'; then ok "fonts: $nb bundled families (Inter default)"
else fail "fonts: bundled fonts missing"; fi
ns=$("$E" --compact exec fonts.list system=true 2>/dev/null | grep -o '"bundled":false' | wc -l | tr -d ' ')
ok "fonts: $ns system families found"

st=$("$E" --compact exec scene3d.selfTest 2>/dev/null)
if [ "$(field "$st" ok)" = true ]; then
  g=$(field "$st" gpu); [ "$g" = true ] && g="GPU" || g="CPU fallback"
  ok "3D helper: $(field "$st" helper) ($g, vendor $(field "$st" vendor))"
else
  warn "3D helper: not installed or not working; 3D scene clips show a placeholder (optional package)"
  err=$(field "$st" error); [ -n "$err" ] && printf '      %s\n' "$err"
fi

cap="$(dirname "$E")/capture"   # installed copy: next to the engine; else via the launcher's bin/
[ -f "$cap/capture.mjs" ] || cap="$(dirname "$E")/../libexec/@PKG@/capture"
if [ ! -f "$cap/capture.mjs" ]; then
  warn "replay: HTML/SVG pages work as they are; capture tools not next to the engine ($cap), so WebGL, video and code projects cannot be replayed"
elif ! command -v node >/dev/null 2>&1; then
  warn "replay: HTML/SVG pages work as they are; install Node to replay WebGL, video and code projects too"
elif [ ! -d "$cap/node_modules/playwright" ]; then
  warn "replay: HTML/SVG pages work as they are; for WebGL, video and code projects run once: $(dirname "$cap")/install.sh --setup-replay"
else
  ok "replay: capture tools ready ($cap)"
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/assembly-check.XXXXXX")
cat > "$tmp/build.jsonl" <<'JSONL'
{"id":"file.newSequence","params":{"name":"Install check","width":1920,"height":1080,"fps":30}}
{"id":"podcast.graphic.new","params":{"name":"Install check","duration":2,"commands":[{"id":"layer.newSolid","params":{"name":"Bg","color":"#1b2430"}},{"id":"layer.newShape","params":{"name":"Plate","kind":"rounded","size":[1100,240],"position":[960,540],"fill":"#2f6fed"}},{"id":"layer.newText","params":{"name":"Title","text":"Assembly Pro Engine","position":[960,575],"size":96,"fill":"#ffffff","style":"Bold"}}]}}
{"id":"podcast.graphic.command","params":{"compact":true,"commands":[{"id":"prop.animate","params":{"layers":["Plate"],"path":"transform/scale","keys":[[0,[0,100]],[0.5,[100,100]]],"ease":"easy"}}]}}
JSONL
if (cd "$tmp" && "$E" --compact --save-as "$tmp/check.assembly" run "$tmp/build.jsonl" >/dev/null 2>&1 &&
  "$E" --compact --project "$tmp/check.assembly" render --seconds 1 --scale 0.25 --out "$tmp/check.png" >/dev/null 2>&1) &&
  [ -s "$tmp/check.png" ]; then
  ok "render: built a motion graphic and rendered one still"
else
  fail "render: could not build a test graphic or render a still (files kept in $tmp)"
fi
[ "$FAIL" = 0 ] && rm -rf "$tmp"

if [ "$FAIL" = 0 ]; then echo "Ready."; else echo "Not ready: see FAIL lines above."; fi
exit "$FAIL"
