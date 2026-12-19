<#
.SYNOPSIS
  Assembly Pro Engine on a Windows PC: the automatic part of PC-TEST-CHECKLIST.md.
  Windows: beta, untested.

.DESCRIPTION
  Run it from the unzipped pc-test kit folder after installing the engine (and, for the replay
  step, after `install.ps1 -SetupReplay`):

    powershell -ExecutionPolicy Bypass -File .\run-pc-test.ps1
    powershell -ExecutionPolicy Bypass -File .\run-pc-test.ps1 -Exe C:\path\to\assembly.exe

  Every step prints PASS or FAIL; a FAIL never stops the later steps. Everything the engine said
  goes to pc-test.log next to this script, and pc-test-results.zip packs that log with the stills
  in out\: send that one zip back. Nothing is uploaded anywhere. It never exports a video file.
  Exit code = number of failed steps.
#>
param([string]$Exe = 'assembly')
$ErrorActionPreference = 'Continue'
$kit = $PSScriptRoot
$out = Join-Path $kit 'out'
$log = Join-Path $kit 'pc-test.log'
$zip = Join-Path $kit 'pc-test-results.zip'
foreach ($old in @($out, $zip)) { if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force } }
New-Item -ItemType Directory -Force -Path $out | Out-Null
# A data folder of its own, so the test leaves the real one alone.
$env:ASSEMBLY_DATA_DIR = Join-Path $out 'data'
$results = @()
$failed = 0

function Add-LogLine([string]$text) { Add-Content -LiteralPath $log -Value $text -Encoding UTF8 }
# Runs the engine; never throws. Returns the exit code (-1 when it could not start) and all output.
function Invoke-Engine([string[]]$argv) {
  Add-LogLine ("> assembly " + ($argv -join ' '))
  $global:LASTEXITCODE = $null
  try {
    # "$_": stderr lines arrive as error records; keep only their text.
    $text = (& $Exe @argv 2>&1 | ForEach-Object { "$_" }) -join "`r`n"
    $code = $LASTEXITCODE
  } catch {
    $text = "could not run ${Exe}: $($_.Exception.Message)"
    $code = $null
  }
  if ($null -eq $code) { $code = -1 }
  Add-LogLine $text
  Add-LogLine "exit $code"
  return @{ code = $code; text = [string]$text }
}
# One checklist step: the script block's last output is $true for PASS. Any error inside = FAIL,
# and the next step still runs.
function Invoke-Step([string]$name, [scriptblock]$body, [string]$hint = '') {
  Add-LogLine ''
  Add-LogLine "== step: $name"
  $why = $hint
  try {
    $res = @(& $body)
    $ok = $res.Count -gt 0 -and $res[-1] -eq $true
  } catch {
    $ok = $false
    $why = "script error: $($_.Exception.Message)"
    Add-LogLine $why
  }
  $mark = if ($ok) { 'PASS' } else { 'FAIL' }
  $line = "$mark  $name"
  if (-not $ok -and $why) { $line += "  ($why)" }
  Write-Host $line
  Add-LogLine "== $line"
  $script:results += $line
  if (-not $ok) { $script:failed++ }
}
function Write-Script([string]$name, [string]$text) {
  $path = Join-Path $out $name
  [IO.File]::WriteAllText($path, $text)
  return $path
}
function Test-Png([string]$path) {
  if (-not (Test-Path -LiteralPath $path)) { return $false }
  $b = [IO.File]::ReadAllBytes($path)
  return $b.Length -gt 1000 -and $b[1] -eq 0x50 -and $b[2] -eq 0x4E -and $b[3] -eq 0x47
}
function J([string]$path) { $path.Replace('\', '/') }
function Get-Info([scriptblock]$what) { try { & $what } catch { "unknown ($($_.Exception.Message))" } }

Set-Content -LiteralPath $log -Value "Assembly Pro Engine PC test (Windows: beta, untested), $(Get-Date -Format s)" -Encoding UTF8
Add-LogLine "Windows: $(Get-Info { $os = Get-CimInstance Win32_OperatingSystem; "$($os.Caption) $($os.Version) $($os.OSArchitecture)" })"
Add-LogLine "GPU: $(Get-Info { (Get-CimInstance Win32_VideoController | ForEach-Object { "$($_.Name) (driver $($_.DriverVersion))" }) -join '; ' })"
Add-LogLine "CPU: $(Get-Info { (Get-CimInstance Win32_Processor | Select-Object -First 1).Name })"
Add-LogLine "PowerShell: $($PSVersionTable.PSVersion)"
$where = Get-Command $Exe -ErrorAction SilentlyContinue | Select-Object -First 1
Add-LogLine "assembly.exe: $(if ($where) { $where.Source } else { 'not found' })"
Add-LogLine "node: $(Get-Info { (Get-Command node -ErrorAction Stop | Select-Object -First 1).Source })"

# 1. version
Invoke-Step 'assembly --version' {
  $r = Invoke-Engine @('--version')
  Write-Host "      $($r.text.Trim())"
  $r.code -eq 0 -and $r.text -match 'Assembly Pro Engine'
} 'is assembly.exe installed and on PATH? open a NEW terminal after installing'

# 2. doctor (GPU, capture tools, Python, ffmpeg: optional parts may say "not ready")
$script:doctor = $null
Invoke-Step 'assembly doctor' {
  $r = Invoke-Engine @('doctor')
  # Plain text on stderr, one JSON line on stdout.
  $json = $r.text -split "`r?`n" | Where-Object { $_.StartsWith('{') } | Select-Object -Last 1
  try { $script:doctor = $json | ConvertFrom-Json } catch { $script:doctor = $null }
  $r.text -split "`r?`n" | Where-Object { $_ -match '^(gpu|capture|fix) ' } | ForEach-Object { Write-Host "      $_" }
  $r.code -eq 0 -and $null -ne $script:doctor -and $script:doctor.engine
} 'see the log'

# 3. motion graphic + one still
Invoke-Step 'motion graphic + still (out\motion.png)' {
  $s = Write-Script 'motion.txt' "file.newSequence name=`"PC test`" width=1920 height=1080 fps=30`ngraphics.make.title title=`"Windows test`" subtitle=`"Assembly Pro Engine`" start=0 duration=3 style=Clean`n"
  $p = Join-Path $out 'motion.assembly'
  $r = Invoke-Engine @('--save-as', $p, 'run', $s)
  $still = Join-Path $out 'motion.png'
  $r2 = Invoke-Engine @('--project', $p, 'render', '--seconds', '1', '--out', $still)
  $r.code -eq 0 -and $r2.code -eq 0 -and (Test-Png $still)
}

# 4. short footage cut (decodes the H.264 + AAC test clip)
Invoke-Step 'footage cut + still (out\cut.png: the colour test card)' {
  $footage = J (Join-Path $kit 'footage\')
  $tx = J (Join-Path $kit 'transcripts\')
  $s = Write-Script 'cut.txt' "footage.roughCut paths=[`"$footage`"] transcripts=$tx aspect=16:9 as=cut`nproject.notes.set text=`"PC test: rough cut of the test clip`"`n"
  $p = Join-Path $out 'cut.assembly'
  $r = Invoke-Engine @('--save-as', $p, 'run', $s)
  $still = Join-Path $out 'cut.png'
  $r2 = Invoke-Engine @('--project', $p, 'render', '--seconds', '2', '--out', $still)
  $r.code -eq 0 -and $r.text -match '"ok":true' -and $r2.code -eq 0 -and (Test-Png $still)
}

# 4b. photos: a HEIC (phone photo format, a grid of tiles) and a JPEG XL picture as still clips
Invoke-Step 'HEIC + JPEG XL photos + stills (out\heic.png, out\jxl.png: the colour test card)' {
  $heic = J (Join-Path $kit 'photos\photo.heic')
  $jxl = J (Join-Path $kit 'photos\photo.jxl')
  $s = Write-Script 'photos.txt' ("file.newSequence name=`"Photos`" width=1920 height=1080 fps=30`n" +
    "{`"id`":`"file.import`",`"params`":{`"paths`":[`"$heic`",`"$jxl`"]},`"as`":`"photos`"}`n" +
    "{`"id`":`"timeline.place`",`"params`":{`"item`":`"`$photos.items[0]`",`"seconds`":0,`"durationSeconds`":5,`"fit`":`"fit`"}}`n" +
    "{`"id`":`"timeline.place`",`"params`":{`"item`":`"`$photos.items[1]`",`"seconds`":5,`"durationSeconds`":5,`"fit`":`"fit`"}}`n")
  $p = Join-Path $out 'photos.assembly'
  $r = Invoke-Engine @('--save-as', $p, 'run', $s)
  $still = Join-Path $out 'heic.png'
  $still2 = Join-Path $out 'jxl.png'
  $r2 = Invoke-Engine @('--project', $p, 'render', '--seconds', '1', '--out', $still)
  $r3 = Invoke-Engine @('--project', $p, 'render', '--seconds', '6', '--out', $still2)
  $r.code -eq 0 -and $r.text -match '"done":true' -and $r2.code -eq 0 -and (Test-Png $still) -and $r3.code -eq 0 -and (Test-Png $still2)
}

# 5a. replay set up (install.ps1 -SetupReplay): what `assembly doctor` reported in step 2
Invoke-Step 'replay set up: assembly doctor says "capture ready"' {
  $null -ne $script:doctor -and $script:doctor.capture.ready -eq $true
} 'run install.ps1 -SetupReplay (needs Node.js 20+), then this script again; doctor''s "fix" line in the log says what is missing'

# 5b. replay of a web page into native layers
Invoke-Step 'replay of page.html + still (out\replay.png: "Replay test" text)' {
  $p = Join-Path $out 'replay.assembly'
  $r0 = Invoke-Engine @('--save-as', $p, 'exec', 'file.newSequence', 'name=Replay', 'width=1920', 'height=1080', 'fps=30')
  $r = Invoke-Engine @('--project', $p, '--save', 'replay', (Join-Path $kit 'page.html'), '--seconds', '2', '--at', '0', '--name', 'ReplayTest')
  $still = Join-Path $out 'replay.png'
  $r2 = Invoke-Engine @('--project', $p, 'render', '--seconds', '1', '--out', $still)
  $r0.code -eq 0 -and $r.code -eq 0 -and $r2.code -eq 0 -and (Test-Png $still)
} 'needs the replay set-up step above to pass first'

# 6. an old project (.fcproj from before the rename) opens unchanged and saves as .assembly  # rename-keep
Invoke-Step 'old project opens, saves as .assembly, old file unchanged (missing media shows as an offline slate)' {
  $old = Join-Path $out 'Old.fcproj'  # rename-keep
  Copy-Item -LiteralPath (Join-Path $kit 'Old.fcproj') -Destination $old -ErrorAction Stop  # rename-keep
  $before = (Get-FileHash -LiteralPath $old -Algorithm SHA256).Hash
  $still = Join-Path $out 'old.png'
  $r = Invoke-Engine @('--project', $old, 'render', '--seconds', '1', '--out', $still)
  $new = Join-Path $out 'New.assembly'
  $r2 = Invoke-Engine @('--project', $old, 'exec', 'file.saveAs', "path=$new")
  $r3 = Invoke-Engine @('--project', $new, 'inspect', 'project')
  $after = (Get-FileHash -LiteralPath $old -Algorithm SHA256).Hash
  $tag = (Test-Path -LiteralPath $new) -and ((Get-Content -LiteralPath $new -Raw) -match '"format":\s*"assembly.project"')
  Add-LogLine "old file SHA-256 before $before, after $after"
  $r.code -eq 0 -and (Test-Png $still) -and $r2.code -eq 0 -and $tag -and $r3.code -eq 0 -and $before -eq $after
}

# 7. 3D helper (optional part of the package)
Invoke-Step '3D helper self-test (optional)' {
  $r = Invoke-Engine @('--compact', 'exec', 'scene3d.selfTest')
  $r.code -eq 0 -and $r.text -match '"ok":true'
} 'FAIL here is not a blocker; send the log'

$summary = "$($results.Count - $failed) PASS, $failed FAIL"
Add-LogLine ''
Add-LogLine '== summary'
Add-LogLine ($results -join "`r`n")
Add-LogLine $summary
# One file to send back: the log plus the stills.
$send = @($log) + @(Get-ChildItem -LiteralPath $out -Filter '*.png' -File | ForEach-Object { $_.FullName })
try { Compress-Archive -LiteralPath $send -DestinationPath $zip -Force } catch { Write-Host "could not write $zip ($($_.Exception.Message)); send pc-test.log and the out folder instead" }
Write-Host ''
Write-Host $summary
Write-Host "Send back: $zip  (log: $log)"
exit $failed
