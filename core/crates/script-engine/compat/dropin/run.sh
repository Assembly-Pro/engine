#!/bin/sh
# Drop-in corpus scoreboard: build the compat runner and the engine CLI (the page column loads each page
# as a page: `assembly replay` captures and replays it), score every scene, print the pass table.
# Usage: compat/dropin/run.sh [out_dir] [scene ...]   (results.md, PNGs and logs land in out_dir)
set -e
cd "$(dirname "$0")/../.."
cargo build --release --bin compat --quiet
(cd ../.. && cargo build --release -p assembly --quiet)
out=${1:-compat/dropin/out}
[ $# -gt 0 ] && shift
"${CARGO_TARGET_DIR:-target}/release/compat" dropin "$out" "$@"
