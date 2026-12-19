# Assembly Pro Engine for Linux (beta)

**Linux: beta.** The command line (`assembly`) is built for 64-bit Linux on x86_64 and aarch64 (ARM64)
from the same code as the macOS and Windows builds. The aarch64 build has been tested in an Ubuntu
24.04 virtual machine; the x86_64 build has run only under Rosetta in that virtual machine, not yet on
a real x86_64 Linux machine. There is no desktop app for Linux. Expect problems and tell us about them.

Needs glibc 2.31 or newer (Ubuntu 20.04, Debian 11, Fedora 32, RHEL 9 or newer), plus the system font
libraries fontconfig and FreeType (used to find the fonts installed on the machine). Desktop Linux
already has them; on a minimal server or container install them once:
Ubuntu/Debian `sudo apt install libfontconfig1 libfreetype6`, Fedora/RHEL `sudo dnf install fontconfig freetype`.
Everything else (decoders, encoders, the bundled fonts) is built in.

## Install (same four steps as on a Mac)

```sh
tar -xzf assembly-engine-*-linux-x86_64.tar.gz        # ARM64: the linux-aarch64 download
cd assembly-engine-*-linux-x86_64 && ./install.sh      # into ~/.local, no sudo
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.profile   # new terminals find assembly
export PATH="$HOME/.local/bin:$PATH"                         # this terminal too
assembly --version
assembly doctor
claude plugin marketplace add ~/.local/share/assembly-engine/claude-code-plugin
claude plugin install assembly-pro-engine@assembly-pro-engine-local
```

Check the install: `~/.local/libexec/assembly-engine/install-check.sh`. Check the download first:
`sha256sum -c assembly-engine-*-linux-*.tar.gz.sha256`.

Other folder: `./install.sh --prefix /opt/assembly` (run it with sudo yourself if the folder is not
writable; the script never calls sudo).

## What works and what does not (beta)

| Part | Linux |
|---|---|
| Projects, editing commands, motion graphics, stills, contact sheets | works (tested, aarch64 VM) |
| Video export | software encoders (no hardware encoding on Linux) |
| Footage | built-in decoders: H.264 (8-bit 4:2:0), HEVC (incl. 10-bit), ProRes, DNxHD/HR, VP9, AV1, MJPEG, tested on Linux. Not on Linux (a Mac decodes these with its media hardware): H.264 10-bit, H.264 4:2:2 or 4:4:4, MPEG-4 Part 2; the engine asks you to convert those |
| GPU | Vulkan when the machine has a driver; otherwise the CPU renderer (same pictures, slower). Ubuntu/Debian: `sudo apt install mesa-vulkan-drivers` |
| Fonts | built-in fonts, plus `/usr/share/fonts`, `/usr/local/share/fonts`, `~/.local/share/fonts`, `~/.fonts` |
| Data folder | `$XDG_DATA_HOME/assembly-pro-engine` (usually `~/.local/share/assembly-pro-engine`); `ASSEMBLY_DATA_DIR` overrides |
| `replay` (code graphics as layers) | HTML/SVG pages: nothing to install. WebGL, video and code projects: Node.js 20+, then `~/.local/libexec/assembly-engine/install.sh --setup-replay` once |
| `media.makeOffline deleteFiles:true` | refuses (no Trash support on Linux yet); nothing is deleted. Make the media offline without `deleteFiles` and remove the files yourself |
| `assets.import` over a file you changed in the Assets folder | refuses for the same reason (on a Mac your copy goes to the Trash first); nothing is replaced. Move or rename your copy, then import again |
| 3D scene clips | not packaged for Linux yet: they show a placeholder |
| Footage analysis helper (desktop app) | not available: it needs an Apple silicon Mac, and it is not part of the command line |

## Uninstall

```sh
~/.local/libexec/assembly-engine/install.sh --uninstall     # or: ./install.sh --uninstall --prefix DIR
claude plugin uninstall assembly-pro-engine@assembly-pro-engine-local
```

This removes the engine, its launcher and docs. Your projects and the data folder
(`~/.local/share/assembly-pro-engine`) stay; delete that folder yourself if you want it gone.

## Building the release (maintainers)

`packaging/linux-cli/build-release.sh --arch x86_64` and `--arch aarch64` (cross-compiles from a Mac
with cargo-zigbuild; see the script header).
