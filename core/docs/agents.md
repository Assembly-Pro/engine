# Agents

How an AI agent drives the engine from the shell. Every command is one `assembly` call; output is JSON.

## Start here

Coming back to a saved project (a revision note, a new session): read `<p>.assembly.md` next to it first, the
project note the engine rewrites on every save: your notes (`project.notes.set`), one working example per command
used on this project, how the outputs were made, and the timeline (timeline range, source range, first ... last
words). It replaces `--help`, `commands`, `describe` and the guides: skip them. Next day: search once
(`exec transcript.search "few words"`: source seconds and where the moment sits on the timeline), then act. Clip
ids and edit lists: `exec project.summary`. (`--help`, `commands` and `guide` name the project they find in the folder.)

Starting a job: run `assembly exec guide`: a short list of jobs (one long talk, interview with a camera per person, many clips
or takes, shorts from a long video, narration with graphics, revising, looks). Then `exec guide <job>`: one page
that is enough to do that whole job with the high-level commands. Read nothing else unless the page sends you.
**Graphics are code.** Titles, title cards, lower thirds, hooks, end cards, charts and diagrams have no built-in
looks: design every one fresh for this video (type, colour, layout and motion that fit its footage, brand and tone)
as code (an HTML page) and place it with `replay` ([replay.md](replay.md); example in `exec guide looks` and
[agents-reference.md](agents-reference.md#titles-and-cards-are-code)); to fix one, edit the code and `replay` it again:
it replaces the earlier clip in place (`--new` adds another copy). Captions are the built-in exception:
`transcript.createCaptions` / `captions.add` come out in a finished look for the frame; keep it. If your tool can export SVG or Lottie, prefer that: it comes in editable
(Python charts: one SVG per frame, [replay-formats.md](replay-formats.md#python-graphics)). If something fails (missing
browser, Node, ffmpeg), run `assembly doctor` first: it says what is there and what to fix, and which
GPU exports render on (stills always render on the CPU). An export file only appears at its path once it is complete
(it is written as a hidden `.<name>.partial` next to it); a command killed mid-way (exit 137, e.g. out of memory)
says so in one `assembly:` line on stderr with what to do, and the same export can simply be run again.
Lottie/SVG/PSD/PDF (and .ai/.eps) files come in as editable layers: `exec graphics.import path=/abs/logo.json`
(one graphic at the playhead; the answer counts shape/text/picture layers and lists what stayed flat).
3D model files (.glb, .gltf, .obj): `exec scene3d.import path=/abs/model.glb place=true` makes a 3D clip with an
orbiting camera; `exec scene3d.reload item=N`, then key the camera with `scene3d.keyframe {item, control: orbit |
elevation (degrees) | distance (1 = fits the frame) | fov, frame, value}`. An .obj brings its .mtl materials and
textures; a missing file is named in the answer's `warnings`. A three.js page is a page: `replay` it.

The loop, for any job: one `run` script builds it (`run --check` first, then `--save-as /abs/p.assembly run build.txt`;
lines are `id key=value ... as=name` or JSON), check with `qc.review {times?, target?, sheet: true}`
(text verdict + ONE small sheet, written not shown; look only if an issue needs eyes), revise the saved project with small scripts starting from `project.summary`, end each with
`project.notes.set`. Common notes are one call each (`exec guide revise`; agents-reference.md, "Common revision
notes"). Never export a video file unless asked; stills are fine.

```sh
assembly commands razor                 # commands whose id or label has the word: id + params
assembly describe timeline.razor        # one command's params
assembly --project /abs/p.assembly --save exec timeline.razor seconds=3.5
```

More, only when needed: compact reads, the checks in detail, filtering the command catalog and the full CLI
reference (`run` references, `--check`, `--continue`) are in [agents-reference.md](agents-reference.md); transcript commands in [transcripts.md](transcripts.md); the MCP server and its tools in
[agents-mcp.md](agents-mcp.md).

## Sharing how a project was made

`assembly share /abs/p.assembly` writes one file that shows how the project was made, for its maker to send to
someone: every prompt, every step the agent took (tool and input, never its output), token use per model,
working time, the computer, the project file and its note. The prompts and token counts come from the AI tool's
own session logs (Claude Code, Codex) that name the project; `--session log.jsonl` picks them by hand.
`--prompts-only` writes one Markdown file instead of a zip; `--with-footage` adds the media files. It shows what it
will write and asks first (`--yes` skips the question), removes API keys and the home folder path, makes no AI
call and uploads nothing.
