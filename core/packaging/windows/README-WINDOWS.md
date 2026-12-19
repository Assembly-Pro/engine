# Assembly Pro Engine for Windows (beta, untested)

**Windows: beta, untested.** This build was cross-compiled on a Mac and has not yet run on a Windows
PC or a hosted Windows test machine. Expect rough edges and please report what fails
(`PC-TEST-CHECKLIST.md` in this folder lists what to try).

This is the engine and its command line only (`assembly.exe`): no desktop editor. Windows 10 or 11,
x64.

## Install

Pick one:

- **Installer**: double-click `assembly-engine-<version>-windows-x64-unsigned.msi`. It installs for
  your user only (no administrator prompt) into `%LOCALAPPDATA%\Programs\Assembly Pro Engine` and
  puts that folder on your PATH.
- **Portable zip**: unzip, then in PowerShell, in the unzipped folder:
  `powershell -ExecutionPolicy Bypass -File .\install.ps1`. Same folder, same PATH entry.
  Or skip installing and run `.\assembly.exe` from the unzipped folder.

The files are **not signed**. Windows SmartScreen will say "Windows protected your PC": click
"More info", then "Run anyway". Signed builds come later.

Open a **new** terminal, then:

```
assembly --version
assembly doctor
```

`assembly doctor` checks the machine: the engine, the GPU, whether replay is set up (`capture`
line, see below), Python and ffmpeg. Optional parts may say "not ready"; everything else still works.

Give Claude Code the skill (the plugin folder is in the install folder):

```
claude plugin marketplace add "$env:LOCALAPPDATA\Programs\Assembly Pro Engine\claude-code-plugin"
claude plugin install assembly-pro-engine@assembly-pro-engine-local
```

## Optional parts

- **3D scene clips**: `appa-scene-helper.exe` and `vendor\` sit next to `assembly.exe`;
  `assembly exec scene3d.selfTest` checks them.
- **`assembly replay`** (code-first graphics as editable layers) of an HTML or SVG page needs nothing installed.
  WebGL, video and code projects (Remotion and the like) need Node.js 20 or newer
  (https://nodejs.org, LTS) and a one-time set-up step. After installing (MSI or zip), run once:
  Start menu > **Assembly Pro Engine - set up replay** (MSI), or in PowerShell
  `powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\Assembly Pro Engine\install.ps1" -SetupReplay`.
  It checks for Node.js (and says what to install if it is missing; it never installs Node.js
  itself), installs the capture tools' packages from their lockfile (`npm ci` in `capture\`),
  downloads the headless Chromium browser they use (a few hundred MB; about 600 MB on disk, in
  `%LOCALAPPDATA%\ms-playwright`), then runs `assembly doctor`. Replay is ready when
  `assembly doctor` prints `capture   ready`; otherwise its `fix` line says what is missing.
  Reinstalling with `install.ps1` removes the packages again: run the set-up step once more.
- **Hardware video**: decoding and exporting use the engine's own software codecs by default on
  Windows. Media Foundation hardware decoding / encoding can be switched on for testing with
  `APPA_WINDOWS_HW_DECODE=1` / `APPA_WINDOWS_HW_ENCODE=1`; both are unverified.
- Windows "N" editions (no Media Player / Media Foundation) are supported: the engine loads Media
  Foundation only when a hardware switch above is on.

Stills and PNG / TIFF / GIF exports render on the CPU; only video exports use the GPU (DX12 first,
then Vulkan), and fall back to the CPU when there is no usable GPU.

## Where things go

- Engine data: `%APPDATA%\Assembly Pro Engine` (`ASSEMBLY_DATA_DIR` overrides).
- Render previews: `<project folder>\Assembly Pro Engine Previews\`.

## Uninstall

- Installed with the MSI: Settings > Apps > Installed apps > "Assembly Pro Engine (beta, untested)" >
  Uninstall. It removes the program folder and its PATH entry.
- Installed with `install.ps1`: `powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\Assembly Pro Engine\install.ps1" -Uninstall`
  (or the `install.ps1` in the unzipped folder, same flag).
- Neither touches your projects or `%APPDATA%\Assembly Pro Engine`; delete that folder by hand to
  remove settings and caches too.
- If you ran the replay set-up: the browser download stays in `%LOCALAPPDATA%\ms-playwright`
  (shared with other Playwright tools; delete it by hand if nothing else uses it). After an **MSI**
  uninstall the packages the set-up step added stay behind in
  `%LOCALAPPDATA%\Programs\Assembly Pro Engine\capture\node_modules`: delete the
  `Assembly Pro Engine` folder there by hand.

## Licence

Assembly Pro Engine is open source under AGPL-3.0-only. `docs\licenses\` holds the licence, the upstream
MIT / Apache-2.0 credits, notices and the font licences.
