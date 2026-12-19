# Motion graphics: start here

A motion graphic is a clip on the timeline that holds a composition of layers (text, shapes, solids, footage,
nested compositions). Build it once; then every revision edits that project in place (see "Revisions"), never a rebuild.

## The loop
1. `podcast.graphic.new {name, duration: s, time?: ticks}` -> `{item, clip}`. Keep both ids.
2. `podcast.graphic.command {item, compPath?, commands: [{id, params}, ...]}`: send every layer command of one
   step in ONE call. It is one undo step; `results` come back in order (`{layer}` for new layers).
3. Read back: `assistant.inspectGraphic {id: clip}` (about 1 KB: layers, text, fonts, colors, keys) or
   `podcast.graphic.inspect {item, compact: true}` (every comp, layers flat with `comp`, keyed props by name;
   `layer` adds one layer's props). Never the default `podcast.graphic.inspect` (raw, 30 KB to 2 MB).
   Whole graphic as one document: `podcast.graphic.fromSpec {spec}` builds it in one call (docs/comp-spec.md);
   `podcast.graphic.toSpec {item}` reads it back (hex colors, sizes, keys, expressions).
4. Check with text first: `qc.motion {item, markers?: true}` lists off-frame, title-safe, tiny, overlapping or
   low-contrast text, missed cues and blank frames; `layout: true` adds the layers on screen at `times` as text
   (`@t: Name [x,y wxh] opacity% "text"`). Then look once: `file.exportStills {times: [s...]}` renders
   every moment and one contact sheet in one call (project must be saved; look at the sheet). Fix, check again.
   In Chat, steps 2-4 differ: see "In Chat" below.

## In Chat
- One step = one `do podcast.graphic.command` with `target.item` and inputs `{commands: [{id, params}, ...]}`
  (one Undo). `do graphic:<id>` runs a single layer command with the same inputs.
- Read back with `look graphic` (`assistant.inspectGraphic`); look with `look frame` (`assistant.frameGrab {time}`).
  Don't use the file export for checks in Chat: it leaves the app and always asks the user.

## Layer commands (inside `commands`)
- `layer.newText {text, name?, position: [x,y], size, fill, font?, style?, box?: [x,y,w,h]}`
- `layer.newShape {kind: rect|rounded|ellipse|star|polygon|none, name?, size: [w,h], position, fill?, stroke?, strokeWidth?}`
- `layer.newSolid {name?, color, width?, height?}` · `layer.newNull {name?}` · `layer.newAdjustment {name?}`
- `shape.newPath {layer, vertices: [[x,y]...], closed?, fill?, stroke?, strokeWidth?, space?: comp|layer}` (custom shapes; start from `layer.newShape {kind: "none"}`)
- `layer.setText {layer, text?, font?, style?, size?, fill?, tracking?, range?: [start,end]}`
- `prop.set {layer, path, value}` · `prop.addKey {layer, path, time: s, value}` · `prop.setExpression {layer, path, expression}`
- `prop.animate {layers, path, keys: [[t, v]...], ease?: easy|in|out|hold|cubic-bezier(..), stagger?: s}` keys many
  layers eased in one command (`props: {path: keys}` for several properties). From a web page: `guide.motion {topic: "webpage"}`
- `layer.newGrid {name, rows, cols, cell: [w,h], gap?, position?, kind?: rect|rounded|ellipse, fill?: color|[colors]|[[row colors]...], per?: row|col|cell|grid, text?: [values]|[[row values]...], ...}`
  a diagram, table or list (cols: 1) in ONE command: shapes `{name} row 1`... (per row by default), texts `{name} r1c1`
- `comp.new {name, width?, height?, duration?, background?}` -> `{comp, layer}`: a nested comp in one command
- `layer.timing {layers, in?: s, out?: s}` · `layer.sequence {layers, duration?, overlap?}` · `layer.arrange {layers, to: front|back}`
- `layer.align {edge: left|hcenter|right|top|vcenter|bottom, layers, to?: titleSafe}` · `layer.transform {op: center|fit, layers}`
- `layer.precompose {layers, name, mode: "move"}` -> `{comp, layer}` · `layer.addItem {item}` (place a comp or footage)
- `layer.setParent {layers, parent}` · `layer.setTrackMatte {layer, matte, kind?: alpha|luma}` · `layer.addMask {layer, shape: rect|ellipse, rect: [x,y,w,h]}`
- `effect.apply {effect: "Gaussian Blur", layers}` · `layer.style.dropShadow {layers}` · `layer.applyTextPreset {layer, preset: typewriter|fadeUpCharacters|blurIn|...}`
- `layer.newFinish {}` (grade, glow and grain over everything) · `edit.duplicate {layers}` · `edit.clear {layers}` · `layer.rename {layer, name}`
- Code layers are the last resort, only for what these commands and effects can't do: read `code.guide` first.

Full list with params: `podcast.graphic.commands {area?: "layer"|"keys"|"prop"|..., query?, compact: true}`.

## Names, paths and units
- Layers: by id, by exact, case-sensitive layer name (`"Plate"`, not `"plate"`) or `"#n"` (1 = top). Name every layer you make.
  In `layers`, `"Name*"` is every layer whose name starts with Name (oldest first) and `[a, b]` is a group:
  `prop.animate {layers: ["Px row*"], stagger: 0.1}` staggers rows; `[["Px r1c*"], ["Px r2c*"]]` keys each row's texts together.
- Property paths: readable names, any spelling (case, spaces, punctuation ignored), no uid lookups:
  `transform/position`, `transform/scale`, `transform/rotation`, `transform/opacity`, `transform/anchorPoint`,
  `transform/pointOfInterest`, `camera/zoom`, `effects/Gaussian Blur/Blurriness`, `effects/#1/...`, `masks/1/path`.
  A path tail finds the one property ending with it: `fill/color`, `stroke/width`, `sourceText`. Ambiguous or
  wrong paths are errors listing the valid names. A second item with the same name is `name#2`; `@uid` works too.
- Units: composition pixels from the top-left (1920x1080 unless the graphic says otherwise); scale in percent
  `[x,y]`; rotation in degrees; opacity 0-100; colors `"#rrggbb"`; key and layer times in seconds from the
  graphic's start. Timeline times (`time` of `podcast.graphic.new`) are ticks: 254016000000 per second.

## Nested compositions
`layer.precompose` returns `{comp, layer}`. Edit inside with `compPath: [layer]` on the outer call: the nested
LAYER ids from the root down (not comp ids, not names). A new empty comp:
`comp.new {name, width?, height?}` (same `{comp, layer}`). Reuse a comp with `layer.addItem {item: comp}`.
`assistant.inspectGraphic` lists nested layers flat with no compPath: keep the `{comp, layer}` and pass
`compPath` yourself ("Unknown composition layer"
means it is missing).

## 3D layers (2.5D: parallax, camera moves, lights)
Cameras, lights, depth of field, shadows, per-character 3D text: read `guide.motion {topic: "3d"}` first.

## Gotchas
- Outline-only shape: `layer.newShape {..., stroke, fill: false}` (without `fill: false` it always adds a Fill).
- `keys.easyEase` eases the SELECTED keys: put `keys.selectAll {layers}` right before it, or use `prop.animate`.
- Scale from an edge: set `transform/anchor` to that edge (layer space, e.g. `[-w/2, 0]`) and move `position` with it.
- New layers go on top: `layer.arrange {to: "back"}` for backgrounds.
- Don't invent a look: use the show's colors and fonts, or ask.

## On a voice-over: cue graphics to the narration, not to seconds
1. `markers.fromTimings {path}` (timings JSON, SRT, WebVTT): chapter markers `c1`, `c2`... and sentence markers
   `s1`, `s2`... in one call; returns each chapter's ref, start and sentences.
2. `podcast.graphic.new` / `podcast.graphic.fromSpec` / `timeline.place` take `at: "marker:c3"` (+ `offset` s)
   and `until: "marker:c3:end"` (or `"marker:s14"`, `"marker:s14:end-0.5"`).
3. "Cut chapter 4 to 30 s": ONE `sequence.rippleDelete {from: "marker:s31", to: "marker:s33"}` removes those
   sentences on every track and moves all later clips, graphics and markers up. Never re-time by hand.
4. New timings: `markers.fromTimings {path, replace: true}` then `timeline.reflow {}`.

## Worked example: a lower third that slides in (2 calls)
```json
{"id":"podcast.graphic.new","params":{"name":"Lower third","duration":5}}
{"id":"podcast.graphic.command","params":{"item":ITEM,"commands":[
 {"id":"layer.newShape","params":{"name":"Plate","kind":"rounded","size":[720,140],"position":[460,900],"fill":"#101418"}},
 {"id":"layer.newText","params":{"name":"Name","text":"Maya Ortiz","position":[460,915],"size":64,"fill":"#ffffff","style":"Bold"}},
 {"id":"prop.addKey","params":{"layer":"Plate","path":"transform/position","time":0,"value":[-400,900]}},
 {"id":"prop.addKey","params":{"layer":"Plate","path":"transform/position","time":0.6,"value":[460,900]}},
 {"id":"prop.addKey","params":{"layer":"Name","path":"transform/opacity","time":0.3,"value":0}},
 {"id":"prop.addKey","params":{"layer":"Name","path":"transform/opacity","time":0.8,"value":100}},
 {"id":"keys.selectAll","params":{"layers":["Plate","Name"]}},
 {"id":"keys.easyEase","params":{}}]}}
```
Then one still at 1 s to check it.

## Revisions: edit the saved project, don't rebuild it
A note changes a few properties; edit them, keep everything else. A generator script is optional: don't rerun it.
1. Ids: `project.summary {}` first (graphics with item id + text, the last session's `project.notes.set` notes). Read: `podcast.graphic.toSpec {item}` (find the
   layer, color or key time) or `podcast.graphic.inspect {item, compact: true}`.
2. ONE `podcast.graphic.command` with only what the note names (CLI: `--project p.assembly --save exec`):
   text, size, text color `layer.setText`; a static value `prop.set`; a keyed value `prop.addKey` at that
   key's time (replaces it, keeps its ease); retime `keys.select {keys: [{layer, path, time}]}` then `keys.move {delta}`.
3. `qc.motion {item, layout: true, times}` (it flags a longer title that no longer fits), then one still.
"Name bigger, accent orange" is one call: `{"item": 8, "commands": [{"id": "layer.setText", "params": {"layer":
"LT Name", "size": 100}}, {"id": "prop.set", "params": {"layer": "LT Accent", "path": "fill/color", "value":
"#ff7a00"}}]}`. Reordering (sort 5 bars) took 2 calls, ~40 commands: new x per layer, then shift keys and expression times.
