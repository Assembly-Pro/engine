# Contributing to Assembly Pro Engine

Thanks for helping. This file covers the basics; the detailed rules for each half of the engine are
in `core/CONTRIBUTING.md`, `core/docs/rules.md`, `motion/CONTRIBUTING.md` and `motion/docs/rules.md`.

## Before you start

- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Be kind. Everyone here follows the [Code of Conduct](CODE_OF_CONDUCT.md).
- Security problems go through [SECURITY.md](SECURITY.md), not public issues.
- How issues are labeled and picked up: [TRIAGE.md](TRIAGE.md).

## Build and test

Requires Rust 1.95 or newer.

```sh
cd core
cargo build --release          # engine and the `assembly` command-line tool
cargo test -p assembly-engine # engine tests (internal crate name)
cd ../motion
cargo test                     # motion graphics crates
```

Some tests compare against reference material that is not in this repository; they print a
`SKIP` line and pass when it is missing.

## Pull requests

- One topic per pull request, with a clear description of what changes for a user or an agent.
- Add or update tests with every behaviour change.
- Run `cargo fmt` and `cargo clippy` and keep them clean.
- New commands need a description, typed parameters and a test, so agents can discover and use them.
- No new dependencies without a reason in the description. Every dependency must be MIT, Apache-2.0
  or a compatible permissive license, or MPL-2.0 used unmodified (no GPL, LGPL or AGPL dependencies,
  nothing proprietary).
- Assets (fonts, images, sounds) need an open license and an entry in ATTRIBUTION.md.

## License of contributions

Assembly Pro Engine is open source under AGPL-3.0 ([LICENSE](LICENSE)), with a plug-in exception
([LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)): effect plug-ins that use only the WebAssembly
plug-in interface do not have to be AGPL. A change to that interface (`motion/docs/plugins.md`) changes
what the exception covers, so say so in the pull request.

By sending code you agree it's under MIT or Apache-2.0. Nothing to sign.

Changes to the project file format specification (`core/docs/format/`) are published under Apache-2.0
with the rest of that folder.
