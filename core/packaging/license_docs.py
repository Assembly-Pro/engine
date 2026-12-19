#!/usr/bin/env python3
"""Copy the licences and notices every binary package ships (macOS, Linux, Windows).

  license_docs.py <core source> <dest folder>

The binaries hold code from both engines (core/ and motion/), so the packages carry the same set as
the public repository's root, laid out the same way, so the root NOTICE's paths are right:

  <dest>/LICENSE, LICENSE-PLUGIN-EXCEPTION, LICENSE-APACHE-upstream
  <dest>/LICENSE-MIT-upstream    both engines' MIT texts (core's, then motion's), like the repo root's
  <dest>/NOTICE                  the repository's root NOTICE (both engines)
  <dest>/core/                   NOTICE, ATTRIBUTION.md, LICENSE-MIT-upstream, LICENSE-APACHE-upstream
  <dest>/motion/                 the same for the motion engine

Where the motion engine and the root NOTICE are found (first that exists):
  motion:  $ASSEMBLY_MOTION_SRC, <core>/../effectcraft (build roots, private checkout), <core>/../motion (public repo)
  NOTICE:  $ASSEMBLY_NOTICE, <core>/../NOTICE (public repo),
           <core>/../../release/public/NOTICE (private checkout: apps/editor/vendor/<core>)
A package without them would be missing required notices, so a missing one is an error.
Standard library only.
"""
import os
import shutil
import sys
from pathlib import Path

TOP = ('LICENSE', 'LICENSE-PLUGIN-EXCEPTION', 'LICENSE-APACHE-upstream')
MIT_SEPARATOR = '\n---\n\n'  # the same join as the public repo's root file (export-public.sh)
PER_ENGINE = ('NOTICE', 'ATTRIBUTION.md', 'LICENSE-MIT-upstream', 'LICENSE-APACHE-upstream')


def first(env, candidates, what):
    paths = ([Path(os.environ[env])] if os.environ.get(env) else []) + candidates
    for p in paths:
        if p.exists():
            return p
    sys.exit(f'license_docs: {what} not found (set {env}); looked in: ' + ', '.join(map(str, paths)))


def copy(src, dest):
    src, dest = Path(src).resolve(), Path(dest)
    motion = first('ASSEMBLY_MOTION_SRC', [src.parent / 'effectcraft', src.parent / 'motion'],  # rename-keep: build-root folder
                   'the motion engine source')
    notice = first('ASSEMBLY_NOTICE', [src.parent / 'NOTICE', src.parent.parent / 'release/public/NOTICE'],
                   'the root NOTICE')
    dest.mkdir(parents=True, exist_ok=True)
    for f in TOP:
        shutil.copy2(src / f, dest / f)
    mit = [(root / 'LICENSE-MIT-upstream').read_text(encoding='utf-8') for root in (src, motion)]
    (dest / 'LICENSE-MIT-upstream').write_text(MIT_SEPARATOR.join(mit), encoding='utf-8')
    shutil.copy2(notice, dest / 'NOTICE')
    for name, root in (('core', src), ('motion', motion)):
        (dest / name).mkdir(exist_ok=True)
        for f in PER_ENGINE:
            shutil.copy2(root / f, dest / name / f)


if __name__ == '__main__':
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    copy(sys.argv[1], sys.argv[2])
