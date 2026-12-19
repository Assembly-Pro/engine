# .assembly field reference (schema v21)

Generated from the Rust types by `crates/format-schema` (do not edit by hand; regenerate with
`UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema`). Read [README.md](README.md) first:
it explains the envelope, units, ids, versioning and migration rules. The machine-readable form is
[assembly.schema.json](assembly.schema.json).

Columns: **Required** = a reader fails without the field (fields marked `no` take their default
or are absent); **Default** = the value used when the field is missing.

## Envelope

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `format` | `"assembly.project"` \| `"filmcraft.project"` | no |  | Identifies the file as a project file. Writers always write the first value; the second is the tag of files written before the rename, read the same way forever. Readers accept a file without it, but refuse any other value. |
| `generator` | string | no |  | The engine that wrote the file and its version, for example `Assembly Pro Engine 0.3.0` (files written before the rename name the upstream engine). Informational: readers accept any string and must not parse it. |
| `project` | [`Project`](#project) | yes |  |  |
| `schema_version` | `21` | yes |  | Version of the whole document. Bumped whenever older readers must refuse the file. |

## Project (editing data)

Definitions reachable from `project`, in reading order.

<a id="project"></a>

### `Project`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `agent_calls` | map string → string | no |  | One working example per command an agent ran on this project (command id -> its last successful `["id", {params}]` line, shortened), for the project note a later session reads first. |
| `agent_notes` | string | no |  | Notes an AI agent leaves for the next session (`project.notes.set`, read back by `project.summary`): which item is the lower third, where the cuts came from. Plain text. |
| `agent_runs` | array of string | no |  | The last `run` calls that worked on this project (`--save run /abs/fix1.jsonl`, newest last), so the project note can say how the outputs were made. |
| `agent_stills` | map integer-string → string | no |  | The last `file.exportStills` requests per sequence (a JSON array of their params, one per output folder), so a later session redoes the same deliverables with `file.exportStills {again: true}`. |
| `cue_links` | map integer-string → [`CueLink`](#cuelink) | no |  | Clips placed on narration markers (`at` / `until: "marker:<ref>"`), keyed by clip: the references `timeline.reflow` resolves again after the markers move. |
| `items` | map integer-string → [`ProjectItem`](#projectitem) | yes |  |  |
| `last_active_sequence` | integer (uint64, min 0) or null | no |  | Timeline to restore when reopening this project. Schema v17. Read leniently: it is only a hint, and an October 2026 workflow host wrote it as a string (`"330"`), which made those projects refuse to open. |
| `luts` | array of [`ProjectLut`](#projectlut) | no |  | The project's LUT library (colour grade Input LUT / Creative Look "Browse…"). LUT files are embedded, so projects render without the original files. |
| `name` | string | yes |  |  |
| `next_id` | integer (uint64, min 0) | yes |  | Monotonic id source for all id types. |
| `podcast_episodes` | map integer-string → [`PodcastEpisode`](#podcastepisode) | no |  | Original Assembly Pro episode records, attached to their imported source sequence. |
| `podcast_graphics` | map integer-string → [`PodcastGraphic`](#podcastgraphic) | no |  | Embedded the motion engine compositions. Part of the project snapshot and undo history. |
| `review_rules` | array of [`ReviewRule`](#reviewrule) | no |  | Rules made from repeated review answers (`review_plan.rs` `ReviewRule`): visible settings the plan follows. |
| `root` | [`Bin`](#bin) | yes |  |  |
| `search_bins` | array of [`SearchBin`](#searchbin) | no |  | Search bins (File ▸ New ▸ Search Bin): saved Find queries listed in the Project panel. Schema v11. |
| `settings` | [`ProjectSettings`](#projectsettings) | yes |  |  |
| `source_graphics` | map integer-string → [`SourceGraphic`](#sourcegraphic) | no |  | Source graphics (Graphics and Titles ▸ Upgrade to Source Graphic): shared layers by project item. Schema v12. |
| `stabilizer` | map integer-string → [`StabilizerAnalysis`](#stabilizeranalysis) | no |  | Stabilizer analyses (FX-038, the reference editor keeps them in the project), keyed by `assembly_render::vfx::stabilizer_key`: a reopened project stabilizes without analysing again. Only clips that still carry a Stabilizer keep theirs (bounded by the clips). |
| `transcripts` | map integer-string → [`Transcript`](#transcript) | no |  | Transcripts of media items (Text panel ▸ Transcript), keyed by the media item; word times are media time. Shared (`Arc`) so undo snapshots don't copy them. |

<a id="cuelink"></a>

### `CueLink`

Where a clip was placed: marker references as given (`"marker:c3"`, `"marker:s14:end"`), the start offset in seconds, and the end reference (sets the clip's length).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `at` | string or null | no |  |  |
| `offset` | number (double) | no |  |  |
| `until` | string or null | no |  |  |

<a id="projectitem"></a>

### `ProjectItem`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `created` | integer (uint64, min 0) | no | `0` | Import time counter (for "Date Created"/sorting), not wall clock. |
| `effects` | array of [`EffectInstance`](#effectinstance) | no |  | Master clip effects (Effect Controls ▸ Source tab): standard video effects applied to every use of this media, ahead of each clip's own effects. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `kind` | [`ItemKind`](#itemkind) | yes |  |  |
| `label` | [`Label`](#label) | yes |  |  |
| `metadata` | map string → string | no | `{}` | Free-form metadata (Description, Scene, Shot, Log Note…). |
| `name` | string | yes |  |  |
| `split` | [`SplitMarks`](#splitmarks) | no |  | Split In/Out points set in the Source monitor (Markers ▸ Mark Split); they override the item's In/Out for one channel (J- and L-cuts). |

<a id="projectlut"></a>

### `ProjectLut`

A LUT imported into the project (`lut.import`). Colour grade refers to it as `lib:<id>`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `format` | string | yes |  | `cube` or `3dl`. |
| `id` | string | yes |  |  |
| `name` | string | yes |  |  |
| `source_path` | string or null | no | `null` | Where it was imported from (informational). |
| `text` | string | yes |  | The file's text. |

<a id="podcastepisode"></a>

### `PodcastEpisode`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `applied_cuts` | array of [`TimeRange`](#timerange) | no |  |  |
| `applied_decisions` | array of string | no |  |  |
| `cut_review` | map string → [`PodcastCutStatus`](#podcastcutstatus) | no |  | Native review overrides; original package documents stay immutable. |
| `documents` | map string → string | yes |  | Verbatim JSON: preserve decisions and unconverted features across save/undo. |
| `media_path` | string | yes |  |  |
| `package_path` | string | yes |  |  |
| `source_sequence` | integer (uint64, min 0) or null | no |  | Present on a derived sequence; never apply source-time cuts to it again. |
| `sources` | array of [`PodcastSource`](#podcastsource) | no |  |  |
| `warnings` | array of string | yes |  |  |

<a id="podcastgraphic"></a>

### `PodcastGraphic`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `comp` | integer (uint64, min 0) | yes |  |  |
| `project` | string | yes |  |  |
| `subtitle` | integer (uint64, min 0) | yes |  |  |
| `title` | integer (uint64, min 0) | yes |  |  |

<a id="reviewrule"></a>

### `ReviewRule`

A preference the user made a rule ("Lower third entrance: Fade and rise"), a visible project setting the plan follows. Never written without the user's "Make it a rule".

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `choice` | string | yes |  | The option chosen, as it was labelled. |
| `edit` | string | no |  | The edit it belongs to (reach Video). |
| `id` | integer (uint64, min 0) | yes |  |  |
| `made_at` | integer (int64) | no | `0` |  |
| `object_kind` | string | no |  | The object kind (reach Kind), plural. |
| `reach` | [`RuleReach`](#rulereach) | yes |  |  |
| `tag` | string | no |  |  |
| `topic` | string | yes |  |  |

<a id="bin"></a>

### `Bin`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `children` | array of [`BinEntry`](#binentry) | yes |  |  |
| `id` | integer (uint64, min 0) | yes |  |  |
| `name` | string | yes |  |  |

<a id="searchbin"></a>

### `SearchBin`

A saved query shown as a bin in the Project panel (File ▸ New ▸ Search Bin). Its contents are the items matching the query, computed when shown, so they follow every change.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | integer (uint64, min 0) | yes |  |  |
| `name` | string | yes |  |  |
| `query` | [`FindQuery`](#findquery) | yes |  |  |

<a id="projectsettings"></a>

### `ProjectSettings`

Project-level settings.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `action_safe` | [number (double), number (double)] | no | `[10.0,10.0]` |  |
| `audio_display_samples` | boolean | yes |  |  |
| `capture_format` | string | no | `"DV"` | Project Settings ▸ General ▸ Capture Format (`DV` or `HDV`; informational, Assembly Pro Engine has no tape capture). Schema v11. |
| `default_audio_transition_duration` | [`Tick`](#tick) | yes |  |  |
| `default_still_duration` | [`Tick`](#tick) | yes |  | Kept for file compatibility; the editor uses Settings ▸ Timeline (user preferences) for still and transition default durations, as the reference editor does. |
| `default_transition_duration_frames` | integer (int64) | yes |  |  |
| `ingest` | [`IngestSettings`](#ingestsettings) | no | (long; see schema) | Project Settings ▸ Ingest Settings: what happens to media on import. |
| `renderer` | string | yes |  |  |
| `scratch` | [`ScratchDisks`](#scratchdisks) | no | (long; see schema) | Project Settings ▸ Scratch Disks. Schema v11. |
| `title_safe` | [number (double), number (double)] | no | `[20.0,20.0]` | Project Settings ▸ General ▸ Action and Title Safe Areas: (horizontal, vertical) percent. |
| `video_display` | [`TimeDisplay`](#timedisplay) | yes |  |  |

<a id="sourcegraphic"></a>

### `SourceGraphic`

A source graphic (Graphics and Titles ▸ Upgrade to Source Graphic): the layers and settings shared by every clip of one project item. Editing one instance updates the others.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `layers` | array of [`EffectInstance`](#effectinstance) | no | `[]` |  |
| `meta` | [`GraphicMeta`](#graphicmeta) or null | no |  |  |

<a id="stabilizeranalysis"></a>

### `StabilizerAnalysis`

A Stabilizer analysis: the camera's step from each frame to the next (a similarity transform `[a, b, c, d, e, f]` in analysis pixels, `w` × `h`), at `fps`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `fps` | number (double) | yes |  |  |
| `h` | integer (uint32, min 0) | yes |  |  |
| `steps` | array of array of number (double) | yes |  |  |
| `w` | integer (uint32, min 0) | yes |  |  |

<a id="transcript"></a>

### `Transcript`

The transcript of one media item.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `language` | string | no | `""` | ISO 639-1 code of the spoken language (`"en"`). |
| `source` | string | no | `""` | What produced it: the importer's service or model id (e.g. `"deepgram-nova-3"`), `"imported"` or `"manual"`. |
| `speakers` | array of [`Speaker`](#speaker) | no | `[]` |  |
| `words` | array of [`Word`](#word) | no | `[]` | Words in time order, non-overlapping. |

<a id="effectinstance"></a>

### `EffectInstance`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `effect` | string | yes |  | Effect id; a renamed id from an older project is read as its new id (`crate::renamed`). |
| `enabled` | boolean | yes |  |  |
| `essential` | boolean | no |  | Managed by the sound cleanup panel (see `crate::essential`). |
| `layer` | [`LayerExtra`](#layerextra) or null | no |  | Graphic layers only: stable uid, per-character styles and responsive pin (`crate::graphic_design::LayerExtra`). Schema v12. |
| `masks` | array of [`Mask`](#mask) | no |  |  |
| `params` | map string → [`Param`](#param) | yes |  |  |
| `post_fader` | boolean | no |  | Track/Mix inserts only: process after the fader instead of before it. |

<a id="itemkind"></a>

### `ItemKind`

One of:

- `{"Media": …}` with [`MediaClip`](#mediaclip)
- `{"Sequence": …}` with [`Sequence`](#sequence)
- `{"Subclip": …}` with object (below): A subclip: a media item restricted to a range.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `parent` | integer (uint64, min 0) | yes |  |  |
  | `range` | [`TimeRange`](#timerange) | yes |  |  |
  | `restrict_trims` | boolean | no | `false` | Make Subclip ▸ Restrict Trims To Subclip Boundaries: clips of the subclip can't be trimmed past its end (otherwise the parent's media is the limit). |
- `{"AdjustmentLayer": …}` with object (below)

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `duration` | [`Tick`](#tick) | yes |  |  |
  | `height` | integer (uint32, min 0) | yes |  |  |
  | `rate` | [`FrameRate`](#framerate) | yes |  |  |
  | `width` | integer (uint32, min 0) | yes |  |  |
- `{"Graphic": …}` with object (below): The source of graphic clips: a transparent canvas of the sequence frame size. The clip's text and shape layers are effect instances on the track item (see `graphic`). Not shown in the Project panel; unlimited duration.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `height` | integer (uint32, min 0) | yes |  |  |
  | `rate` | [`FrameRate`](#framerate) | yes |  |  |
  | `width` | integer (uint32, min 0) | yes |  |  |
- `{"Scene3d": …}` with [`Scene3d`](#scene3d): A 3D scene clip: a Three.js script rendered by the scene helper (see `scene3d`).

<a id="label"></a>

### `Label`

industry-standard label colours (names from the Label menu; values are our own).

One of: `"Violet"`, `"Iris"`, `"Caribbean"`, `"Lavender"`, `"Cerulean"`, `"Forest"`, `"Rose"`, `"Mango"`, `"Purple"`, `"Blue"`, `"Teal"`, `"Magenta"`, `"Tan"`, `"Green"`, `"Brown"`, `"Yellow"`

<a id="splitmarks"></a>

### `SplitMarks`

Split edit points: separate video and audio In/Out points (Markers ▸ Mark Split). `None` means the channel uses the ordinary In/Out point.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audioIn` | [`Tick`](#tick) or null | no | `null` |  |
| `audioOut` | [`Tick`](#tick) or null | no | `null` |  |
| `videoIn` | [`Tick`](#tick) or null | no | `null` |  |
| `videoOut` | [`Tick`](#tick) or null | no | `null` |  |

<a id="timerange"></a>

### `TimeRange`

A half-open time range `[start, start + duration)`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `duration` | [`Tick`](#tick) | yes |  |  |
| `start` | [`Tick`](#tick) | yes |  |  |

<a id="podcastcutstatus"></a>

### `PodcastCutStatus`

One of: `"approved"`, `"skipped"`, `"pending"`

<a id="podcastsource"></a>

### `PodcastSource`

A source's media time maps to the episode clock by adding `offset`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio_track` | integer (uint64, min 0) or null | no |  |  |
| `id` | string | yes |  |  |
| `item` | integer (uint64, min 0) | yes |  |  |
| `offset` | [`Tick`](#tick) | yes |  |  |
| `sync_method` | string | yes |  |  |
| `video_track` | integer (uint64, min 0) or null | no |  |  |

<a id="rulereach"></a>

### `RuleReach`

How far a rule reaches.

One of:

- `"video"`: This video (edit) only.
- `"kind"`: This kind of object, everywhere in the project.
- `"all"`: Everything in the project.

<a id="binentry"></a>

### `BinEntry`

One of:

- `{"Item": …}` with integer (uint64, min 0)
- `{"Bin": …}` with [`Bin`](#bin)

<a id="findquery"></a>

### `FindQuery`

A Find / search-bin query. Empty rows (no text) are ignored; a query without rows matches nothing.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `case_sensitive` | boolean | no | `false` |  |
| `match_all` | boolean | no | `false` | Match: All (every row) or Any (one row is enough). |
| `rows` | array of [`FindRow`](#findrow) | no | `[]` |  |

<a id="tick"></a>

### `Tick`

A point or duration in time, in ticks.

Type: integer (int64)

<a id="ingestsettings"></a>

### `IngestSettings`

Ingest on import (Project Settings ▸ Ingest Settings).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `action` | [`IngestAction`](#ingestaction) | no | `"createProxies"` |  |
| `destination` | string or null | no | `null` | Destination folder for copies, transcodes and proxies (None = next to the media: `<media dir>/Proxies` for proxies, `<media dir>/Ingest` for copies and transcodes). |
| `enabled` | boolean | no | `false` |  |
| `preset` | string | no | `""` | Proxy / transcode preset id (the engine's `proxies::PRESETS`); empty = the default. |

<a id="scratchdisks"></a>

### `ScratchDisks`

Project Settings ▸ Scratch Disks: where generated files go. `None` = Same as Project (next to the project file; the data directory for an unsaved project).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audioPreviews` | string or null | no | `null` |  |
| `autoSave` | string or null | no | `null` | Project Auto Save versions. |
| `captured` | string or null | no | `null` | Captured and Generated media: proxies (when no ingest destination is set), Extract Audio. |
| `videoPreviews` | string or null | no | `null` | Video and audio render previews (`<dir>/<project name>`). |

<a id="timedisplay"></a>

### `TimeDisplay`

How time is displayed (the reference editor: Timecode, Feet+Frames 16mm/35mm, Frames, Audio Samples).

One of: `"Timecode"`, `"Frames"`, `"Feet16"`, `"Feet35"`, `"AudioSamples"`, `"Seconds"`

<a id="graphicmeta"></a>

### `GraphicMeta`

Graphic-level settings of a graphic clip (`TrackItem::graphic`).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `designDuration` | [`Tick`](#tick) | no | `0` | Clip length (media time) when the intro / outro were set. |
| `designIn` | [`Tick`](#tick) | no | `0` | Media time of the clip start when the intro / outro were set; keyframes are read relative to it, so trimming the head keeps the intro playing from the new start. |
| `intro` | [`Tick`](#tick) | no | `0` | Responsive Design – Time: protected intro duration (from the clip start). |
| `outro` | [`Tick`](#tick) | no | `0` | Protected outro duration (up to the clip end). |
| `roll` | [`Roll`](#roll) | no |  |  |
| `template` | [`TemplateLink`](#templatelink) or null | no |  | The graphics template this graphic was made from, with its editable properties. |

<a id="speaker"></a>

### `Speaker`

A speaker label.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | yes |  |  |

<a id="word"></a>

### `Word`

One transcribed word.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `confidence` | number (float) | no |  | Recogniser confidence 0..1 (1 for hand-made or corrected words). |
| `end` | [`Tick`](#tick) | yes |  | Media time just after the word (exclusive). |
| `speaker` | integer (uint32, min 0) or null | no |  | Index into `Transcript::speakers`. |
| `start` | [`Tick`](#tick) | yes |  | Media time of the word's first sample. |
| `text` | string | yes |  | The word as written, with attached punctuation (`"Hello,"`). No surrounding spaces. |

<a id="layerextra"></a>

### `LayerExtra`

Extra data of one graphic layer, stored on its effect instance (`EffectInstance::layer`).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `group` | string | no |  | Name of the layer group this layer belongs to (GFX-057; empty = none). A group's layers are contiguous in the paint order. |
| `locked` | boolean | no |  | GFX-081: locked layers can't be picked or moved on the Program monitor (they still show and edit from the layer list / Properties). |
| `media` | [`GraphicMediaRef`](#graphicmediaref) or null | no |  | GFX-056: the picture a media layer shows (`graphic_media` layers only). |
| `pin` | [`Pin`](#pin) or null | no |  | Responsive Design – Position. |
| `runs` | array of [`StyleRun`](#stylerun) | no |  | Per-character style overrides of a text layer. |
| `uid` | integer (uint64, min 0) | no |  | Stable id of the layer within its clip (0 = not assigned yet). Pins and template controls refer to layers by it, so they survive reordering. |

<a id="mask"></a>

### `Mask`

A mask on an effect instance.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `expansion` | [`Param`](#param) | yes |  | Clip pixels (negative shrinks). |
| `feather` | [`Param`](#param) | yes |  | Feather width in clip pixels (≥ 0). |
| `inverted` | boolean | no | `false` |  |
| `mode` | [`MaskMode`](#maskmode) | no | `"Add"` |  |
| `name` | string | yes |  |  |
| `opacity` | [`Param`](#param) | yes |  | 0..100 %. |
| `path` | [`Param`](#param) | yes |  | `ParamValue::Path`. |
| `track_method` | [`TrackMethod`](#trackmethod) | no | `"PositionScaleRotation"` |  |

<a id="param"></a>

### `Param`

A (possibly animated) parameter.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `keyframes` | array of [`Keyframe`](#keyframe) | no |  | Sorted by time. Empty = static. |
| `value` | [`ParamValue`](#paramvalue) | yes |  |  |

<a id="mediaclip"></a>

### `MediaClip`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `identity` | [`MediaIdentity`](#mediaidentity) or null | no |  | Size and content fingerprint of the file when it was imported (or last linked); relinking checks a candidate against it. None for generators and projects from older builds. |
| `info` | [`MediaInfo`](#mediainfo) | yes |  |  |
| `interpret` | [`Interpretation`](#interpretation) | yes |  |  |
| `mark_in` | [`Tick`](#tick) or null | no |  | Source in/out marks (media time). |
| `mark_out` | [`Tick`](#tick) or null | no |  |  |
| `markers` | array of [`Marker`](#marker) | yes |  |  |
| `media` | [`MediaRef`](#mediaref) | yes |  |  |
| `offline` | boolean | yes |  | Made offline on purpose (Make Offline / Offline All): renders the offline slate even if the file exists. Files that are merely missing are detected at run time instead (the engine's media pool), so a project whose media comes back needs no change. |
| `proxy` | [`MediaRef`](#mediaref) or null | no |  | Proxy media, if attached. |

<a id="sequence"></a>

### `Sequence`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `alternatives` | array of [`SceneAlternatives`](#scenealternatives) | no |  | Scene alternatives: stretches carrying options A/B/… (`scene_alt.rs`). Older files have none. |
| `audio_tracks` | array of [`Track`](#track) | yes |  |  |
| `caption_tracks` | array of [`CaptionTrack`](#captiontrack) | no | `[]` | Caption tracks (drawn above the video tracks; first = top). Older files have none (serde default). |
| `changes` | array of [`RoundChange`](#roundchange) | no |  | What the review round that made this version changed (`review_plan.rs` `RoundChange`). |
| `flags` | array of [`ReviewFlag`](#reviewflag) | no |  | What the AI checked before review (`revision.rs` `ReviewFlag`). Older files have none. |
| `mark_in` | [`Tick`](#tick) or null | no |  |  |
| `mark_out` | [`Tick`](#tick) or null | no |  |  |
| `markers` | array of [`Marker`](#marker) | yes |  |  |
| `master_effects` | array of [`EffectInstance`](#effectinstance) | no | `[]` | Mix track inserts (`EffectInstance::post_fader` picks the side). |
| `master_mixer` | [`MixerStrip`](#mixerstrip) | no | (long; see schema) | Mix track automation (`volume` lane) and mode. |
| `master_volume_db` | number (double) | no | `0.0` | Master audio volume (dB). |
| `merged` | [`MergedClip`](#mergedclip) or null | no |  | Set on merged clips (the merged video and audio items). |
| `multicam` | [`MulticamSource`](#multicamsource) or null | no |  | Set on multi-camera source sequences (cameras, audio mode). |
| `notes` | array of [`RevisionNote`](#revisionnote) | no |  | Revision notes drawn on the preview (`revision.rs`). Older files have none. |
| `plans` | array of [`ReviewPlan`](#reviewplan) | no |  | The plan for the next round, one per review round (`review_plan.rs`). Older files have none. |
| `settings` | [`SequenceSettings`](#sequencesettings) | yes |  |  |
| `split` | [`SplitMarks`](#splitmarks) | no |  | Split In/Out points (Markers ▸ Mark Split): per-channel overrides of `mark_in`/`mark_out`. |
| `stacks` | array of [`TimelineStack`](#timelinestack) | no |  | Organizational stacks reference clips in place; they never change rendering. |
| `start_timecode` | integer (int64) | yes |  | Timecode of the first frame (frames), "Start Time" in Sequence settings. |
| `submix_tracks` | array of [`Track`](#track) | no | `[]` | Audio submix tracks (no clips); tracks and sends route into them, they route to the Mix or to a submix after them. |
| `video_tracks` | array of [`Track`](#track) | yes |  |  |
| `work_area` | [`TimeRange`](#timerange) or null | no |  | Work area bar (optional; the reference editor hides it by default now). |

<a id="framerate"></a>

### `FrameRate`

A frame rate as an exact rational (`num / den` frames per second).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `den` | integer (int64) | yes |  |  |
| `num` | integer (int64) | yes |  |  |

<a id="scene3d"></a>

### `Scene3d`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `assets_dir` | string | yes |  | The only folder the script may load assets from (absolute path; empty = none). |
| `controls` | map string → [`SceneControl`](#scenecontrol) | no |  | Control values set by the user (name -> value); unset controls use the script default. |
| `controls_schema` | any | no |  | The script's declared controls as last reported by the helper (name -> spec, see `CLIP-CONTRACT.md`), so the inspector works without a running helper. Null = unknown. |
| `duration_frames` | integer (uint32, min 1, max 100000) | yes |  | Clip length in scene frames (the contract's `ctx.durationFrames`), 1..=`SCENE3D_MAX_FRAMES`. A reader clamps a value outside that range into it, like the size. |
| `height` | integer (uint32, min 1, max 8192) | yes |  | Render height in pixels; same range and read-time clamp as `width`. |
| `overrides` | [`Overrides`](#overrides) | no |  | Scene property overrides from the 3D editing mode (keyed by outline object id). |
| `rate` | [`FrameRate`](#framerate) | yes |  |  |
| `seed` | integer (uint32, min 0) | yes |  | Seed for the script's `Math.random`. |
| `source` | [`SceneSource`](#scenesource) | yes |  |  |
| `version` | integer (uint32, min 0) | yes |  |  |
| `width` | integer (uint32, min 1, max 8192) | yes |  | Render width in pixels (the scene's own frame; the clip is scaled into the sequence like footage), 1..=`SCENE3D_MAX_SIDE`. A reader clamps a value outside that range into it instead of refusing the file, so nothing downstream sizes a frame from a hostile value. |

<a id="findrow"></a>

### `FindRow`

One row of the Find dialog: `<column> <operator> <text>`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `column` | string | no | `""` | A column name from `COLUMNS` or any metadata field; `All` searches every column. |
| `op` | [`FindOp`](#findop) | no | `"contains"` |  |
| `text` | string | no | `""` |  |

<a id="ingestaction"></a>

### `IngestAction`

One of:

- `"copy"`: Copy the files to the destination (verified), then use the copies.
- `"transcode"`: Transcode to the preset's format, then use the transcodes.
- `"createProxies"`: Create proxies (in the background) and attach them.
- `"copyAndCreateProxies"`: Copy, then create proxies of the copies.

<a id="roll"></a>

### `Roll`

Roll / crawl options. Times are clip-relative durations.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `easeIn` | [`Tick`](#tick) | no | `0` | Accelerate over this long. |
| `easeOut` | [`Tick`](#tick) | no | `0` | Decelerate over this long. |
| `endOffScreen` | boolean | no | `false` | The content leaves the frame completely; otherwise it stops when its last edge reaches the frame edge (content that fits stays where it was laid out). |
| `mode` | [`RollMode`](#rollmode) | no | `"off"` |  |
| `postroll` | [`Tick`](#tick) | no | `0` | Hold after moving. |
| `preroll` | [`Tick`](#tick) | no | `0` | Hold before moving. |
| `startOffScreen` | boolean | no | `false` | The content starts just outside the frame (below it for a roll, right of it for a left crawl, left of it for a right crawl); otherwise it starts where it was laid out. |

<a id="templatelink"></a>

### `TemplateLink`

The template a placed graphic came from (kept on the clip, `GraphicMeta::template`). Old projects also stored the template's editable properties here; they are no longer read.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | no | `""` |  |
| `name` | string | no | `""` |  |

<a id="graphicmediaref"></a>

### `GraphicMediaRef`

GFX-056: a project media item shown as a layer inside a graphic, with its picture size in layer pixels (the size the item had when the layer was made; Scale resizes it).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `height` | integer (uint32, min 0) | yes |  |  |
| `item` | integer (uint64, min 0) | yes |  |  |
| `width` | integer (uint32, min 0) | yes |  |  |

<a id="pin"></a>

### `Pin`

Responsive Design – Position: which edges of this layer follow the same edges of the target, and their distances (this layer's edge minus the target's edge, canvas pixels) captured when the pin was made.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bottom` | boolean | no | `false` |  |
| `left` | boolean | no | `false` |  |
| `offsets` | array of number (double) | no | `[0.0,0.0,0.0,0.0]` | Distances `[left, top, right, bottom]`. |
| `right` | boolean | no | `false` |  |
| `to` | [`PinTarget`](#pintarget) | no | `"frame"` |  |
| `top` | boolean | no | `false` |  |

<a id="stylerun"></a>

### `StyleRun`

A range of characters `start..end` with its own formatting.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `baselineShift` | number (float) or null | no |  | Baseline shift in px (positive = up). |
| `caps` | integer (uint32, min 0) or null | no |  | 0 normal, 1 all caps, 2 small caps. |
| `end` | integer (uint, min 0) | yes |  |  |
| `fauxBold` | boolean or null | no |  |  |
| `fauxItalic` | boolean or null | no |  |  |
| `fill` | array of number (float) or null | no |  | Fill colour (sRGB, straight alpha). |
| `font` | string or null | no |  |  |
| `fontStyle` | string or null | no |  |  |
| `kern` | number (float) or null | no |  | GFX-049 manual kerning in 1/1000 em, added after this character (the pair it starts). |
| `script` | integer (uint32, min 0) or null | no |  | 0 normal, 1 superscript, 2 subscript. |
| `size` | number (float) or null | no |  | Font size in px. |
| `start` | integer (uint, min 0) | yes |  |  |
| `tracking` | number (float) or null | no |  | Tracking in 1/1000 em. |
| `underline` | boolean or null | no |  |  |

<a id="maskmode"></a>

### `MaskMode`

How a mask combines with the result of the masks above it (the reference motion graphics app' mask modes).

One of:

- `"None"`: Ignored (kept for the user to switch back on).
- `"Add"`: Union: `a + m − a·m`.
- `"Subtract"`: `a · (1 − m)`.
- `"Intersect"`: `a · m`.
- `"Lighten"`: `max(a, m)`.
- `"Darken"`: `min(a, m)`.
- `"Difference"`: `a + m − 2·a·m`.

<a id="trackmethod"></a>

### `TrackMethod`

Mask tracking method (the reference editor's wrench menu next to the tracking buttons).

One of: `"Position"`, `"PositionRotation"`, `"PositionScaleRotation"`

<a id="keyframe"></a>

### `Keyframe`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `in_influence` | number (double) | no | `0.3333333333333333` |  |
| `interp` | [`Interpolation`](#interpolation) | yes |  | Interpolation of the segment leaving this keyframe. |
| `out_influence` | number (double) | no | `0.3333333333333333` | Temporal ease: influence (0..1) of the outgoing/incoming handles. |
| `spatial` | [`Interpolation`](#interpolation) | no |  | FX-058 spatial interpolation of a point (Vec2) value at this keyframe: Linear (a corner on the motion path), Bezier (independent handles), Continuous Bezier (collinear handles) or Auto Bezier (handles from the neighbours). Linear = the path before spatial keys existed. |
| `tan_in` | array of number (double) | no |  | Spatial handles (Bezier / Continuous Bezier) as offsets from the value: towards the previous keyframe (`tan_in`) and the next one (`tan_out`). |
| `tan_out` | array of number (double) | no |  |  |
| `time` | [`Tick`](#tick) | yes |  | Time relative to the start of the track item (clip time). |
| `value` | [`ParamValue`](#paramvalue) | yes |  |  |

<a id="paramvalue"></a>

### `ParamValue`

One of:

- `{"Float": …}` with number (double)
- `{"Vec2": …}` with [`Vec2`](#vec2)
- `{"Color": …}` with array of number (float)
- `{"Bool": …}` with boolean
- `{"Choice": …}` with integer (uint32, min 0)
- `{"Text": …}` with string
- `{"Curve": …}` with array of array of number (float): Curve control points (x, y) in 0..1, sorted by x (colour grade curves).
- `{"Path": …}` with [`MaskPath`](#maskpath): A mask path (Bézier vertices in clip pixels); interpolates vertex-wise.

<a id="mediaidentity"></a>

### `MediaIdentity`

What a media file looked like when it was linked: its size plus a fast content fingerprint (a 64-bit hash of the size, the first MiB and the last MiB). Cheap to compute on any file and enough to tell a moved original from a different file with the same name.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `fingerprint` | string | yes |  | Hex-encoded in JSON (`"9f3c…"`), so the value survives JavaScript readers. |
| `size` | integer (uint64, min 0) | yes |  |  |

<a id="mediainfo"></a>

### `MediaInfo`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio` | [`AudioStreamInfo`](#audiostreaminfo) or null | no |  |  |
| `container` | string | yes |  |  |
| `duration` | [`Tick`](#tick) | yes |  | Media duration. Stills report a default duration (the still-image default preference). |
| `file_size` | integer (uint64, min 0) or null | no |  |  |
| `kind` | [`MediaKind`](#mediakind) | yes |  |  |
| `name` | string | yes |  |  |
| `start_timecode` | integer (int64) or null | no |  | Timecode of the first frame (in frames at `video.frame_rate`), if the file carries one. |
| `video` | [`VideoStreamInfo`](#videostreaminfo) or null | no |  |  |

<a id="interpretation"></a>

### `Interpretation`

Overrides applied when interpreting footage (Modify ▸ Interpret Footage).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio_channels` | [`AudioChannelMap`](#audiochannelmap) or null | no |  | Modify ▸ Audio Channels: how the source channels map to the audio clips made when the item is edited into a sequence. None = one stereo clip of the first two channels. |
| `audio_gain_db` | number (double) or null | no |  | Audio Gain applied to the item in the Project panel (dB): audio clips edited from it later start with this clip gain. Existing clips keep theirs. |
| `color_space` | [`ColorSpace`](#colorspace) or null | no |  | Color Management ▸ override the colour space detected from the file's metadata. |
| `deinterlace` | boolean | no |  | Interlaced footage shows deinterlaced in progressive sequences (the first field kept, the other interpolated). Set when media is added to a project (from 2026-11-18); media in older projects keep showing their woven fields as they always did. |
| `frame_rate` | [`FrameRate`](#framerate) or null | no |  |  |
| `ignore_alpha` | boolean | yes |  |  |
| `invert_alpha` | boolean | yes |  |  |
| `par` | [integer (uint32, min 0), integer (uint32, min 0)] or null | no |  |  |

<a id="marker"></a>

### `Marker`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `color` | [`Label`](#label) | yes |  |  |
| `comment` | string | yes |  |  |
| `duration` | [`Tick`](#tick) | yes |  |  |
| `id` | integer (uint64, min 0) | yes |  |  |
| `kind` | [`MarkerKind`](#markerkind) | yes |  |  |
| `name` | string | yes |  |  |
| `start` | [`Tick`](#tick) | yes |  |  |

<a id="mediaref"></a>

### `MediaRef`

Where an item's pixels/samples come from.

One of:

- `{"File": …}` with object (below): A file on disk (native) or a named blob (web).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `path` | string | yes |  |  |
- `{"Generator": …}` with [`Generator`](#generator): A synthetic generator (Bars and Tone, Color Matte, demo footage…).

<a id="scenealternatives"></a>

### `SceneAlternatives`

A stretch of the sequence with alternatives.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `active` | integer (uint, min 0) | yes |  | Index into `options` of the option on the timeline. |
| `first` | [integer (uint64, min 0), [`Tick`](#tick)] or null | no |  | The first live clip of the stretch and its offset from `start`: follows ripple edits before the stretch. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `last` | [integer (uint64, min 0), [`Tick`](#tick)] or null | no |  | The last-ending live clip of the stretch and the gap from its end to the stretch end: follows ripple edits inside. |
| `name` | string | yes |  |  |
| `options` | array of [`SceneOption`](#sceneoption) | yes |  |  |
| `start` | [`Tick`](#tick) | yes |  | Where the stretch starts (refreshed from `first` when edits before it moved it). |

<a id="track"></a>

### `Track`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `channels` | [`AudioChannels`](#audiochannels) | yes |  | Audio track channel format. |
| `effects` | array of [`EffectInstance`](#effectinstance) | no | `[]` | Track-level audio effects (mixer inserts, slots 1–5; `EffectInstance::post_fader` picks the side). |
| `enabled` | boolean | yes |  | Video: eye (output) toggle. Audio: not muted. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `items` | array of [`TrackItem`](#trackitem) | yes |  |  |
| `kind` | [`TrackKind`](#trackkind) | yes |  |  |
| `locked` | boolean | yes |  |  |
| `mixer` | [`MixerStrip`](#mixerstrip) | no | (long; see schema) | Audio Track Mixer state: automation mode and lanes, sends, output, record arm. |
| `muted` | boolean | yes |  |  |
| `name` | string | yes |  |  |
| `pan` | number (double) | yes |  |  |
| `solo` | boolean | yes |  |  |
| `sync_lock` | boolean | yes |  |  |
| `transitions` | array of [`Transition`](#transition) | yes |  |  |
| `volume_db` | number (double) | yes |  | Audio track volume (dB) and pan (-100..100) for the Track Mixer. |

<a id="captiontrack"></a>

### `CaptionTrack`

A caption track (shown in the caption area above the video tracks).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `captions` | array of [`Caption`](#caption) | yes |  | Captions sorted by start, non-overlapping. |
| `corrections` | array of array of string | no |  | Text corrections made by hand (`captions.replace`, `captions.setText`): `[find, with]` in the order made. Captions made again from the transcript into this track get them again. |
| `enabled` | boolean | yes |  | Track output (eye): shown in the Program monitor and burned in on export. |
| `format` | [`CaptionFormat`](#captionformat) | yes |  |  |
| `id` | integer (uint64, min 0) | yes |  |  |
| `language` | string | no | `""` | BCP-47 language tag (`en`, `fr-CA`…). |
| `locked` | boolean | yes |  |  |
| `name` | string | yes |  |  |
| `speaker_colors` | map string → array of integer (uint8, min 0, max 255) | no |  | Speaker colours set by `captions.colorSpeakers`: speaker name -> the colour it put in `Caption::style.color` of that speaker's captions. A caption whose override still equals its speaker's entry here is one the command coloured (and may change or remove again); any other colour override was set by the user and is left alone. |
| `style` | [`CaptionStyle`](#captionstyle) | no | (long; see schema) |  |
| `sync_lock` | boolean | no | `true` | Follows inserts / extracts on other tracks. |
| `vtt_blocks` | array of string | no | `[]` | WebVTT header blocks (STYLE / REGION / NOTE) kept for round trips. |

<a id="roundchange"></a>

### `RoundChange`

One change a round made, kept on the version it made (for the round screen).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `at` | [`Tick`](#tick) | yes |  |  |
| `detail` | string | no |  |  |
| `flag_ids` | array of integer (uint64, min 0) | no |  |  |
| `label` | string | yes |  |  |
| `note_ids` | array of integer (uint64, min 0) | no |  |  |
| `outcome` | string | yes |  | What happened: "changed", "failed" (with why), "byHand", "answered" (words for the next plan). |
| `version` | integer (uint32, min 0) | yes |  | The version it is in. |

<a id="reviewflag"></a>

### `ReviewFlag`

Something the AI checked before the user watched (a name spelling, an unsourced number, an uncredited image). Every word is stored data from the step that checked it; the app only shows it.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `at` | [`Tick`](#tick) | yes |  | Where it is (sequence ticks). |
| `check` | string | yes |  | What was checked ("Caption: \"Nortwind Podcast\""). |
| `facts` | map string → string | no |  | The stored facts `reason` was rendered from (`expected`, `found`, `source`, ...): data, never prose. |
| `fixed_in` | integer (uint32, min 0) or null | no |  | The version whose review round fixed it (state `fixed`). |
| `id` | integer (uint64, min 0) | yes |  |  |
| `key` | string | no |  | Stable identity of what a check found (`name:caption:12:inphi`), so running the checks again updates the flag instead of adding a second one. Empty for flags added by hand. |
| `kind` | string | yes |  | The kind of check ("Name", "Image", "Number", "Claim"). |
| `on` | [`NoteTarget`](#notetarget) or null | no |  | The object it is about, when it is one. |
| `reason` | string | no | `""` | Why it was flagged. |
| `state` | [`FlagState`](#flagstate) | no | `"open"` |  |

<a id="mixerstrip"></a>

### `MixerStrip`

Mixer-only state of a channel strip (audio track, submix or Mix).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `input_map` | [`InputMap`](#inputmap) | no | `"Stereo"` | How clip audio feeds the track. |
| `lanes` | map string → [`Param`](#param) | no |  | Automation lanes (`volume`, `pan`, `mute`, `send.<i>.level`), keyframes in sequence time. |
| `mode` | [`AutomationMode`](#automationmode) | no | `"Read"` |  |
| `output` | integer (uint64, min 0) or null | no | `null` | Output assignment: a submix track, or `None` for the Mix track. |
| `record_arm` | boolean | no | `false` | Record-arm (R): the track records voice-over input. |
| `sends` | array of [`TrackSend`](#tracksend) | no |  |  |
| `solo_safe` | boolean | no | `false` | Solo safe: never solo-muted, and keeps its sources audible while other strips are soloed. |

<a id="mergedclip"></a>

### `MergedClip`

`Sequence::merged`: what makes a sequence a merged clip.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio` | array of integer (uint64, min 0) | yes |  |  |
| `sync` | string | no | `""` | How the clips were synchronised. |
| `video` | integer (uint64, min 0) or null | no |  | The video clip (None: audio-only merge). |

<a id="multicamsource"></a>

### `MulticamSource`

`Sequence::multicam`: what makes a sequence a multi-camera source.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio` | [`MulticamAudio`](#multicamaudio) | yes |  |  |
| `cameras` | array of [`Camera`](#camera) | yes |  | Angles in camera order (angle `n` = `cameras[n]`). Audio-only sources come last and have no video track. |
| `sync` | string | no | `""` | How the clips were synchronised (`in`, `out`, `timecode`, `marker`, `audio`), informational. |

<a id="revisionnote"></a>

### `RevisionNote`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `applied_in` | integer (uint32, min 0) or null | no |  | The version number the change landed in. |
| `attachments` | array of [`Attachment`](#attachment) | no |  | Sketches, reference images and grabbed frames. Older notes have none. |
| `author` | string or null | no |  | Who wrote it, when known. Older notes have none. |
| `created_at_ms` | integer (uint64, min 0) or null | no |  | When the note was made (Unix milliseconds), stamped while a review voice recording runs so what was said around that moment can join it. Older notes, and notes made without a recording, have none. |
| `duration` | [`Tick`](#tick) | no | `0` | Zero = a pin; more = a range bar. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `keep` | boolean | no |  | Praise ("love this"): kept, never a to-do. |
| `mark` | [`Mark`](#mark) or null | no |  |  |
| `proposal` | [`Proposal`](#proposal) or null | no |  |  |
| `reach` | [`Reach`](#reach) | no | `"frame"` |  |
| `refs` | array of string | no |  | Attached references: links, image paths, pasted copy. |
| `replies` | array of [`Reply`](#reply) | no |  | The thread: the user's replies, oldest first. Older files have none. |
| `round` | integer (uint32, min 0) or null | no |  | The review round it was written in (the version number under review). Older notes have none. |
| `source` | [`NoteSource`](#notesource) | no |  | Where the note came from (voice, typed, sketch, transcript, AI). Older notes have none (typed). |
| `start` | [`Tick`](#tick) | yes |  |  |
| `status` | [`NoteStatus`](#notestatus) | no | `"open"` |  |
| `target` | [`NoteTarget`](#notetarget) or null | no |  |  |
| `text` | string | no | `""` |  |
| `written_on` | integer (uint64, min 0) or null | no |  | The sequence (item id) the note was written on; a version copy keeps it, so Compare can show that version beside the current one. Older notes have none. |

<a id="reviewplan"></a>

### `ReviewPlan`

The plan for the round after `round`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `approved_in` | integer (uint32, min 0) or null | no |  | The version Approve made, once approved. |
| `declined` | array of string | no |  | Rule offers the user said "Not now" to (by topic). |
| `id` | integer (uint64, min 0) | yes |  | Unique in the project (a version copy keeps it, so repeated answers are counted once). |
| `items` | array of [`PlanItem`](#planitem) | yes |  |  |
| `made_at` | integer (int64) | no | `0` | Unix seconds when it was made. |
| `retried` | boolean | no |  | The one follow-up request for what failed the check was made. |
| `retry_cost` | integer (uint32, min 0) | no |  | Its estimated cost in thousands of tokens (counted in the plan's estimate). |
| `round` | integer (uint32, min 0) | yes |  | The round it plans from (the next round is `round + 1`). |

<a id="sequencesettings"></a>

### `SequenceSettings`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio_master` | [`AudioChannels`](#audiochannels) | yes |  |  |
| `color` | [`ColorPipeline`](#colorpipeline) | no | `{"auto_tone_map":true,"wide_gamut":false,"working":"Rec709"}` | Colour pipeline: working space (Rec. 709 / Rec. 2100 PQ / HLG), wide-gamut compositing, Auto Tone Map Media. |
| `composite_linear` | boolean | no | `true` | Sequence Settings ▸ Composite in Linear Color (EXP-057): Normal-mode layers, opacity and transitions mix in linear light (on, the default) or on display-encoded values (off, the look of older editors). SDR Rec. 709 sequences only. |
| `drop_frame` | boolean | yes |  |  |
| `fields` | [`FieldOrder`](#fieldorder) | no | `"Progressive"` | Sequence Settings ▸ Fields (stored; the renderer is progressive). |
| `frame_rate` | [`FrameRate`](#framerate) | yes |  |  |
| `height` | integer (uint32, min 0) | yes |  |  |
| `max_bit_depth` | boolean | yes |  |  |
| `max_render_quality` | boolean | yes |  |  |
| `par` | [integer (uint32, min 0), integer (uint32, min 0)] | yes |  |  |
| `preset` | string | yes |  | Editing mode / preset name shown in the settings dialog. |
| `preview_codec` | string | yes |  | Preview file codec name. |
| `sample_rate` | integer (uint32, min 0) | yes |  |  |
| `unclamped_sdr` | boolean | no | `false` | Float SDR effects (CLR-076, the reference editor's 32-bit pipeline): effects and colour grade keep values above white (super-whites) for the next effect instead of clipping them at 1; only the display clips. New sequences get it; sequences saved before it existed load without it (missing = off), so old projects keep their clipped look exactly. |
| `video_display` | [`TimeDisplay`](#timedisplay) or null | no |  | Sequence Settings ▸ Display Format, per sequence (the reference editor). None = the project's Video Display Format (sequences from before it was per sequence). |
| `width` | integer (uint32, min 0) | yes |  |  |
| `working_space` | string | yes |  | Working colour space (display label; `SequenceSettings::color` is authoritative). |

<a id="timelinestack"></a>

### `TimelineStack`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `children` | array of [`StackMember`](#stackmember) | yes |  |  |
| `id` | integer (uint64, min 0) | yes |  |  |
| `label` | [`Label`](#label) | yes |  |  |
| `name` | string | yes |  |  |

<a id="scenecontrol"></a>

### `SceneControl`

One control's value: a constant, or keyframes in scene frames (strictly increasing). Values are JSON as the script sees them (number, `"#rrggbb"`, `[x, y(, z)]`, bool, string). Interpolation follows `CLIP-CONTRACT.md`: number/color/point interpolate with `ease`; toggle, choice and text hold. Before the first key the first value holds, after the last the last.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `ease` | [`Ease`](#ease) | no |  |  |
| `keys` | array of [integer (uint32, min 0), any] | no |  |  |
| `value` | any | yes |  |  |

<a id="overrides"></a>

### `Overrides`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `overrides` | array of [`Override`](#override) | yes |  |  |

<a id="scenesource"></a>

### `SceneSource`

Where the script comes from.

One of:

- `{"file": …}` with object (below): A `.js` module on disk (absolute path).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `path` | string | yes |  |  |
- `{"embedded": …}` with object (below): Script text kept in the project (e.g. written by Chat); written to a cache file to load.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `code` | string | yes |  |  |
- `{"structured": …}` with any: Editable scene data from the removed 3D editor (v2, JSON `{"structured": {...}}`), kept untouched so old projects open and save without losing it. It never renders: `Scene3d::check` refuses it with `REMOVED_EDITABLE_3D`, so preview and export show the failure placeholder.

<a id="findop"></a>

### `FindOp`

How a row compares the column text with the search text.

One of:

- `"contains"`, `"beginsWith"`, `"endsWith"`, `"doesNotContain"`
- `"matches"`: The whole column text equals the search text.

<a id="rollmode"></a>

### `RollMode`

Roll / crawl direction (Responsive Design – Time ▸ Roll).

One of:

- `"off"`
- `"roll"`: Moves up (credits).
- `"crawlLeft"`: Moves right to left (tickers).
- `"crawlRight"`: Moves left to right.

<a id="pintarget"></a>

### `PinTarget`

What a pinned layer follows.

One of:

- `"frame"`: The video frame (the graphic's canvas).
- `{"layer": …}` with integer (uint64, min 0): Another layer of the same clip, by `LayerExtra::uid`.

<a id="interpolation"></a>

### `Interpolation`

One of: `"Linear"`, `"Hold"`, `"Bezier"`, `"AutoBezier"`, `"ContinuousBezier"`, `"EaseIn"`, `"EaseOut"`

<a id="vec2"></a>

### `Vec2`

A NaN coordinate ("auto": the frame or source centre until resolved) is written to JSON as null; reading null back as NaN keeps such a project loadable instead of damaged.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `x` | number (double) or null | yes |  |  |
| `y` | number (double) or null | yes |  |  |

<a id="maskpath"></a>

### `MaskPath`

A closed cubic Bézier path (an open path is drawn but still filled as if closed).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `closed` | boolean | no | `true` |  |
| `vertices` | array of [`MaskVertex`](#maskvertex) | yes |  |  |

<a id="audiostreaminfo"></a>

### `AudioStreamInfo`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bits_per_sample` | integer (uint32, min 0) or null | no |  |  |
| `channels` | integer (uint32, min 0) | yes |  |  |
| `codec` | string | yes |  |  |
| `sample_rate` | integer (uint32, min 0) | yes |  |  |

<a id="mediakind"></a>

### `MediaKind`

One of:

- `"AudioOnly"`, `"Still"`, `"ImageSequence"`, `"Synthetic"`
- `"Movie"`: Video, possibly with audio.

<a id="videostreaminfo"></a>

### `VideoStreamInfo`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bitrate` | integer (uint64, min 0) or null | no |  | Bitrate in bits/s when known. |
| `codec` | string | yes |  |  |
| `color` | [`ColorInfo`](#colorinfo) | yes |  |  |
| `frame_rate` | [`FrameRate`](#framerate) | yes |  |  |
| `has_alpha` | boolean | yes |  |  |
| `hdr` | [`HdrMetadata`](#hdrmetadata) or null | no |  | HDR static metadata (mastering display, content light level) when the file carries it. |
| `height` | integer (uint32, min 0) | yes |  |  |
| `par` | [integer (uint32, min 0), integer (uint32, min 0)] | yes |  |  |
| `pixel_format` | string | yes |  |  |
| `width` | integer (uint32, min 0) | yes |  |  |

<a id="audiochannelmap"></a>

### `AudioChannelMap`

Modify ▸ Audio Channels: the clip channel format and, per audio clip, the source channels it plays (0-based). A mono clip has one channel (played on both sides); a stereo clip two.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `clips` | array of array of integer (uint16, min 0, max 65535) | yes |  |  |
| `format` | [`AudioChannels`](#audiochannels) | yes |  |  |

<a id="colorspace"></a>

### `ColorSpace`

Source colour spaces offered by Interpret Footage ▸ Color Management.

One of:

- `"Rec709"`, `"Srgb"`, `"SLog3SGamut3Cine"`, `"SLog3SGamut3"`, `"VLogVGamut"`, `"CLog2CinemaGamut"`, `"CLog3CinemaGamut"`, `"LogC3Awg3"`, `"LogC4Awg4"`, `"DLogDGamut"`
- `"Rec2020"`: Rec. 2020 SDR (BT.2020 primaries, BT.709-style transfer).
- `"P3D65"`: Display P3 (D65) SDR.
- `"Rec2100Pq"`: Rec. 2100 PQ (BT.2020 primaries, ST 2084).
- `"Rec2100Hlg"`: Rec. 2100 HLG.
- `"AppleLog"`: Apple Log (BT.2020 primaries).
- `"Linear709"`: Linear light with BT.709 primaries (EXR-style float sources).

<a id="markerkind"></a>

### `MarkerKind`

One of:

- `"Comment"`, `"Chapter"`, `"Segmentation"`, `"WebLink"`
- `"FlashCue"`: Markers ▸ Add Flash Cue Marker… (a cue point for interactive / Flash-style playback; kept for interchange). Schema v11.

<a id="generator"></a>

### `Generator`

One of:

- `"BarsAndTone"`, `"BlackVideo"`, `"TransparentVideo"`, `"CountingLeader"`
- `{"ColorMatte": …}` with object (below)

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `color` | array of number (float) | yes |  |  |
- `{"Demo": …}` with [`DemoScene`](#demoscene)
- `{"Tone": …}` with object (below): Pure audio tone (Hz, dBFS).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `db` | number (float) | yes |  |  |
  | `hz` | number (float) | yes |  |  |

<a id="sceneoption"></a>

### `SceneOption`

One alternative for the stretch.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `captions` | array of [`OptionCaptions`](#optioncaptions) | no |  | The option's captions (cut at the stretch ends like clips). Empty for the active option. |
| `duration` | [`Tick`](#tick) | yes |  | Length of the stretch with this option in it. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `label` | string | yes |  | "A", "B", … (or a short name Chat gave it). |
| `note` | string | no |  | What this option is ("clouds", "clear sky"), shown on hover and in Chat. |
| `tracks` | array of [`OptionTrack`](#optiontrack) | no |  | The option's material. Empty for the active option (its material is on the timeline). |

<a id="audiochannels"></a>

### `AudioChannels`

One of: `"Mono"`, `"Stereo"`, `"Surround51"`, `"Adaptive"`

<a id="trackitem"></a>

### `TrackItem`

A clip instance on a track.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `duration` | [`Tick`](#tick) | yes |  | Duration on the timeline. |
| `effects` | array of [`EffectInstance`](#effectinstance) | yes |  |  |
| `enabled` | boolean | yes |  |  |
| `essential` | [`SoundCleanup`](#soundcleanup) or null | no |  | Sound cleanup audio type and settings (audio clips). |
| `field_options` | [`FieldOptions`](#fieldoptions) or null | no |  | Video Options ▸ Field Options… (stored; Assembly Pro Engine renders progressive frames). |
| `frame_hold` | [`Tick`](#tick) or null | no | `null` | Frame hold: media time frozen (Frame Hold Options). |
| `gain_db` | number (double) | no | `0.0` | Clip gain in dB (Audio Gain dialog), separate from the Volume effect. |
| `graphic` | [`GraphicMeta`](#graphicmeta) or null | no |  | Graphic clips: roll / crawl, responsive time and the template the graphic came from (`GraphicMeta`). Schema v12. |
| `group` | integer (uint64, min 0) or null | no | `null` |  |
| `hold_filters` | boolean | no |  | Frame Hold Options ▸ Hold Filters: effects are evaluated at the held frame's time instead of animating through the hold. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `item` | integer (uint64, min 0) | yes |  |  |
| `label` | [`Label`](#label) | yes |  |  |
| `link` | integer (uint64, min 0) or null | no | `null` | Linked partner items (video ↔ audio of the same source). |
| `maintain_pitch` | boolean | no |  | Speed/Duration ▸ Maintain Audio Pitch: a speed-changed clip's audio keeps its pitch. |
| `markers` | array of [`Marker`](#marker) | no | `[]` |  |
| `multicam` | [`MulticamSel`](#multicamsel) or null | no |  | Multi-camera clip (a nested multi-camera source sequence): enabled flag and angle. |
| `name` | string | yes |  |  |
| `remap_carry` | [`Tick`](#tick) | no |  | Time Remapping: linear clip time the speed integral had already reached at this item's start, minus that start (non-zero on the right piece of a razored remapped clip, so both pieces keep showing the frames the uncut clip showed). |
| `reverse` | boolean | no | `false` |  |
| `scale_to_frame` | boolean | no | `false` | Scale to frame size (Set to Frame Size / Scale to Frame Size). |
| `source_channels` | array of integer (uint16, min 0, max 65535) | no |  | Audio clips: the source channels this clip plays (0-based; one = mono on both sides, two = left/right). Empty = the first two channels (mono sources on both sides). |
| `source_in` | [`Tick`](#tick) | yes |  | Media time of the first frame shown. |
| `speed` | number (double) | yes |  | Playback speed (1.0 = 100%). Negative = reverse. |
| `start` | [`Tick`](#tick) | yes |  | Timeline position (sequence ticks). |
| `time_interpolation` | [`TimeInterpolation`](#timeinterpolation) | no |  | Video Options ▸ Time Interpolation: how frames are made when the clip's speed is changed. |

<a id="trackkind"></a>

### `TrackKind`

One of: `"Video"`, `"Audio"`

<a id="transition"></a>

### `Transition`

A transition on a track. `at` is the cut point (or clip edge for single-sided transitions).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `align` | [`TransitionAlign`](#transitionalign) | yes |  |  |
| `duration` | [`Tick`](#tick) | yes |  |  |
| `effect` | [`EffectInstance`](#effectinstance) | yes |  |  |
| `from` | integer (uint64, min 0) or null | no |  | Outgoing clip (left) and incoming clip (right); one may be None (fade from/to nothing). |
| `id` | integer (uint64, min 0) | yes |  |  |
| `reverse` | boolean | no | `false` |  |
| `start` | [`Tick`](#tick) | yes |  | Timeline range covered by the transition. |
| `to` | integer (uint64, min 0) or null | no |  |  |

<a id="caption"></a>

### `Caption`

One caption block on a caption track.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `cue_id` | string or null | no | `null` | WebVTT cue identifier, kept for round trips. |
| `duration` | [`Tick`](#tick) | yes |  |  |
| `id` | integer (uint64, min 0) | yes |  |  |
| `media` | array of [`TrackItem`](#trackitem) | no |  | Original styled caption visuals. Item starts are relative to this caption, so moves preserve animation timing. Empty for ordinary editable text captions. |
| `settings` | string | no | `""` | WebVTT cue settings (`line:90% align:start`…), kept verbatim. |
| `speaker` | string or null | no | `null` | Speaker name (WebVTT `<v Name>` voice span). |
| `start` | [`Tick`](#tick) | yes |  | Timeline start (sequence ticks). |
| `style` | [`CaptionStyleOverride`](#captionstyleoverride) | no |  | This caption's own formatting over the track style. |
| `text` | string | yes |  | Caption text; lines separated by `\n`. |
| `untimed` | boolean | no |  | The word times are estimated (spread evenly over the caption), not from speech. |
| `words` | array of [`CaptionWord`](#captionword) | no |  | The words, with timing relative to `start` (see `crate::caption_words`). When present they are the source of truth and `text` follows them. Empty for styled captions (`media`). |

<a id="captionformat"></a>

### `CaptionFormat`

Caption stream format of a track (the reference editor's "Caption Format" choices).

One of:

- `"Subtitle"`: Open/sidecar subtitles (SRT, WebVTT).
- `"Cea608"`: CEA-608 (line 21) closed captions.
- `"Cea708"`: CEA-708 (DTVCC) closed captions.
- `"Teletext"`: EBU Teletext subtitles.

<a id="captionstyle"></a>

### `CaptionStyle`

Track-level caption style (the reference editor's caption track style / Essential Graphics text settings).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `active` | [`CaptionWordStyle`](#captionwordstyle) | no |  | The word being spoken (unset: `highlight`, if any, drawn bold). |
| `align` | [`CaptionAlign`](#captionalign) | no | `"Center"` |  |
| `anchor` | [`CaptionAnchor`](#captionanchor) | no | `"Bottom"` |  |
| `animation` | [`CaptionAnimation`](#captionanimation) | no |  | Entrance, exit, active-word and key-word animation. |
| `background` | boolean | no | `true` | Draw a background box behind each line. |
| `background_color` | array of integer (uint8, min 0, max 255) | no | `[0,0,0,191]` | Background box colour, sRGB + alpha. |
| `background_mode` | [`CaptionBoxMode`](#captionboxmode) | no |  | What the background box covers: each line, each word, or the whole caption. |
| `background_pad` | array of number (float) or null | no |  | Background padding `[x, y]` in em. Unset: line boxes span the line height with 0.3 em at the sides. |
| `background_radius` | number (float) | no |  | Background corner radius as a fraction of the box height (0.5 = pill). |
| `case` | [`CaptionCase`](#captioncase) | no |  | Drawn case (wins over `uppercase` unless `none`). |
| `color` | array of integer (uint8, min 0, max 255) | no | `[255,255,255,255]` | Text colour, sRGB + alpha. |
| `font` | string | no | `"Inter"` | Font family name (bundled or installed; drawn SemiBold). Unknown names fall back to Inter. |
| `glow` | [`CaptionGlow`](#captionglow) or null | no |  |  |
| `gradient` | [`CaptionGradient`](#captiongradient) or null | no |  | Gradient text fill over the caption block (wins over `color`). |
| `group` | [`CaptionGrouping`](#captiongrouping) | no |  | Page rules for captions made with this look. |
| `highlight` | array of integer (uint8, min 0, max 255) or null | no |  | Colour of the `<b>` words (word-by-word highlight captions, `transcript.createCaptions` `highlight`); None draws them bold in the text colour. |
| `italic` | boolean | no |  |  |
| `key` | [`CaptionWordStyle`](#captionwordstyle) | no |  | Key words (`CaptionWord::key`), over their state. |
| `letter_spacing` | number (float) | no |  | Extra space after every letter, in em (0.05 = 5 % of the font size). |
| `line_spacing` | number (float) | no | `1.25` | Line height as a multiple of the font size. |
| `margin` | number (float) | no | `0.07999999821186066` | Distance from the anchored frame edge, as a fraction of the frame height. |
| `outline` | number (float) | no | `0.0` | Text outline width in pixels at 1080 lines (0 = none). |
| `outline_color` | array of integer (uint8, min 0, max 255) | no | `[0,0,0,255]` |  |
| `platform` | [`SafePlatform`](#safeplatform) or null | no |  | Keep the text inside this platform's safe zone (vertical video); unset = the frame. |
| `preset` | string | no |  | The preset (and `:variant`) this look came from, if any. |
| `reserve` | [`CaptionReserve`](#captionreserve) | no |  | Frame edges other graphics own (a sidebar, a top banner): captions are laid out in what is left. |
| `shadow` | number (float) | no | `0.0` | Drop-shadow distance in pixels at 1080 lines, down and to the right (0 = none). |
| `shadow_blur` | number (float) | no |  | Shadow softness: blur radius in pixels at 1080 lines. |
| `shadow_color` | array of integer (uint8, min 0, max 255) | no | `[0,0,0,191]` |  |
| `shadow_offset` | array of number (float) or null | no |  | Shadow offset `[x, y]` in pixels at 1080 lines (wins over `shadow`, the distance at 135 degrees). |
| `size` | number (float) | no | `54.0` | Font size in pixels for a 1080-line frame (scaled with the frame height). |
| `spoken` | [`CaptionWordStyle`](#captionwordstyle) | no |  | Words already spoken. |
| `upcoming` | [`CaptionWordStyle`](#captionwordstyle) | no |  | Words not spoken yet. |
| `uppercase` | boolean | no |  | Draw the text in capitals (the caption text itself is kept as written, for sidecar files and editing). |
| `weight` | integer (uint16, min 0, max 65535) | no |  | Font weight 100..900 (600 = SemiBold, the classic caption weight). |
| `y` | number (float) or null | no |  | Centre of the caption block as a share of the frame height (0.67 = two-thirds down), in place of `anchor` and `margin`. A caption's own `anchor` override puts it back on `anchor`. |

<a id="notetarget"></a>

### `NoteTarget`

What a note points at. `name` is the plain label shown when it was written ("Title", "Caption 3").

One of:

- object with `kind` = `"clip"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `id` | integer (uint64, min 0) | yes |  |  |
  | `kind` | `"clip"` | yes |  |  |
  | `name` | string | yes |  |  |
- object with `kind` = `"caption"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `id` | integer (uint64, min 0) | yes |  |  |
  | `kind` | `"caption"` | yes |  |  |
  | `name` | string | yes |  |  |

<a id="flagstate"></a>

### `FlagState`

Where an AI flag stands: not looked at, the user wants a fix, or the user keeps it as is.

One of:

- `"open"`, `"fix"`, `"ok"`
- `"fixed"`: A review round applied its fix (`ReviewFlag::fixed_in` names the version). Older builds read it as unknown.

<a id="inputmap"></a>

### `InputMap`

How the clips' (stereo) audio feeds the track input: basic channel mapping.

One of:

- `"Stereo"`: L → L, R → R.
- `"Left"`: Left channel to both sides.
- `"Right"`: Right channel to both sides.
- `"Swap"`: L ↔ R.
- `"Mono"`: (L + R) / 2 to both sides.

<a id="automationmode"></a>

### `AutomationMode`

Track automation mode (the dropdown above the M/S/R buttons).

One of:

- `"Off"`: Ignore stored automation; play the static values.
- `"Read"`: Play automation; touching a control during playback does not record.
- `"Latch"`: Record from the first touch; after release keep writing the last value until playback stops.
- `"Touch"`: Record while touched; after release return to the previous automation over the automatch time.
- `"Write"`: Record every automatable control from the start of playback until it stops.

<a id="tracksend"></a>

### `TrackSend`

A send from a strip to a submix.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `level_db` | number (double) | yes |  | Send level (dB); automatable as lane `send.<i>.level`. |
| `muted` | boolean | no | `false` |  |
| `pan` | number (double) | no | `0.0` | Send pan / balance (−100 … 100). |
| `pre_fader` | boolean | no | `false` | Tap before the fader (after the pre-fader inserts) instead of after the post-fader inserts. |
| `target` | integer (uint64, min 0) | yes |  | Destination submix track. |

<a id="multicamaudio"></a>

### `MulticamAudio`

How a multi-camera source sequence plays audio (Create Multi-Camera Source Sequence ▸ Audio).

One of:

- `"Camera1"`: The audio of camera 1 (plus audio-only clips); the other cameras' audio tracks are muted.
- `"AllCameras"`: Every camera's audio, mixed.
- `"SwitchAudio"`: The audio of the selected angle (plus audio-only clips): multi-camera audio clips switch with their angle.

<a id="camera"></a>

### `Camera`

One camera angle of a multi-camera source sequence.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio_tracks` | array of integer (uint64, min 0) | no | `[]` | The angle's audio tracks. |
| `enabled` | boolean | no | `true` | Shown in the Multi-Camera view (Edit Cameras). |
| `name` | string | yes |  |  |
| `source` | integer (uint64, min 0) or null | no |  | The project item the angle was made from. |
| `video_track` | integer (uint64, min 0) or null | no |  | The angle's video track (None for an audio-only source, which is never an angle of the grid but is mixed in). |

<a id="attachment"></a>

### `Attachment`

A file attached to a note (a sketch, a reference image, a grabbed frame), saved next to the project.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `board` | [`Board`](#board) | no | `"whiteboard"` |  |
| `frames` | integer (uint32, min 0) or null | no |  | Storyboard / motion board: how many frames (keys) the drawing has. |
| `kind` | [`AttachmentKind`](#attachmentkind) | yes |  |  |
| `path` | string | yes |  |  |

<a id="mark"></a>

### `Mark`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `points` | array of array of number (float) | yes |  |  |
| `shape` | [`Shape`](#shape) | yes |  |  |

<a id="proposal"></a>

### `Proposal`

Chat's answer to a note: a change (commands + one plain sentence), one question, or why it can't be done.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `at` | [`Tick`](#tick) | no | `0` | Where the before/after pictures are taken (sequence ticks). |
| `cannot` | string | no |  |  |
| `commands` | array of any | no |  | `[{id, params}]` engine commands, run in order on the version copy. |
| `question` | string | no |  |  |
| `summary` | string | no |  |  |

<a id="reach"></a>

### `Reach`

How far a note reaches.

One of:

- `"frame"`: The one frame it was drawn on.
- `"shot"`: The shot under the mark, to the next cut.
- `"scene"`: A range (the note's own start + duration; "while this title is on screen").
- `"video"`: The whole video.
- `"likeThis"`: Every object like the target (every caption, every use of that graphic or clip's media).

<a id="reply"></a>

### `Reply`

One reply in a comment's thread.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `text` | string | yes |  |  |

<a id="notesource"></a>

### `NoteSource`

Where a note came from. Older notes have none and read as typed.

One of:

- `"voice"`: Spoken during review (the voice commentary).
- `"typed"`: Typed, or drawn on the picture.
- `"sketch"`: Drawn on a sketch board.
- `"transcript"`: Made from a transcript line ("Make this the hook").
- `"ai"`: Written by the AI checker.

<a id="notestatus"></a>

### `NoteStatus`

Where a note is in its life. Only the user moves a note to Done.

One of:

- `"open"`
- `"shown"`: Chat proposed a change (or asked a question / said it can't); the card is waiting.
- `"confirmed"`: The user confirmed the change; it lands with the next "Apply".
- `"applied"`: The change landed in a version.
- `"done"`: Closed by the user.

<a id="planitem"></a>

### `PlanItem`

One item of the plan, and the user's answer to it.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `at` | [`Tick`](#tick) | yes |  | Where it is (sequence ticks); `whole` = the whole video. |
| `by_hand` | boolean | no |  | "None of these": the user sets it by hand with the real control; the plan changes nothing for it. |
| `choice` | integer (uint, min 0) or null | no |  | The option picked. |
| `commands` | array of any | no |  | The change of a Do item. |
| `cost` | integer (uint32, min 0) | no | `0` | Estimated cost in thousands of tokens (Do / Pick / Ask). |
| `flag_ids` | array of integer (uint64, min 0) | no |  | The AI flags it answers. |
| `id` | string | yes |  | "i1", "i2"... unique in the plan. |
| `kind` | [`PlanKind`](#plankind) | yes |  |  |
| `note_ids` | array of integer (uint64, min 0) | no |  | The notes it answers (revision note ids). |
| `object_kind` | string | no |  | The kind of object, plural ("Lower thirds"), for a rule's reach. |
| `on` | boolean | no | `false` | A Do item is checked (on by default unless it cannot run). |
| `options` | array of [`PlanOption`](#planoption) | no |  |  |
| `problem` | string | no |  | Why a Do cannot run (its commands failed the check). |
| `question` | string | no |  | The question (Ask). |
| `text` | string | no |  | "Or say it in your own words". |
| `tier` | string | no |  | How big a Chat note's change is (engine `review_plan::triage`, product decision 2026-11-30): "fix" (applied straight to the open timeline as one undo step), "direction" (scene alternatives to compare) or "version" (a new version of the edit). Empty for review-round items. |
| `topic` | string | no |  | What it is about, for repeated preferences ("lower third entrance"). |
| `what` | string | yes |  | What will change, or what it is about. |
| `whole` | boolean | no |  |  |
| `why` | string | no |  |  |

<a id="colorpipeline"></a>

### `ColorPipeline`

Everything the renderer needs to know about a sequence's colour pipeline.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `auto_tone_map` | boolean | yes |  | Tone map HDR and log media into an SDR working space (Auto Tone Map Media). |
| `wide_gamut` | boolean | yes |  | Composite in linear BT.2020 primaries even for a Rec. 709 sequence. |
| `working` | [`WorkingSpace`](#workingspace) | yes |  |  |

<a id="fieldorder"></a>

### `FieldOrder`

Sequence field order: No Fields (Progressive Scan), Upper Field First, Lower Field First.

One of: `"Progressive"`, `"UpperFirst"`, `"LowerFirst"`

<a id="stackmember"></a>

### `StackMember`

One of:

- object with `kind` = `"clip"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `id` | integer (uint64, min 0) | yes |  |  |
  | `kind` | `"clip"` | yes |  |  |
- object with `kind` = `"stack"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `id` | integer (uint64, min 0) | yes |  |  |
  | `kind` | `"stack"` | yes |  |  |

<a id="ease"></a>

### `Ease`

One of: `"linear"`, `"ease_in_out"`

<a id="override"></a>

### `Override`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `ease` | [`Ease`](#ease) | no | `"linear"` |  |
| `id` | string | yes |  | Object id from the outline. |
| `keys` | array of [integer (uint32, min 0), [`Value`](#value)] or null | no |  |  |
| `property` | [`Property`](#property) | yes |  |  |
| `value` | [`Value`](#value) or null | no |  |  |

<a id="maskvertex"></a>

### `MaskVertex`

One path vertex with its incoming/outgoing Bézier tangents (relative to `p`; zero = corner).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `p` | [`Vec2`](#vec2) | yes |  |  |
| `t_in` | [`Vec2`](#vec2) | no |  |  |
| `t_out` | [`Vec2`](#vec2) | no |  |  |

<a id="colorinfo"></a>

### `ColorInfo`

Colour metadata attached to frames.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `matrix` | [`Matrix`](#matrix) | yes |  |  |
| `primaries` | [`Primaries`](#primaries) | yes |  |  |
| `range` | [`Range`](#range) | yes |  |  |
| `transfer` | [`Transfer`](#transfer) | yes |  |  |

<a id="hdrmetadata"></a>

### `HdrMetadata`

HDR static metadata of a stream: SMPTE ST 2086 mastering display luminance and the CTA-861.3 content light levels (MaxCLL / MaxFALL), in cd/m². Read from `mdcv` / `clli` (MP4 / MOV) and Matroska `MasteringMetadata` / `MaxCLL` / `MaxFALL`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `masteringMaxNits` | number (float) or null | no |  |  |
| `masteringMinNits` | number (float) or null | no |  |  |
| `maxCll` | number (float) or null | no |  |  |
| `maxFall` | number (float) or null | no |  |  |

<a id="demoscene"></a>

### `DemoScene`

One of: `"Aurora"`, `"OceanSunset"`, `"CityNight"`, `"Dunes"`, `"Plasma"`, `"Forest"`

<a id="optioncaptions"></a>

### `OptionCaptions`

One option's captions on one caption track, times relative to the group's start.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `captions` | array of [`Caption`](#caption) | yes |  |  |
| `track` | integer (uint64, min 0) | yes |  |  |

<a id="optiontrack"></a>

### `OptionTrack`

One option's material on one track, times relative to the group's start.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `items` | array of [`TrackItem`](#trackitem) | no |  |  |
| `track` | integer (uint64, min 0) | yes |  |  |
| `transitions` | array of [`Transition`](#transition) | no |  |  |

<a id="soundcleanup"></a>

### `SoundCleanup`

A clip's sound cleanup settings.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `clarity` | [`Clarity`](#clarity) | no | (long; see schema) |  |
| `creative` | [`Creative`](#creative) | no | (long; see schema) |  |
| `ducking` | [`Ducking`](#ducking) | no | (long; see schema) |  |
| `kind` | [`AudioType`](#audiotype) | yes |  |  |
| `loudness` | [`Loudness`](#loudness) | no | (long; see schema) |  |
| `mute` | boolean | no | `false` |  |
| `pan` | [`Pan`](#pan) | no | `{"enabled":false,"value":0.0}` |  |
| `preset` | string | no | `""` | Last applied preset ("(Default)" or a preset name); cleared when a setting is changed by hand. |
| `repair` | [`Repair`](#repair) | no | (long; see schema) |  |
| `volume` | [`ClipVolume`](#clipvolume) | no | `{"level_db":0.0,"on":false}` |  |

<a id="fieldoptions"></a>

### `FieldOptions`

Field Options… (stored with the clip).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `processing` | [`FieldProcessing`](#fieldprocessing) | yes |  |  |
| `reverseFieldDominance` | boolean | yes |  |  |

<a id="multicamsel"></a>

### `MulticamSel`

`TrackItem::multicam`: the angle a multi-camera clip shows.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `angle` | integer (uint32, min 0) | yes |  | Camera index into `MulticamSource::cameras` (video clips: the picture; audio clips: the sound when the source switches audio). |
| `enabled` | boolean | yes |  | Multi-Camera ▸ Enable. Off: the clip plays like any nested sequence. |

<a id="timeinterpolation"></a>

### `TimeInterpolation`

Time interpolation for speed-changed clips (Clip ▸ Video Options ▸ Time Interpolation).

One of:

- `"frameSampling"`: Show the nearest earlier source frame (repeats or drops frames).
- `"frameBlending"`: Cross-fade the two source frames around the exact media time.
- `"opticalFlow"`: Motion-compensated in-between frames. Rendered as frame blending for now.

<a id="transitionalign"></a>

### `TransitionAlign`

One of:

- `"CenterAtCut"`, `"StartAtCut"`, `"EndAtCut"`
- `"CustomStart"`: Dragged off-centre in the timeline: the transition keeps its own start (relative to the cut it follows), so `start()` falls back to centring and callers keep the stored start.

<a id="captionstyleoverride"></a>

### `CaptionStyleOverride`

Per-caption overrides of the track style (the reference editor: formatting one caption in Essential Graphics). Unset fields follow the track style.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `align` | [`CaptionAlign`](#captionalign) or null | no |  |  |
| `anchor` | [`CaptionAnchor`](#captionanchor) or null | no |  |  |
| `avoid` | array of array of number (float) | no |  | Boxes `[x, y, w, h]` (px at 1080 lines) this caption must not cover, e.g. a corner card on screen with it. |
| `color` | array of integer (uint8, min 0, max 255) or null | no |  |  |
| `font` | string or null | no |  |  |
| `margin` | number (float) or null | no |  |  |
| `reserve` | [`CaptionReserve`](#captionreserve) or null | no |  | This caption's own reserved edges (e.g. none while a full-screen graphic covers the sidebar). |
| `size` | number (float) or null | no |  |  |
| `y` | number (float) or null | no |  | This caption's own height (the block's centre, share of the frame height) over the track's, e.g. moved clear of a face in its shot. |

<a id="captionword"></a>

### `CaptionWord`

One word of a caption.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `br` | boolean | no |  | The word starts a new line (a `\n` before it in the caption text). |
| `end` | [`Tick`](#tick) | yes |  | End, relative to the caption start. |
| `key` | boolean | no |  | A key word (emphasised by the caption look). |
| `start` | [`Tick`](#tick) | yes |  | Start, relative to the caption start. |
| `style` | [`CaptionWordStyle`](#captionwordstyle) | no |  | This word's own look over the caption's. |
| `text` | string | yes |  | The word as shown: plain text, no markup, no whitespace. |
| `uncensored` | string or null | no |  | The word as spoken, when `captions.censor` masked `text` ("f***"); `captions.censor` with `off` puts it back. Cleared when the word's text is edited. |

<a id="captionwordstyle"></a>

### `CaptionWordStyle`

A look for one word: a word state (`upcoming` / `active` / `spoken`), key words (`key`) or one word's own overrides (`CaptionWord::style`). Unset fields follow the look below it.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bg` | [`CaptionWordBox`](#captionwordbox) or null | no |  | A box or pill behind the word. |
| `color` | array of integer (uint8, min 0, max 255) or null | no |  | Text colour. |
| `font` | string or null | no |  | Font family. |
| `glow` | [`CaptionGlow`](#captionglow) or null | no |  | A glow around the word. |
| `gradient` | [`CaptionGradient`](#captiongradient) or null | no |  | Gradient fill (wins over `color`), spanning the word. |
| `italic` | boolean or null | no |  |  |
| `opacity` | number (float) or null | no |  | 0..1, multiplies the word's text, outline, shadow and glow. |
| `scale` | number (float) or null | no |  | Size multiplier, drawn around the word's centre (neighbours do not move). |
| `weight` | integer (uint16, min 0, max 65535) or null | no |  | Font weight 100..900. |

<a id="captionalign"></a>

### `CaptionAlign`

Horizontal text alignment.

One of: `"Left"`, `"Center"`, `"Right"`

<a id="captionanchor"></a>

### `CaptionAnchor`

Vertical placement of the caption block in the frame.

One of: `"Top"`, `"Middle"`, `"Bottom"`

<a id="captionanimation"></a>

### `CaptionAnimation`

The look's animation slot: entrance, exit, the active (spoken) word and key words.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `active` | [`CaptionMotion`](#captionmotion) | no |  |  |
| `in` | [`CaptionMotion`](#captionmotion) | no |  |  |
| `key` | [`CaptionMotion`](#captionmotion) | no |  |  |
| `out` | [`CaptionMotion`](#captionmotion) | no |  |  |

<a id="captionboxmode"></a>

### `CaptionBoxMode`

What the track background box covers.

One of:

- `"line"`: One box per line (the classic subtitle box).
- `"word"`: One box per word.
- `"block"`: One box around the whole caption.

<a id="captioncase"></a>

### `CaptionCase`

How the caption text is cased when drawn (the caption text itself is kept as written).

One of:

- `"upper"`, `"lower"`
- `"none"`: As written (or capitals when the older `uppercase` flag is set).
- `"title"`: First letter of every word in capitals.

<a id="captionglow"></a>

### `CaptionGlow`

A soft glow around the text (blurred, under the outline).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `color` | array of integer (uint8, min 0, max 255) | yes |  |  |
| `radius` | number (float) | yes |  | Blur radius in pixels at 1080 lines. |

<a id="captiongradient"></a>

### `CaptionGradient`

A two-colour linear gradient fill. The angle follows CSS: 0 = bottom to top, 90 = left to right, 180 = top to bottom (default). It spans the box of what it fills (the caption block for the track look, the word for a word look).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `angle` | number (float) | no | `180.0` |  |
| `from` | array of integer (uint8, min 0, max 255) | yes |  |  |
| `to` | array of integer (uint8, min 0, max 255) | yes |  |  |

<a id="captiongrouping"></a>

### `CaptionGrouping`

Page rules a look wants when captions are made from the transcript (`transcript.createCaptions {preset}`). Unset = the command's defaults (42 characters, 2 lines, no word limit).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `lines` | integer (uint32, min 0) or null | no |  | Most lines on one page. |
| `max_chars` | integer (uint32, min 0) or null | no |  | Most characters on one line. |
| `max_words` | integer (uint32, min 0) or null | no |  | Most words on one page (1 = one word at a time). |

<a id="safeplatform"></a>

### `SafePlatform`

The platform whose safe zone to use.

One of:

- `"tiktok"`, `"reels"`, `"shorts"`
- `"all"`: The union of the three: safe everywhere.

<a id="captionreserve"></a>

### `CaptionReserve`

Pixels reserved at each frame edge, at 1080 lines (scaled with the frame height, like `size`).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bottom_px` | number (float) | no | `0.0` |  |
| `left_px` | number (float) | no | `0.0` |  |
| `right_px` | number (float) | no | `0.0` |  |
| `top_px` | number (float) | no | `0.0` |  |

<a id="board"></a>

### `Board`

The board an attachment was made on.

One of: `"whiteboard"`, `"canvas"`, `"storyboard"`, `"motion"`

<a id="attachmentkind"></a>

### `AttachmentKind`

What kind of file an attachment is.

One of:

- `"sketch"`: A drawing made on a board.
- `"image"`: A reference image (pasted or dropped).
- `"frame"`: A grabbed Program frame.

<a id="shape"></a>

### `Shape`

The drawn shape. Points are in frame space, 0..1 on both axes (top-left origin), so a mark survives a different preview size.

One of:

- `"pen"`: A rough line kept as drawn (an underline or a path).
- `"arrow"`: Two points: tail, head.
- `"circle"`: Two points: the bounding box corners.
- `"box"`: Two points: the corners.
- `"text"`: One point: a pin (where the comment sits). Saved as "text" (its V1 name); "pin" is read too.
- `"move"`: Two points: where the object was grabbed and where it was dropped (the move hand; the drag is the note).

<a id="plankind"></a>

### `PlanKind`

What kind of answer an item needs.

One of:

- `"do"`: A clear fix: it will be done unless unchecked.
- `"pick"`: A matter of taste: pick one of the options (or set it by hand).
- `"ask"`: A vague note: answer the question.
- `"big"`: A structural change: pick how far to go, each with its cost.

<a id="planoption"></a>

### `PlanOption`

One option of a Pick, Ask or Big item.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `commands` | array of any | no |  | `[{id, params}]`, checked and dry-run when the plan was made. |
| `cost` | integer (uint32, min 0) | no | `0` | Estimated cost in thousands of tokens. |
| `heard` | array of string | no |  | A note option's words that must be heard once it is made ("the GT3 RS"): the app checks the sequence transcript on the trial copy before offering it. |
| `label` | string | yes |  |  |
| `problem` | string | no |  | Why it cannot run (its commands failed the check), when it cannot. |
| `removes` | boolean | no |  | A note option that takes material out on purpose (the edit gets shorter). |
| `still` | any | no |  | A note option with no commands: the picture that shows the idea ({at_s?, show: camera\|program, box?, missing?}, engine `review_note_visual::clean_still`). Null when none. |
| `tag` | string | no |  | A short tag for what kind of choice this is ("calm"), to notice a repeated preference. |

<a id="workingspace"></a>

### `WorkingSpace`

Sequence working colour space (Sequence Settings ▸ Color).

One of: `"Rec709"`, `"Rec2100Pq"`, `"Rec2100Hlg"`

<a id="value"></a>

### `Value`

One of:

- boolean
- number (double)
- array of number (double)
- string: sRGB `#rrggbb`.

<a id="property"></a>

### `Property`

One of:

- `"position"`, `"rotation"`, `"scale"`, `"visible"`, `"material.color"`, `"material.emissive"`, `"material.roughness"`, `"material.metalness"`, `"light.color"`, `"light.intensity"`, `"camera.fov"`, `"camera.near"`, `"camera.far"`
- `"material.opacity"`: Values below 1 also turn on `transparent` (on the object's private material copy).
- `"camera.target"`: World point to aim at (`lookAt`); applied after all other overrides of the frame.

<a id="matrix"></a>

### `Matrix`

YUV ↔ RGB matrix coefficients.

One of: `"Bt601"`, `"Bt709"`, `"Bt2020Ncl"`

<a id="primaries"></a>

### `Primaries`

One of: `"Bt709"`, `"Bt601_625"`, `"Bt601_525"`, `"Bt2020"`, `"P3D65"`

<a id="range"></a>

### `Range`

One of:

- `"Full"`
- `"Limited"`: 16–235 (8-bit) "video" range.

<a id="transfer"></a>

### `Transfer`

Transfer characteristics.

One of:

- `"Srgb"`, `"Linear"`
- `"Bt709"`: BT.709 / BT.1886 display (we use pure 2.4 gamma for display-referred decode, as NLEs do).
- `"Pq"`: SMPTE ST 2084.
- `"Hlg"`: ARIB STD-B67.

<a id="clarity"></a>

### `Clarity`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `dynamics` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `enabled` | boolean | no | `true` |  |
| `enhance` | [`Slot`](#slot) | no | `{"amount":10.0,"on":false}` | Enhance Speech; `amount` is the mix (0…10). |
| `enhance_tone` | integer (uint32, min 0) | no | `0` | 0 = low tone (lower voices), 1 = high tone. |
| `eq` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `eq_preset` | string | no | `"Balanced Voice"` |  |

<a id="creative"></a>

### `Creative`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | no | `true` |  |
| `reverb` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `reverb_preset` | string | no | `"Small Room"` |  |
| `width` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` | Stereo Width (Ambience): 0…10 → 100…200 %. |

<a id="ducking"></a>

### `Ducking`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `against` | array of [`AudioType`](#audiotype) | no | `["Dialogue"]` | Duck against clips of these types. |
| `against_untyped` | boolean | no | `false` | Also duck against clips without an audio type. |
| `enabled` | boolean | no | `false` |  |
| `fade_s` | number (double) | no | `0.8` | Fade length (s). |
| `reduce_db` | number (double) | no | `-15.0` | Reduction in dB (negative). |
| `sensitivity` | number (double) | no | `6.0` | 0…10: how quiet a trigger may be and still count. |

<a id="audiotype"></a>

### `AudioType`

Clip audio type.

One of: `"Dialogue"`, `"Music"`, `"SFX"`, `"Ambience"`

<a id="loudness"></a>

### `Loudness`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | no | `true` |  |
| `gain_db` | number (double) | no | `0.0` | Gain the match applied (dB); part of the clip gain while the section is on. |
| `measured_lufs` | number (double) or null | no | `null` | Integrated loudness measured by the last Auto-Match (LUFS, before the match gain). |
| `target_lufs` | number (double) or null | no | `null` | Target used by the last Auto-Match. |

<a id="pan"></a>

### `Pan`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | no | `false` |  |
| `value` | number (double) | no | `0.0` | −100 (left) … +100 (right). |

<a id="repair"></a>

### `Repair`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `deess` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `dehum` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `enabled` | boolean | no | `true` |  |
| `hum_hz` | integer (uint32, min 0) | no | `60` | Mains frequency for DeHum: 50 or 60 Hz. |
| `noise` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `reverb` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |
| `rumble` | [`Slot`](#slot) | no | `{"amount":5.0,"on":false}` |  |

<a id="clipvolume"></a>

### `ClipVolume`

Clip Volume (footer): an offset in dB on the clip's Volume level while `on`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `level_db` | number (double) | no | `0.0` |  |
| `on` | boolean | no | `false` |  |

<a id="fieldprocessing"></a>

### `FieldProcessing`

One of: `"none"`, `"alwaysDeinterlace"`, `"flickerRemoval"`

<a id="captionwordbox"></a>

### `CaptionWordBox`

A box (or pill) behind one word.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `color` | array of integer (uint8, min 0, max 255) | yes |  |  |
| `pad` | array of number (float) or null | no |  | Padding `[x, y]` around the word's letters, in em (fractions of the font size). Default [0.18, 0.08]. |
| `radius` | number (float) | no |  | Corner radius as a fraction of the box height: 0 = square, 0.5 = pill. |

<a id="captionmotion"></a>

### `CaptionMotion`

One animation of the look.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `amount` | number (float) | no |  | Strength, 1 = the kind's default. |
| `duration` | number (float) | no |  | Seconds; 0 = the kind's own default. |
| `kind` | [`CaptionMotionKind`](#captionmotionkind) | no | `"none"` |  |
| `unit` | [`CaptionMotionUnit`](#captionmotionunit) | no |  |  |

<a id="slot"></a>

### `Slot`

A checkbox + 0…10 slider pair.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `amount` | number (double) | yes |  |  |
| `on` | boolean | yes |  |  |

<a id="captionmotionkind"></a>

### `CaptionMotionKind`

Animation kinds (spec 097 items 6-8), evaluated from time alone by the renderer (`assembly_captions::motion`). One list for every slot; `CaptionMotionKind::fits` says which slot a kind belongs to (`in`: entrances, `out`: exits, `active`/`key`: emphasis).

One of: `"none"`, `"fade-in"`, `"pop-in"`, `"bounce-in"`, `"scale-in"`, `"drop-in"`, `"slide-up"`, `"slide-down"`, `"slide-left"`, `"slide-right"`, `"blur-in"`, `"type-on"`, `"wipe-in"`, `"glitch-in"`, `"fade-out"`, `"pop-out"`, `"scale-out"`, `"slide-down-out"`, `"slide-up-out"`, `"blur-out"`, `"pop"`, `"bounce"`, `"lift"`, `"wiggle"`, `"shake"`, `"pulse"`, `"slam"`

<a id="captionmotionunit"></a>

### `CaptionMotionUnit`

What one animation moves as a unit.

One of:

- `"caption"`, `"line"`, `"word"`
- `"letter"`: Letter by letter (entrances only; elsewhere it acts as `word`).

## Motion graphics (embedded motion graphics project, schema 2)

`PodcastGraphic.project` holds this document as a JSON string. Definitions are prefixed `motion.`.

<a id="motion-projectfile"></a>

### `motion.ProjectFile`

An Assembly Pro Engine project saved as JSON text (the motion graphics document, project schema 2). Written by `assembly_motion_project::Project::to_file_json`: the project's own fields plus `savedBy`, and `_assemblyScene` on graphics generated from a scene recipe.

All fields of [`motion.Project`](#motion-project), plus:

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `_assemblyScene` | object | no |  | Assembly Pro provenance of a graphic generated from a scene recipe (`podcast.graphic.importScene`): the recipe, the map from recipe layer keys to layer ids, the generated baseline values, a revision counter and which properties were edited by hand, so the graphic can be regenerated without losing manual edits. Free-form and owned by Assembly Pro; other readers ignore it. |
| `savedBy` | string | no |  | The motion engine version that wrote the text (`major.minor.patch`). Optional; plain JSON hand-offs omit it. |

<a id="motion-project"></a>

### `motion.Project`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `items` | map integer-string → [`motion.Item`](#motion-item) | yes |  |  |
| `next_id` | integer (uint64, min 0) | yes |  |  |
| `render_prefs` | [`motion.RenderQueuePrefs`](#motion-renderqueueprefs) | no |  | Render Queue preferences (Notify, storage overflow folders). |
| `render_queue` | array of [`motion.RenderQueueItem`](#motion-renderqueueitem) | no |  | The Render Queue (Composition ▸ Add to Render Queue). |
| `render_templates` | [`motion.RenderTemplates`](#motion-rendertemplates) | no |  | Render Settings / Output Module templates and their defaults. |
| `schema` | integer (uint32, min 0) | yes |  |  |
| `settings` | [`motion.ProjectSettings`](#motion-projectsettings) | yes |  |  |

<a id="motion-item"></a>

### `motion.Item`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `comment` | string | no | `""` |  |
| `id` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
| `kind` | [`motion.ItemKind`](#motion-itemkind) | yes |  |  |
| `label` | [`motion.Label`](#motion-label) | yes |  |  |
| `name` | string | yes |  |  |
| `parent` | [`motion.ItemId`](#motion-itemid) or null | no | `null` | Containing folder (None = project root). |
| `proxy` | [`motion.Proxy`](#motion-proxy) or null | no |  | The item's proxy (footage and compositions). |

<a id="motion-renderqueueprefs"></a>

### `motion.RenderQueuePrefs`

Project-wide Render Queue preferences.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `notify` | boolean | no | `false` | Notify when the render finishes (a sound and a notification in the desktop app). |
| `overflow_folders` | array of string | no |  | Storage overflow folders, used in order when the output volume is full. |

<a id="motion-renderqueueitem"></a>

### `motion.RenderQueueItem`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `comp` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
| `extra_outputs` | array of [`motion.OutputModule`](#motion-outputmodule) | no |  | Further Output Modules (Composition ▸ Add Output Module): the same frames are encoded once per module. |
| `id` | integer (uint64, min 0) | yes |  | Stable id (unique within the queue). |
| `last_output` | string or null | no | `null` | Resolved path of the last render (first file for sequences). |
| `log` | [`motion.RenderLog`](#motion-renderlog) | no |  | The Log menu: what the render log next to the output records. |
| `output` | [`motion.OutputModule`](#motion-outputmodule) | no | (long; see schema) |  |
| `post_render` | [`motion.PostRenderAction`](#motion-postrenderaction) | no |  | Post-Render Action of the first output module. |
| `render` | boolean | yes |  | The Render checkbox. |
| `render_time` | number (double) or null | no | `null` | Seconds the last render took. |
| `settings` | [`motion.RenderSettings`](#motion-rendersettings) | no | (long; see schema) |  |
| `started` | integer (uint64, min 0) or null | no | `null` | Unix seconds when the last render of this item started. |
| `status` | [`motion.RenderStatus`](#motion-renderstatus) | no | `"Queued"` |  |

<a id="motion-rendertemplates"></a>

### `motion.RenderTemplates`

Templates saved with the project, plus the defaults.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `defaults` | [`motion.TemplateDefaults`](#motion-templatedefaults) | no | (long; see schema) |  |
| `output_modules` | array of [`motion.OutputModule`](#motion-outputmodule) | no |  |  |
| `render_settings` | array of [`motion.RenderSettings`](#motion-rendersettings) | no |  |  |

<a id="motion-projectsettings"></a>

### `motion.ProjectSettings`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `audio_sample_rate` | integer (uint32, min 0) | yes |  |  |
| `bit_depth` | [`motion.BitDepth`](#motion-bitdepth) | yes |  |  |
| `blend_linear` | boolean | no | `false` | Blend Colors Using 1.0 Gamma: layers blend in linear light (sources and effects stay in the working space's encoding). |
| `color_engine` | [`motion.ColorEngine`](#motion-colorengine) | no | `"Adobe"` | Color Engine (vendor-style built-in or OCIO with ACES working spaces). |
| `comment` | string | no |  | The project's comment (Metadata panel). |
| `frame_start` | integer (int64) | yes |  | Frame numbering starts at 0 (or 1). |
| `gpu_acceleration` | boolean | no | `true` | Video Rendering and Effects ▸ Use: Mercury GPU Acceleration (`true`, the default; used when a GPU adapter exists) or Mercury Software Only (`false`, the CPU compositor). |
| `hdr` | [`motion.HdrMode`](#motion-hdrmode) | no | `"Clip"` | HDR handling for standard-dynamic-range output (display and renders). |
| `linearize` | boolean | yes |  | Linearize Working Space: the working space uses linear light (1.0 gamma) for everything (sources, effects, blending). Needs a working space. |
| `output_space` | [`motion.ColorSpace`](#motion-colorspace) or null | no | `null` | The space the top-level comp is output in (renders and the viewer's source). `None` = sRGB; Rec. 2100 PQ / HLG give HDR output. |
| `time_display` | [`motion.TimeDisplayStyle`](#motion-timedisplaystyle) | yes |  |  |
| `working_space` | [`motion.ColorSpace`](#motion-colorspace) or null | no | `null` | Working Space (colour management). `None` = no colour management. |

<a id="motion-itemid"></a>

### `motion.ItemId`

Type: integer (uint64, min 0)

<a id="motion-itemkind"></a>

### `motion.ItemKind`

One of:

- object with `type` = `"Folder"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Folder"` | yes |  |  |
- object with `type` = `"Comp"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Comp"` | yes |  |  |
- object with `type` = `"Footage"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Footage"` | yes |  |  |
- object with `type` = `"Solid"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Solid"` | yes |  |  |

<a id="motion-label"></a>

### `motion.Label`

Item/layer label colours (16 slots + None), defaults as in the public Labels preferences.

One of: `"None"`, `"Red"`, `"Yellow"`, `"Aqua"`, `"Pink"`, `"Lavender"`, `"Peach"`, `"SeaFoam"`, `"Blue"`, `"Green"`, `"Purple"`, `"Orange"`, `"Brown"`, `"Fuchsia"`, `"Cyan"`, `"Sandstone"`, `"DarkGreen"`

<a id="motion-proxy"></a>

### `motion.Proxy`

A proxy: a stand-in file used instead of a footage item or composition (File ▸ Set Proxy / Create Proxy), when its Use Proxy switch is on and the render's Proxy Use allows it.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | no | `true` | Use Proxy (the Project panel's proxy indicator: filled = in use, hollow = set but off). |
| `footage` | [`motion.Footage`](#motion-footage) | yes |  | The proxy's footage (path, size, rate…; File ▸ Interpret Footage ▸ Proxy edits it). |

<a id="motion-outputmodule"></a>

### `motion.OutputModule`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `alpha_mode` | [`motion.OutputAlphaMode`](#motion-outputalphamode) | no | `"Straight"` | Color: straight or premultiplied RGB with alpha. |
| `audio` | [`motion.AudioOutput`](#motion-audiooutput) | no | `"Auto"` |  |
| `audio_channels` | integer (uint8, min 0, max 255) | no | `2` | 1 (mono) or 2 (stereo). |
| `audio_format` | [`motion.AudioFormat`](#motion-audioformat) | no | `"S16"` |  |
| `audio_sample_rate` | integer (uint32, min 0) | no | `48000` |  |
| `bitrate_kbps` | integer (uint32, min 0) | no | `10000` | H.264 target bitrate (and WebM's when `webm_bitrate`; HEVC / AV1 with `RateControlMode::Bitrate`). |
| `channels` | [`motion.Channels`](#motion-channels) | no | `"Rgb"` |  |
| `codec` | [`motion.VideoCodecOptions`](#motion-videocodecoptions) | no | (long; see schema) | HEVC / AV1 options. |
| `crop` | [`motion.Crop`](#motion-crop) | no | (long; see schema) |  |
| `format` | [`motion.OutputFormat`](#motion-outputformat) | no | `"H264"` |  |
| `gif_loop` | boolean | no | `true` | GIF: loop forever. |
| `include_project_link` | boolean | no | `true` | Include Project Link: kept for parity; the motion engine's writers have no place to store a link back to the project, so it changes nothing in the file. |
| `keyframe_interval` | integer (uint32, min 0) | no | `0` | Movies: frames between key frames (0 = automatic, two seconds). |
| `name` | string | no |  | The template this module came from ("" or "Custom" once edited). |
| `opus_application` | [`motion.OpusApplication`](#motion-opusapplication) | no | `"Audio"` |  |
| `opus_bitrate_kbps` | integer (uint32, min 0) | no | `192` | WebM Opus audio bitrate (stereo total), kbit/s. |
| `output` | string | no | `"[compName].[fileExtension]"` | Output path or template (see the module docs). |
| `prores_profile` | [`motion.ProResProfile`](#motion-proresprofile) | no | `"Hq"` |  |
| `quality` | integer (uint8, min 0, max 255) | no | `90` | JPEG / WebM quality 1–100. |
| `resize` | [`motion.Resize`](#motion-resize) | no | (long; see schema) |  |
| `webm_bitrate` | boolean | no | `false` | WebM: rate control by `bitrate_kbps` instead of `quality`. |
| `webm_codec` | [`motion.WebmVideoCodec`](#motion-webmvideocodec) | no | `"Vp9"` | WebM video codec. |

<a id="motion-renderlog"></a>

### `motion.RenderLog`

Render Queue item ▸ Log.

One of:

- `"ErrorsOnly"`: A log only when the render fails.
- `"PlusSettings"`: Always: the result plus every Render Settings and Output Module setting.
- `"PlusPerFrameInfo"`: Also one line per rendered frame.

<a id="motion-postrenderaction"></a>

### `motion.PostRenderAction`

What happens after an item renders (Output Module ▸ Post-Render Action).

One of:

- `"None"`
- `"Import"`: Import the rendered file into the project.
- `"ImportAndReplace"`: Import it and replace every use of the rendered composition (Composition ▸ Pre-render).
- `"SetProxy"`: Set the rendered file as the composition's proxy (File ▸ Create Proxy).

<a id="motion-rendersettings"></a>

### `motion.RenderSettings`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `color_depth` | [`motion.ColorDepth`](#motion-colordepth) | no | `"Current"` | Color Depth. |
| `effects` | [`motion.EffectsMode`](#motion-effectsmode) | no | `"Current"` | Effects: Current Settings / All On / All Off. |
| `field_render` | [`motion.FieldRender`](#motion-fieldrender) | no | `"Off"` | Field Render. |
| `frame_blending` | [`motion.SwitchOverride`](#motion-switchoverride) | no | `"Current"` | Frame Blending: Current Settings / On for Checked Layers / Off for All Layers. |
| `frame_rate` | [`motion.FrameRate`](#motion-framerate) or null | no | `null` | `None` = use the comp's frame rate (Time Sampling ▸ Use comp's frame rate). |
| `guide_layers` | [`motion.CurrentOrOff`](#motion-currentoroff) | no | `"AllOff"` | Guide Layers: Current Settings / All Off. |
| `motion_blur` | boolean | no | `true` | Motion blur allowed at all (false = Off for All Layers; see `motion_blur_mode`). |
| `motion_blur_mode` | [`motion.SwitchOverride`](#motion-switchoverride) | no | `"Current"` | Motion Blur: Current Settings / On for Checked Layers / Off for All Layers. |
| `name` | string | no |  | The template these settings came from ("" or "Custom" once edited). |
| `proxy_use` | [`motion.ProxyUse`](#motion-proxyuse) | no | `"UseNone"` | Proxy Use (Best Settings: Use No Proxies). |
| `pulldown` | [`motion.Pulldown`](#motion-pulldown) | no | `"Off"` | 3:2 Pulldown phase (with field rendering). |
| `quality` | [`motion.RenderQuality`](#motion-renderquality) | no | `"Best"` |  |
| `resolution` | number (double) | no | `1.0` | Output scale (1 = Full, 0.5 = Half, 1/3 = Third, 0.25 = Quarter). |
| `skip_existing` | boolean | no | `false` | Image sequences: skip frames whose file already exists. |
| `solo` | [`motion.CurrentOrOff`](#motion-currentoroff) | no | `"Current"` | Solo Switches: Current Settings / All Off. |
| `storage_overflow` | boolean | no | `true` | Use Storage Overflow: when the output volume is full, continue in the project's overflow folders. |
| `time_span` | [`motion.TimeSpan`](#motion-timespan) | no | `{"kind":"WorkArea"}` |  |

<a id="motion-renderstatus"></a>

### `motion.RenderStatus`

Render Queue item status (the Status column).

One of:

- `"Queued"`, `"NeedsOutput"`, `"Rendering"`, `"Done"`, `"UserStopped"`
- `"Unqueued"`: Render checkbox off.
- `{"Failed": …}` with string

<a id="motion-templatedefaults"></a>

### `motion.TemplateDefaults`

Defaults per slot (template names).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `output_modules` | array of [[`motion.TemplateSlot`](#motion-templateslot), string] | no | (long; see schema) |  |
| `render_settings` | array of [[`motion.TemplateSlot`](#motion-templateslot), string] | no | (long; see schema) |  |

<a id="motion-bitdepth"></a>

### `motion.BitDepth`

Project bit depth.

One of: `"Bpc8"`, `"Bpc16"`, `"Bpc32"`

<a id="motion-colorengine"></a>

### `motion.ColorEngine`

Project Settings ▸ Color ▸ Color Engine.

One of:

- `"Adobe"`: Built-in colour management (ICC-style working spaces).
- `"Ocio"`: OCIO managed, with the built-in configuration (ACES working spaces).

<a id="motion-hdrmode"></a>

### `motion.HdrMode`

Project Settings ▸ Color ▸ HDR: how over-range (HDR) values reach a standard-dynamic-range display or output.

One of:

- `"Clip"`: Values above 1.0 clip.
- `"Compand"`: Highlights above 80% are companded (an exponential knee) into the remaining range.
- `"ToneMap"`: Extended Reinhard tone mapping of luminance (white at 4.0).

<a id="motion-colorspace"></a>

### `motion.ColorSpace`

An RGB colour space.

One of:

- `"Srgb"`: sRGB IEC 61966-2-1.
- `"Rec709"`: HDTV Rec. 709 (gamma 2.4).
- `"Rec2020"`: UHDTV Rec. 2020 (gamma 2.4).
- `"DisplayP3"`: Display P3.
- `"AcesCg"`: ACEScg (AP1, linear).
- `"Aces2065"`: ACES2065-1 (AP0, linear).
- `"Rec2100Pq"`: Rec. 2100 PQ (BT.2020 primaries, SMPTE ST 2084).
- `"Rec2100Hlg"`: Rec. 2100 HLG (BT.2020 primaries, hybrid log-gamma).

<a id="motion-timedisplaystyle"></a>

### `motion.TimeDisplayStyle`

One of:

- `"Timecode"`, `"Frames"`
- `"Feet35"`: Feet + Frames, 35 mm film (16 frames per foot).
- `"Feet16"`: Feet + Frames, 16 mm film (40 frames per foot).

<a id="motion-comp"></a>

### `motion.Comp`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `background` | array of number (float) | yes |  |  |
| `display_start` | [`motion.Tick`](#motion-tick) | yes |  | Start timecode/frame shown for time 0. |
| `draft_3d` | boolean | no | `false` |  |
| `duration` | [`motion.Tick`](#motion-tick) | yes |  |  |
| `enable_frame_blending` | boolean | no | `true` |  |
| `enable_motion_blur` | boolean | no | `true` |  |
| `essential` | [`motion.EssentialGraphics`](#motion-essentialgraphics) or null | no |  | Essential Graphics: the controls this comp exposes to instances and templates. |
| `frame_rate` | [`motion.FrameRate`](#motion-framerate) | yes |  |  |
| `global_light` | [`motion.GlobalLight`](#motion-globallight) | no | (long; see schema) | Global Light for layer styles (Layer ▸ Layer Styles ▸ Blending Options). |
| `guides` | array of [`motion.Guide`](#motion-guide) | no |  | Viewer guides (View ▸ Add Guide…), in comp pixels. |
| `height` | integer (uint32, min 0) | yes |  |  |
| `hide_shy` | boolean | no | `false` | Comp switches (timeline toolbar). |
| `layers` | array of [`motion.Layer`](#motion-layer) | yes |  | Layer #1 first (top of the stack). |
| `markers` | array of [`motion.Marker`](#motion-marker) | no | `[]` |  |
| `motion_blur_adaptive_limit` | integer (uint32, min 0) | no | `128` | Adaptive Sample Limit (Composition Settings ▸ Advanced): the most samples a 2D layer gets when it moves far within the shutter. |
| `motion_blur_samples` | integer (uint32, min 0) | yes |  | Samples Per Frame: the minimum motion-blur samples (and the count for 3D layers). |
| `pixel_aspect` | number (double) | yes |  |  |
| `poster_time` | [`motion.Tick`](#motion-tick) | no | `0` |  |
| `preserve_frame_rate` | boolean | no | `false` | Composition Settings ▸ Advanced ▸ Preserve frame rate when nested or in render queue: nested in another comp, or rendered at another rate, it shows only its own frames. |
| `preserve_resolution` | boolean | no | `false` | Composition Settings ▸ Advanced ▸ Preserve resolution when nested: nested in a comp previewed at a lower resolution, it still renders at full size. |
| `renderer` | [`motion.Renderer`](#motion-renderer) | no | `"Classic3D"` |  |
| `shutter_angle` | number (double) | yes |  |  |
| `shutter_phase` | number (double) | yes |  |  |
| `width` | integer (uint32, min 0) | yes |  |  |
| `work_area` | [[`motion.Tick`](#motion-tick), [`motion.Tick`](#motion-tick)] | yes |  |  |

<a id="motion-footage"></a>

### `motion.Footage`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `alpha` | [`motion.AlphaMode`](#motion-alphamode) | yes |  |  |
| `codec` | string | no | `""` |  |
| `color_profile` | [`motion.ColorSpace`](#motion-colorspace) or null | no |  | Colour profile (from the file's metadata, or Interpret Footage). `None` = sRGB. |
| `data` | string or null | no |  | Data footage (`FootageKind::Data`): the file's text (JSON, CSV or TSV), kept in the project so expressions read it everywhere (and on the web). |
| `duration` | [`motion.Tick`](#motion-tick) | yes |  |  |
| `fields` | [`motion.FieldOrder`](#motion-fieldorder) | no |  | Interpret Footage ▸ Fields and Pulldown ▸ Separate Fields. |
| `frame_rate` | [`motion.FrameRate`](#motion-framerate) | yes |  |  |
| `has_audio` | boolean | yes |  |  |
| `has_video` | boolean | yes |  |  |
| `height` | integer (uint32, min 0) | yes |  |  |
| `invert_alpha` | boolean | no |  | Interpret Footage ▸ Alpha ▸ Invert Alpha. |
| `kind` | [`motion.FootageKind`](#motion-footagekind) | yes |  |  |
| `layer` | [`motion.SourceLayer`](#motion-sourcelayer) or null | no |  | One layer of a layered file (Photoshop) instead of its merged image. |
| `linear_light` | boolean | no |  | Interpret Footage ▸ Color ▸ Interpret As Linear Light: the file's values are linear. |
| `loop_count` | integer (uint32, min 0) | no | `1` |  |
| `missing` | boolean | no | `false` |  |
| `native_rate` | [`motion.FrameRate`](#motion-framerate) or null | no | `null` | Native rate before "Conform to frame rate". |
| `page` | integer (uint32, min 0) | no |  | PDF / Illustrator footage: the page shown (0-based; File ▸ Import ▸ Page). |
| `path` | string | yes |  |  |
| `pixel_aspect` | number (double) | yes |  |  |
| `premul_color` | array of number (float) | no | `[0.0,0.0,0.0]` |  |
| `sequence` | array of string | no |  | Image sequence files (when kind = Sequence). |
| `width` | integer (uint32, min 0) | yes |  |  |

<a id="motion-solid"></a>

### `motion.Solid`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `color` | array of number (float) | yes |  |  |
| `height` | integer (uint32, min 0) | yes |  |  |
| `pixel_aspect` | number (double) | yes |  |  |
| `width` | integer (uint32, min 0) | yes |  |  |

<a id="motion-outputalphamode"></a>

### `motion.OutputAlphaMode`

Output Module ▸ Color: how RGB is stored with alpha.

One of:

- `"Straight"`: Unmatted colour.
- `"Premultiplied"`: Colour multiplied by alpha (matted with black).

<a id="motion-audiooutput"></a>

### `motion.AudioOutput`

Output Module ▸ Audio Output.

One of:

- `"On"`, `"Off"`
- `"Auto"`: On when the comp has audible layers.

<a id="motion-audioformat"></a>

### `motion.AudioFormat`

Output Module ▸ Audio Output ▸ sample format (PCM outputs: WAV, AIFF, QuickTime).

One of:

- `"S16"`, `"S24"`
- `"F32"`: 32-bit float (WAV, QuickTime; AIFF writes 24-bit).

<a id="motion-channels"></a>

### `motion.Channels`

Output Module ▸ Channels.

One of:

- `"Rgb"`: Opaque, composited over the comp background colour.
- `"Rgba"`: With alpha (straight or premultiplied: `AlphaMode`).
- `"Alpha"`: The alpha channel alone, as an opaque greyscale matte.

<a id="motion-videocodecoptions"></a>

### `motion.VideoCodecOptions`

Video codec options of the HEVC and AV1 formats (and AV1 in WebM).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `level` | integer (uint8, min 0, max 255) or null | no | `null` | Level × 10 (`41` = level 4.1); `None` picks the lowest level that fits the frame size and rate. |
| `profile` | [`motion.CodecProfile`](#motion-codecprofile) | no | `"Main"` |  |
| `quality` | integer (uint8, min 0, max 255) | no | `70` | Constant-quality setting 1–100 (100 ≈ visually lossless), used with `RateControlMode::Quality`. |
| `rate_control` | [`motion.RateControlMode`](#motion-ratecontrolmode) | no | `"Bitrate"` |  |

<a id="motion-crop"></a>

### `motion.Crop`

Output Module ▸ Crop (pixels of the rendered frame; negative values add transparent pixels).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `bottom` | integer (int32) | no | `0` |  |
| `enabled` | boolean | no | `false` |  |
| `left` | integer (int32) | no | `0` |  |
| `right` | integer (int32) | no | `0` |  |
| `roi` | array of number (double) or null | no | `null` |  |
| `top` | integer (int32) | no | `0` |  |
| `use_roi` | boolean | no | `false` | Use Region of Interest: crop to `roi` (comp pixels, captured from the viewer's region of interest when the option is turned on) instead of the edge values. |

<a id="motion-outputformat"></a>

### `motion.OutputFormat`

Output Module ▸ Format.

One of:

- `"PngSequence"`, `"JpegSequence"`, `"TiffSequence"`
- `"H264"`: H.264 video (+ AAC audio) in MP4.
- `"ProRes"`: Apple ProRes in QuickTime (+ PCM audio). 4444 when channels include alpha.
- `"ExrSequence"`: OpenEXR sequence (32-bit float, linear light).
- `"Gif"`: Animated GIF.
- `"WebM"`: WebM: VP9 video (alpha with RGB + Alpha) + Opus audio.
- `"Wav"`: Audio only: WAV (16-bit PCM).
- `"Aiff"`: Audio only: AIFF (16-bit PCM).
- `"Hevc"`: HEVC (H.265) video (+ AAC audio) in MP4 (`hvc1`).
- `"Av1"`: AV1 video (+ AAC audio) in MP4 (`av01`). WebM with AV1: `OutputFormat::WebM` with `WebmVideoCodec::Av1`.

<a id="motion-opusapplication"></a>

### `motion.OpusApplication`

Opus coding application: general audio (music and mixed content) or voice (speech-tuned SILK / hybrid coding at low bitrates).

One of: `"Audio"`, `"Voip"`

<a id="motion-proresprofile"></a>

### `motion.ProResProfile`

ProRes flavour.

One of: `"Proxy"`, `"Lt"`, `"Standard"`, `"Hq"`, `"P4444"`, `"P4444Xq"`

<a id="motion-resize"></a>

### `motion.Resize`

Output Module ▸ Resize.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | no | `false` |  |
| `height` | integer (uint32, min 0) | no | `1080` |  |
| `lock_aspect` | boolean | no | `true` | Lock Aspect Ratio: setting one dimension derives the other from the rendered frame. |
| `quality` | [`motion.ResizeQuality`](#motion-resizequality) | no | `"High"` |  |
| `width` | integer (uint32, min 0) | no | `1920` |  |

<a id="motion-webmvideocodec"></a>

### `motion.WebmVideoCodec`

The video codec of a WebM output.

One of:

- `"Vp9"`
- `"Av1"`: AV1 (`V_AV1`) with the `OutputModule::codec` options; no alpha.

<a id="motion-colordepth"></a>

### `motion.ColorDepth`

Render Settings ▸ Color Depth.

One of:

- `"Bpc8"`, `"Bpc16"`, `"Bpc32"`
- `"Current"`: The project's bit depth.

<a id="motion-effectsmode"></a>

### `motion.EffectsMode`

Render Settings ▸ Effects.

One of: `"Current"`, `"AllOn"`, `"AllOff"`

<a id="motion-fieldrender"></a>

### `motion.FieldRender`

Render Settings ▸ Field Render: interlaced output, each frame woven from two fields rendered half a frame apart.

One of:

- `"Off"`, `"LowerFirst"`
- `"UpperFirst"`: The upper field (lines 0, 2, 4…) holds the earlier time.

<a id="motion-switchoverride"></a>

### `motion.SwitchOverride`

A layer switch override (Render Settings ▸ Frame Blending / Motion Blur).

One of:

- `"OffForAll"`
- `"Current"`: The layer switches and the composition's enable switch.
- `"OnForChecked"`: Every layer whose switch is on, whatever the composition's enable switch.

<a id="motion-framerate"></a>

### `motion.FrameRate`

A frame rate as an exact rational (`num / den` frames per second).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `den` | integer (int64) | yes |  |  |
| `num` | integer (int64) | yes |  |  |

<a id="motion-currentoroff"></a>

### `motion.CurrentOrOff`

Render Settings ▸ Solo Switches / Guide Layers: the current switches, or all off.

One of: `"Current"`, `"AllOff"`

<a id="motion-proxyuse"></a>

### `motion.ProxyUse`

Render Settings ▸ Proxy Use: which proxies a render uses.

One of:

- `"CurrentSettings"`: Each item's Use Proxy switch (what the viewer shows).
- `"UseAll"`: Every item that has a proxy uses it.
- `"UseCompOnly"`: Only compositions' proxies.
- `"UseNone"`: No proxies (full-resolution sources).

<a id="motion-pulldown"></a>

### `motion.Pulldown`

Render Settings ▸ 3:2 Pulldown: with field rendering, four film frames (at 4/5 of the output rate) spread over five interlaced frames in 2:3 cadence. The phase names which of the five frames are Whole (both fields from one film frame) or Split.

One of: `"Off"`, `"Wssww"`, `"Sswww"`, `"Swwws"`, `"Wwwss"`, `"Wwssw"`

<a id="motion-renderquality"></a>

### `motion.RenderQuality`

Render Settings ▸ Quality.

One of: `"Best"`, `"Draft"`

<a id="motion-timespan"></a>

### `motion.TimeSpan`

Render Settings ▸ Time Span.

One of:

- object with `kind` = `"WorkArea"`: The composition's work area.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"WorkArea"` | yes |  |  |
- object with `kind` = `"LengthOfComp"`: The whole composition.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"LengthOfComp"` | yes |  |  |
- object with `kind` = `"Custom"`: An explicit span `[start, end)` in comp time.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `end` | [`motion.Tick`](#motion-tick) | yes |  |  |
  | `kind` | `"Custom"` | yes |  |  |
  | `start` | [`motion.Tick`](#motion-tick) | yes |  |  |

<a id="motion-templateslot"></a>

### `motion.TemplateSlot`

A default slot (the Defaults section of the Templates dialogs).

One of:

- `"Movie"`: New Render Queue items rendering a movie.
- `"Still"`: Single-frame renders (Composition ▸ Save Frame As ▸ File…).
- `"PreRender"`: Composition ▸ Pre-render….
- `"MovieProxy"`: File ▸ Create Proxy ▸ Movie….
- `"StillProxy"`: File ▸ Create Proxy ▸ Still….

<a id="motion-tick"></a>

### `motion.Tick`

A point or duration in time, in ticks.

Type: integer (int64)

<a id="motion-essentialgraphics"></a>

### `motion.EssentialGraphics`

A composition's Essential Graphics definition.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `controls` | array of [`motion.EgControl`](#motion-egcontrol) | no | `[]` |  |
| `name` | string | no | `""` | Template name (Essential Graphics panel ▸ name field; the exported template's title). |

<a id="motion-globallight"></a>

### `motion.GlobalLight`

A composition's Global Light, mirrored into every layer's Blending Options.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `altitude` | [`motion.Property`](#motion-property) | yes |  |  |
| `angle` | [`motion.Property`](#motion-property) | yes |  |  |

<a id="motion-guide"></a>

### `motion.Guide`

A viewer guide line: vertical guides sit at an x position, horizontal ones at a y position.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `position` | number (double) | yes |  |  |
| `vertical` | boolean | yes |  |  |

<a id="motion-layer"></a>

### `motion.Layer`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `attach` | any | no |  | A label's link to a 3D part from the editable-3D era (V2): kept unchanged as data and ignored in V1, so a V2 build can read it back. |
| `auto_orient` | [`motion.AutoOrient`](#motion-autoorient) | no | `"Off"` |  |
| `blend_mode` | [`motion.BlendMode`](#motion-blendmode) | yes |  |  |
| `comment` | string | no | `""` |  |
| `environment` | boolean | no |  | Layer ▸ Environment Layer: the layer is the environment (image-based light and reflections) of Advanced 3D comps instead of being drawn. |
| `environment_background` | boolean | no |  | Layer ▸ Light ▸ Create Environment Light Background Layer: the layer's (equirectangular) image is drawn as the 3D scene's backdrop, seen through the camera, instead of as a card. |
| `id` | [`motion.LayerId`](#motion-layerid) | yes |  |  |
| `in_point` | [`motion.Tick`](#motion-tick) | yes |  | Visible span in comp time. |
| `label` | [`motion.Label`](#motion-label) | yes |  |  |
| `markers` | array of [`motion.Marker`](#motion-marker) | no | `[]` |  |
| `markers_locked` | boolean | no |  | Layer ▸ Markers ▸ Lock Markers. |
| `name` | string | yes |  |  |
| `out_point` | [`motion.Tick`](#motion-tick) | yes |  |  |
| `parent` | [`motion.LayerId`](#motion-layerid) or null | no | `null` |  |
| `preserve_transparency` | boolean | no | `false` |  |
| `props` | [`motion.PropGroup`](#motion-propgroup) | yes |  | The property tree (Masks, Effects, Transform, Text, Contents, Camera/Light options…). |
| `source` | [`motion.LayerSource`](#motion-layersource) | yes |  |  |
| `start_time` | [`motion.Tick`](#motion-tick) | yes |  | Comp time where the layer's time 0 sits. |
| `stretch` | number (double) | yes |  | Time stretch in percent (100 = normal, negative = reversed). |
| `switches` | [`motion.Switches`](#motion-switches) | yes |  |  |
| `track_matte` | [`motion.TrackMatte`](#motion-trackmatte) or null | no | `null` |  |

<a id="motion-marker"></a>

### `motion.Marker`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `chapter` | string | no | `""` |  |
| `comment` | string | no | `""` |  |
| `cue_point` | [`motion.CuePoint`](#motion-cuepoint) or null | no |  | Flash/video cue point (Event or Navigation) with name and parameters. |
| `duration` | [`motion.Tick`](#motion-tick) | no | `0` |  |
| `frame_target` | string | no |  | Web link frame target (`_blank`, a frame name…). |
| `label` | [`motion.Label`](#motion-label) | no | `"None"` | New markers have no label in the reference motion graphics app 22.6 (MarkerValue.label 0; the reference motion graphics app oracle, engine tests_ae_complyr `trimwa`), unlike layers. |
| `protected` | boolean | no | `false` |  |
| `time` | [`motion.Tick`](#motion-tick) | yes |  |  |
| `url` | string | no | `""` |  |

<a id="motion-renderer"></a>

### `motion.Renderer`

3D renderer of a composition.

One of: `"Classic3D"`, `"Advanced3D"`

<a id="motion-alphamode"></a>

### `motion.AlphaMode`

One of: `"Straight"`, `"Premultiplied"`, `"Ignore"`

<a id="motion-fieldorder"></a>

### `motion.FieldOrder`

Interpret Footage ▸ Fields and Pulldown ▸ Separate Fields.

One of:

- `"LowerFirst"`
- `"Off"`: Progressive frames.
- `"UpperFirst"`: Interlaced, upper (odd) field first: each field becomes a frame at twice the rate.

<a id="motion-footagekind"></a>

### `motion.FootageKind`

One of:

- `"Video"`, `"Still"`, `"Sequence"`, `"Audio"`
- `"Model"`: A 3D model (glTF 2.0 / OBJ), placed as a model layer.
- `"Data"`: A data file (JSON, CSV, TSV) for data-driven animation: read by expressions through `footage(name).sourceData` / `sourceText` / `dataValue`; it has no pixels.

<a id="motion-sourcelayer"></a>

### `motion.SourceLayer`

A layer of a layered still (a Photoshop document, or a PDF / Illustrator / EPS file) used as footage (File ▸ Import ▸ Composition / Composition – Retain Layer Sizes, or Choose Layer).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `embedded` | string or null | no |  | A Photoshop smart object: the unique id of its embedded file (linked layer data), which is the footage instead of the layer's pixels. |
| `index` | integer (uint32, min 0) | yes |  | Layer record index in the file (bottom of the stack = 0). |
| `layer_size` | boolean | no | `false` | The footage is the layer's own bounds (Retain Layer Sizes) rather than the document size. |
| `name` | string | yes |  |  |
| `placed` | boolean | no |  | A smart object with a perspective quad or a warp: the footage is its embedded file baked as placed (warped and pinned to its corners) over the placed bounds in document space. |

<a id="motion-codecprofile"></a>

### `motion.CodecProfile`

HEVC / AV1 profile: 8-bit (HEVC Main, AV1 Main 8-bit) or 10-bit (HEVC Main 10, AV1 Main 10-bit).

One of: `"Main"`, `"Main10"`

<a id="motion-ratecontrolmode"></a>

### `motion.RateControlMode`

HEVC / AV1 rate control: a target bitrate (`OutputModule::bitrate_kbps`) or constant quality (`VideoCodecOptions::quality`, CRF-like).

One of: `"Bitrate"`, `"Quality"`

<a id="motion-resizequality"></a>

### `motion.ResizeQuality`

Output Module ▸ Resize quality.

One of:

- `"Low"`: Bilinear.
- `"High"`: Bicubic.

<a id="motion-egcontrol"></a>

### `motion.EgControl`

One entry of the Essential Graphics panel.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `as_type` | [`motion.ControlType`](#motion-controltype) or null | no |  | The control a property is shown as when not its natural one (`control_type`): a Source Text property as a `ControlType::Font` control, a Scale as a uniform `ControlType::Scale` slider. |
| `id` | integer (uint64, min 0) | yes |  |  |
| `kind` | [`motion.EgKind`](#motion-egkind) | yes |  |  |
| `name` | string | yes |  | Display name (renamable; defaults to the property's name). |

<a id="motion-property"></a>

### `motion.Property`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `expr` | [`motion.Expression`](#motion-expression) or null | no |  |  |
| `hold_only` | boolean | no | `false` | Only hold keyframes (Source Text, checkboxes, popups). |
| `keys` | array of [`motion.Keyframe`](#motion-keyframe) | no |  |  |
| `match` | string | yes |  | Stable id within its parent kind (`position`, `blurriness`…). |
| `name` | string | yes |  |  |
| `shown_dims` | integer (uint8, min 0, max 255) | no | `0` | Dimensions shown/edited (2 for 2D position etc.); 0 = all. |
| `spatial` | boolean | no | `false` | Motion-path semantics (Position, Anchor Point, points). |
| `static_only` | boolean | no | `false` | Can't be keyframed (header-like values, e.g. Mask Mode). Shown without a stopwatch. |
| `three_d_only` | boolean | no | `false` | Valid only on 3D layers (Orientation, X/Y Rotation…). |
| `two_d_only` | boolean | no | `false` | Valid only on 2D layers. |
| `ui` | [`motion.ParamUi`](#motion-paramui) | no | `{"kind":"Number"}` |  |
| `uid` | integer (uint64, min 0) | yes |  |  |
| `value` | [`motion.Value`](#motion-value) | yes |  | Static value (used when there are no keyframes). |

<a id="motion-autoorient"></a>

### `motion.AutoOrient`

One of: `"Off"`, `"AlongPath"`, `"TowardsCamera"`, `"TowardsPointOfInterest"`

<a id="motion-blendmode"></a>

### `motion.BlendMode`

The blend modes of the Layer ▸ Blending Mode menu, in menu order.

One of: `"Normal"`, `"Dissolve"`, `"DancingDissolve"`, `"Darken"`, `"Multiply"`, `"ColorBurn"`, `"ClassicColorBurn"`, `"LinearBurn"`, `"DarkerColor"`, `"Add"`, `"Lighten"`, `"Screen"`, `"ColorDodge"`, `"ClassicColorDodge"`, `"LinearDodge"`, `"LighterColor"`, `"Overlay"`, `"SoftLight"`, `"HardLight"`, `"LinearLight"`, `"VividLight"`, `"PinLight"`, `"HardMix"`, `"Difference"`, `"ClassicDifference"`, `"Exclusion"`, `"Subtract"`, `"Divide"`, `"Hue"`, `"Saturation"`, `"Color"`, `"Luminosity"`, `"StencilAlpha"`, `"StencilLuma"`, `"SilhouetteAlpha"`, `"SilhouetteLuma"`, `"AlphaAdd"`, `"LuminescentPremul"`

<a id="motion-layerid"></a>

### `motion.LayerId`

Type: integer (uint64, min 0)

<a id="motion-propgroup"></a>

### `motion.PropGroup`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `children` | array of [`motion.Node`](#motion-node) | no | `[]` |  |
| `enabled` | boolean | no | `true` | fx switch for effects, eye for shape groups, etc. |
| `kind` | [`motion.GroupKind`](#motion-groupkind) | no | `{"kind":"Plain"}` |  |
| `match` | string | yes |  |  |
| `name` | string | yes |  |  |
| `uid` | integer (uint64, min 0) | yes |  |  |

<a id="motion-layersource"></a>

### `motion.LayerSource`

What a layer shows.

One of:

- object with `type` = `"Footage"`: Footage item (video, still, sequence, audio).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `item` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
  | `type` | `"Footage"` | yes |  |  |
- object with `type` = `"Comp"`: Nested composition (precomp).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `item` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
  | `type` | `"Comp"` | yes |  |  |
- object with `type` = `"Solid"`: Solid item (solids also back adjustment layers).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `item` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
  | `type` | `"Solid"` | yes |  |  |
- object with `type` = `"Text"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Text"` | yes |  |  |
- object with `type` = `"Shape"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Shape"` | yes |  |  |
- object with `type` = `"Null"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Null"` | yes |  |  |
- object with `type` = `"Camera"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Camera"` | yes |  |  |
- object with `type` = `"Light"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | [`motion.LightKind`](#motion-lightkind) | yes |  |  |
  | `type` | `"Light"` | yes |  |  |
- object with `type` = `"Model"`: An imported 3D model (a footage item of kind `FootageKind::Model`; Advanced 3D).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `item` | [`motion.ItemId`](#motion-itemid) | yes |  |  |
  | `type` | `"Model"` | yes |  |  |
- object with `type` = `"Primitive"`: A parametric 3D primitive (Advanced 3D).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | [`motion.PrimitiveKind`](#motion-primitivekind) | yes |  |  |
  | `type` | `"Primitive"` | yes |  |  |
- object with `type` = `"Scene3d"`: A 3D scene rendered by the host (see `scene3d`).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Scene3d"` | yes |  |  |
- object with `type` = `"Code"`: A script rendered by the host (see `code`).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `type` | `"Code"` | yes |  |  |

<a id="motion-switches"></a>

### `motion.Switches`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `adjustment` | boolean | yes |  |  |
| `audio` | boolean | yes |  |  |
| `collapse` | boolean | yes |  | Collapse transformations (precomps) / continuously rasterize (vector layers). |
| `effects` | boolean | yes |  |  |
| `frame_blend` | [`motion.FrameBlend`](#motion-frameblend) | yes |  |  |
| `guide` | boolean | yes |  |  |
| `locked` | boolean | yes |  |  |
| `motion_blur` | boolean | yes |  |  |
| `quality` | [`motion.Quality`](#motion-quality) | yes |  |  |
| `sampling` | [`motion.Sampling`](#motion-sampling) | yes |  |  |
| `shy` | boolean | yes |  |  |
| `solo` | boolean | yes |  |  |
| `three_d` | boolean | yes |  |  |
| `video` | boolean | yes |  |  |

<a id="motion-trackmatte"></a>

### `motion.TrackMatte`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `kind` | [`motion.MatteKind`](#motion-mattekind) | yes |  |  |
| `layer` | [`motion.LayerId`](#motion-layerid) | yes |  |  |

<a id="motion-cuepoint"></a>

### `motion.CuePoint`

A marker's cue point (Composition/Layer Marker dialog ▸ Cue Point).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | yes |  |  |
| `navigation` | boolean | no | `false` | Navigation (true) or Event cue point. |
| `params` | array of [string, string] | no | `[]` | (name, value) parameter pairs. |

<a id="motion-controltype"></a>

### `motion.ControlType`

The kind of control a property becomes.

One of:

- `"text"`, `"color"`, `"slider"`, `"checkbox"`, `"point"`, `"angle"`, `"dropdown"`, `"media"`
- `"font"`: The font family, style and size of a Source Text property (the text itself stays).
- `"scale"`: One uniform percentage for a Scale property (every axis the same).

<a id="motion-egkind"></a>

### `motion.EgKind`

One of:

- object with `type` = `"Property"`: A property of a layer of the comp. `links`: further properties the control drives (they follow the main property in the comp and take the instance's value in every instance).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `layer` | [`motion.LayerId`](#motion-layerid) | yes |  |  |
  | `links` | array of [`motion.EgLink`](#motion-eglink) | no |  |  |
  | `prop` | integer (uint64, min 0) | yes |  |  |
  | `type` | `"Property"` | yes |  |  |
- object with `type` = `"Mirror"`: A mirror: the property of control `of` shown again (its own name and place in the panel; one value, editing either edits both, in the comp and in every instance).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `of` | integer (uint64, min 0) | yes |  |  |
  | `type` | `"Mirror"` | yes |  |  |
- object with `type` = `"Media"`: Media Replacement: the footage of a footage layer can be swapped per instance.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `layer` | [`motion.LayerId`](#motion-layerid) | yes |  |  |
  | `type` | `"Media"` | yes |  |  |
- object with `type` = `"Comment"`: A text note shown in the panel.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `text` | string | yes |  |  |
  | `type` | `"Comment"` | yes |  |  |
- object with `type` = `"Group"`: A named, collapsible group of controls.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `children` | array of [`motion.EgControl`](#motion-egcontrol) | no | `[]` |  |
  | `type` | `"Group"` | yes |  |  |

<a id="motion-expression"></a>

### `motion.Expression`

Expression attached to a property.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `enabled` | boolean | yes |  |  |
| `text` | string | yes |  |  |

<a id="motion-keyframe"></a>

### `motion.Keyframe`

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `auto_bezier` | boolean | no | `false` |  |
| `continuous` | boolean | no | `false` | Temporal continuous / auto Bezier flags. |
| `in_ease` | array of [`motion.Ease`](#motion-ease) | no | `[]` | Per-dimension (or one entry for spatial / single-dimension values). |
| `in_interp` | [`motion.Interp`](#motion-interp) | no | `"Linear"` |  |
| `label` | integer (uint8, min 0, max 255) | no |  | Keyframe color label: index into the label list (0 = None). |
| `out_ease` | array of [`motion.Ease`](#motion-ease) | no | `[]` |  |
| `out_interp` | [`motion.Interp`](#motion-interp) | no | `"Linear"` |  |
| `roving` | boolean | no | `false` |  |
| `spatial_auto` | boolean | no | `true` | Spatial auto-Bezier: tangents computed from neighbours. |
| `spatial_continuous` | boolean | no | `false` |  |
| `spatial_in` | array of number (double) | no | `[0.0,0.0,0.0]` | Spatial tangents relative to the key value (spatial properties only). |
| `spatial_out` | array of number (double) | no | `[0.0,0.0,0.0]` |  |
| `time` | [`motion.Tick`](#motion-tick) | yes |  |  |
| `value` | [`motion.Value`](#motion-value) | yes |  |  |

<a id="motion-paramui"></a>

### `motion.ParamUi`

How a property is presented and edited.

One of:

- object with `kind` = `"Number"`: Plain number with an optional valid range and a (narrower) slider range.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Number"` | yes |  |  |
- object with `kind` = `"Slider"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `decimals` | integer (uint8, min 0, max 255) | yes |  |  |
  | `kind` | `"Slider"` | yes |  |  |
  | `max` | number (double) | yes |  |  |
  | `min` | number (double) | yes |  |  |
  | `slider_max` | number (double) | yes |  |  |
  | `slider_min` | number (double) | yes |  |  |
- object with `kind` = `"Percent"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Percent"` | yes |  |  |
- object with `kind` = `"Angle"`: Angle in degrees, shown as `revolutions x +degrees`.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Angle"` | yes |  |  |
- object with `kind` = `"Pixels"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Pixels"` | yes |  |  |
- object with `kind` = `"Point"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Point"` | yes |  |  |
- object with `kind` = `"Point3"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Point3"` | yes |  |  |
- object with `kind` = `"Color"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Color"` | yes |  |  |
- object with `kind` = `"Checkbox"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Checkbox"` | yes |  |  |
- object with `kind` = `"Popup"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Popup"` | yes |  |  |
  | `options` | array of string | yes |  |  |
- object with `kind` = `"Layer"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Layer"` | yes |  |  |
- object with `kind` = `"Mask"`: A mask of the effect's own layer by 1-based index, 0 = none (a scalar value): an effect's "Path" popup.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Mask"` | yes |  |  |
- object with `kind` = `"Path"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Path"` | yes |  |  |
- object with `kind` = `"Text"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Text"` | yes |  |  |
- object with `kind` = `"Gradient"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Gradient"` | yes |  |  |
- object with `kind` = `"Hidden"`: Not shown in Effect Controls / the timeline (internal data).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Hidden"` | yes |  |  |

<a id="motion-value"></a>

### `motion.Value`

The value of a property.

One of:

- object with `t` = `"Scalar"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Scalar"` | yes |  |  |
  | `v` | number (double) | yes |  |  |
- object with `t` = `"Vec2"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Vec2"` | yes |  |  |
  | `v` | array of number (double) | yes |  |  |
- object with `t` = `"Vec3"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Vec3"` | yes |  |  |
  | `v` | array of number (double) | yes |  |  |
- object with `t` = `"Color"`: Straight RGBA 0..1.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Color"` | yes |  |  |
  | `v` | array of number (double) | yes |  |  |
- object with `t` = `"Bool"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Bool"` | yes |  |  |
  | `v` | boolean | yes |  |  |
- object with `t` = `"Enum"`: Index into a popup's options (1-based like the reference motion graphics app's dropdown values is a UI concern; this is 0-based).

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Enum"` | yes |  |  |
  | `v` | integer (uint32, min 0) | yes |  |  |
- object with `t` = `"Path"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Path"` | yes |  |  |
  | `v` | [`motion.ShapePath`](#motion-shapepath) | yes |  |  |
- object with `t` = `"Text"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Text"` | yes |  |  |
  | `v` | [`motion.TextDoc`](#motion-textdoc) | yes |  |  |
- object with `t` = `"Layer"`: Layer reference (layer id), e.g. Layer Control effects, track matte sources.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Layer"` | yes |  |  |
  | `v` | integer (uint64, min 0) or null | yes |  |  |
- object with `t` = `"Gradient"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Gradient"` | yes |  |  |
  | `v` | [`motion.Gradient`](#motion-gradient) | yes |  |  |
- object with `t` = `"Str"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `t` | `"Str"` | yes |  |  |
  | `v` | string | yes |  |  |

<a id="motion-node"></a>

### `motion.Node`

One of:

- object with `node` = `"Prop"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `node` | `"Prop"` | yes |  |  |
- object with `node` = `"Group"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `node` | `"Group"` | yes |  |  |

<a id="motion-groupkind"></a>

### `motion.GroupKind`

What a group represents, with its non-animatable header data.

One of:

- object with `kind` = `"Plain"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Plain"` | yes |  |  |
- object with `kind` = `"Indexed"`: An instance in an indexed list (masks, effects, shape contents, animators): these can be renamed, reordered, duplicated and deleted.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Indexed"` | yes |  |  |
- object with `kind` = `"Mask"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `color` | array of integer (uint8, min 0, max 255) | yes |  |  |
  | `feather_falloff` | [`motion.FeatherFalloff`](#motion-featherfalloff) | no | `"Smooth"` | Layer ▸ Mask ▸ Feather Falloff. |
  | `inverted` | boolean | yes |  |  |
  | `kind` | `"Mask"` | yes |  |  |
  | `locked` | boolean | yes |  |  |
  | `mode` | [`motion.MaskMode`](#motion-maskmode) | yes |  |  |
  | `motion_blur` | [`motion.MaskMotionBlur`](#motion-maskmotionblur) | no | `"SameAsLayer"` | Layer ▸ Mask ▸ Motion Blur. |
  | `roto_bezier` | boolean | no | `false` | Layer ▸ Mask and Shape Path ▸ RotoBezier: tangents follow the vertices automatically. |
- object with `kind` = `"Effect"`

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `effect` | string | yes |  | Effect spec id, e.g. `ec.blur.gaussian`. |
  | `kind` | `"Effect"` | yes |  |  |
- object with `kind` = `"Tracker"`: A motion tracker (Motion Trackers ▸ Tracker n) with its Tracker panel settings.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Tracker"` | yes |  |  |
  | `settings` | [`motion.TrackerSettings`](#motion-trackersettings) | yes |  |  |
- object with `kind` = `"Essential"`: The Essential Properties of a precomp layer (master properties): one child per control of the nested comp's Essential Graphics; `overridden` lists the children (uids) whose values this instance overrides.

  | Field | Type | Required | Default | Description |
  |---|---|---|---|---|
  | `kind` | `"Essential"` | yes |  |  |
  | `overridden` | array of integer (uint64, min 0) | no | `[]` |  |

<a id="motion-lightkind"></a>

### `motion.LightKind`

One of: `"Parallel"`, `"Spot"`, `"Point"`, `"Ambient"`, `"Environment"`

<a id="motion-primitivekind"></a>

### `motion.PrimitiveKind`

A parametric 3D primitive (Layer ▸ New ▸ Cube/Sphere/Plane/Torus/Cone/Cylinder).

One of: `"Cube"`, `"Sphere"`, `"Plane"`, `"Torus"`, `"Cone"`, `"Cylinder"`

<a id="motion-scene3dlayer"></a>

### `motion.Scene3dLayer`

What a 3D Scene layer shows (the payload of `LayerSource::Scene3d`).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `scene` | any | yes |  | The host's scene document (opaque here). Shared so undo snapshots don't copy it. |
| `textures` | any | no |  | Compositions used as material textures (editable-3D era, V2): kept unchanged as data and ignored in V1. |
| `use_comp_camera` | boolean | no |  | Draw through the comp's active camera instead of the scene's own shot camera, so industry-standard 3D layers and the scene move as one world. Layers still stack in layer order (no per-pixel depth mixing in v1). |

<a id="motion-codelayer"></a>

### `motion.CodeLayer`

What a code layer shows (the payload of `LayerSource::Code`).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `assets` | string | no |  | Absolute folder the script may read files from (fonts, images: `fetch`, `FontFace` urls, `assets.read`); empty = none. The host checks it like footage paths. |
| `code` | string | yes |  | The script (an ES module). |
| `controls` | map string → any | no |  | Control values set by the user, in the host's format (Assembly Pro Engine `SceneControl`: `{value, keys?: [[frame, value]], ease?}`, frames = layer frames at the comp's rate). |
| `controls_schema` | any | no |  | The script's declared controls as last reported by the host (name -> spec; null = unknown). |
| `why` | string | no |  | Why this is code and not regular layers (the engine-first rule: code only for what the motion graphics tools can't do). Shown in Properties; empty on layers made before the rule. |

<a id="motion-frameblend"></a>

### `motion.FrameBlend`

One of: `"Off"`, `"FrameMix"`, `"PixelMotion"`

<a id="motion-quality"></a>

### `motion.Quality`

One of: `"Best"`, `"Draft"`, `"Wireframe"`

<a id="motion-sampling"></a>

### `motion.Sampling`

One of: `"Bilinear"`, `"Bicubic"`

<a id="motion-mattekind"></a>

### `motion.MatteKind`

One of: `"Alpha"`, `"AlphaInverted"`, `"Luma"`, `"LumaInverted"`

<a id="motion-eglink"></a>

### `motion.EgLink`

A further property driven by a property control.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `layer` | [`motion.LayerId`](#motion-layerid) | yes |  |  |
| `prop` | integer (uint64, min 0) | yes |  |  |

<a id="motion-ease"></a>

### `motion.Ease`

Temporal ease on one side of a key: speed in units/s and influence 0..1 (fraction of the adjacent segment duration).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `influence` | number (double) | yes |  |  |
| `speed` | number (double) | yes |  |  |

<a id="motion-interp"></a>

### `motion.Interp`

Temporal interpolation on one side of a keyframe.

One of: `"Linear"`, `"Bezier"`, `"Hold"`

<a id="motion-shapepath"></a>

### `motion.ShapePath`

A Bezier shape in the reference motion graphics app / Lottie vertex model: vertices with tangents relative to their vertex.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `closed` | boolean | yes |  |  |
| `feather` | array of [`motion.FeatherPoint`](#motion-featherpoint) | no |  | Variable-width mask feather points (Mask Feather tool). They travel with the path, so a Mask Path keyframe carries them. |
| `in_tangents` | array of array of number (double) | yes |  |  |
| `out_tangents` | array of array of number (double) | yes |  |  |
| `vertices` | array of array of number (double) | yes |  |  |

<a id="motion-textdoc"></a>

### `motion.TextDoc`

The value of a text layer's Source Text (hold-interpolated).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `all_caps` | boolean | no | `false` |  |
| `apply_fill` | boolean | no | `true` |  |
| `apply_stroke` | boolean | no | `false` |  |
| `baseline` | [`motion.BaselineOption`](#motion-baselineoption) | no | `"Normal"` |  |
| `baseline_shift` | number (double) | no | `0.0` |  |
| `box_auto_fit` | [`motion.BoxAutoFit`](#motion-boxautofit) | no |  | Box auto-size (paragraph text): the box height follows the text. |
| `box_inset` | number (double) | no |  | Inset spacing (px) between the box edges and the text (paragraph text). |
| `box_pos` | array of number (double) | no | `[0.0,0.0]` |  |
| `box_size` | array of number (double) or null | no | `null` | Paragraph text box (width, height) with top-left at `box_pos`; None = point text. |
| `box_vertical_align` | [`motion.BoxVerticalAlign`](#motion-boxverticalalign) | no |  | Vertical alignment of the lines in the box (paragraph text). |
| `composer` | [`motion.Composer`](#motion-composer) | no | `"SingleLine"` | Documents saved before composers existed broke lines greedily. |
| `direction` | [`motion.Direction`](#motion-direction) | no | `"Ltr"` |  |
| `faux_bold` | boolean | no | `false` |  |
| `faux_italic` | boolean | no | `false` |  |
| `fill` | array of number (float) | no | `[1.0,1.0,1.0,1.0]` |  |
| `font` | string | no | `"Inter"` |  |
| `h_scale` | number (double) | no | `100.0` |  |
| `hanging_punctuation` | boolean | no | `false` |  |
| `indent_first` | number (double) | no | `0.0` |  |
| `indent_left` | number (double) | no | `0.0` |  |
| `indent_right` | number (double) | no | `0.0` |  |
| `justify` | [`motion.Justify`](#motion-justify) | no | `"Left"` |  |
| `kerning` | [`motion.Kerning`](#motion-kerning) | no | `"Metrics"` |  |
| `leading` | number (double) or null | no | `null` | None = auto (120% of size). |
| `ligatures` | boolean | no | `true` |  |
| `line_join` | [`motion.LineJoin`](#motion-linejoin) | no |  | Stroke corners; omitted from saves when Miter (documents saved before it existed). |
| `opentype` | [`motion.OpenType`](#motion-opentype) | no |  | Base OpenType features (see `CharStyle::opentype`). |
| `paragraphs` | array of [`motion.ParaStyle`](#motion-parastyle) | no |  | One entry per paragraph (empty = every paragraph uses the base settings). |
| `runs` | array of [`motion.StyleRun`](#motion-stylerun) | no |  | Character style runs covering the text (empty = the whole text uses the base style). |
| `size` | number (double) | no | `72.0` |  |
| `small_caps` | boolean | no | `false` |  |
| `space_after` | number (double) | no | `0.0` |  |
| `space_before` | number (double) | no | `0.0` |  |
| `stroke` | array of number (float) | no | `[0.0,0.0,0.0,1.0]` |  |
| `stroke_over_fill` | boolean | no | `true` |  |
| `stroke_width` | number (double) | no | `0.0` |  |
| `style` | string | no | `"Regular"` |  |
| `tate_chu_yoko` | boolean | no | `false` | Base Tate-Chu-Yoko and Standard Vertical Roman Alignment (see `CharStyle`). |
| `text` | string | no | `""` |  |
| `tracking` | number (double) | no | `0.0` |  |
| `tsume` | number (double) | no | `0.0` |  |
| `v_scale` | number (double) | no | `100.0` |  |
| `variations` | array of [string, number (float)] | no |  | Base variable font axis values (see `CharStyle::variations`). |
| `vertical` | boolean | no | `false` | Vertical type (columns right to left, characters upright). |
| `vertical_roman_upright` | boolean | no | `false` |  |

<a id="motion-gradient"></a>

### `motion.Gradient`

A gradient: colour stops `(position 0..1, rgba)` and opacity stops `(position, alpha)`.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `colors` | array of [number (double), array of number (float)] | yes |  |  |
| `opacities` | array of [number (double), number (float)] | yes |  |  |

<a id="motion-featherfalloff"></a>

### `motion.FeatherFalloff`

How a mask's feather ramps: Smooth (Gaussian) or Linear.

One of: `"Smooth"`, `"Linear"`

<a id="motion-maskmode"></a>

### `motion.MaskMode`

One of: `"None"`, `"Add"`, `"Subtract"`, `"Intersect"`, `"Lighten"`, `"Darken"`, `"Difference"`

<a id="motion-maskmotionblur"></a>

### `motion.MaskMotionBlur`

Mask motion blur (sub-frame samples of an animated mask path).

One of:

- `"On"`, `"Off"`
- `"SameAsLayer"`: Blur when the layer's Motion Blur switch is on.

<a id="motion-trackersettings"></a>

### `motion.TrackerSettings`

A tracker's non-animatable settings (Tracker panel).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `kind` | [`motion.TrackKind`](#motion-trackkind) | no | `"transform"` |  |
| `options` | [`motion.TrackerOptions`](#motion-trackeroptions) | no | (long; see schema) |  |
| `position` | boolean | no | `false` |  |
| `rotation` | boolean | no | `false` |  |
| `scale` | boolean | no | `false` |  |
| `target` | [`motion.LayerId`](#motion-layerid) or null | no | `null` | Motion Target (None: no target; Stabilize always applies to the tracked layer). |

<a id="motion-featherpoint"></a>

### `motion.FeatherPoint`

A mask feather point: a position on the path (segment `segment`, from vertex `segment` to the next, at Bezier parameter `t`), a signed feather `radius` in pixels (positive = outer feather, negative = inner) and a `tension` 0–1 (0: the radius blends smoothly to the neighbouring points, 1: linearly).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `radius` | number (double) | yes |  |  |
| `segment` | integer (uint, min 0) | yes |  |  |
| `t` | number (double) | yes |  |  |
| `tension` | number (double) | no | `0.0` |  |

<a id="motion-baselineoption"></a>

### `motion.BaselineOption`

Superscript / subscript.

One of: `"Normal"`, `"Superscript"`, `"Subscript"`

<a id="motion-boxautofit"></a>

### `motion.BoxAutoFit`

Paragraph text box auto-size (the reference motion graphics app's Box Auto-Size / `boxAutoFitPolicy`): the box height follows the text, growing or shrinking downward from its top, so no line is hidden. The variants say where the box ends (plus the inset): below the last line's descent (`Cursor`), at the ink bottom of the glyphs (`PreciseBounds`), or at the last baseline (`Baseline`).

One of: `"None"`, `"Cursor"`, `"PreciseBounds"`, `"Baseline"`

<a id="motion-boxverticalalign"></a>

### `motion.BoxVerticalAlign`

Where the lines sit in a paragraph text box taller than them (the reference motion graphics app's `boxVerticalAlignment`). `Justify` spreads the extra height between the lines.

One of: `"Top"`, `"Center"`, `"Bottom"`, `"Justify"`

<a id="motion-composer"></a>

### `motion.Composer`

Line-breaking composer.

One of:

- `"EveryLine"`: Balances the breaks of the whole paragraph (the reference motion graphics app's default for new text).
- `"SingleLine"`: Breaks each line as soon as it is full.

<a id="motion-direction"></a>

### `motion.Direction`

Paragraph direction.

One of: `"Ltr"`, `"Rtl"`

<a id="motion-justify"></a>

### `motion.Justify`

Horizontal paragraph alignment (the reference motion graphics app's seven Paragraph panel buttons).

One of: `"Left"`, `"Center"`, `"Right"`, `"JustifyLastLeft"`, `"JustifyLastCenter"`, `"JustifyLastRight"`, `"JustifyAll"`

<a id="motion-kerning"></a>

### `motion.Kerning`

Kerning between a character and the one before it.

One of:

- `"Metrics"`: The font's kerning pairs (`kern` / GPOS).
- `"Optical"`: Spacing from the glyph outlines.
- `{"Manual": …}` with number (double): A manual value in 1/1000 em before this character (replaces metrics for the pair).

<a id="motion-linejoin"></a>

### `motion.LineJoin`

Corner style of text strokes (Character panel ▸ Line Join).

One of:

- `"Round"`, `"Bevel"`
- `"Miter"`: Sharp corners (miter limit 4), the default.

<a id="motion-opentype"></a>

### `motion.OpenType`

OpenType layout features of a run of characters (Character panel ▸ OpenType). Kerning, standard ligatures, small caps and superscript / subscript have their own `CharStyle` fields (they use the font's `smcp` / `sups` / `subs` glyphs when it has them and synthesize them otherwise).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `all_small_caps` | boolean | no | `false` | All Small Caps: capitals become small capitals too (`c2sc` with `smcp`). |
| `contextual_alternates` | boolean | no | `true` | `calt` (on by default, as in the font). |
| `discretionary_ligatures` | boolean | no | `false` | `dlig`. |
| `figure_style` | [`motion.FigureStyle`](#motion-figurestyle) | no | `"Default"` |  |
| `figure_width` | [`motion.FigureWidth`](#motion-figurewidth) | no | `"Default"` |  |
| `fractions` | boolean | no | `false` | `frac`. |
| `ordinals` | boolean | no | `false` | `ordn`. |
| `stylistic_alternates` | boolean | no | `false` | `salt`. |
| `stylistic_sets` | integer (uint32, min 0) | no | `0` | Stylistic sets: bit `n - 1` turns on `ssNN` (n = 1…20). |
| `swash` | boolean | no | `false` | `swsh`. |
| `titling` | boolean | no | `false` | `titl`. |

<a id="motion-parastyle"></a>

### `motion.ParaStyle`

Paragraph panel settings of one paragraph.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `composer` | [`motion.Composer`](#motion-composer) | no | `"EveryLine"` |  |
| `direction` | [`motion.Direction`](#motion-direction) | no | `"Ltr"` |  |
| `hanging_punctuation` | boolean | no | `false` | Roman hanging punctuation: punctuation at the edges of paragraph text hangs outside the box. |
| `indent_first` | number (double) | no | `0.0` |  |
| `indent_left` | number (double) | no | `0.0` | Start (left in LTR) and end margins, and the first line's extra indent, in pixels. |
| `indent_right` | number (double) | no | `0.0` |  |
| `justify` | [`motion.Justify`](#motion-justify) | no | `"Left"` |  |
| `space_after` | number (double) | no | `0.0` |  |
| `space_before` | number (double) | no | `0.0` |  |

<a id="motion-stylerun"></a>

### `motion.StyleRun`

A run of `len` characters sharing a style.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `len` | integer (uint, min 0) | yes |  |  |
| `style` | [`motion.CharStyle`](#motion-charstyle) | yes |  |  |

<a id="motion-trackkind"></a>

### `motion.TrackKind`

Tracker panel ▸ Track Type.

One of:

- `"stabilize"`, `"transform"`
- `"affine"`: Parallel (affine) corner pin: three points, the fourth corner completes the parallelogram.
- `"perspective"`: Perspective corner pin: four points.
- `"raw"`: Raw: track data only (nothing to apply).

<a id="motion-trackeroptions"></a>

### `motion.TrackerOptions`

Motion Tracker Options.

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `action` | [`motion.LowConfidence`](#motion-lowconfidence) | no | `"adapt"` |  |
| `adaptEveryFrame` | boolean | no | `false` | Adapt Feature on Every Frame. |
| `blur` | number (double) | no | `0.0` | Process Before Match ▸ Blur radius in pixels (0 = off). |
| `channel` | [`motion.TrackChannel`](#motion-trackchannel) | no | `"luminance"` |  |
| `enhance` | boolean | no | `false` | Process Before Match ▸ Enhance. |
| `subpixel` | boolean | no | `true` |  |
| `threshold` | number (double) | no | `80.0` | Confidence threshold, percent. |
| `trackShape` | boolean | no | `true` | Follow each feature's rotation and scale while matching (the motion engine extension). |

<a id="motion-figurestyle"></a>

### `motion.FigureStyle`

Figure style (OpenType `lnum` / `onum`).

One of:

- `"Lining"`, `"OldStyle"`
- `"Default"`: The font's default figures.

<a id="motion-figurewidth"></a>

### `motion.FigureWidth`

Figure spacing (OpenType `pnum` / `tnum`).

One of: `"Default"`, `"Proportional"`, `"Tabular"`

<a id="motion-charstyle"></a>

### `motion.CharStyle`

The formatting of a run of characters (Character panel).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `all_caps` | boolean | no | `false` |  |
| `apply_fill` | boolean | no | `true` |  |
| `apply_stroke` | boolean | no | `false` |  |
| `baseline` | [`motion.BaselineOption`](#motion-baselineoption) | no | `"Normal"` |  |
| `baseline_shift` | number (double) | no | `0.0` | Pixels, positive = up. |
| `faux_bold` | boolean | no | `false` |  |
| `faux_italic` | boolean | no | `false` |  |
| `fill` | array of number (float) | no | `[1.0,1.0,1.0,1.0]` |  |
| `font` | string | no | `"Inter"` |  |
| `h_scale` | number (double) | no | `100.0` |  |
| `kerning` | [`motion.Kerning`](#motion-kerning) | no | `"Metrics"` |  |
| `leading` | number (double) or null | no | `null` | Baseline-to-baseline distance; None = auto (120% of the size). |
| `ligatures` | boolean | no | `true` |  |
| `opentype` | [`motion.OpenType`](#motion-opentype) | no |  | OpenType features (stylistic sets, figures, fractions…). |
| `size` | number (double) | no | `72.0` |  |
| `small_caps` | boolean | no | `false` |  |
| `stroke` | array of number (float) | no | `[0.0,0.0,0.0,1.0]` |  |
| `stroke_width` | number (double) | no | `0.0` |  |
| `style` | string | no | `"Regular"` |  |
| `tate_chu_yoko` | boolean | no | `false` | Vertical type: set these characters horizontally within the column (Tate-Chu-Yoko). |
| `tracking` | number (double) | no | `0.0` | 1/1000 em after each character. |
| `tsume` | number (double) | no | `0.0` | Tsume: percent (0–100) of the space around each character removed. |
| `v_scale` | number (double) | no | `100.0` |  |
| `variations` | array of [string, number (float)] | no |  | Variable font axis values (tag, user units; axes not listed stay at their defaults): the Character panel's Variable Font Axes. |
| `vertical_roman_upright` | boolean | no | `false` | Vertical type: keep Roman (half-width) characters upright instead of turning them on their side (Character panel menu ▸ Standard Vertical Roman Alignment). |

<a id="motion-lowconfidence"></a>

### `motion.LowConfidence`

Motion Tracker Options ▸ "If Confidence is Below … %".

One of: `"continue"`, `"stop"`, `"extrapolate"`, `"adapt"`

<a id="motion-trackchannel"></a>

### `motion.TrackChannel`

Motion Tracker Options ▸ Channel.

One of: `"rgb"`, `"luminance"`, `"saturation"`
