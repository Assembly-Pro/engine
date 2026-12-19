# Contributing to Assembly Pro Engine

Thanks for helping. Before you start:

1. Read **[docs/rules.md](docs/rules.md)**. Its rules are absolute. In particular: no third-party assets of any
   kind, every asset openly licensed with an attribution sidecar, no GPL/LGPL code, and ffmpeg only
   as an external test oracle.
2. **Never crash.** A crash loses someone's work, so this rule outranks feature work: no `unwrap()`,
   `expect()`, `panic!`, `unreachable!`, `todo!`, `unimplemented!` or `unsafe` in production code;
   return `Result` and treat every input as hostile. See [docs/rules.md](docs/rules.md) §0.
3. Follow **[docs/contributing.md](docs/contributing.md)**: setup per OS, building and running,
   the quality gates (`cargo xtask ci`), commit conventions, and how to add commands, effects,
   transitions, codecs, panels and assets.

More reading: [docs/architecture.md](docs/architecture.md), [docs/testing.md](docs/testing.md),
[docs/agents.md](docs/agents.md).

The engine is released under AGPL-3.0-only ([LICENSE](LICENSE)), with a plug-in exception ([LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)): effect plug-ins that use only the WebAssembly plug-in interface do not have to be AGPL; a change to that interface changes what the exception covers, so say so in the pull request. By submitting a contribution you agree it is licensed under MIT OR Apache-2.0 (the license of the upstream base), which lets the project ship it under the AGPL and in other products. Nothing to sign.
