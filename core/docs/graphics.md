# Graphics

**One kind of graphic (product decision, 2026-11-03): editing works like the reference editor, graphics work like the reference
motion graphics app.** Every title, shape and Pen path is a native motion graphic: a composition embedded in
the project (`project.podcast_graphics`), edited with layers, keyframes, expressions and the
Graph Editor under its clip, and with the Properties editor. The `graphics.new*` commands, the
New Layer menu (⌘T, ⌥⌘R, ⌥⌘E) and the Program monitor tools all make native graphics.

Old projects' industry-standard graphics convert to native ones on open (`graphics.convertToMotionGraphic`).

## Commands

For agents, the native authoring commands below are deprecated: they still run (the editor's converter, hand
edits and Chat use them) but are not listed for agents. Agents write graphics as code and `replay` them
([replay.md](replay.md)); `crates/engine/src/deprecated.rs` has the list. The same goes for the editor Chat's
one-step looks, `graphics.make.title`, `graphics.make.lowerThird`, `graphics.make.endCard` and `graphics.style`
(Clean / Boxed / Serif starter looks, 2026-11-08): they run for Chat, but agents design every title, card, lower
third, hook and end card fresh for the video as code ([agents-reference.md](agents-reference.md#titles-and-cards-are-code)).

| Command | Menu / shortcut | Params |
|---|---|---|
| `graphics.newText` | Graphics and Titles ▸ New Layer ▸ Text (⌘T) | `text`, `position`, `clip` (a native graphic to add to), `newClip`, `vertical`, `size`, `font`, `fontStyle`, `seconds` (5), `track`, `time` — makes a native text layer |
| `graphics.newVerticalText` | New Layer ▸ Vertical Text | as `graphics.newText`; characters stack top to bottom, paragraphs are columns right to left |
| `graphics.newRectangle`, `graphics.newEllipse`, `graphics.newPolygon` | New Layer ▸ Rectangle (⌥⌘R), Ellipse (⌥⌘E), Polygon | `position`, `size`, `clip`; polygon `sides` (6) |
| `graphics.newFromFile` | New Layer ▸ From file… | `path`, `clip`, `time` — imports the picture or video and puts it as a footage layer on top of the selected motion graphic, else in a new one at the playhead (named after the file, as long as the video, stills 5 s, at most 120 s); a picture larger than the graphic is scaled to fit; one undo step after the import. Dragging from the Project panel onto a graphic's layer rows does the same (`podcast.graphic.addFootage`) |
| `graphics.import` | (agents) | `path` (.json/.lottie Lottie, .svg, .pdf, .ai, .eps, .psd), `page` (PDF, from 1), `name`, `time` — the file as one native graphic at the playhead: Lottie keeps its layers, shapes, text, masks, precomps and keyframes; SVG / PDF / Illustrator / EPS layers become shape layers, and each SVG text line an editable text layer (its words, font, size, colours per `tspan`, alignment and position; a font that is not installed falls back to the bundled Inter, with a warning; text on a path is not imported, and letter-spaced, per-letter-positioned or gradient text stays shapes, both said in `warnings`); Photoshop text stays text, groups nested compositions, adjustments effects, styles styles, pixel layers pictures. Pictures it needs are saved as PNG in `<file name> assets/` next to the file. Returns `item`, `clip`, `format`, `layers` {shape, text, picture, group, other, flat: names of picture layers}, `warnings` (what was not carried over) |
| `graphics.newShape` | (agents) | `shape` (rectangle/ellipse/polygon/path), `position`, `size`, `points`, `handles` (path: in, out per point), `closed`, `clip`, `newClip` — native |
| `graphics.convertToMotionGraphic` | (agents) | `clip` — converts the reference editor graphic clip in place, one undo step (what opening a project does) |
| `qc.motion` | (query) | `item`, `times` (composition seconds), `markers` (true or text: sequence markers to time against), `layout` (true: also what is on screen at `times` or 3 spread moments, one line each: `@t: Name [x,y wxh] opacity% "text"; ...`, top first) — text findings about the part of the graphic its clip plays (layout, size, contrast on the program frame, visibility, keys, timing against cues); see [agents-reference.md](agents-reference.md) |
| `guide.motion` | (query) | none — the AI's short "start here" text for motion graphics (`crates/engine/src/guides/motion.md`: the common layer commands, property paths, units, easing, nested compositions, the still check, a worked example). `podcast.graphic.commands {area?, query?, compact?}` is the full layer command list, filterable (see [agents-reference.md](agents-reference.md)) |
| `code.guide` | (query) | `template?` — the AI's guide for 2D code layers (`crates/engine/src/guides/code.md`: tools first, code only with a stated `why`) and six tested example effects (`particles`, `physics`, `glitch`, `data-series`, `audio-rings`, `epicycles`); see [code-effects.md](code-effects.md) |
| `code.audioToControl` | (agents) | `item`, `layer`, `compPath?`, `control`, `clips?` — keys a code layer's number control from the loudness of the audio under the graphic, one key per layer frame, one undo step |
| `fonts.list` | (query) | `system` (scan system font folders, default true) — families, styles and `bundled` (ships with the app; see [Bundled fonts](#bundled-fonts)) |

A whole motion graphic also reads and writes as one compact document: `podcast.graphic.toSpec`
and `podcast.graphic.fromSpec` ([comp specs](comp-spec.md)), one undo step. Build with it once; revise by
editing layers in place with `podcast.graphic.command` (`guide.motion`, "Revisions"), not by rebuilding.

## Motion helpers for agents

Inside `podcast.graphic.command` these replace multi-command recipes (each is one undo step in
The motion engine and part of the wrapper's one Undo):

- `comp.new {name, width?, height?, duration?, fps?, background?}` makes a nested composition as a
  layer of the active one (`asLayer` is forced; size, rate and length default to the active
  composition's; `background` adds a full-size solid) and returns `{comp, layer}`. Edit its contents
  with `compPath: [..., layer]`. `layer.addItem {item: "<comp name>"}` adds it again by name.
- `layer.newShape {..., stroke, fill: false}` makes an outline-only shape (it needs a `stroke`).
- `prop.animate {layers, path, keys: [[t, v], ...] | props: {path: keys}, ease?: easy|in|out|hold, stagger?}`
  keys one or several properties on many layers, eased, staggered. Keys are `[t, v]` or `{time, value}`;
  `t` is layer seconds (like `prop.addKey`), while `applyTextPreset` `time` is composition seconds.
  Each `layers` entry is one stagger step: `"Name*"` matches every layer whose name starts with Name
  (oldest first, one step each; an exact name wins), `["A*", "B"]` keys its layers together. Patterns
  work in every `layers` list.
- `layer.newGrid {name, rows, cols, cell: [w,h], gap?, position?, kind?: rect|rounded|ellipse, fill?, stroke?,
  strokeWidth?, per?: row|col|cell|grid, text?, textSize?, textFill?, font?, style?, textOffset?}` makes a
  whole grid, table or list (`cols: 1`) in one command: cells as shape groups `r1c1` on one shape layer per
  row (`{name} row 1`; `per` changes it), cell texts as text layers `{name} r1c1`. `fill` is a colour, a
  list repeated in reading order or rows of colours tiled as a pattern (`[["#f00","#0f0"],["#0f0","#00f"]]`
  is a Bayer filter); `text` a list in reading order or rows. Returns `{shapes, texts}` (layer ids).
- `layer.applyTextPreset {layer|layers, preset: popIn|slideUp|typeOn|..., time?, duration?, stagger?}`.
- `layer.align {edge, to: titleSafe|actionSafe}` aligns to the safe areas.

**3D layers (2.5D):** cameras, lights, shadows, depth of field, 3D nulls, per-character 3D text,
collapsed precomps and motion blur work inside motion graphics like the reference motion graphics app 3D layers; the
audit, commands and gaps are in [two-and-half-d.md](two-and-half-d.md).

## Program monitor

| Tool | On the Program monitor |
|---|---|
| Type (T) | Click: native point text with a caret. Drag: paragraph text in the dragged box. |
| Rectangle / Ellipse | Drag to draw a shape layer; Shift = square / circle, Option = from the centre. |
| Pen (P) | Click to place a corner point, click-drag to pull a smooth point's Bézier handles; click the first point to close the path, Return to finish it open; Esc cancels. |

Each makes a native graphic (into the selected / underlying one when there is one). Editing an
existing motion graphic layer on the picture is the motion canvas (`timeline_motion_canvas`).

## Properties panel

With a motion graphic layer selected, the Properties panel shows **Transform** (position, anchor,
scale, rotation, opacity), **Text** (Source Text field, font family and style, size, the seven the reference motion graphics app
paragraph alignments, tracking, kerning, leading, baseline shift, faux bold / faux italic / all
caps / small caps), **Shape** (size, roundness) and **Appearance** (fill, stroke, Fill Over Stroke
/ Stroke Over Fill, drop shadow) and **Align** (the reference motion graphics app's Align panel: "Align layers to" Composition /
Selection, six Align and six Distribute buttons acting on every selected layer of the graphic;
locked layers stay put; Selection needs two layers, Distribute three). Each colour has an
eyedropper: click it, click the Program picture, the colour shown there is set (Command-click
averages 5 x 5 pixels, Escape cancels). One undo per edit; characters selected with the Type tool
take the character properties. Automation ids: `graphics.prop.<id>` (also `<colour>.pick`,
`alignTo.composition|selection`, `alignLayers.<edge>`, `distribute.<edge>`), `graphics.sourceText`,
`graphics.section.<name>`.

A footage layer whose file can't be opened (moved, deleted) is offline: it draws nothing, while the
rest of the graphic draws and edits as usual.

## Captions and fonts

| Command | Menu | Params |
|---|---|---|
| `graphics.upgradeCaption` | Graphics and Titles ▸ Upgrade Caption to Graphic | `captions` (default: the selection, else the one under the playhead): each caption becomes a native graphic on a video track with the track style (font, size, colour, background, outline, alignment, position); `<i>`/`<b>` become character styles; one undo step |
| `file.replaceFonts` | Graphics and Titles ▸ Replace Fonts in Projects… | `from` (family or {family, style}), `to`, `toStyle`: motion graphics' text (and their character styles) and caption tracks. After a project opens, fonts it uses that aren't installed open this dialog |
| `graphics.fonts.used` | (query) | fonts in use with counts and whether they are missing |

## Bundled fonts

Native builds carry a font library so a project renders the same on any machine: Inter, Noto Serif
and JetBrains Mono (always, also on the web) plus 47 openly licensed families in
`assets/fonts/library` (`crates/text/src/library.rs`):

| Use | Families |
|---|---|
| Neutral / geometric sans | Inter, Roboto, Montserrat, Poppins, League Spartan, TikTok Sans, Rubik |
| Condensed and display | Oswald, Bebas Neue, Barlow Condensed |
| Heavy display for shorts | Anton, Archivo Black, Luckiest Guy, Bangers, Lilita One, Rubik Mono One, Unbounded, Syne |
| Retro / novelty display | Righteous, Bungee, Shrikhand, Rye, UnifrakturMaguntia |
| Serif | Noto Serif, EB Garamond, DM Serif Display, Instrument Serif, Playfair Display, Fraunces, Young Serif, Abril Fatface |
| Monospace, typewriter, pixel | JetBrains Mono, Space Mono, Special Elite, Press Start 2P, VT323, Silkscreen |
| Rounded | Nunito |
| Handwritten / script | Caveat, Permanent Marker, Pacifico, Patrick Hand, Gochi Hand |
| Coverage fallbacks | Noto Sans (Latin, Greek, Cyrillic, Vietnamese), Noto Sans Arabic, Hebrew, Devanagari, Thai |

Resolution (`assembly_text::resolve`, and the same in the motion engine's database for motion graphics,
which the engine gives the library at startup):

1. A family the app carries (bundled, or registered from memory by the project or host) resolves
   only among those faces — exact style, else the nearest weight with synthetic bold/italic.
   Installed copies of a carried family are ignored and hidden from `fonts.list`, so a project that
   uses only carried families never depends on the machine.
2. Otherwise the system font folders are scanned once and searched (family, then full or PostScript
   name in motion graphics).
3. Otherwise the text draws in Inter and the font is reported missing (`graphics.fonts.used`,
   `file.replaceFonts`).

Characters a face lacks fall back to carried faces first (the coverage fonts are searched before the
display families), then to installed faces. `ASSEMBLY_NO_SYSTEM_FONTS=1` turns the system scan off
entirely (headless, reproducible renders); `crates/text/tests/` pins the render hash of every
bundled style with system fonts on, off and unscanned. Licences: `assets/fonts/library/*.attribution`
and `ATTRIBUTION.md`; `assets/fonts/library/build.py` rebuilds the files from google/fonts.
CJK is not bundled (the system's fonts are used). Emoji draw in colour from the bundled Noto Color
Emoji (COLRv1 vector build, `assets/fonts/emoji/`, native builds; see `crates/text` `color`): emoji
sequences always take that face, so they look the same on every machine. Caption burn-in draws them
in colour with the outline and shadow following their silhouette; other text renderers currently
show their shape in the text colour.
