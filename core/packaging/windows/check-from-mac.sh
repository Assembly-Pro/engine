#!/bin/sh
# Type-check + clippy the app, CLI and code-clip helper for x86_64-pc-windows-msvc from a Mac.
# Needs only `rustup target add x86_64-pc-windows-msvc`. A few dependencies compile C (lcms2-sys);
# `cargo check` never links, so stand-in cc/ar scripts write empty objects instead of needing the
# MSVC headers. ponytail: catches Rust compile errors and Windows-only lints, not C or link errors
# (the Windows CI job builds for real).
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd)
shims=$(mktemp -d)
trap 'rm -rf "$shims"' EXIT
cat > "$shims/cc" <<'SH'
#!/bin/sh
while [ $# -gt 0 ]; do case "$1" in -o) shift; : > "$1";; -Fo*) : > "${1#-Fo}";; esac; shift; done
SH
cat > "$shims/ar" <<'SH'
#!/bin/sh
for a in "$@"; do case "$a" in -out:*|-OUT:*|/OUT:*|/out:*) : > "${a#*:}";; -*) ;; *.lib|*.a) : > "$a";; esac; done
SH
chmod +x "$shims/cc" "$shims/ar"
export CC_x86_64_pc_windows_msvc="$shims/cc" CXX_x86_64_pc_windows_msvc="$shims/cc" AR_x86_64_pc_windows_msvc="$shims/ar"
t=x86_64-pc-windows-msvc
cd "$here"
cargo clippy --target $t --workspace --all-targets -- -D warnings
cd crates/script-engine
CARGO_TARGET_DIR="${SCENE_TARGET_DIR:-$here/target/script-engine}" cargo clippy --target $t --all-targets -- -D warnings
echo "windows check: ok"
