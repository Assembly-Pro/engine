# Comp specs: a whole motion graphic as one document

A comp spec is one compact JSON document holding a native motion graphic: its root composition,
every composition nested in it, their layers, properties, keys, effects, masks, text styles and
3D attach links. An agent reads it with one command, edits the text, and writes it back with one
command (one undo step), instead of learning the command list and issuing dozens of small calls.

| Command | Params | Returns |
|---|---|---|
| `podcast.graphic.toSpec` | `item?` (the selected graphic), `compPath?` (root-to-child precomp layer ids: the spec of that nested composition) | `item`, `revision`, `spec` |
| `podcast.graphic.fromSpec` | `spec`; `item?` (the graphic to change; without it a new graphic is placed at the playhead or `time` ticks, named `name` or after its root); `compPath?` (write back a nested composition's spec: the same path `toSpec` was given); `mode?` `replace` (default) or `merge`; `expectedRevision?`; `metadata?` (an object of project item metadata fields, as `metadata.set {fields}` takes them: set on the graphic's item in the same undo step as the layer change, for an edited or a new graphic) | `item` (+ `clip` for a new graphic), `changed` |

The engine half is the motion engine's `comp_spec` module (`to_spec`, `from_spec`, `merge`).

Action tree: the two rows in `crates/ui-egui/src/workflows_preview/assistant-actions.js` (and
the graphics count, 243 -> 245) were copied from a run of the Assembly Pro app repository's
`generate-action-tree.mjs` against this branch. The bundle on the base was
already stale (that run also adds 32 compose-3d / scene3d rows), so only these rows were taken;
regenerate it whole when this lands.

## What a spec holds

Everything is written as its **difference from a fresh one of the same kind**: a layer from what a
new layer of its kind holds, an effect from its defaults, a shape item from what Add ▸ (item)
makes. A spec carries only what was authored.

- `format` (`appa-comp-spec-1`), `root` (a key of `comps`), `comps`, `footage?`, `settings?`.
- A composition: `size` `[w, h]`, `fps` (number or `[num, den]`), `duration` seconds, `layers`
  (top first), plus any other composition setting that differs (`background` as hex, `markers`…).
- A layer: `name` and exactly one kind key: `text` (the text and its style: `font`, `style`,
  `size`, `fill`, `justify`…), `shape` (a list of shape items), `solid` (`color`, `size`), `comp`
  (a precomp, by name), `footage` (by name), `null`, `camera`, `light`, `scene3d`, `code` (a 2D
  code layer: `{code, why, assets?, controls_schema?, controls?}`, as `layer.newCode` stores it;
  `assets` is an absolute folder the script reads files from (`fetch`, `new FontFace(name,
  'url(font.ttf)')`, `ctx.assets.read`), which must be inside an approved import folder or next to
  the project, like footage (no `assets` = the script reads nothing); a new
  code layer needs `why` (12+ characters); without it, a script the edited graphic already has keeps
  that layer's reason, so a spec written back without `why` never erases it).
- Transform properties sit on the layer: `position`, `scale`, `opacity`, `rotation`, `anchor`…
  (match ids, or display names such as `"Anchor Point"`). Other layer settings use their native
  names: `in` / `out` / `start` (seconds), `parent`, `track_matte` and `attach` (layers by name,
  `#n` when a name repeats), `switches`, `blend_mode` (`blendMode` works too), `label`…
- A property is a value, or `{keys, value?, expr?}`. A key is `[seconds, value]`, with a third
  `ease`, `easeIn`, `easeOut` or `hold` entry (key times are layer time), or a CSS timing
  function that shapes the segment the key starts, as in CSS keyframes: `cubic-bezier(x1,y1,x2,y2)`
  (y outside 0..1 overshoots, Position too), `ease-in`, `ease-out`, `ease-in-out`, `linear`.
  Plain `ease` stays Easy Ease; CSS's `ease` is `cubic-bezier(.25,.1,.25,1)`. A CSS-eased key reads
  back as its speed/influence numbers. On a spatial property (Position, Anchor Point, other points)
  a key moves on a straight path to the next one; a key with a curved (auto-Bezier) motion path is
  written as an object `{"t": s, "v": value, "ease"?: mode, "spatial_auto": true}` (`toSpec` writes
  it so, and `fromSpec` reads it back exactly). Times are seconds, or
  an exact `"num/den"` string where a short decimal would not load back as the same frame (frame
  535 at 30 fps is `"107/6"`). Colors are `#RRGGBB`,
  2D points `[x, y]`, popups by option name (any case, or a unique start: `"round"` is Round
  Cap; CSS `"square"` is Projecting Cap), paths `{points, closed}` when they have no curves, or SVG
  path data (`"M40 220 C80 40 ..."` or `{"d": ...}`, one subpath). Text `justify` takes any case.
- `"anchor": "center"` (or `top`, `bottom`, `left`, `right`, `top-left`, `top-right`,
  `bottom-left`, `bottom-right`) puts the Anchor Point on that point of the layer's content box
  (glyph bounds for text) when the spec builds, so `position` places the box, the way a CSS flex
  box centres a title. It reads back as the computed `[x, y]`.
- Lists are arrays of `{kind: settings}`: `effects` by display name (`{"Glow": {"radius": 40}}`),
  `masks` (`{"mask": {"path": …}}`), shape items (`rect`, `ellipse`, `star`, `polygon`, `path`,
  `fill`, `stroke`, `gfill`, `gstroke`, `trim`, `repeater`, `group` with its own `contents`…).
- Anything else that differs goes under `props` by match id. Whatever has no compact form travels
  as `{"raw": <native property node without uids>}`, so nothing is dropped.
- A 3D Scene layer references its scene instead of inlining it: `"scene": {"item": 9, "layer":
  "Phone on desk"}` names the graphic and layer holding the document. New scenes are added with
  `compose3d.addSceneLayer`; textures name their composition.

## Example

```json
{"root": "Lower third", "comps": {"Lower third": {
  "size": [1920, 1080], "fps": 30, "duration": 5,
  "layers": [
    {"name": "Name", "parent": "Bar", "position": [40, -10],
     "text": {"text": "Ada Lovelace", "font": "DM Sans", "style": "Bold", "size": 64, "fill": "#ffffff"},
     "opacity": {"keys": [[0.2, 0], [0.6, 100, "ease"]]}},
    {"name": "Bar", "position": [160, 900], "Anchor Point": [-300, 0], "in": 0.1,
     "shape": [{"rect": {"size": [600, 120], "roundness": 12}}, {"fill": {"color": "#17171b"}}],
     "scale": {"keys": [[0, [0, 100]], [0.5, [100, 100], "ease"]]},
     "effects": [{"Drop Shadow": {"distance": 8}}]},
    {"name": "Badge", "comp": "Badge", "position": [1700, 900]},
    {"name": "Tint", "solid": {"color": "#000000", "size": [1920, 1080]}, "opacity": 40, "blendMode": "Multiply"}
  ]},
  "Badge": {"size": [200, 200], "fps": 30, "duration": 5, "layers": [
    {"name": "Ring", "shape": [{"ellipse": {"size": [180, 180]}}, {"stroke": {"color": "#ffd25a", "width": 6}}],
     "position": [100, 100], "rotation": {"expr": "time * 45"}}
  ]}
}}
```

## Applying a spec to a graphic

`replace` makes the graphic exactly the spec. Layers, compositions and items that keep their names
keep their ids and property uids, so `toSpec` → `fromSpec` changes nothing (`changed: false`, no
undo step) and an edited spec changes only what differs: other layers come back identical. The
root keeps its canvas, frame rate and duration on a timeline graphic: a spec with another `duration`
or `fps` keeps the graphic's and the result says so in `note` (change the length with `timeline.trim`
on the clip); another `size` is an error naming the canvas to send. `expectedRevision` is the
`revision` toSpec returned (always an integer; leave it out to skip the check). A stroke's `dashes` may be
written `[dash, gap, offset?]` or `{"dash": 20, "gap": 10}`.

`merge` applies a partial spec: compositions merge by name (`null` removes one); in `layers`, a
layer whose name exists merges into it (`{"name": "Bar", "opacity": 50}`), `"delete": true`
removes it, and new layers go on top; every other setting is a JSON merge patch (`null` clears it).
A name that matches nothing is an error (`no layer "Helo" in "Card" to merge into`) unless the
entry can be new: a layer with a kind key, a composition with a `size`. Only the first of two
layers with the same name can be merged into; rename duplicates first. `merge` needs `item`.

A nested composition's spec (`toSpec {compPath}`) goes back with the same `compPath`: only that
composition and the ones nested in it change (replace or merge). Without `compPath` it is refused
(it would replace the whole graphic). Graphics whose composition or footage names repeat are
written back whole. Locked layers (and the composition a locked precomp layer shows) must come
back unchanged, as with `podcast.graphic.command`; turning a lock off is allowed. Footage files
must already be in the project (a media item or another graphic's footage) or inside an approved
import folder; import others with `podcast.graphic.addFootage` first. Canvas sizes (4-30000 px),
rates (0.001-1000 fps), durations (above 0) and nesting (no cycles, 64 levels) are checked too.

The result goes through the same checks as any imported composition (4K, 1024 layers per
composition, 1024 items, 64 MB composition, 16 MB spec text, nesting
depth, parents, mattes, 3D scenes); errors name the layer and setting (`layer "x" has no setting
"wobble"`, `no layer "nobody" in this composition`).

## When a spec saves tokens

Measured on the phone-photo graphic (minified JSON, chars / 4 ~ tokens): reading it costs 35 KB
(~9k tokens) instead of 1.66 MB of raw composition JSON. An edit is a small `merge` patch (113 B
to re-key one layer's opacity in Sensor diagram) or a nested comp's spec (0.2 to 17 KB here),
never the whole document again. Writing the graphic from scratch as one spec is NOT cheaper:
the 2D overlays took 13 KB of build scripts (loops repeat the 46-layer sensor grid) against
35 KB of spec, about 2.7x the output tokens. So: build repetitive layouts with commands (a script
or a loop), read and edit them with specs.

## Round trip and size

`from_spec(to_spec(p), Some(p)) == p` for every tested graphic: a command-built comp (text, shapes,
solid with effects, mask, keys with eases, expression, parent, track matte, attach, precomp used
as a 3D texture), shape groups with every item kind, text animators and selectors, camera, light
and adjustment layers, and the 2026-11-14 phone-photo showcase (1.66 MB of composition JSON,
10 compositions, 110 layers: a **36 KB** spec, no raw nodes). A graphic built fresh from a spec
writes the same spec back and renders the same stills; grain, wiggles and dissolves are seeded by
layer ids and uids, so only a build onto the source graphic (which keeps them) repeats their noise
exactly. Tests: the motion engine `crates/engine/src/tests_comp_spec.rs` (`EC_COMP_SPEC_FIXTURE=<the motion engine
project>` adds a real graphic), Assembly Pro Engine `podcast_comp_spec.rs` (`FC_COMP_SPEC_PROJECT=<.assembly>`).

Not covered compactly (raw, still exact): text animator properties outside Animate Text, Essential
Graphics controls (they reference uids, kept when built onto the source graphic). Layer-valued
properties inside raw nodes keep their ids, so they only resolve when built onto the source.

## Placing on narration

Over a voice-over, place graphics by marker instead of by seconds. `markers.fromTimings {path}` (a timings
JSON with `sentences` / `items` / `segments` / `utterances` of `{start_s|start, end_s|end, text, chapter?}` plus
optional `chapters: [{title, start_s}]`, or SRT / WebVTT; `items` inline works too; `offset` seconds if the
narration does not start at 0) adds chapter markers (named after the chapter; ref `c1`, `c2`...) and sentence
markers (`s1`, `s2`..., the text in the comment) in one undo step.

`podcast.graphic.fromSpec`, `podcast.graphic.new`, `podcast.graphic.add` and `timeline.place` (also each clip
of `timeline.placeMany`) then take `at` and `until`: seconds or `"marker:<ref>"`, where `<ref>` is `c3`, a
marker name (`s14`, exact or a unique case-insensitive start), `#5` (5th marker) or a marker id; `:end` takes
the marker's end and a trailing `+0.5` / `-1` shifts it; `offset` (seconds) shifts `at`. They resolve to
ordinary times (frame-snapped) before the command runs: the result is an ordinary editable clip. On `fromSpec`,
`until` sets the root composition's duration.

```json
{"id":"podcast.graphic.fromSpec","params":{"spec":SPEC,"at":"marker:c4","offset":0.3,"until":"marker:c4:end"}}
{"id":"sequence.rippleDelete","params":{"ranges":[{"from":"marker:s31","to":"marker:s33"}]}}
```

`sequence.rippleDelete {from, to} | {ranges: [{from, to}]}` (seconds or marker refs) removes the range(s) on
every unlocked track (narration audio, clips, graphics, captions) and moves everything after up: clips keep
their keys, sequence markers after the cut move, a marker crossing it shrinks, one inside it goes. One undo
step; returns `removed_s`, `ranges`, `markersRemoved`, `duration_s`. Range edges within 2 frames of a clip edge
snap onto it and ranges under 2 frames apart join, so no 1-frame sliver or gap is left (`sequence.cutList` too);
a range under a frame removes nothing (not an error).

Each clip placed with a marker reference remembers it. After the markers move (new timings imported with
`markers.fromTimings {path, replace: true}`), `timeline.reflow {}` moves those clips back onto their markers
in one undo step (`until` shortens a clip; a longer span keeps the clip's length and is listed in `keptLength`).
