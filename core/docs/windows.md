# Windows

**Engine command line for Windows: beta, untested.** `assembly.exe` (plus the optional 3D helper) is
cross-compiled from a Mac and packaged as an unsigned per-user MSI and a portable zip
(`packaging/windows/build-engine-from-mac.sh`; install, uninstall and optional parts in
`packaging/windows/README-WINDOWS.md`; first-PC test in `packaging/windows/PC-TEST-CHECKLIST.md`). Only
static checks have been done (console x86-64 PE, no DLL missing from a stock Windows, Media
Foundation delay-loaded, version info, MSI contents). Nothing has run on Windows yet. Exports are
software-only by default; `APPA_WINDOWS_HW_DECODE=1` / `APPA_WINDOWS_HW_ENCODE=1` switch on the
unverified Media Foundation paths. The rest of this page was written for the desktop editor, a separate
product that is not in this repository.

Status (2026-11-15): the app and the code-clip helper are meant to build and run on Windows
(x64, MSVC). **Nothing here has been compiled or run on Windows yet**: the Mac has no Windows
Rust target or linker installed, and there is no Windows machine. Everything below is written
from reading the code; the first real build on a Windows PC (or the CI job) is the check.

## What is in place

| Piece | Windows behaviour | Where |
|---|---|---|
| Per-user data | `%APPDATA%\Assembly Pro Engine` (projects state, autosave, prefs; a folder from before the rename is still used until this one exists); `ASSEMBLY_DATA_DIR` overrides | `engine::autosave::default_data_dir` |
| Assembly Pro folder (helpers, models; Chat skills not yet, see "Not done" 2) | `%APPDATA%\Assembly Pro` | `engine::autosave::assembly_pro_dir` |
| Home folder | `HOME`, else `USERPROFILE` (`~/` in export paths, cutout skill folder, 3D folder checks) | `engine::media_browser::std_home_dir` |
| Default export folder | `%USERPROFILE%\Videos` when it exists, else the home folder | `engine::export_tools::default_export_dir` |
| Fonts | `%WINDIR%\Fonts` and `%LOCALAPPDATA%\Microsoft\Windows\Fonts` | `text::fonts::DirectorySource::system` |
| Media file reads | positioned reads with `seek_read` | `media::reader`, `isobmff`, `matroska` |
| Hardware decode | none: the pure-Rust decoders (VideoToolbox is macOS only) | `crates/platform` |
| Export encoders | software (pure Rust) only; Windows hardware encoders are skipped for V1 | `crates/export` |
| Code-clip helper frame transport | the shared frame file is written/read with seek + write on the same handle (Rust opens files with read/write/delete sharing on Windows) | `script-engine/src/bin/appa-scene-helper.rs`, `scene/src/helper.rs` |
| Code-clip helper enabled | `assembly_scene::SUPPORTED` is true on Windows; a missing or failing helper is the normal placeholder path | `scene/src/helper.rs` |
| 3D/code clip folder checks | also refuse `C:\Windows`, `C:\Program Files*`, `C:\ProgramData`, `%USERPROFILE%` and its `AppData`, compared case-insensitively and with the `\\?\` prefix of resolved links stripped | `project/src/scene3d.rs` |
| Footage analysis helper (Python) | venv interpreter `Scripts\python.exe`, `python` for the check, `taskkill /T /F` stops the process tree; **installing the tools is not available yet** (see "Not done" 4) | `engine/src/workflow/footage_log.rs` |
| Open / reveal files | `explorer` / `explorer /select,` | `apps/assembly-pro/src/main.rs` |
| Release console | `windows_subsystem = "windows"` (no console window); the code-clip helper, Python and `taskkill` start with `CREATE_NO_WINDOW` so no console flashes | `apps/assembly-pro/src/main.rs`, `scene/src/helper.rs`, `footage_log.rs` |
| Version info / icon | `winresource` in `build.rs` (needs the Windows SDK `rc.exe`) | `apps/assembly-pro/build.rs` |
| Packaging | MSI (WiX v5) + portable zip; x64 also builds `appa-scene-helper.exe` and copies `vendor\{three,appa,opentype}` next to `assembly-pro.exe`; a helper build failure only warns | `packaging/windows/package.ps1` and the WiX source next to it |

## Not done yet (in order)

1. **Chat, Workflows and timeline chat web views are macOS only.** They are behind
   `#[cfg(all(target_os = "macos", feature = "web-panel"))]` (about 100 sites in `ui-egui`:
   `lib.rs`, `workflows_preview.rs`, `podcast_chat.rs`, `panels/workflows.rs`) and their
   dependencies (`wry`, `ureq`, `zip`, `base64`, `rustls-rustcrypto`) are macOS-target-only in
   `crates/ui-egui/Cargo.toml`. On Windows the app runs without Chat. wry's `build_as_child`
   uses WebView2 on Windows, so the port is: widen those gates to
   `any(target_os = "macos", windows)`, widen the Cargo target section the same way, build on
   Windows, fix what does not compile (the macOS Edit-menu key forwarding in `WEB_TEXT_SCRIPT`
   is not needed: WebView2 handles Ctrl+C/V itself). Not done blind because nothing could be
   compiled and those files are edited by other work in parallel.
   The Chat CLI locator (`find_cli` in `workflows_preview/ai_authoring.rs`) also needs
   `claude.exe` / `claude.cmd` and `%APPDATA%\npm` on Windows.
2. **Bundled skills path**: `native_skills.rs` looks for `<exe>/../Resources/Skills library`
   (macOS bundle layout) and uses `$HOME/Library/Application Support/Assembly Pro/Skills`.
   On Windows these should be `<exe dir>\Skills library` and `assembly_pro_dir()\Skills`
   (macOS-only module today, so it changes with item 1).
3. **Helper GPU**: wgpu picks DX12 (Vulkan fallback). Check that the `deno_webgpu` fork and
   rusty_v8 (prebuilt `x86_64-pc-windows-msvc` archives) build. Then run Help > 3D Scene
   Self-Test.
4. **Footage analysis install**: `install.sh` is bash-only, so on Windows Install returns a clear
   "not available on Windows yet" error and analysis reports the tools as not installed. Port
   `install.sh` (in the monorepo's `helpers/footage-log`) to Python or PowerShell, or ship a
   ready venv. A venv made by hand at `%APPDATA%\Assembly Pro\helpers\footage-log\venv` works.
5. **Lecture-workflow derivative jobs** (`engine/src/workflow/graph_derivatives.rs`) refuse
   to run on non-Unix (they need process-group cancellation and the monorepo's Node scripts).
   Dev tooling, not a V1 feature.
6. **Tests that assume Unix**: many tests write `#!/bin/sh` fake helpers or use `/tmp`; they
   are `#[cfg(unix)]` in places but not everywhere. The CI job runs the full suite as
   non-blocking to list them.
7. Hardware decode (Media Foundation) and hardware encoders: not planned for V1.
8. Branding: the MSI still says Assembly Pro Engine (the user-visible rename is parked).

## Cross-compile check from the Mac

Not possible offline today. The toolchain (`apps/editor/local/toolchain`, Rust 1.95.0) has only
`aarch64-apple-darwin` and `wasm32-unknown-unknown`. Needed, with network:

```sh
. env.sh
rustup target add x86_64-pc-windows-msvc        # rust-std for the target (~30 MB)
cargo install cargo-xwin --locked               # downloads the MSVC CRT + Windows SDK on first use
                                                # (accepts the Microsoft license: a product decision)
cargo xwin check --target x86_64-pc-windows-msvc -p assembly
(cd crates/script-engine && cargo xwin check --target x86_64-pc-windows-msvc --bin appa-scene-helper)
```

`cargo check` alone (without xwin) gets past pure-Rust crates but stops at any build script that
compiles C (and at rusty_v8, which downloads a prebuilt archive). The GNU target
(`x86_64-pc-windows-gnu` + `brew install mingw-w64`) is an alternative for checks only;
releases use MSVC.

## CI

A `windows-latest` job (x64, MSVC) is staged for the Assembly Pro app repository's workflow (it builds the engine
against the sibling the motion engine fork): `package.ps1 -Arch x64` (release build of the app, CLI and
code-clip helper, then the MSI and zip, unsigned), a check that the helper really built, `cargo
clippy -D warnings` on the app, CLI, engine, project, scene and ui-egui crates and on the
script-engine workspace, the tests of the platform-sensitive crates (project, media, isobmff,
matroska, text, scene, plus the engine's folder and export-path tests) as blocking, and the full workspace tests as non-blocking.
The YAML is staged next to the item-5 worktrees (`windows-job.yml`) for the
integrator; it replaces the item-6 stub. It has never run.

## First-run checklist (on a Windows 10/11 x64 PC)

1. Install: Rust (rustup, MSVC host), Visual Studio Build Tools (C++ workload + Windows SDK),
   Node 20, Git, WiX v5 (`dotnet tool install --global wix --version 5.0.2`).
2. Clone the two forks side by side (`assembly-pro`, `assembly-motion`).
3. `cargo build --release -p assembly`: note every compile error.
4. `cd crates\script-engine && cargo build --release --bin appa-scene-helper --target-dir ..\..\target\script-engine`.
5. `cargo test -p assembly-project -p assembly-media -p assembly-text -p assembly-scene -p assembly-engine --lib`.
6. Start `target\release\assembly-pro.exe`. Check: the window opens without a console; no crash
   dialog; `%APPDATA%\Assembly Pro Engine` is created.
7. Import an MP4 (H.264 + AAC) and a WAV, put them on a timeline, play, scrub. Audio plays.
8. Save the project, quit, reopen it from File > Open Recent. Kill the app mid-edit
   (Task Manager) and check crash recovery offers the autosave.
9. Text layer: system fonts list (Arial, Segoe UI) appears and renders.
10. Export H.264 to `%USERPROFILE%\Videos`; the file plays in the Windows player.
11. Help > 3D Scene Self-Test: helper found, GPU adapter (DX12) reported, a test frame renders.
    Add a code clip and scrub it.
12. Edit > Reveal Log Files opens Explorer on the log.
13. Control channel: `assembly-pro.exe --control 35096`, then send one JSON line over TCP, e.g.
    `{"id": 1, "method": "engine.execute", "params": {"command": "scene3d.selfTest", "params": {}}}`
    (format in `docs/control-protocol.md`).
14. `pwsh packaging\windows\package.ps1 -Arch x64`: the MSI installs into Program Files, the Start
    Menu shortcut starts the app, `appa-scene-helper.exe` and `vendor\` sit next to `assembly-pro.exe`,
    and uninstall removes them.
15. Write every failure into this file under "Not done yet".
