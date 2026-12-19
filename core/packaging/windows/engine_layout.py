#!/usr/bin/env python3
"""Stage the Assembly Pro Engine for Windows (command line only, no desktop app) and write its
wixl (msitools) MSI source. Windows: beta, untested.

Used by build-engine-from-mac.sh.

  stage  --root <appa-core> --bin <dir with assembly.exe [+ appa-scene-helper.exe]> --out <stage>
  wxs    --stage <stage> --version 0.3.0 --icon <.ico> --out <file.wxs>
  list   <file.wxs>      print every installed path (relative to the install folder), one per line

Installed layout (%LOCALAPPDATA%\\Programs\\Assembly Pro Engine for the MSI's per-user install and
for install.ps1):

  assembly.exe                       the engine command line (also `assembly mcp`)
  appa-scene-helper.exe              optional 3D scene helper (found next to assembly.exe)
  vendor\\{three,appa,opentype}\\     the 3D helper's JavaScript libraries (found next to the helper)
  capture\\                          capture tools for `replay` (Node.js; `install.ps1 -SetupReplay` once)
  install.ps1                        install / uninstall (portable zip) and -SetupReplay (zip and MSI)
  docs\\                             README-WINDOWS.md, PC-TEST-CHECKLIST.md, licences and notices

Standard library only.
"""
import argparse
import hashlib
import shutil
import sys
from pathlib import Path
from xml.etree import ElementTree as ET
from xml.sax.saxutils import quoteattr

NAME = 'Assembly Pro Engine'
MANUFACTURER = 'Assembly Pro'
# Fixed forever: Windows Installer uses it to find (and replace) an earlier engine install. Not the
# desktop app's code (packaging/windows/filmcraft.wxs): the two are separate products.
UPGRADE_CODE = '8C1F3E52-6B0A-4E4F-9D47-2A7E5B1C9F30'
CLI_EXE = 'assembly.exe'
HELPER_EXE = 'appa-scene-helper.exe'
SETUP_REPLAY_SHORTCUT = 'Assembly Pro Engine - set up replay'
SCENE_LIBS = ('three', 'appa', 'opentype')  # vendor/assets holds test models, not runtime code
JUNK = shutil.ignore_patterns('__pycache__', '*.pyc', '.DS_Store')
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import license_docs  # noqa: E402  (packaging/license_docs.py: licences + notices of both engines)


def capture_files(tools):
    """The capture tools `assembly replay` runs (apps/assembly/src/capture.rs tools_dir: `capture\\`
    next to the exe): scripts and package files, no tests or node_modules."""
    return sorted(p for p in tools.iterdir() if p.is_file() and p.suffix in ('.mjs', '.js', '.json'))


def stage(root, bindir, out):
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    cli = bindir / CLI_EXE
    if not cli.is_file():
        sys.exit(f'engine_layout: missing {cli}')
    shutil.copy2(cli, out / CLI_EXE)
    helper = bindir / HELPER_EXE
    if helper.is_file():
        shutil.copy2(helper, out / HELPER_EXE)
        for lib in SCENE_LIBS:
            shutil.copytree(root / 'crates/script-engine/vendor' / lib, out / 'vendor' / lib, ignore=JUNK)
    capture = out / 'capture'
    capture.mkdir()
    for p in capture_files(root / 'tools/capture'):
        shutil.copy2(p, capture / p.name)
    shutil.copy2(HERE / 'install.ps1', out / 'install.ps1')
    # The Claude Code plugin (the skill), so `claude plugin marketplace add` has a folder to point at
    # after an install from the download (same files as the macOS / Linux tarballs).
    plugin = root / 'packaging/claude-code-plugin'
    (out / 'claude-code-plugin/.claude-plugin').mkdir(parents=True)
    for name in ('plugin.json', 'marketplace.json', 'icon.png'):
        shutil.copy2(plugin / '.claude-plugin' / name, out / 'claude-code-plugin/.claude-plugin' / name)
    shutil.copy2(plugin / 'README.md', out / 'claude-code-plugin/README.md')
    shutil.copytree(plugin / 'skills', out / 'claude-code-plugin/skills', ignore=JUNK)
    docs = out / 'docs'
    docs.mkdir()
    shutil.copy2(HERE / 'README-WINDOWS.md', docs / 'README-WINDOWS.md')
    shutil.copy2(HERE / 'PC-TEST-CHECKLIST.md', docs / 'PC-TEST-CHECKLIST.md')
    lic = docs / 'licenses'
    license_docs.copy(root, lic)
    # The bundled fonts are compiled into assembly.exe; their licences travel with it.
    fonts = lic / 'fonts'
    fonts.mkdir()
    for d in ('assets/fonts', 'assets/fonts/emoji', 'assets/fonts/library'):
        for p in sorted((root / d).glob('*.txt')):
            shutil.copy2(p, fonts / p.name)
    if helper.is_file():
        deno = root / 'crates/script-engine/vendor/deno'
        (lic / '3d-helper').mkdir()
        shutil.copy2(deno / 'LICENSE.md', lic / '3d-helper/LICENSE-deno.md')
        shutil.copy2(deno / 'ATTRIBUTION', lic / '3d-helper/ATTRIBUTION-deno')
    print(f'staged {out} ({"with" if helper.is_file() else "without"} the 3D helper)')


def ident(prefix, rel):
    return prefix + hashlib.sha1(rel.encode()).hexdigest()[:20]


def wxs(stage_dir, version, icon):
    """WiX v3 schema as wixl reads it. Per-user package (no UAC prompt): installs into
    %LOCALAPPDATA%\\Programs\\Assembly Pro Engine, puts that folder on the user's PATH and adds a
    Start-menu shortcut that runs `install.ps1 -SetupReplay` (nothing is downloaded during install)."""
    if not (stage_dir / CLI_EXE).is_file():
        sys.exit(f'engine_layout: {stage_dir} has no {CLI_EXE}')
    q = quoteattr
    lines = []
    comps = []

    def walk(d, depth):
        pad = '  ' * depth
        for p in sorted(d.iterdir(), key=lambda p: (p.is_dir(), p.name)):
            rel = p.relative_to(stage_dir).as_posix()
            if p.is_dir():
                lines.append(f'{pad}<Directory Id="{ident("d", rel)}" Name={q(p.name)}>')
                walk(p, depth + 1)
                lines.append(f'{pad}</Directory>')
                continue
            cid = ident('c', rel)
            fid = 'CliExe' if rel == CLI_EXE else ident('f', rel)
            comps.append(cid)
            lines.append(f'{pad}<Component Id="{cid}" Guid="*">'
                         f'<File Id="{fid}" Name={q(p.name)} Source={q(str(p))} KeyPath="yes"/></Component>')

    walk(stage_dir, 6)
    refs = '\n'.join(f'      <ComponentRef Id="{c}"/>' for c in comps)
    body = '\n'.join(lines)
    return f'''<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by packaging/windows/engine_layout.py from the staged folder; do not edit. -->
<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">
  <Product Id="*" Name="{NAME} (beta, untested)" Manufacturer="{MANUFACTURER}" Version="{version}" Language="1033"
      UpgradeCode="{UPGRADE_CODE}">
    <Package InstallerVersion="500" Compressed="yes" InstallScope="perUser"
        Description="{NAME} command line for Windows x64. Beta, untested on Windows. Unsigned."/>
    <MajorUpgrade AllowSameVersionUpgrades="yes" DowngradeErrorMessage="A newer version of {NAME} is already installed."/>
    <Media Id="1" Cabinet="engine.cab" EmbedCab="yes"/>
    <Icon Id="EngineIcon.ico" SourceFile={q(str(icon))}/>
    <Property Id="ARPPRODUCTICON" Value="EngineIcon.ico"/>
    <Property Id="ARPCOMMENTS" Value="Windows: beta, untested. Command line only (no desktop app)."/>
    <Property Id="ALLUSERS" Value="2"/>
    <Property Id="MSIINSTALLPERUSER" Value="1"/>
    <Directory Id="TARGETDIR" Name="SourceDir">
      <!-- Per-user install (ALLUSERS=2 + MSIINSTALLPERUSER=1): ProgramFiles64Folder resolves to
           %LOCALAPPDATA%\\Programs, so no administrator prompt. -->
      <Directory Id="ProgramFiles64Folder">
          <Directory Id="INSTALLFOLDER" Name="{NAME}">
{body}
            <!-- The install folder on the user's PATH (removed again on uninstall). -->
            <Component Id="UserPath" Guid="*">
              <Environment Id="PathEntry" Name="PATH" Value="[INSTALLFOLDER]" Action="set" Part="last" System="no" Permanent="no"/>
              <RegistryValue Root="HKCU" Key="Software\\{MANUFACTURER}\\{NAME}" Name="InstallFolder" Type="string" Value="[INSTALLFOLDER]" KeyPath="yes"/>
            </Component>
          </Directory>
      </Directory>
      <!-- Replay needs Node.js + a browser download; the user starts that step (never the installer). -->
      <Directory Id="ProgramMenuFolder">
        <Component Id="SetupReplayShortcut" Guid="*">
          <Shortcut Id="SetupReplay" Name={q(SETUP_REPLAY_SHORTCUT)}
              Description="Set up assembly replay: checks for Node.js, installs the capture tools and their browser"
              Target="[System64Folder]WindowsPowerShell\\v1.0\\powershell.exe"
              Arguments="-NoExit -ExecutionPolicy Bypass -File &quot;[INSTALLFOLDER]install.ps1&quot; -SetupReplay"
              WorkingDirectory="INSTALLFOLDER" Icon="EngineIcon.ico"/>
          <RegistryValue Root="HKCU" Key="Software\\{MANUFACTURER}\\{NAME}" Name="SetupReplayShortcut" Type="integer" Value="1" KeyPath="yes"/>
        </Component>
      </Directory>
    </Directory>
    <Feature Id="Main" Title="{NAME}" Level="1">
      <ComponentRef Id="UserPath"/>
      <ComponentRef Id="SetupReplayShortcut"/>
{refs}
    </Feature>
  </Product>
</Wix>
'''


def listed(wxs_path):
    """Install-folder-relative paths of every File in a wixl .wxs."""
    ns = {'w': 'http://schemas.microsoft.com/wix/2006/wi'}
    root = ET.parse(wxs_path).getroot()
    install = root.find('.//w:Directory[@Id="INSTALLFOLDER"]', ns)
    if install is None:
        sys.exit('engine_layout: no INSTALLFOLDER in ' + str(wxs_path))
    out = []

    def walk(el, prefix):
        for child in el:
            tag = child.tag.split('}')[1]
            if tag == 'Directory':
                walk(child, prefix + child.get('Name') + '/')
            elif tag == 'Component':
                for f in child.findall('w:File', ns):
                    out.append(prefix + f.get('Name'))
    walk(install, '')
    return sorted(out)


def staged(stage_dir):
    """Every staged file (the MSI installs all of them, install.ps1 included)."""
    return sorted(p.relative_to(stage_dir).as_posix() for p in stage_dir.rglob('*') if p.is_file())


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest='cmd', required=True)
    s = sub.add_parser('stage')
    s.add_argument('--root', type=Path, required=True)
    s.add_argument('--bin', type=Path, required=True)
    s.add_argument('--out', type=Path, required=True)
    w = sub.add_parser('wxs')
    w.add_argument('--stage', type=Path, required=True)
    w.add_argument('--version', required=True)
    w.add_argument('--icon', type=Path, required=True)
    w.add_argument('--out', type=Path, required=True)
    li = sub.add_parser('list')
    li.add_argument('wxs', type=Path)
    a = ap.parse_args()
    if a.cmd == 'stage':
        stage(a.root.resolve(), a.bin.resolve(), a.out.resolve())
    elif a.cmd == 'wxs':
        a.out.write_text(wxs(a.stage.resolve(), a.version, a.icon.resolve()))
        missing = sorted(set(staged(a.stage.resolve())) ^ set(listed(a.out)))
        if missing:
            sys.exit('engine_layout: .wxs and staged folder differ: ' + ', '.join(missing))
    else:
        print('\n'.join(listed(a.wxs)))


if __name__ == '__main__':
    main()
