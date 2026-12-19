# Assembly Pro Engine: macOS command-line package

Release tarballs of the Assembly Pro Engine command-line tool for macOS, an optional 3D helper
tarball, an install script, an install check and a Homebrew formula draft. Nothing here publishes
anything. The command name `assembly` is a placeholder: it is `BIN_NAME` at the top of
`build-release.sh` and the formula's `bin` line.

## Files

| File | What it does |
|---|---|
| `build-release.sh` | Builds the CLI and the 3D helper for one architecture (`--arch arm64` or `x86_64`, default this shell's; both build on an Apple silicon Mac), strips and ad-hoc signs them, writes the two tarballs, their `.sha256` files, the filled-in formula (every architecture in `--out`) and `sizes.txt`. `--skip-build` packages what is already built; `--src DIR` picks the source tree (default: this repo). |
| `launcher.sh` | Becomes `bin/assembly`: execs `libexec/assembly-engine/assembly`, following symlinks. |
| `install.sh` | Installs into `~/.local` (default) or `--prefix DIR`. Never calls sudo. `--uninstall` removes the install. |
| `install-check.sh` | Checks the install: binary runs, version, `--help`, CPU and GPU, bundled and system fonts, the 3D helper (via the engine's `scene3d.selfTest`), and one test still rendered in a temp folder. Exit 1 if a required part fails. |
| `build-public.sh` | The public build: checks out the engine and the motion engine at given commits into a build root outside the home folder (default `/private/tmp/assembly-engine-build`), then runs `build-release.sh --remap-paths` there for arm64 and x86_64 (`--arch` for one) with its own target dir, and removes the root. Result: no home-folder paths in the binaries (`sizes.txt` counts them). |
| `sign-notarize.sh` | Signs every built folder, both architectures, with a Developer ID (hardened runtime; the helper gets its JIT entitlement, the Intel helper one more: `../macos/scene-helper-entitlements-x86_64.plist`), notarizes them, and rebuilds the tarballs, `.sha256` files and formula. `--identity -` runs the same steps ad-hoc, without an account. |
| `smoke-test.sh` | Release test of the package for this shell's architecture (`arch -x86_64 /bin/bash smoke-test.sh <dist>` tests the Intel one under Rosetta 2): unpack into a scratch folder, run with `PATH=/usr/bin:/bin` and no cargo variables (data folder in the scratch folder), install-check, install engine + helper into a scratch prefix, check that the helper is found in that prefix, `doctor`, build a small motion graphic, render one still, open an old `.fcproj` project and render a still (file unchanged), `replay` an HTML graphic (with Node), uninstall and check the prefix is empty. |
| `homebrew/assembly-engine.rb` | Homebrew formula template. The build writes a filled-in copy next to the tarballs (download URLs: this version's GitHub release, or `ASSEMBLY_RELEASE_BASE_URL`); that copy goes to the tap `Assembly-Pro/homebrew-tap` as `Formula/assembly-engine.rb`. |

`launcher.sh`, `install.sh` and `install-check.sh` are templates (`@BIN@`, `@PKG@`, `@VERSION@`);
run the copies inside a built package, not these.

## Build and test

```sh
packaging/macos-cli/build-public.sh --out /tmp/assembly-dist       # public build, arm64 + x86_64 (0 home-folder paths)
packaging/macos-cli/build-release.sh --out /tmp/assembly-dist      # quick local build + package (this shell's arch)
packaging/macos-cli/smoke-test.sh /tmp/assembly-dist                 # unpack, install, check, stills
arch -x86_64 /bin/bash packaging/macos-cli/smoke-test.sh /tmp/assembly-dist   # the Intel package, under Rosetta 2
```

`build-public.sh` takes `--core REV`, `--motion REV` and `--motion-repo DIR` (default: HEAD of this
repo and of `../effectcraft`). Why a build root outside the home folder: `--remap-path-prefix`
rewrites file names in panic messages, but `env!("CARGO_MANIFEST_DIR")` strings (development
fallbacks, for example where the capture tools or the 3D helper's scripts live in a source tree)
keep the real build path. A CI runner's paths are not a person's home folder, so CI can call
`build-release.sh --remap-paths` directly.

The build refuses to run cargo with under 30 GB free (`MIN_FREE_GB`).

## Package layout

One pair of tarballs per architecture (`macos-arm64` = Apple silicon, `macos-x86_64` = Intel). Both
tarballs of a pair unpack to the same layout, so the helper installs on top of the engine:

```
assembly-engine-<version>-macos-arm64/
  bin/assembly                              launcher
  libexec/assembly-engine/assembly          engine binary
  share/doc/assembly-engine/                LICENSE (AGPL-3.0), LICENSE-PLUGIN-EXCEPTION, LICENSE-*-upstream, NOTICE, core/ + motion/ (each engine's NOTICE, ATTRIBUTION.md, upstream licences), fonts/ (font licences)
  share/assembly-engine/claude-code-plugin/ the Claude Code plugin (quickstart step 2)
  install.sh  install-check.sh
assembly-engine-3d-helper-<version>-macos-arm64/
  libexec/assembly-engine/appa-scene-helper
  libexec/assembly-engine/vendor/{three,appa,opentype}
  share/doc/assembly-engine/3d-helper/      deno licence and attribution
  install.sh  install-check.sh
```

Why `libexec` plus a launcher: the engine looks for `appa-scene-helper` next to its own executable
(`crates/scene/src/helper.rs`, `helper_exe`; `APPA_SCENE_HELPER` overrides), and the helper looks
for `vendor/` next to itself (`vendor_dir`; `APPA_SCENE_VENDOR` overrides). On macOS the engine
sees the path it was started from, not a symlink's target (checked: a symlinked binary looks for
the helper next to the symlink). So the real binary stays in `libexec/assembly-engine/` with the
helper, and `bin/assembly` is a two-line script that execs it. Homebrew does the same with
`write_exec_script`.

Runtime files: none outside the binary. Fonts (Inter, the font library, Noto Color Emoji), the
motion and editing guides and the caption presets are compiled in (`include_bytes!` /
`include_str!`); system fonts are scanned from `/System/Library/Fonts`, `/Library/Fonts` and
`~/Library/Fonts`. Their licences ship in `share/doc/assembly-engine/fonts/`.

## Install and uninstall

```sh
tar -xzf assembly-engine-0.3.0-macos-arm64.tar.gz
cd assembly-engine-0.3.0-macos-arm64
./install.sh                         # ~/.local/bin/assembly, ~/.local/libexec/assembly-engine/
./install.sh --prefix /usr/local     # or: sudo ./install.sh --prefix /usr/local
# optional 3D helper, same prefix:
tar -xzf assembly-engine-3d-helper-0.3.0-macos-arm64.tar.gz
assembly-engine-3d-helper-0.3.0-macos-arm64/install.sh
# check:
~/.local/libexec/assembly-engine/install-check.sh
# optional, once, for `assembly replay` of WebGL, video and code projects (HTML/SVG pages need nothing;
# needs Node.js 20+; never installs Node): npm ci from the
# lockfile, the headless browser, then `assembly doctor` must say capture ready. Same steps as
# install.ps1 -SetupReplay on Windows.
~/.local/libexec/assembly-engine/install.sh --setup-replay
```

Uninstall (same prefix as the install):

```sh
./install.sh --uninstall                     # or --uninstall --prefix /usr/local
# by hand:
rm -f  ~/.local/bin/assembly
rm -rf ~/.local/libexec/assembly-engine ~/.local/share/doc/assembly-engine ~/.local/share/assembly-engine
```

Homebrew (once a tap exists): `brew uninstall assembly-engine`.

## Measured (2026-11-26, both architectures, public build, Apple M5 Pro, appa-core `c02d7a5b`, version 0.2.1)

`build-public.sh` (fresh target dir shared by both architectures, path remapping, build root outside the
home folder; 6 jobs on a busy machine):

| | Compressed (.tar.gz) | Unpacked | Binary stripped | Home-folder paths | Min macOS |
|---|---|---|---|---|---|
| Engine, Apple silicon (arm64) | 49.3 MB | 110.4 MB | 109.8 MB | 0 | 11.0 |
| Engine, Intel (x86_64) | 54.1 MB | 123.1 MB | 122.5 MB | 0 | 11.0 |
| 3D helper, Apple silicon | 38.7 MB | 97.4 MB | 91.9 MB | 0 | 11.0 |
| 3D helper, Intel | 41.1 MB | 101.2 MB | 95.7 MB | 0 | 11.0 |
| Engine, universal (lipo of both; not shipped) | 103.3 MB | | 232.3 MB | | |
| 3D helper, universal (not shipped) | 78.6 MB | | 187.6 MB | | |

Why two downloads and not one universal binary: a universal tarball is about twice the size for every
user (engine 103.3 MB instead of 49.3 MB on Apple silicon), the Homebrew formula picks the right
download by itself (`on_arm` / `on_intel`), and `install.sh` stops with a clear message when an Intel
Mac gets the Apple silicon package. There is no curl-pipe install script; a future one picks
`macos-arm64` when `sysctl -n hw.optional.arm64` is 1 (also true in a Rosetta shell, where
`uname -m` says x86_64).

Build: CLI 13 min 24 s (arm64) and 13 min 37 s (x86_64), helper 1 min 42 s and 1 min 22 s,
30 min 39 s wall for both. No engine code changes were needed for x86_64: the CLI is pure Rust plus
macOS system frameworks (all present on Intel Macs from macOS 11); the helper's V8 comes as a prebuilt
x86_64 archive (`rusty_v8`) and its one C library (lcms2) cross-compiles with Xcode's clang. The
capture tools' Node packages are installed on the user's machine (`install.sh --setup-replay` runs `npm ci`, which picks that Mac's
esbuild), so nothing in them is architecture-specific in the tarball.

Under Rosetta 2 on the M5 Pro, the Intel package passes `smoke-test.sh` unsigned and ad-hoc signed
with the hardened runtime; its stills are byte-identical to the Apple silicon build's. A 2 s export
renders 68 fps (CPU renderer, motion graphic; native 138 fps) and 139 fps (GPU renderer + hardware
H.264, plain video clip; native 174 fps). `doctor` there reports the same GPU (Apple M5 Pro, Metal),
because Rosetta uses the Apple GPU.

## Measured (2026-11-25, renamed tree, public build, Apple M5 Pro, appa-core `4fed6621`, version 0.2.1)

`build-public.sh` (fresh target dir, path remapping, build root outside the home folder):

| | Compressed (.tar.gz) | Unpacked | Binary stripped | Binary before strip | Home-folder paths in binary |
|---|---|---|---|---|---|
| Engine (+ capture tools for `replay`) | 49.3 MB | 110.4 MB | 109.8 MB | 118.2 MB | 0 (v2 build without remapping: 1,431) |
| 3D helper | 38.7 MB | 97.4 MB | 91.9 MB | 110.1 MB | 0 |

Installed on disk (`du`): engine 162 MB, of which 57 MB are the Node packages `install.sh` adds
for `replay` (only when npm is on PATH; the headless browser itself is not counted); engine + 3D
helper 256 MB. Build from an empty target dir: CLI 6 min 42 s, helper 45 s, packaging 5 s (7 min
35 s wall). Three strings still name the neutral build root (`/private/tmp/assembly-engine-build/...`,
the `CARGO_MANIFEST_DIR` fallbacks); panic locations read `/src/...`.

`smoke-test.sh` passes on this build, and again after `sign-notarize.sh --identity -` (hardened
runtime, ad-hoc: the 3D helper still runs V8 with its JIT entitlement).

## Measured (2026-11-25, engine v2, Apple M5 Pro, appa-core `3011bad1`, version 0.2.1, engine only)

| | Compressed (.tar.gz) | Unpacked | Binary stripped | Binary before strip |
|---|---|---|---|---|
| Engine (+ capture tools for `replay`) | 48.7 MB | 109.0 MB | 108.5 MB | 116.7 MB |

CLI build 10 min 16 s with a shared, partly warm target directory on a busy machine. `smoke-test.sh`
passes: unpack, install-check, install into a scratch prefix, motion graphic + one still, `replay` of a small
HTML graphic from the installed capture tools (Node + Playwright from the user's machine), uninstall.
The 3D helper was not rebuilt (editable 3D is V2).

## Measured (2026-11-21, Apple M5 Pro, appa-core `ac9e69a1`, version 0.2.1)

| | Compressed (.tar.gz) | Unpacked | Binary stripped | Binary before strip |
|---|---|---|---|---|
| Engine | 47.2 MB | 105.8 MB | 105.4 MB | 113.4 MB |
| 3D helper | 38.7 MB | 97.4 MB | 91.9 MB | 110.2 MB |
| Both | 85.9 MB | 203.2 MB | | |

Build time (release profile: thin LTO, 1 codegen unit, 10 jobs):

- CLI: 5 min 27 s after a change that rebuilt the engine crate and relinked (dependencies cached);
  lane 2's build of the same kind took 6 min 10 s. A from-scratch build was not measured (no room
  for a second target directory on this disk).
- 3D helper: 1 min 03 s from a clean target (prebuilt V8 archive downloaded by `rusty_v8`); 18 s
  incremental.
- Packaging (strip, sign, tar, hashes): 5 s.

## Linked libraries (`otool -L`)

Both binaries link only macOS system libraries: `/usr/lib/libSystem.B.dylib`, `libobjc.A.dylib`,
`libiconv.2.dylib` and system frameworks (engine: ImageIO, VideoToolbox, CoreMedia, CoreVideo,
CoreAudio, Security, CoreFoundation, Foundation, QuartzCore, CoreGraphics, Metal, IOSurface;
helper: QuartzCore, CoreGraphics, Metal, Foundation, CoreFoundation). No Homebrew or other
third-party dylibs. Minimum macOS: 11.0 (`LC_BUILD_VERSION minos`), both architectures. Each binary
is one architecture (`lipo -archs`: arm64 or x86_64).

## Known issues before a public release

- **Local paths in the binaries.** Fixed for releases built with `build-public.sh` (0 home-folder
  paths). A plain `build-release.sh` build still holds about 1,400 (panic locations and
  `env!("CARGO_MANIFEST_DIR")`). The 3 remaining `CARGO_MANIFEST_DIR` strings are development
  fallbacks the release engine still tries (capture tools, 3D helper scripts); limiting them to
  debug builds is an engine change, not done here.
- **Names.** After the rename, `--version` says `assembly 0.3.0 (<build>) Assembly Pro Engine`;
  `help.systemReport` still labels the app "Assembly podcast pro" (engine text, not this package).
- **GPU report.** `assembly doctor` names the GPU video exports use; stills and PNG / TIFF / GIF
  exports render on the CPU. `install-check.sh` reports the Mac's Metal GPU and the 3D helper's
  WebGPU result.
- **Intel Macs: built, tested under Rosetta only.** Never run on a real Intel Mac (other GPUs: Intel
  and AMD graphics, no Apple media engine). Checklist below.
- **Intel helper entitlement.** V8 for x86_64 maps code pages read-write-execute without `MAP_JIT`,
  so under the hardened runtime the Intel helper needs `allow-unsigned-executable-memory` besides
  `allow-jit` (without it: "Check failed: 12 == errno", SIGTRAP). Notarization accepts this
  entitlement, but that was not run against Apple.

## Test on a real Intel Mac (not done yet)

On an Intel Mac with macOS 11 or later (ideally one with Intel graphics and one with AMD graphics),
from the `macos-x86_64` tarballs:

1. `packaging/macos-cli/smoke-test.sh <dist>` passes (unpack, install, `--version`, `doctor`, motion
   graphic + still, old `.fcproj` opens unchanged, replay with Node, uninstall).
2. `assembly doctor`: names the Intel or AMD GPU (not "no GPU"); `install-check.sh` says "CPU: Intel"
   and the 3D helper self-test is ok.
3. Stills match the Apple silicon build's (`shasum` of `work/smoke.png`, `old.png`, `replay.png`).
4. A short export of a plain video clip (import an MP4, `file.newSequenceFromClip`, `export out.mp4`)
   says `"renderer":"gpu"` and the file plays; then one HEVC export (a preset from `export --list-presets hevc`), which needs a Mac
   with HEVC hardware encode (2017 or later) or falls back.
5. A 4K H.264 / HEVC source decodes (hardware decode differs from Apple silicon).
6. After signing: the signed + notarized Intel tarball runs the 3D helper (the x86_64 entitlement).
7. `brew install` from the tap picks the `macos-x86_64` download.

## Signing and notarization (needs the project's Apple Developer account)

Once steps 1 and 2 below are done (one time), signing and notarizing is one command after the build:

```sh
packaging/macos-cli/sign-notarize.sh /tmp/assembly-dist \
  --identity "Developer ID Application: <Name> (<TEAMID>)" --profile assembly-notary
```

It does steps 3 to 4 for both folders and rewrites the tarballs, `.sha256` files and formula.
Steps 3 to 6 below are what it runs, for reference.

The build stops at an unsigned package: binaries carry an ad-hoc signature only (needed to run on
Apple silicon). To ship signed and notarized:

1. **Certificate.** In the Apple Developer account, create a "Developer ID Application"
   certificate, install it in the login keychain, note the identity
   (`security find-identity -v -p codesigning`, e.g. `Developer ID Application: <Name> (TEAMID)`).
2. **Notary credentials.** Create an app-specific password at appleid.apple.com, then store it once:
   `xcrun notarytool store-credentials assembly-notary --apple-id <id> --team-id <TEAMID> --password <app-specific>`.
3. **Sign with the hardened runtime and a secure timestamp** (after `strip`, before packing):
   ```sh
   codesign --force --options runtime --timestamp --sign "Developer ID Application: <Name> (<TEAMID>)" \
     libexec/assembly-engine/assembly
   codesign --force --options runtime --timestamp --sign "Developer ID Application: <Name> (<TEAMID>)" \
     --entitlements ../macos/scene-helper-entitlements.plist libexec/assembly-engine/appa-scene-helper
   codesign --verify --strict --verbose=2 <each binary>
   ```
   The engine needs no entitlements (`../macos/entitlements.plist` is empty). The helper needs
   `com.apple.security.cs.allow-jit` (V8), already in `../macos/scene-helper-entitlements.plist`.
4. **Notarize.** `notarytool` does not take `.tar.gz`; submit a zip of the signed folders:
   ```sh
   ditto -c -k --keepParent assembly-engine-<v>-macos-arm64 engine.zip
   xcrun notarytool submit engine.zip --keychain-profile assembly-notary --wait
   xcrun notarytool log <submission-id> --keychain-profile assembly-notary   # if it fails
   ```
   Repeat for the helper folder. Then make the `.tar.gz` files from the same signed folders (the
   ticket is tied to the binaries' code hashes, not to the archive).
5. **Staple.** Bare Mach-O binaries and tarballs cannot hold a stapled ticket; Gatekeeper looks the
   ticket up online the first time. Stapling only works on `.app`, `.pkg` and `.dmg`. If offline
   first runs matter, ship a signed, notarized and stapled `.pkg` as well
   (`productbuild --sign "Developer ID Installer: ..."`, then `xcrun stapler staple`).
6. **Check:** `spctl -a -vv -t install <binary>` should say `accepted, source=Notarized Developer ID`.
   Today it says `rejected`.

Gatekeeper with the unsigned build:

- **curl or `brew install`:** curl does not set the `com.apple.quarantine` attribute, and Homebrew
  formulae (unlike casks) are not quarantined, so the ad-hoc signed binary runs without a prompt.
  This is how the smoke test runs.
- **Downloaded in a browser:** the tarball is quarantined and the quarantine carries over to the
  unpacked files. The first run is blocked ("cannot be opened because the developer cannot be
  verified"). Users clear it with `xattr -dr com.apple.quarantine <folder>`, or allow it in
  System Settings > Privacy & Security. A notarized build removes this step.
- Homebrew core builds formulae from source and does not take prebuilt binaries; this formula is for a tap of our own.
