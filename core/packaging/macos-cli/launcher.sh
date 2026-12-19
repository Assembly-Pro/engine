#!/bin/sh
# Assembly Pro Engine launcher (installed as bin/@BIN@). The engine and its optional 3D helper live
# together in ../libexec/@PKG@/: the engine finds the helper next to its own executable, so the
# real binary stays there and this launcher execs it, following symlinks to find that folder.
# Template: build-release.sh fills in @BIN@ / @PKG@.
p=$0
while [ -h "$p" ]; do
  l=$(readlink "$p")
  case $l in /*) p=$l ;; *) p=$(dirname "$p")/$l ;; esac
done
exec "$(dirname "$p")/../libexec/@PKG@/@BIN@" "$@"
