#!/bin/sh
# Install (or uninstall) Assembly Pro Engine @VERSION@ from this unpacked folder.
#
#   ./install.sh                     install into ~/.local (no sudo)
#   ./install.sh --prefix /usr/local install into /usr/local (run it with sudo yourself if that
#                                    folder is not writable; this script never calls sudo)
#   ./install.sh --uninstall [--prefix DIR]
#   ./install.sh --setup-replay [--prefix DIR]
#                                    optional, once, after installing: sets up `@BIN@ replay`
#                                    (checks for Node.js 20+, never installs it; installs the capture
#                                    tools from their lockfile and their headless browser; then asks
#                                    `@BIN@ doctor` whether capture is ready). The installed copy
#                                    <prefix>/libexec/@PKG@/install.sh --setup-replay does the same.
#
# Installs <prefix>/bin/@BIN@ (launcher) and <prefix>/libexec/@PKG@/ (engine, and the 3D helper
# when this folder is the 3D helper package; the capture tools for `replay`, set up later with
# --setup-replay), plus <prefix>/share/doc/@PKG@/. Run the 3D helper
# package's install.sh with the same --prefix to add the helper to an installed engine.
# Template: build-release.sh fills in @BIN@ / @PKG@ / @VERSION@ / @ARCH@.
set -eu
PREFIX="$HOME/.local"
PREFIX_SET=0
UNINSTALL=0
SETUP_REPLAY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; PREFIX_SET=1; shift 2 ;;
    --uninstall) UNINSTALL=1; shift ;;
    --setup-replay) SETUP_REPLAY=1; shift ;;
    -h | --help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
HERE=$(cd "$(dirname "$0")" && pwd)

# `@BIN@ replay` records HTML/SVG pages itself; WebGL, video and code projects go to the capture tools
# (capture/ next to the engine) with Node.js + Playwright.
# Optional: everything else works without Node. Same steps as install.ps1 -SetupReplay on Windows.
setup_replay() {
  # The installed copy of this script sits next to the engine (also in a Homebrew install).
  if [ "$PREFIX_SET" = 0 ] && [ -x "$HERE/@BIN@" ] && [ -d "$HERE/capture" ]; then LIB="$HERE"; else LIB="$PREFIX/libexec/@PKG@"; fi
  C="$LIB/capture"
  AGAIN="$LIB/install.sh --setup-replay"
  if [ ! -x "$LIB/@BIN@" ]; then
    echo "Assembly Pro Engine is not installed in $LIB. Install it first (./install.sh), or pass the same --prefix you installed with." >&2
    return 1
  fi
  if [ ! -f "$C/package-lock.json" ]; then
    echo "$C has no package-lock.json: the install looks incomplete. Install again, then run --setup-replay." >&2
    return 1
  fi
  if ! command -v node >/dev/null 2>&1; then
    echo "Replay setup: Node.js not found."
    echo "  Install Node.js LTS (version 20 or newer) from https://nodejs.org (or: brew install node),"
    echo "  open a NEW terminal, then run this again: $AGAIN"
    echo "Everything works without Node.js, \`@BIN@ replay\` of HTML/SVG pages too; Node is for WebGL, video and code projects."
    return 1
  fi
  NODE_VERSION=$(node --version 2>/dev/null)
  MAJOR=$(echo "$NODE_VERSION" | sed -n 's/^v\([0-9][0-9]*\)\..*/\1/p')
  if [ "${MAJOR:-0}" -lt 20 ]; then
    echo "Replay setup: Node.js $NODE_VERSION is too old; replay needs version 20 or newer. Install the current LTS from https://nodejs.org, open a NEW terminal, run this again: $AGAIN"
    return 1
  fi
  if ! command -v npm >/dev/null 2>&1; then
    echo "Replay setup: Node.js $NODE_VERSION found, but npm is missing. Reinstall Node.js from https://nodejs.org (npm comes with it)."
    return 1
  fi
  echo "Replay setup: Node.js $NODE_VERSION ($(command -v node))"
  echo "  1/3 capture tools: npm ci (exact versions from the lockfile) ..."
  if ! (cd "$C" && npm ci --omit=dev --no-audit --no-fund --loglevel=error); then
    echo "Replay setup: npm ci failed (see above) in $C. Check the internet connection and run this again: $AGAIN"
    return 1
  fi
  echo "  2/3 headless Chromium for capture: playwright install chromium (a few hundred MB the first time) ..."
  if ! (cd "$C" && node node_modules/playwright/cli.js install chromium); then
    echo "Replay setup: the browser download failed (see above). Run this again: $AGAIN"
    return 1
  fi
  echo "  3/3 check: @BIN@ doctor"
  # doctor: plain text on stderr (shown), JSON on stdout (read).
  if "$LIB/@BIN@" doctor | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.exit(JSON.parse(s).capture.ready===true?0:1)}catch(e){process.exit(1)}})'; then
    echo "Replay setup: done. @BIN@ doctor says: capture ready."
    return 0
  fi
  echo "Replay setup: @BIN@ doctor does not say \"capture ready\" yet; see its fix line above."
  return 1
}

if [ "$SETUP_REPLAY" = 1 ]; then
  setup_replay
  exit $?
fi

if [ "$UNINSTALL" = 1 ]; then
  # The one-line web installer may also have added the Claude Code skill and a PATH line; undo exactly those.
  PLUGIN="$PREFIX/share/@PKG@/claude-code-plugin"
  PLUGIN_REAL=$(cd "$PLUGIN" 2>/dev/null && pwd -P || echo "$PLUGIN")
  if command -v claude >/dev/null 2>&1; then
    M=$(claude plugin marketplace list --json </dev/null 2>/dev/null | grep -A3 '"name": "assembly-pro-engine-local"' || true)
    if printf '%s\n' "$M" | grep -qF -e "\"path\": \"$PLUGIN\"" -e "\"path\": \"$PLUGIN_REAL\""; then
      claude plugin uninstall assembly-pro-engine@assembly-pro-engine-local </dev/null >/dev/null 2>&1 || true
      claude plugin marketplace remove assembly-pro-engine-local </dev/null >/dev/null 2>&1 || true
      echo "Removed the Claude Code skill (assembly-pro-engine)."
    fi
  fi
  LINE="export PATH=\"$PREFIX/bin:\$PATH\""
  for RC in "$HOME/.zprofile" "$HOME/.bash_profile" "$HOME/.bashrc" "$HOME/.profile"; do
    [ -f "$RC" ] && grep -qxF "$LINE" "$RC" || continue
    # Drop the installer's "# Assembly Pro Engine" + PATH line pair and the blank line before it.
    LINE="$LINE" awk '{ a[NR] = $0 } END {
      for (i = 2; i <= NR; i++) if (a[i] == ENVIRON["LINE"] && a[i-1] == "# Assembly Pro Engine") { s[i] = 1; s[i-1] = 1; if (i > 2 && a[i-2] == "") s[i-2] = 1 }
      for (i = 1; i <= NR; i++) if (!s[i]) print a[i] }' "$RC" > "$RC.assembly-uninstall"
    if cmp -s "$RC" "$RC.assembly-uninstall"; then rm -f "$RC.assembly-uninstall"
    else cat "$RC.assembly-uninstall" > "$RC" && rm -f "$RC.assembly-uninstall" && echo "Removed the PATH line from $RC."; fi
  done
  rm -f "$PREFIX/bin/@BIN@"
  rm -rf "$PREFIX/libexec/@PKG@" "$PREFIX/share/doc/@PKG@" "$PREFIX/share/@PKG@"
  echo "Removed Assembly Pro Engine from $PREFIX."
  exit 0
fi

# This package is for one Mac architecture (@ARCH@). hw.optional.arm64 is 1 on Apple silicon, also
# when this shell runs under Rosetta 2 (where uname -m says x86_64).
if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then MAC=arm64; else MAC=x86_64; fi
if [ "@ARCH@" = arm64 ] && [ "$MAC" = x86_64 ]; then
  echo "This is the Apple silicon package; this Mac has an Intel processor. Download the" >&2
  echo "assembly-engine-@VERSION@-macos-x86_64 package instead." >&2
  exit 1
fi
if [ "@ARCH@" = x86_64 ] && [ "$MAC" = arm64 ]; then
  echo "Note: this is the Intel package. It runs on this Apple silicon Mac through Rosetta 2, but the"
  echo "assembly-engine-@VERSION@-macos-arm64 package is the right one here (faster, no Rosetta needed)."
fi

mkdir -p "$PREFIX/bin" "$PREFIX/libexec/@PKG@" "$PREFIX/share/doc/@PKG@" 2>/dev/null || {
  echo "Cannot write to $PREFIX. Choose another --prefix, or run: sudo $0 --prefix $PREFIX" >&2
  exit 1
}
# ditto merges folders, so the 3D helper package can be installed on top of the engine.
ditto "$HERE/libexec/@PKG@" "$PREFIX/libexec/@PKG@"
ditto "$HERE/share/doc/@PKG@" "$PREFIX/share/doc/@PKG@"
[ ! -d "$HERE/share/@PKG@" ] || ditto "$HERE/share/@PKG@" "$PREFIX/share/@PKG@"
cp "$HERE/install-check.sh" "$PREFIX/libexec/@PKG@/install-check.sh"
[ "$HERE" = "$PREFIX/libexec/@PKG@" ] || cp "$HERE/install.sh" "$PREFIX/libexec/@PKG@/install.sh"
if [ -f "$HERE/bin/@BIN@" ]; then
  rm -f "$PREFIX/bin/@BIN@"
  cp "$HERE/bin/@BIN@" "$PREFIX/bin/@BIN@"
fi
# Not notarized yet: a browser-downloaded package carries the quarantine mark onto every copied file, and
# macOS would then kill the command on first run. Clear it on what this script installed.
xattr -dr com.apple.quarantine "$PREFIX/libexec/@PKG@" "$PREFIX/share/doc/@PKG@" 2>/dev/null || true
[ ! -d "$PREFIX/share/@PKG@" ] || xattr -dr com.apple.quarantine "$PREFIX/share/@PKG@" 2>/dev/null || true
[ ! -f "$PREFIX/bin/@BIN@" ] || xattr -d com.apple.quarantine "$PREFIX/bin/@BIN@" 2>/dev/null || true
echo "Installed Assembly Pro Engine @VERSION@ into $PREFIX."
case ":$PATH:" in
  *":$PREFIX/bin:"*) ;;
  *) echo "Add $PREFIX/bin to your PATH, for example: echo 'export PATH=\"$PREFIX/bin:\$PATH\"' >> ~/.zprofile" ;;
esac
echo "Check the install: $PREFIX/libexec/@PKG@/install-check.sh"
if [ -d "$PREFIX/share/@PKG@/claude-code-plugin" ]; then
  echo "Give Claude Code the skill:"
  echo "  claude plugin marketplace add $PREFIX/share/@PKG@/claude-code-plugin"
  echo "  claude plugin install assembly-pro-engine@assembly-pro-engine-local"
fi
if [ -f "$PREFIX/libexec/@PKG@/capture/package.json" ]; then
  echo "Optional, for \`@BIN@ replay\` of WebGL, video and code projects (HTML/SVG pages need nothing; needs Node.js 20+): run this once:"
  echo "  $PREFIX/libexec/@PKG@/install.sh --setup-replay"
fi
