# Assembly Pro Engine on Windows: PC test checklist (one page)

Windows: beta, untested. This is the first run on a real PC. Windows 10 or 11, x64. About 20 minutes.
You need: the MSI or the portable zip, and the `pc-test-kit` zip. For steps 3b and 7: Node.js LTS (20 or
newer, https://nodejs.org) and an internet connection.
Write PASS or FAIL in each box; on a FAIL copy what the terminal said. Send back this page and
`pc-test-results.zip` from the kit folder (the script's log plus the stills). Also note the PC's graphics
card (Task Manager > Performance > GPU).

| # | Step | Pass looks like | Result + log |
|---|---|---|---|
| 1 | **Install.** Double-click the `.msi` (SmartScreen: "More info" > "Run anyway"). Or unzip the portable zip and run `powershell -ExecutionPolicy Bypass -File .\install.ps1` in it. | No administrator prompt. `%LOCALAPPDATA%\Programs\Assembly Pro Engine\assembly.exe` exists. | |
| 2 | Open a **new** PowerShell window: `assembly --version` | `assembly 0.3.0 (...) Assembly Pro Engine`. No missing-DLL dialog (try on a Windows "N" edition too if you have one). | |
| 3 | `assembly doctor` | Lines `engine`, `gpu` (your card, Dx12 or Vulkan, or "no GPU: CPU"), `capture`, `python`, `ffmpeg`; optional parts may say "not ready". | |
| 3b | **Set up replay.** Try it once **without** Node.js first: Start menu > "Assembly Pro Engine - set up replay" (MSI), or `powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\Assembly Pro Engine\install.ps1" -SetupReplay`. Then install Node.js LTS, open a new PowerShell window, run it again, then `assembly doctor`. | Without Node: "Node.js not found" plus what to install; nothing else happens. With Node: `npm ci`, the browser download, then "Replay setup: done"; `assembly doctor` prints `capture   ready`. | |
| 4 | Unzip `pc-test-kit`, then in it: `powershell -ExecutionPolicy Bypass -File .\run-pc-test.ps1` | It prints PASS / FAIL for steps 5 to 9 below (6b, 7a, 7b too), keeps going after a FAIL, ends with "N PASS, M FAIL" and writes `pc-test-results.zip`. | |
| 5 | (script) **Motion graphic + one still** | PASS; `out\motion.png` shows "Windows test / Assembly Pro Engine" on black. | |
| 6 | (script) **Short footage cut** of the kit's test clip (H.264 + AAC) | PASS; `out\cut.png` shows the colour test card (not black, not an offline slate). | |
| 6b | (script) **Open a HEIC photo and a JPEG XL photo** (the kit's `photos\photo.heic`, the phone photo format, and `photos\photo.jxl`) as still clips | PASS; `out\heic.png` and `out\jxl.png` both show the colour test card (not black, not an offline slate). | |
| 7a | (script) **Replay set up**: `assembly doctor` says capture ready | PASS after step 3b. FAIL = step 3b did not finish (the log has doctor's `fix` line). | |
| 7b | (script) **Replay** of `page.html` | PASS; `out\replay.png` shows "Replay test". FAIL is expected when 7a failed. | |
| 8 | (script) **Open an old project** (`Old.fcproj`, made before the rename) | PASS: renders (missing media = offline slate, expected), saves `New.assembly`, old file unchanged. | |
| 9 | (script) **3D helper self-test** (optional part) | PASS, or note the error from the log. | |
| 10 | `assembly mcp` then Ctrl+C | It waits for input without an error (the MCP server for agents). | |
| 11 | **Uninstall.** MSI: Settings > Apps > "Assembly Pro Engine (beta, untested)" > Uninstall. Zip: `install.ps1 -Uninstall`. | The program folder is gone (MSI after step 3b: only `capture\node_modules` is left; note it) and so is the Start-menu entry; a new terminal says `assembly` is not recognized. `%APPDATA%\Assembly Pro Engine` stays (by design). | |

Optional, only if asked: hardware video. Set `$env:APPA_WINDOWS_HW_DECODE=1` and run the script again
(step 6 should still pass); the log names the decoder used.

What the Mac build already checked (statically): the exes are 64-bit x86-64 console programs; they need no
DLL that a stock Windows 10/11 lacks (C runtime linked in); Media Foundation is delay-loaded; the
MSI contains exactly the staged files and the set-up-replay shortcut; version info is embedded; no
build-machine home-folder paths. `install.ps1` (install, -SetupReplay, -Uninstall; PATH through a test
stand-in) and `run-pc-test.ps1` ran in PowerShell 7 on a Mac. Nothing has run on Windows yet.
