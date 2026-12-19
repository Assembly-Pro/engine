# Contributing to Assembly Pro Engine

Thanks for helping. Please read [docs/rules.md](docs/rules.md) first: its rules on assets and clean-room
work apply to everyone, people and AI agents alike, and they are not negotiable.

## Setup

You need [Rust](https://rustup.rs/) 1.95 or newer.

```sh
cargo test --workspace
cargo xtask ci                           # what every commit must pass
```

## Ground rules

- **Clean room.** Work from the reference motion graphics app's public documentation and its observable behaviour only.
  Never use third-party artwork, presets or code, and never copy GPL/LGPL/AGPL code.
- **Every asset is attributed.** Add a `.attribution` sidecar and an [ATTRIBUTION.md](ATTRIBUTION.md)
  row; `cargo xtask assets` checks it.
- **Layering.** Nothing below the interface layer depends on UI or OS crates; see
  [docs/architecture.md](docs/architecture.md).
- **Everything is a command.** New features are engine commands with an id, label, menu path,
  shortcut and parameters, so the UI, the CLI and the MCP server get them at once. Interactive
  widgets register an automation id.
- **Never crash.** Non-test code returns errors instead of panicking: no `unwrap()`, `expect()`,
  `panic!`, `unreachable!`, `todo!`, `unimplemented!` or `unsafe`, checked indexing and arithmetic on
  input-derived values, and a regression test with every crash fix. See the "Never crash" section of
  [docs/rules.md](docs/rules.md).
- **Tests with every change**, and green `cargo xtask ci` before every commit. One task per commit.

## How to add…

- **An effect:** add an `EffectSpec` in `crates/effects` (the reference motion graphics app display name, category, parameters
  with the reference motion graphics app's names, defaults and ranges) and its render function, with a determinism test and a
  behaviour test. If it reads the clock directly, add it to `TIME_DEPENDENT`.
- **A command:** register it with `cmd!` in `crates/engine/src/commands/`, place it in the menu
  tree in `crates/engine/src/menus.rs`, and test it including undo.
- **A panel or dialog:** `crates/ui-egui/src/panels/`; look at the result with the headless
  snapshot tool described in [docs/testing.md](docs/testing.md).

## Talk to us

Questions, ideas and bug reports are welcome in GitHub issues.

## License of contributions

The engine is released under AGPL-3.0-only ([LICENSE](LICENSE)), with a plug-in exception ([LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)): effect plug-ins that use only the WebAssembly plug-in interface do not have to be AGPL; a change to that interface changes what the exception covers, so say so in the pull request. By submitting a contribution you agree it is licensed under MIT OR Apache-2.0 (the license of the upstream base), which lets the project ship it under the AGPL and in other products. Nothing to sign.
