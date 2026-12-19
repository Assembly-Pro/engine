# Web installers

The source of the one-line installers attached to every [release](https://github.com/Assembly-Pro/engine/releases):

| File | Released as | Run with |
|---|---|---|
| `install.sh.in` | `install.sh` (macOS, Linux beta) | `curl -fsSL https://github.com/Assembly-Pro/engine/releases/latest/download/install.sh \| sh` |
| `install.ps1.in` | `install.ps1` (Windows beta) | `irm https://github.com/Assembly-Pro/engine/releases/latest/download/install.ps1 \| iex` |

The release fills in two placeholders and changes nothing else: `@VERSION@` (for example `0.3.0`) and
`@BASE_URL@` (that version's download folder, `https://github.com/Assembly-Pro/engine/releases/download/v<version>`).
To check a downloaded script against this source:

```sh
sed -e 's|@VERSION@|0.3.0|g' -e 's|@BASE_URL@|https://github.com/Assembly-Pro/engine/releases/download/v0.3.0|g' \
  install/install.sh.in | diff - install.sh
```

Each script downloads this release's package for your machine, checks its SHA-256 (`install.sh`: the
package's `.sha256` file; `install.ps1`: `SHA256SUMS.txt`), then runs the package's own installer
(`core/packaging/macos-cli/install.sh`, `core/packaging/linux-cli/install.sh`, `core/packaging/windows/install.ps1`).

The Homebrew formula (`brew install assembly-pro/tap/assembly-engine`, tap
[Assembly-Pro/homebrew-tap](https://github.com/Assembly-Pro/homebrew-tap)) is generated from
`core/packaging/macos-cli/homebrew/assembly-engine.rb` by `core/packaging/macos-cli/build-release.sh`.
