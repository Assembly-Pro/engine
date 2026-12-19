<#
.SYNOPSIS
  Install (or uninstall) Assembly Pro Engine for Windows from this unzipped folder, for the current
  user, and set up `assembly replay`. Windows: beta, untested. Unsigned.

.DESCRIPTION
  Copies this folder to %LOCALAPPDATA%\Programs\Assembly Pro Engine (no administrator rights) and
  puts that folder on your user PATH.

    powershell -ExecutionPolicy Bypass -File .\install.ps1                install
    powershell -ExecutionPolicy Bypass -File .\install.ps1 -SetupReplay   set up `assembly replay`
    powershell -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall     remove it again
    -Prefix <folder>   install somewhere else (same flag again for -SetupReplay / -Uninstall)

  -SetupReplay (optional, once, after installing with this script or the MSI): `assembly replay`
  (code-first graphics as editable layers) needs Node.js 20 or newer. This step checks for Node.js
  (it never installs it), installs the capture tools' packages from their lockfile (npm ci) in
  <install folder>\capture, downloads the headless Chromium browser they use (a few hundred MB; about 600 MB on disk, in
  %LOCALAPPDATA%\ms-playwright), then runs `assembly doctor` to confirm. Run it again any time.
  The MSI installs this script too: "$env:LOCALAPPDATA\Programs\Assembly Pro Engine\install.ps1".

  Open a NEW terminal afterwards and run: assembly --version, then assembly doctor.
  Uninstall removes the install folder and its PATH entry. Your projects and the engine's data
  folder (%APPDATA%\Assembly Pro Engine) are left alone; delete that folder by hand if you want.
  The browser download stays in %LOCALAPPDATA%\ms-playwright (shared with other Playwright tools).
#>
param(
  [switch]$Uninstall,
  [switch]$SetupReplay,
  [string]$Prefix = (Join-Path $env:LOCALAPPDATA 'Programs\Assembly Pro Engine')
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$Prefix = $Prefix.TrimEnd('\', '/')
$exe = Join-Path $Prefix 'assembly.exe'

# The user PATH lives in HKCU\Environment as an expandable string (entries like %USERPROFILE%\...).
# [Environment]::SetEnvironmentVariable(..., 'User') would rewrite it as a plain string with those
# entries expanded, so read and write the registry value as it is, then let running programs know.
# ASSEMBLY_INSTALL_TEST_PATH_FILE (tests only): a text file stands in for the user PATH.
$testPathFile = $env:ASSEMBLY_INSTALL_TEST_PATH_FILE
function Exit-Install([string]$message) { Write-Host "error: $message"; exit 1 }
function Read-UserPath {
  if ($testPathFile) {
    if (Test-Path -LiteralPath $testPathFile) { return [IO.File]::ReadAllText($testPathFile) }
    return ''
  }
  $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
  try { return [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) }
  finally { $key.Close() }
}
function Write-UserPath([string]$value) {
  if ($testPathFile) { [IO.File]::WriteAllText($testPathFile, $value); return }
  $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
  try { $key.SetValue('Path', $value, [Microsoft.Win32.RegistryValueKind]::ExpandString) } finally { $key.Close() }
  # Setting any user variable through .NET broadcasts WM_SETTINGCHANGE, so new terminals started
  # from Explorer see the new PATH without signing out.
  [Environment]::SetEnvironmentVariable('ASSEMBLY_PRO_ENGINE_PATH_REFRESH', '1', 'User')
  [Environment]::SetEnvironmentVariable('ASSEMBLY_PRO_ENGINE_PATH_REFRESH', $null, 'User')
}
function Get-PathWithoutPrefix([string]$path) {
  (($path -split ';') | Where-Object { $_ -and ($_.TrimEnd('\', '/') -ine $Prefix) }) -join ';'
}
# The MSI records its install folder here; install.ps1 must not install over or remove that copy.
function Get-MsiInstallFolder {
  $key = 'HKCU:\Software\Assembly Pro\Assembly Pro Engine'
  if ($testPathFile -or -not (Test-Path -LiteralPath $key)) { return $null }
  $v = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).InstallFolder
  if ($v) { return ([string]$v).TrimEnd('\', '/') }
  return $null
}
function Test-MsiInstall { $m = Get-MsiInstallFolder; return [bool]($m -and ($m -ieq $Prefix)) }

# `assembly doctor` says whether replay is ready: plain text on stderr, JSON on stdout.
function Test-ReplayReady([switch]$Show) {
  # Windows PowerShell 5.1 turns redirected stderr lines into errors; 'Stop' would end the script.
  $ErrorActionPreference = 'Continue'
  $all = @(& $exe doctor 2>&1)
  $json = ($all | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] }) -join "`n"
  if ($Show) {
    $all | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] } | ForEach-Object { Write-Host "      $_" }
  }
  try { return [bool](($json | ConvertFrom-Json).capture.ready) } catch { return $false }
}

# `assembly replay` runs the capture tools (capture\ next to assembly.exe) with Node.js + Playwright.
function Invoke-SetupReplay {
  $capture = Join-Path $Prefix 'capture'
  if (-not (Test-Path -LiteralPath $exe)) {
    Exit-Install "Assembly Pro Engine is not installed in $Prefix. Install it first (the MSI, or install.ps1 without -SetupReplay), or pass the same -Prefix you installed with."
  }
  if (-not (Test-Path -LiteralPath (Join-Path $capture 'package-lock.json'))) {
    Exit-Install "$capture has no package-lock.json: the install looks incomplete. Install again, then run -SetupReplay."
  }
  $node = Get-Command node -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $node) {
    Write-Host 'Replay setup: Node.js not found.'
    Write-Host '  Install Node.js LTS (version 20 or newer) from https://nodejs.org (or: winget install OpenJS.NodeJS.LTS),'
    Write-Host '  open a NEW terminal, then run this again:'
    Write-Host "  powershell -ExecutionPolicy Bypass -File `"$(Join-Path $Prefix 'install.ps1')`" -SetupReplay"
    Write-Host 'Everything except `assembly replay` works without Node.js.'
    return $false
  }
  $nodeVersion = (& $node.Source --version) -join ''
  $major = 0
  if ($nodeVersion -match '^v(\d+)\.') { $major = [int]$Matches[1] }
  if ($major -lt 20) {
    Write-Host "Replay setup: Node.js $nodeVersion is too old; replay needs version 20 or newer. Install the current LTS from https://nodejs.org, open a NEW terminal, run this again."
    return $false
  }
  # npm.cmd, not npm.ps1: the .ps1 shim can be blocked by the execution policy.
  $npm = Get-Command npm.cmd, npm -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $npm) {
    Write-Host "Replay setup: Node.js $nodeVersion found, but npm is missing. Reinstall Node.js from https://nodejs.org (npm comes with it)."
    return $false
  }
  Write-Host "Replay setup: Node.js $nodeVersion ($($node.Source))"
  Push-Location -LiteralPath $capture
  try {
    Write-Host '  1/3 capture tools: npm ci (exact versions from the lockfile) ...'
    & $npm.Source ci --omit=dev --no-audit --no-fund --loglevel=error | Out-Host  # Out-Host: keep it out of the return value
    if ($LASTEXITCODE -ne 0) {
      Write-Host "Replay setup: npm ci failed (exit $LASTEXITCODE; see above) in $capture. Check the internet connection and run this again."
      return $false
    }
    Write-Host '  2/3 headless Chromium for capture: playwright install chromium (a few hundred MB the first time) ...'
    & $node.Source (Join-Path (Join-Path (Join-Path $capture 'node_modules') 'playwright') 'cli.js') install chromium | Out-Host
    if ($LASTEXITCODE -ne 0) {
      Write-Host "Replay setup: the browser download failed (exit $LASTEXITCODE; see above). Run this again."
      return $false
    }
  } finally { Pop-Location }
  Write-Host '  3/3 check: assembly doctor'
  $ready = Test-ReplayReady -Show
  if ($ready) {
    Write-Host 'Replay setup: done. assembly doctor says: capture ready.'
  } else {
    Write-Host 'Replay setup: assembly doctor does not say "capture ready" yet; see its fix line above.'
  }
  return $ready
}

if ($Uninstall) {
  if (Test-MsiInstall) {
    Write-Host "$Prefix was installed with the MSI: uninstall it from Settings > Apps > Installed apps > 'Assembly Pro Engine (beta, untested)'."
    exit 1
  }
  if (Test-Path -LiteralPath $exe) {
    Set-Location -LiteralPath ([IO.Path]::GetTempPath())  # not inside the folder being removed
    Remove-Item -LiteralPath $Prefix -Recurse -Force
    Write-Host "Removed $Prefix"
  } else {
    Write-Host "Nothing installed at $Prefix"
  }
  $p = Read-UserPath
  if ($p) { Write-UserPath (Get-PathWithoutPrefix $p) }
  Write-Host 'Removed Assembly Pro Engine from your PATH. Your projects and data folder were not touched.'
  exit 0
}

if ($SetupReplay) {
  if (Invoke-SetupReplay) { exit 0 }
  exit 1
}

if (-not (Test-Path -LiteralPath (Join-Path $here 'assembly.exe'))) {
  Exit-Install "assembly.exe is not next to this script ($here): run install.ps1 from the unzipped folder."
}
$fromInstall = $here.TrimEnd('\', '/') -ieq $Prefix
if (-not $fromInstall) {
  if (Test-MsiInstall) {
    Exit-Install "$Prefix was installed with the MSI. Uninstall it in Settings > Apps first, or pass -Prefix <another folder>."
  }
  if (Test-Path -LiteralPath $Prefix) {
    # Only ever delete a previous engine install (or an empty folder), never another folder by mistake.
    $old = @(Get-ChildItem -LiteralPath $Prefix -Force)
    if ($old.Count -gt 0 -and -not (Test-Path -LiteralPath $exe)) {
      Exit-Install "$Prefix exists and is not an Assembly Pro Engine install; pass -Prefix <an empty or new folder>."
    }
    Remove-Item -LiteralPath $Prefix -Recurse -Force
  }
  New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
  Get-ChildItem -LiteralPath $here -Force | Copy-Item -Destination $Prefix -Recurse -Force
}
# Files from a zip downloaded with a browser carry "downloaded from the internet" marks.
Get-ChildItem -LiteralPath $Prefix -Recurse -File | Unblock-File

$p = Read-UserPath
$entries = if ($p) { (Get-PathWithoutPrefix $p) } else { '' }
Write-UserPath ((@($entries, $Prefix) | Where-Object { $_ }) -join ';')

Write-Host "Installed Assembly Pro Engine (Windows: beta, untested) into $Prefix"
Write-Host 'Open a NEW terminal, then run: assembly --version   and   assembly doctor'
Write-Host 'Optional, for `assembly replay` (needs Node.js 20+): run this script again with -SetupReplay:'
Write-Host "  powershell -ExecutionPolicy Bypass -File `"$(Join-Path $Prefix 'install.ps1')`" -SetupReplay"
