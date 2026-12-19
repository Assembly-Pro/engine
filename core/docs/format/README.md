# The .assembly project format

This is the public specification of Assembly Pro project files (`.assembly`; the format tag is still
`assembly.project`, kept so every existing file and build keeps working): the
editing data (bins, media, sequences, tracks, clips, effects, keyframes, markers, captions,
transcripts, 3D scene clips) and the motion graphics embedded in them (compositions, layers,
effects, masks, keyframes, expressions, text, shapes, cameras, lights, 3D and code layers).

It has three parts:

| File | What it is |
|---|---|
| this README | the rules: envelope, encoding, units, ids, how motion graphics are embedded, versioning and migration |
| [reference.md](reference.md) | every type and field: JSON type, unit where the code states one, required or optional, default, description |
| [assembly.schema.json](assembly.schema.json) | the same as a JSON Schema (draft 2020-12), usable with any validator |

The schema and the reference are **generated from the Rust types** that read and write the files
(`crates/format-schema`, using `schemars` on `assembly_project::Project` and
`assembly_motion_project::Project`), so names, nesting, enum tagging, required fields and defaults are
exactly what the code does. The test `crates/format-schema/tests/spec.rs` fails when the committed
files differ from the code, and validates every `.assembly` fixture in the repository and a freshly
saved project against the schema. Regenerate after a model change with:

```sh
UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema
```

The schema describes **the current schema version only** (see `schema_version` in the schema).
Older files are valid input to a reader that upgrades them (below), not to the schema directly.

**License.** This specification (the files in this folder) is licensed under Apache-2.0
([LICENSE](LICENSE)), separately from the engine code's AGPL-3.0, so anyone may implement the
format in any program, open or closed.

## 1. Envelope

A project file is one UTF-8 JSON object:

```json
{
  "format": "assembly.project",
  "schema_version": 21,
  "generator": "Assembly Pro Engine 0.3.0",
  "project": { "name": "…", "settings": { … }, "root": { … }, "items": { … }, "next_id": 48 }
}
```

| Field | Required | Meaning |
|---|---|---|
| `format` | written always; optional on read | must be `"assembly.project"` when present; any other value means "not a project" |
| `schema_version` | yes | version of the whole document (integer, from 1) |
| `generator` | no | the writer, informational: `Assembly Pro Engine <version>` (files from before 2026-11-21 name the upstream engine). Readers accept any string and must not parse it |
| `project` | yes | the project ([`Project`](reference.md#project)) |

A file without `schema_version` whose top level has both `items` and `root` is a **schema 1** file:
the bare project object, with an optional `"version"` field (1 or 2 both mean schema 1).

## 2. Encoding conventions

These hold everywhere in the document, including the embedded motion graphics.

- **Field names** are the Rust field names (`snake_case`) unless the reference shows otherwise
  (a few motion fields are renamed, for example `match`, `savedBy`).
- **Enums.** A unit variant is a string (`"Violet"`). A variant with data is written in one of the
  three serde shapes; the reference lists each enum's shape:
  - externally tagged, `{"Media": {…}}` (most editing types, for example `ItemKind`);
  - internally tagged, a tag field next to the data, for example `{"type": "Comp", …}` (motion
    `ItemKind`, `LayerSource`) or `{"node": "Prop", …}` (motion property tree);
  - adjacently tagged, `{"t": "Scalar", "v": 1.0}` (motion property values).
- **Ids** are unsigned integers. One counter per document hands them out (`next_id`, always greater
  than every id in use). Items, bins, tracks, clips, transitions and markers share the editing
  counter; the embedded motion project has its own `next_id` shared by its items, layers and
  property uids.
- **Maps keyed by id** (`project.items`, `transcripts`, `podcast_graphics`, motion `items`…) are JSON
  objects whose keys are the id in decimal (`"21"`). The schema enforces `^\d+$`.
- **Optional fields.** A field marked "no" in the Required column may be absent. When absent it
  takes the listed default; when no default is listed it is empty (`[]`, `{}`, `""`), `false`,
  `0` or `null` by its type. Writers omit many such fields when they hold the empty value, so
  readers must not require them.
- **Unknown fields** are ignored by readers (and dropped on the next save). Do not rely on them
  surviving a round trip.
- **Numbers** are finite. JSON has no NaN or infinity. The one exception: 2D points of the editing
  model (`Vec2`) may hold `null` for an "auto" coordinate (resolved to the frame centre), which
  reads back as NaN. The app never writes a file that would not open again: `assembly_format::encode`
  and the motion engine's `Project::to_file_json` read their output back and refuse the save, naming the
  field, when a non-finite number (or anything else) would not read back.

## 3. Units

| Quantity | Unit |
|---|---|
| Time ([`Tick`](reference.md#tick), [`motion.Tick`](reference.md#motion-tick)) | integer ticks, **254 016 000 000 per second**. Every common frame rate and audio sample rate divides it exactly. Never seconds as floats. |
| Frame rate ([`FrameRate`](reference.md#framerate)) | exact rational `{num, den}` frames per second (29.97 is `{"num": 30000, "den": 1001}`) |
| [`TimeRange`](reference.md#timerange) | half-open `[start, start + duration)` in ticks |
| Clip effect keyframes ([`Keyframe`](reference.md#keyframe)) | `time` relative to the start of the track item (clip time) |
| Motion keyframes ([`motion.Keyframe`](reference.md#motion-keyframe)) | `time` in layer time; a layer's `start_time` is the comp time of its time 0, `in_point` / `out_point` are comp time |
| Frame sizes, positions, anchor points | pixels of the sequence or comp frame, origin top left, y down |
| Scale, opacity, motion layer `stretch` | percent (100 = unchanged) |
| Rotation and other angles | degrees |
| Audio gain | dB (fields named `*_db`) |
| Colours | editing model: RGBA as four 0..1 floats unless the field says otherwise; motion values: straight (unpremultiplied) RGBA 0..1 |

Where a field uses another unit, its description in the reference says so.

## 4. The editing data

`project` holds: `settings`; `root`, the bin tree (entries reference items by id); `items`, every
project item by id, each with a `kind`: `Media` (a file, by path, never embedded), `Sequence`
(tracks of track items, transitions, markers, caption tracks), `Subclip`, `AdjustmentLayer`,
`Graphic` (a transparent canvas whose layers are effect instances on its clips, or a motion
graphic, below) and `Scene3d` (a script-driven 3D scene clip). Optional project-level tables add
transcripts, LUTs, search bins, source graphics, motion graphics, imported episode records and
stabilizer analyses. [reference.md](reference.md) walks all of it in reading order, starting at
[`Project`](reference.md#project).

Effects are data, not types: an [`EffectInstance`](reference.md#effectinstance) names its effect by
id (`effect`) and holds its parameters in a map keyed by parameter id (`params`). The schema checks
the shape of each parameter (a value plus optional keyframes) but not which effect ids exist or which
parameters each one takes. That catalog (ids, parameter kinds, defaults, ranges) lives in code:
`assembly_project::effect::effect_defs()` for the editing model, and the motion engine effect registry
(`assembly-motion-effects`) for the `effect` of a motion `Effect` group.

## 5. Motion graphics

A motion graphic is a `Graphic` item plus an entry with the same id in `project.podcast_graphics`
([`PodcastGraphic`](reference.md#podcastgraphic)):

| Field | Meaning |
|---|---|
| `project` | a complete the motion engine project, **stored as a JSON string** (not a nested object) |
| `comp` | the id of the composition inside that project that the clip plays |
| `title`, `subtitle` | ids of the title and subtitle text layers of the simple lower-third template, or 0 when the graphic is not that template |

The string parses to a [`motion.ProjectFile`](reference.md#motion-projectfile): the motion engine
document, with its own version in `schema` (currently 2) and, when written by
`Project::to_file_json`, the writer's version in `savedBy`. Graphics generated from a scene recipe
(`podcast.graphic.importScene`) also carry `_assemblyScene`: Assembly Pro's free-form provenance
(the recipe, the map from recipe layer keys to layer ids, the generated baseline values, a revision
counter and which properties were edited by hand), used to regenerate the graphic without losing
manual edits. Other readers ignore it. Its structure:

```
Project { schema, settings, items, next_id, render_queue?, … }
Item    { id, name, label, parent, kind: Folder | Comp | Footage | Solid }   ("type" tag)
Comp    { width, height, pixel_aspect, frame_rate, duration, background, layers (index 0 = top), markers, … }
Layer   { id, name, source, start_time, in_point, out_point, stretch, switches, blend_mode,
          track_matte, parent, props }
source  : Footage | Comp | Solid (by item id) | Text | Shape | Null | Camera | Light {kind}
          | Model (glTF/OBJ footage) | Primitive {kind} | Scene3d {…} | Code {code, why, controls…}
```

Everything animatable lives in the layer's property tree `props`: a
[`motion.PropGroup`](reference.md#motion-propgroup) whose `children` are
[`motion.Node`](reference.md#motion-node)s, either a property (`"node": "Prop"`) or a group
(`"node": "Group"`). Effects, masks, text animators and shape contents are groups in this tree; a
group's `kind` says which (`Effect {effect: "ec.blur.gaussian"}`, `Mask {mode, …}`, `Indexed`…).
Each node has a `uid` (unique in the document) and a `match` id that is stable within its parent
(`transform` / `position`, `effects` / `blurriness`), so a property is addressed by a path such as
`transform/position` or `effects/#1/blurriness`.

A [`motion.Property`](reference.md#motion-property) holds its static `value`, its `keys`
(keyframes, sorted by time; empty = not animated) and an optional `expr` (expression text and
on/off). Values are `{"t": <kind>, "v": <data>}` with kinds `Scalar`, `Vec2`, `Vec3`, `Color`,
`Bool`, `Enum`, `Path` (Bézier shape), `Text` (a text document with styles and per-character
runs), `Layer`, `Gradient` and `Str`. Code layers keep their script, the controls it declares
(`controls_schema`, free-form JSON) and the values set for them (`controls`, free-form JSON).

The schema validates the embedded text when your validator applies `contentSchema`; most only
annotate it, so parse the string and validate it against `#/$defs/motion.ProjectFile` yourself (the
test in `crates/format-schema` does exactly that).

Comp specs (`docs/comp-spec.md`) are a compact authoring format that agents read and write through
commands; they are not stored in project files.

## 6. Versioning

There are two version numbers:

| Number | Where | Current | Read by |
|---|---|---|---|
| `schema_version` | the `.assembly` envelope | 21 | `assembly_format::decode` |
| `schema` | each embedded motion project | 2 | `assembly_motion_project::Project::from_json` |

Rules (both numbers):

1. **Readers upgrade older versions.** `.assembly` files are upgraded in memory by a chain of
   single-step migrations on the JSON document (`assembly_format::MIGRATIONS`, entry *i* upgrades
   v*i+1* to v*i+2*), then read. The file on disk changes only when saved, and the first save over
   an upgraded file keeps the original next to it as `<name> (schema vN backup).assembly`. Files
   from before the rename are never written: their saves go to a new `.assembly` file beside them
   (`docs/project-files.md`).
2. **Readers refuse newer versions** with a clear error ("saved by a newer version … this build
   reads up to vN"), instead of half-reading the file and losing data on the next save.
3. **A version bump is required** when an older reader would fail to parse new data (a new enum
   variant, a new required shape), or would load the file but silently drop new data on save.
   Adding an optional field that older readers may safely drop does not bump the version.
4. **Shipped migrations never change.** A change of shape appends a new step.
5. Each old shape keeps a fixture in `crates/format/tests/fixtures/` with a test that it loads.

Version history of `.assembly`:

| Version | What changed | Data migration |
|---|---|---|
| 1 | the bare `Project` object with `"version": 1` | |
| 2 | the envelope; the project's own `version` field removed | wrap in the envelope |
| 3 | graphic clips (`ItemKind::Graphic`, text and shape layers) | none |
| 4 | Sound cleanup (clip audio types and settings) | none |
| 5 | colour management (working space, Interpret Footage colour space, LUT library) | none |
| 6 | media identity fingerprints, ingest settings | none |
| 7 | effect masks (keyframable Bézier paths) | none |
| 8 | multi-camera source sequences and clips, merged clips | none |
| 9 | transcripts of media items | none |
| 10 | clip time interpolation, Hold Filters, Field Options, audio source channels, subclip Restrict Trims | none |
| 11 | search bins, Flash Cue markers, safe areas, capture format, scratch disks | none |
| 12 | graphics design data (roll / crawl, responsive design, per-character styles), source graphics | none |
| 13 | embedded motion graphics (`podcast_graphics`) | none |
| 14 | imported episode records (`podcast_episodes`) | none |
| 15 | cut reviews and derived-sequence provenance | none |
| 16 | source synchronization and edit provenance | none |
| 17 | last active timeline (`last_active_sequence`) | none |
| 18 | generated styled media on caption tracks | none |
| 19 | 3D scene clips (`ItemKind::Scene3d`) | none |
| 20 | 3D scenes v2 (structured scenes) | every `Scene3d.version` 1 becomes 2 |
| 21 | motion project schema 2 (3D Scene layers, attached layers) | none |

Motion project `schema`: 1 is the original document; 2 adds 3D Scene layers and attached layers
(no data migration).

**Finding the motion schema of a file.** The envelope does not record it; each embedded project
does. For every entry of `project.podcast_graphics`, parse its `project` string and read the
top-level `schema` (required). What the envelope does tell you is the newest motion schema the file
may contain:

| `.assembly` `schema_version` | motion `schema` it may contain |
|---|---|
| 13 to 20 | 1 |
| 21 | 1 or 2 (a graphic not edited since an upgrade keeps its schema 1 text byte for byte; the app writes 2 when it next saves that graphic) |

So a reader that supports motion schema *m* can open every graphic of a file whose envelope version
maps to at most *m*, without parsing them; otherwise it checks each one. A future motion schema bump
comes with an `.assembly` bump (rule 3: older builds must refuse it), so this table gains a row.

## 7. Writing files from other tools

- Write the envelope with the current `format` and `schema_version`, and only fields the schema
  knows. Validate with the schema (plus the embedded motion text, section 5) before handing a file
  to the app.
- Keep `next_id` above every id you used, in both the editing project and each motion project.
- Reference media by absolute path. Missing media is not an error: the app shows an offline slate
  and offers to relink.
- Write times as integer ticks and frame rates as exact rationals; never round through seconds.
- Saves should be atomic (write a temp file in the same folder, fsync, rename over the target).

## 8. Known inconsistencies

Found while writing this spec. Each is now fixed or kept on purpose, as follows. None of the fixes
changes what is stored in a file, so the schema version is unchanged (21).

1. **`format` is optional on read (kept).** `decode` accepts a file without it, although every
   writer writes it. Requiring it would refuse files that open today (several hand-made fixtures and
   outside tools omit it), which the compatibility rule forbids. The schema does not require it
   either; writers should always write it.
2. **How the embedded motion project is written (clarified, no change).** Every path builds the text
   with `Project::to_file_json` (with `savedBy`, checked to read back). Graphics generated from a
   scene recipe (`crates/engine/src/podcast_scene.rs`) then add one key, `_assemblyScene` (section
   5), and re-serialize the result compactly; routing that last step through `to_file_json` would
   drop the key and with it the regeneration data. The key is now in the schema, and a test
   (`generated_graphic_text_is_file_json_plus_provenance` in `crates/engine/tests/podcast_scene.rs`)
   checks that the stored text keeps `savedBy` and reads back on creation, edit and regeneration.
   Indentation differs (pretty from `to_file_json`, compact after the key is added); readers must
   not depend on it.
3. **Saves did not check that they read back (fixed).** `assembly_format::encode` now reads its
   output back and returns `FormatError::Unsaveable`, naming the field (for example
   `project.settings.title_safe`), instead of writing a NaN or infinity as `null` and producing a
   file that then refused to open as "damaged". Every save path (save, auto-save, recovery journal,
   versions, templates, export selection, Project Manager) leaves the file on disk unchanged when
   this happens. This matches the motion engine's `to_file_json`.
4. **Duplicate type names (fixed).** The schema titles are now distinct: the graphic media layer's
   reference is `GraphicMediaRef` (was `MediaRef2`; `MediaRef` is still the item's media source) and
   the render queue's output alpha is `motion.OutputAlphaMode` (was `motion.AlphaMode2`;
   `motion.AlphaMode` is still the footage interpretation). Only names in the schema changed, not the
   JSON.
5. **`docs/project-files.md` and the module comment were behind (fixed).** Both now show schema 21,
   the full history (v13 to v21 added; v9 to v11 and v13 to v16 added to the comment), the current
   error text, and that every save path writes compact JSON.
6. **Writer string vs product name (fixed in messages, writer string kept).** User-facing errors now
   say "Assembly Pro" (they said "Assembly podcast pro"). `generator` names the engine (`Assembly Pro Engine <version>` since 2026-11-21, the upstream engine's name
   before): it names the engine and its crate version, not the app (the app's version differs), so it remains
   correct as a diagnostic. Readers accept any `generator`, including older strings, and must not
   parse it.
7. **Two independent version numbers (kept, documented).** `.assembly` v21 exists to make older builds
   refuse motion schema 2. Section 6 now says how a reader finds the motion schema of each graphic
   and which motion schemas each envelope version may contain. The format is not restructured.
8. **Read-time repairs (fixed in the schema).** `Scene3d` `width` and `height` (1 to 8192) and
   `duration_frames` (1 to 100000) now carry their valid range in the schema, so a validator rejects
   out-of-range values. Readers still clamp such values instead of refusing the file. The other
   read-time adjustments: a `Vec2` `null` reads as NaN (section 2), and an embedded motion project's
   `next_id` is raised above every id in use and its `schema` raised to the current one when read.
9. **Descriptions (kept, documented).** Descriptions come from the code's doc comments. About 45 of
   them are written for the app's users (menu paths such as "Sequence ▸ …"), and roughly 6 in 10
   fields (including enum variant payloads) have none. Units are stated only where the code states
   them; section 3 gives the units that hold everywhere. Writing a description for every field is
   a separate documentation task: it touches hundreds of model fields in both engines and is best
   done type by type with the people who own each area.
