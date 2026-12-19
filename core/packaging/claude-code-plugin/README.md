# Assembly Pro Engine for Claude Code

One install gives Claude Code a skill for the Assembly Pro Engine: when to use it and how to drive the
`assembly` command line the way it works best. Claude cuts, captions and revises footage with one-call
builders, makes each revision note one call, and leaves a project note for the next session. Everything it
makes is a project file you can open and revise.

## 1. Install

You need the engine on your PATH as `assembly` (the macOS package: `packaging/macos-cli`; Linux, beta: `packaging/linux-cli`). Check it:

```sh
assembly --version
```

Then add this folder as a local plugin marketplace and install the plugin:

```sh
claude plugin marketplace add ./packaging/claude-code-plugin
claude plugin install assembly-pro-engine@assembly-pro-engine-local
```

To try it for one session without installing, start Claude Code with the folder instead:

```sh
claude --plugin-dir ./packaging/claude-code-plugin
```

## 2. First prompt

Start Claude Code in a folder with a few phone clips and their transcripts, and paste:

"Cut these clips into a 30-second vertical video with captions and a title. Don't export a video."

Claude reads one job page (`assembly exec guide clips`), builds the cut in one script, checks it with
`qc.review` and saves the project. A note later ("make the captions bigger") is one `apply` call.

## 3. Check that it worked

- The skill list shows `assembly-pro-engine:assembly-engine` and `assembly-pro-engine:assembly-shorts`.
- The folder holds a project file (`*.assembly`), its project note (`*.assembly.md`) and a small review sheet.

## Files

| File | What it is |
|---|---|
| `.claude-plugin/plugin.json` | plugin manifest |
| `.claude-plugin/marketplace.json` | local marketplace, so the folder installs with `claude plugin install` |
| `skills/assembly-engine/SKILL.md` | when to use the engine, the build / note loop and the rules |
| `skills/assembly-shorts/SKILL.md` | shorts only: picking the moment, hook and ending, the vertical layout page, the thumbnail |
| `.claude-plugin/icon.png` | plugin icon: the Assembly Pro mark, 1024 px square PNG (the listing keeps the first icon submitted) |

The engine also has an MCP server (`assembly mcp`, see `docs/agents-mcp.md`). The plugin does not start it:
the command line's `run`, `apply` and project note are the measured path.

License: AGPL-3.0-only, like the engine. Upstream credits: see the engine's `NOTICE`.
