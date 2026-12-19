# Agents: MCP setup, conventions, control channel

Details behind [agents.md](agents.md) (start there). Moved out of agents.md on 2026-11-20 (setup, conventions) and 2026-11-21 (server and tools) so the first read stays short.

## 1. MCP server

`assembly mcp` serves MCP on stdio. It has two modes:

| Mode | Command | What it drives |
|---|---|---|
| Headless | `assembly mcp --demo` or `--project p.assembly` (neither = empty project) | an in-process engine session, no window |
| Bridge | `assembly mcp --bridge 127.0.0.1:9876` | a running editor listening on that control port (the desktop editor is a separate product, not in this repository) |

MCP setup for Claude Code and other clients: [MCP setup](#mcp-setup) below.

### Tools

| Tool | Modes | Purpose |
|---|---|---|
| `command_list` | both | every command: id, label, menu, shortcut, params, enabled now (`filter`, `enabled_only`, `area`: id prefix, `compact`: id and params only) |
| `command_run` | both | run a command `{id, params}`; edits are undoable |
| `command_batch` | both | run several commands in order `{steps: [{id, params}], stop_on_error}` → `{completed, failed, results}` |
| `doc_inspect` | both | the project tree and the active sequence in one call (`project_inspect` + `sequence_inspect`) |
| `render_preview` | both | same as `render_frame` |
| `project_inspect` | both | bins and items with ids, types, durations; active sequence |
| `sequence_inspect` | both | the active sequence: tracks, clips (ticks and frames), effects, transitions, markers, playhead, selection; `compact: true` = a much smaller read in seconds (clips, gaps, changed or keyed effect params, markers, caption counts) |
| `media_import` | both | import files by absolute path (`text`, one path per line) |
| `render_frame` | both | PNG of the program frame at `seconds` (headless renders; bridge screenshots the Program monitor) |
| `ui_inspect` | bridge | UI state: tool, workspace, panels, zoom, playback, fps |
| `ui_elements` | bridge | on-screen interactive elements with id, label and rect (`prefix` filter) |
| `ui_click` | bridge | click by `id` or `x`,`y`; `button`, `count`, `modifiers` |
| `ui_drag` | bridge | press–move–release between points or element ids |
| `ui_key` | bridge | key or shortcut: `Space`, `Cmd+K`, `Shift+Delete` |
| `ui_type` | bridge | type text into the focused field |
| `ui_screenshot` | bridge | PNG of the window or one `panel` |
| `ui_control` | bridge | call any control-channel method directly (`ui.set`, `ui.scroll`, `ui.timeline.locate`, …) |

Typical loop: `project_inspect` / `sequence_inspect` → get ids → `command_run` → `render_frame` or
`ui_screenshot` → look at the result → `edit.undo` if it's wrong.

## MCP setup

**Claude Code.** The repository's `.mcp.json` registers both servers (`assembly-engine` = bridge,
`assembly-headless` = demo). Both point at `target/release/assembly`, so build it first:

```sh
cargo build --release -p assembly
claude                                           # approve the project MCP servers when asked
```

The headless server needs nothing else; the bridge server needs an editor listening on port 9876.

To register the server by hand, or for another MCP client, use the absolute binary path:

```sh
claude mcp add assembly-headless -- /abs/path/to/engine/target/release/assembly mcp --demo
```

```json
{ "mcpServers": { "assembly-engine": { "command": "/abs/path/assembly", "args": ["mcp", "--bridge", "127.0.0.1:9876"] } } }
```

### Conventions

The server follows a few conventions that make it predictable for agents. They are not
Assembly Pro Engine-specific: the sibling craft apps' MCP servers can follow the same ones, so an agent that has
driven one app can drive the others.

- **Core tools.** `command_list`, `command_run`, `command_batch`, `doc_inspect` and `render_preview`
  work in both modes. The Assembly Pro Engine tools above stay as they are.
- **Titles and annotations.** Every tool has a `title` and the four MCP hints (`readOnlyHint`,
  `destructiveHint`, `idempotentHint`, `openWorldHint`), so a client can let the read-only tools
  (lists, inspects, renders, screenshots) run without asking and ask before edits. When you add a
  tool, set them in its `#[tool(...)]` attribute; a test checks every listed tool.
- **Strict arguments.** An unknown tool argument is a JSON-RPC `-32602` error that names it and the
  accepted ones (`unknown argument "filtr" for command_list; expected: enabled_only, filter`), not a
  silently ignored key. `command_run.params` goes to the command unchanged.
- **Errors.** A failing command is an `isError` result with the engine's message. A line that is not
  JSON gets a `-32700` parse error (id `null`) and the server keeps serving. A command that panics is
  reported as `internal error: …`, and the session stays usable.
- **Command params** (every surface: UI, CLI, control channel, MCP). `Session::execute` checks params
  against the command's `params` doc before running it (`crates/engine/src/param_check.rs`). Params
  that are not a JSON object are refused (`invalid parameters for \`<id>\`: params must be a JSON
  object such as {...}`). A key the doc does not name, a value of another type than the doc says or a
  number outside a documented `lo..hi` range runs with `paramWarnings` in the result (`unknown param
  \`secnds\` ignored; did you mean \`seconds\`?`, `\`seconds\` should be a number (f64), got string
  "3"; the command may ignore it`); when the command fails, the same notes end the error. They are
  warnings because some docs are looser than the commands (an `id` may be a string). An unknown
  command id names the closest id. A failed command leaves no undo step (an edit it made before
  failing is rolled back); when the call names a clip or item id that does not exist, the error lists
  the nearest valid ids and the read that lists them. The message is the same on the CLI (`run`:
  `{"line","id","ok":false,"error"}`), the control channel (`{"id","ok":false,"error"}`) and MCP
  (`isError` text). `tests/command_fuzz.rs` holds every command to this.
- **Missing media.** Headless renders (`render`, `render_frame`, `file.exportStills`,
  `file.exportMedia`) draw the offline slate for missing files and return a `warning` naming them and
  `media.relink`.
- **Resources.** `assembly://document` (the project tree and active sequence, as `doc_inspect`) and
  `assembly://commands` (the command catalog, as `command_list`), both `application/json`. For MCP
  2026-07-28 clients such as current Claude Code, list and read results carry the `ttlMs` and
  `cacheScope` hints that revision requires.

### Long exports: progress and cancellation

`command_run {"id": "file.exportMedia", "params": {…, "wait": true}}` in headless mode blocks until
the file is written. It uses the MCP progress and cancellation utilities, so a client can show
progress and stop it:

- The export runs as the same background job `jobs.list` shows. The session is locked only for short
  polls, so other requests (`ping`, `doc_inspect`, `jobs.list`, …) are answered while it encodes.
- With `"_meta": {"progressToken": T}` on the `tools/call`, the server sends
  `notifications/progress` `{progressToken: T, progress: <frames done>, total: <frames>, message:
  <job status>}` at most every 100 ms while frames advance. Without a token it sends none.
- `notifications/cancelled` for the request stops the encode at the next batch (`jobs.cancel`),
  deletes the partial output (the movie, or the frames and caption sidecar written so far) and sends
  no response, as the MCP cancellation utility asks.
- Without `wait` the command returns `{job, path}` at once, as before: poll `jobs.list` and stop it
  with `jobs.cancel`. Other exports (`file.exportFrame`, interchange formats, …) finish quickly and
  ignore the token. Bridge mode forwards the call unchanged; the app shows its own progress.
- The app has no speech to text: transcripts come from outside (an analysis plug-in or a service
  such as Deepgram) and are imported with `transcript.set` ([transcripts.md](transcripts.md)).

## 2. Control channel

`assembly-pro --control 9876` (or `ASSEMBLY_CONTROL_PORT=9876`) listens on `127.0.0.1` only. Send one
JSON request per line and get one JSON reply per line. Full method table:
[control-protocol.md](control-protocol.md).

```jsonc
{"id":1,"method":"engine.commands"}
{"id":2,"method":"engine.execute","params":{"command":"file.openDemoProject"}}
{"id":3,"method":"engine.execute","params":{"command":"playhead.set","params":{"seconds":2}}}
{"id":4,"method":"engine.execute","params":{"command":"sequence.addEdit"}}
{"id":5,"method":"engine.execute","params":{"command":"effects.apply","params":{"effect":"Gaussian Blur"}}}
{"id":6,"method":"ui.elements","params":{"prefix":"tools."}}
{"id":7,"method":"ui.click","params":{"id":"tools.Razor"}}
{"id":8,"method":"ui.key","params":{"key":"Cmd+Z"}}
{"id":9,"method":"ui.screenshot","params":{"path":"/tmp/timeline.png","panel":"Timeline"}}
```

Replies look like `{"id":4,"ok":true,"result":{"cuts":2}}` or `{"id":7,"ok":false,"error":"…"}`.
Minimal client:

```python
import json, socket
s = socket.create_connection(("127.0.0.1", 9876)); f = s.makefile("rw")
def call(method, **params):
    f.write(json.dumps({"id": 1, "method": method, "params": params}) + "\n"); f.flush()
    return json.loads(f.readline())
print(call("engine.execute", command="sequence.inspect"))
```

Notes:

- Time is in ticks (254 016 000 000 per second). Commands also accept `seconds`, `frame` or
  `timecode`.
- `engine.execute` also runs UI-only commands (`tool.razor`, `playback.toggle`,
  `window.workspace.color`, `window.panel.<name>`).
- Element ids come from the previous frame. If an element is missing right after a layout change,
  the app retries on later frames before giving up.
- Without a window, `assembly run script.jsonl` (lines of `{"id":"…","params":{…}}`) runs the
  same commands headlessly. See §2b for the rest of the CLI.
