# Captions

Assembly Pro Engine keeps captions on **caption tracks** in the sequence, shown in their own area above the
video tracks (as the reference editor does). Caption tracks are saved in the `.assembly` (project format
version 2; version 1 projects open with no caption tracks).

## Fastest path: one call, placed and checked

`transcript.createCaptions preset=vertical position=auto safe={"top":220,"bottom":360,"left":60,"right":120}
style={...look fields...}` makes the captions, finds the faces (Apple Vision face rectangles on macOS, about one
frame per second), puts the block clear of them inside the safe zone (shrinking the look if it must), checks every
page as drawn and runs `qc.captions`. The reply's `placed` = `{y, block, face, safe, pages, onFace, outsideSafe, qc,
fixes?}`; `onFace` and `outsideSafe` at 0 mean done, no stills needed. After a look or size change:
`captions.position at=auto safe={...}`. Key words: `captions.emphasize phrase=[..] only=true look={"scale":1.2}`;
a key word's resting scale is laid out (it takes its own room in the line), state scales (the spoken word's pop)
draw over the layout. Guide: `exec guide looks`.

## Default look

A new open-caption track (`captions.newTrack` with the Subtitle format, `captions.add` making its track,
`transcript.createCaptions` with no `preset`) starts in a finished look for the frame
(`assembly_captions::presets::default_look`): **Clean Bold** (`clean`: Inter Bold 60 px at 1080 lines, white,
2 px dark outline, soft shadow, no box, two lines of up to 38 characters, a quick fade) on landscape and square
frames, **Vertical Bold** (`vertical`) on vertical ones. Variants: `clean:boxed` (a rounded dark box, for busy
footage), `clean:highlight` (the spoken word in yellow). Broadcast formats (CEA-608/708, Teletext) keep the plain
box. Exports burn the sequence's enabled captions in unless the call chooses: `burnCaptions: false`, a
`captionSidecar`, or an embedded track (`settings.embedCaptions`); the app's Export dialog always chooses.

## Model

- **Caption track** (`CaptionTrack`, `crates/project/src/caption.rs`): name, format (`Subtitle`,
  `CEA-608`, `CEA-708`, `Teletext`), language, output eye (shown in the Program monitor and
  burned in on export), lock, sync lock, and a **track style**:
  font size (pixels at 1080 lines, scaled to the frame), text colour, background box and its colour,
  outline width and colour, alignment (left/centre/right), position (top/middle/bottom) and
  margin (a fraction of the frame height, default 0.08; `captions.setStyle` clamps it to 0–0.45),
  line spacing.
- **Caption**: in/out in exact `Tick`s, text (lines separated by `\n`; `<i>`, `<b>`, `<u>` kept
  as written), optional speaker, and the WebVTT cue id and cue settings, kept for round trips.
  Captions on a track never overlap.
- **Words** (`Caption::words`, `crates/project/src/caption_words.rs`): each word's text (plain),
  start/end relative to the caption, a key-word flag, a line-break flag and per-word look
  overrides. When present they are the source of truth and `text` follows them (the k-th word is
  the k-th whitespace token of the plain text). Captions from the transcript carry real word
  timing; imported and typed captions get words spread evenly over the caption, marked
  `untimed`. Splits, merges, trims, timing edits, extract and insert edits crop and rebase the
  words; a split inside a word keeps it on both halves. Styled captions (`media`) have no words.
- **Pages and shot changes** (`transcript.createCaptions` `cuts`, default on): a page from the
  transcript ends at a shot change on the speaker's picture (a cut to other media or another
  camera angle). Jump cuts inside one shot (filler/pause removal) and through edits do not break
  pages; B-roll on other tracks never does.

## Files

| Format | Import | Export | Notes |
|---|---|---|---|
| SubRip `.srt` | ✓ | ✓ | Forgiving reader (BOM, UTF-16, Windows-1252, CRLF, missing indexes, `,`/`.` ms, missing hours). |
| WebVTT `.vtt` | ✓ | ✓ | Keeps cue ids, cue settings, `<v Speaker>`, STYLE/REGION/NOTE blocks. `line:N%` and `align:` are honoured when drawing. |
| Scenarist SCC `.scc` | ✓ | ✓ | CEA-608 at 29.97 fps. Reads pop-on, roll-up and paint-on; writes pop-on with drop-frame (default) or non-drop timecode. |

`File ▸ Import` (or dropping a file) recognises caption files by extension and content and adds a
new caption track to the open sequence (a sequence is created when none is open). Cue times are
snapped to the sequence's frames. `File ▸ Export ▸ Captions…` writes the chosen caption track in
the format given by the file extension (`.srt`, `.vtt`, `.scc`).

Details of each format and the SCC encoder are in [`crates/captions/README.md`](../crates/captions/README.md).

Media export's SRT/WebVTT sidecar uses the first caption track and the selected export range.
Cue times start at zero for that range; cues crossing its boundaries are clipped, and cues
wholly outside it are omitted. The project's original captions remain unchanged.

## Editing

| Command | Menu / shortcut | Params |
|---|---|---|
| `captions.newTrack` | Sequence ▸ Captions ▸ Add New Caption Track… (⌥⌘A) | `format`, `name`, `language` |
| `captions.add` | Sequence ▸ Captions ▸ Add Caption at Playhead (⌥⌘C) | `track`, `text`, `time`, `durationSeconds` (3) |
| `captions.next` / `captions.previous` | Sequence ▸ Captions ▸ Go to Next/Previous Caption Segment (⌥⌘↓/↑) | |
| `captions.showAll` / `captions.hideAll` | Sequence ▸ Captions | |
| `captions.split` | Text panel ✂ | `caption`, `time` (default: every caption under the playhead) |
| `captions.merge` | Text panel | `captions` (consecutive, one track) |
| `captions.setText` | Text panel text field | `caption`, `text`, `speaker` (same word count: words keep their times; otherwise spread evenly) |
| `captions.setWord` | | `caption`, `word` (index), `text` (several words share its time; `""` removes it), `key`; replies `{text}`. The transcript is not changed |
| `captions.setKeyWords` | | `caption` + `words` (indexes), or `keys` `{"<caption id>": [indexes]}`: exactly these are key words; replies `{captions, keys}`. `{auto: true, track?}` picks one key word per caption (its longest content word; numbers win), replies `{keys}`. `transcript.createCaptions` does this by default when the look styles key words (`keyWords: "auto"\|"none"`); the `vertical` preset (bold, outlined, one key-word colour, 2 short lines centred at 68 % height: under the face, above the bottom quarter the app covers) is the one-call pick for 9:16 |
| `captions.emphasize` | | **One call, by words or phrase** (no caption ids): `track`, `words` (word indexes from `transcript.read`, each an index or `[from, to]`; a timeline of nested shorts uses the words heard through them), `phrase` (text or a list; every occurrence, case and punctuation ignored, may run across two captions), `look` (the key-word look, e.g. `{"color": "#ff3b30", "scale": 1.15}`; default the track's own; a look without one takes its accent colour, else the reply's `note` says so), `off` (un-emphasise those words), `only` (every other word stops being a key word); replies `{changed, keys, shorts?, note?}` |
| `captions.position` | | **One call, safe-zone aware**: `track`, `at` (`top`/`upper`/`middle`/`lower`/`bottom`: spots inside the platform's safe zone; or 0-1, the block's centre height, pulled inside it), `platform` (`tiktok`/`reels`/`shorts`/`all`/null; default the track's, else `all` on a vertical frame). Sets the look's `y` and `platform`; replies `{y, platform, safe: [top, bottom], outside (captions still past the safe zone), clamped?}` |
| `captions.colorSpeakers` | | `track`, `palette` (`["#rrggbb"]`; default: first speaker keeps the text colour, the others bright readable colours that avoid the text and active-word colours), `off`; replies `{captions, speakers}`. Stored as each caption's own colour and remembered per speaker in `CaptionTrack::speaker_colors`; colours you set yourself are never changed or removed. `transcript.createCaptions` `speakerColors: true` does the same while creating |
| `captions.censor` | | `track`, `words` (added to the default list in `crates/edit/src/censor_words.txt`: `word` whole word with simple endings, `*word*` anywhere inside a word, `!word` never), `mode` (`first` `F***` default, `stars` `****`, `symbol` `$#!%`), `off`; replies `{captions, words}`. Case-insensitive, punctuation kept ("Shit," -> "S***,"), "Scunthorpe"/"class" untouched. Caption words only: the spoken word is kept in `CaptionWord::uncensored` and `off` puts it back; the transcript and audio are not changed |
| `captions.setTimes` | Text panel in/out fields | `caption`, `start…`/`end…` (`Time` ticks, `Frame`, `Seconds`, `Timecode`) |
| `captions.trim` | drag a caption edge in the timeline | `caption`, `edge` (`in`/`out`), `delta` or `deltaFrames` |
| `captions.move` | drag a caption in the timeline | `captions`, `delta` or `deltaFrames` |
| `captions.delete` | Edit ▸ Clear / Ripple Delete with captions selected | `captions`, `ripple` |
| `captions.select`, `captions.goTo` | click / number button | `captions`, `add` / `caption` |
| `captions.setTrack` | caption track header (eye, lock) | `track`, `name`, `format`, `language`, `enabled`, `locked`, `syncLock` |
| `captions.setStyle` | Text panel style strip | `track`, `size`, `color`, `background`, `backgroundColor`, `outline`, `outlineColor`, `align`, `anchor`, `margin`, `lineSpacing`, `uppercase`, `highlightColor` (the spoken word, drawn bold in this colour, from the captions' words; also `<b>` words; null = off), `reset` |
| `captions.deleteTrack` | | `track` |
| `captions.import` / `captions.export` | File ▸ Export ▸ Captions… | `path`, `format` (adds `ass`), `track`, `dropFrame`, `wordTiming` (export: `true` default = WebVTT inline timestamps / ASS `\k`; `"fill"` = ASS `\kf`; `false` = plain). Import of `.ass`/`.ssa` sets the new track's look; karaoke and VTT timestamps become word timing; skipped effects are in `warnings` |
| `captions.list` | (query) | `track` — tracks, styles and captions with timecodes; `words: true` adds each caption's `words` as `[text, start, end(, 1 = key)]` (seconds from the caption start) and `untimed` |

On a timeline of nested shorts, `shorts.make` gives the timeline its own caption track, **Shorts captions**: a copy of the shorts' captions at each nest (a nest draws its own captions only when its parent has none over it, so the copy shows once). `captions.emphasize`, `captions.position`, `captions.setLook` and `captions.applyPreset` on that track change each short's own captions and make the copy again (one Undo); an edit on a short's own track also updates the copy. `captions.applyPreset` with a look that styles key words picks one key word per caption when the track has none (reply `keys`).

Tracks are addressed by id or `"C1"`, `"C2"`… (top first). Edits are limited by neighbouring
captions and a one-frame minimum. Sync-locked caption tracks follow insert and extract edits on
the media tracks (a caption across an insert point is split). `Add Edit to All Tracks` (⇧⌘K)
also splits captions.

## Timeline and Text panel

- Caption rows: header with `C1…` badge, lock, output eye, name and format; caption blocks in
  violet showing their text. Click selects (⌘/⇧ adds), drag moves, edge drag trims, double-click
  opens the Text panel. Automation ids: `timeline.caption.<id>`,
  `timeline.captionTrack.C1[.locked|.enabled]`.
- **Text panel ▸ Captions**: search, track picker (also creates tracks of each format), add /
  split / merge / delete / export buttons, the list of segments with editable in/out timecodes
  and text (committed when the field loses focus), and the track style strip (size, colour, box,
  alignment, position). Automation ids: `text.tab.Captions`, `text.captions.add|split|merge|delete|export|search|track`,
  `text.captions.<id>.in|out|text|goto|row`, `text.captions.style.*`.

## Burn-in

The Program monitor shows the visible caption tracks. On export, `file.exportMedia`
`{"burnCaptions": true}` (Export mode: **Burn Captions Into Video**) draws them into every frame; an engine export
that makes no caption choice (no `burnCaptions`, sidecar or embedded track) burns them in too.
Captions are set in Inter SemiBold (OFL, bundled) by the text engine (`crates/text`: shaping,
kerning, bidi); italics/bold markup is not yet drawn differently. A nested sequence's own captions draw in the parent (Program monitor, stills, burn-in), moving with the nest's picture, unless the parent has captions of its own over that clip (a copy: shown once), the nest is a multi-camera angle, or its colour pipeline is wide-gamut / HDR; an export that leaves them out (no burn-in, or a caption file / embedded track, which carry the top sequence's tracks only) names them in its `warning`.

## Checks

`qc.captions {platform?: tiktok|reels|shorts|all, from?, to?, contrast?: bool}` checks the active
sequence's captions and returns one short JSON object per finding, `{id, t, kind, value, limit, edge?}`:
`offscreen` / `safeZone` (the laid-out caption box against the frame and the platform safe zone,
`assembly_project::safe_zone`), `contrast` (WCAG ratio of the text against the picture under it at
the caption's midpoint, under 4.5:1; a background box is counted in, a 2 px contrasting outline passes),
`overlap`, `flicker` (gap under 2 frames), `short` (under 0.7 s), `cps` (over 17 characters per second)
and `driftStart` / `driftEnd` (more than 0.25 s off the transcript words; the end may linger 1 s). Captions with spoken word timing of their own are checked against their own first and last word.
Back-to-back cues with the same text (word highlight) count as one caption. The Program monitor's
Platform Safe Zone guide (`view.safeZone.*`, see `monitors.md`) draws the same boxes.

## Assembly podcast pro generated captions

The original Captions/Picture workflow places new full-episode, clip and teaser captions on native
caption tracks (`C1` and additional caption lanes only when cues overlap). These lanes stay
first in timeline order, above video and Stack rows, and scroll vertically with those rows. Their original styled PNG or numbered
image-sequence artwork is retained in `Caption.media`, as relative-time visual segments;
playback and export use the normal media renderer. Plain-text captions retain their existing
native style/rendering behavior. `captions.list` identifies each cue's `rendering` as `text`
or `generated`, and includes its media segments.

Generated cues support selection, move, shortening, split, delete, track lock/output and
sync with insert/extract edits. Source animation time survives splits, trims and cuts. Text,
style, merging and extending the rendered duration require regenerating through
Captions/Picture; the native Text panel explains this instead of pretending raster art changes
when its text metadata changes. Caption sidecar exports still use the retained cue text.

The native placement bridge opts in with
`podcast.episode.placePanelMedia {group:"captions", captionTrack:true, overlays:[...]}`.
Replacement follows existing panel receipts, including split descendants; unrelated graphics
and manually imported caption tracks are preserved. Legacy callers without `captionTrack`
retain their existing video placement behavior. Existing saved projects are not migrated or
regenerated on open. Explicitly applying captions again replaces the existing receipt-owned
caption media with dedicated caption cues. Adjacent generated blocks share an exact boundary
despite submillisecond floating-point differences. Real overlaps use another caption lane.

Generated captions default to burned-in output in the export settings; explicit native
`burnCaptions:false` or the export panel's None/sidecar option still omits the artwork. Track
output controls both playback and export. Project Manager includes caption source files in
its used-media calculation. Schema v18 prevents older builds from discarding these new visual
payloads on save; older projects open with empty caption media payloads.

To move existing receipt-owned episode captions without rendering again, call
`podcast.episode.movePanelCaptionsToTrack {expectedSequence?, expectedRevision?}` explicitly.
Both guards must match when supplied. It retains each existing TrackItem's effects, source
in-point, frame hold, visual source and exact cut boundaries, and preserves source-track output
and sync-lock state. Existing native caption tracks remain above the moved captions. It moves
only IDs recorded in the episode's `captions` receipts (including matching razor descendants),
leaves noncaption graphics and video tracks intact, updates those receipts and shares one Undo.
Repeated calls with no remaining video-based owned captions make no edit.
When adjacent source receipts meet exactly but legacy video placement snapped a start earlier,
the move closes an overlap of at most one frame at the earlier caption's end. It crops the
corresponding styled media endpoint without changing the source, text, style or other captions.
Real overlaps continue on separate tracks.

For projects already moved into multiple C lanes, call
`podcast.episode.consolidatePanelCaptions {expectedSequence?, expectedRevision?}` after inspecting
the active sequence. It joins only receipt-owned caption tracks with matching style, format,
language and track controls; every overlap must be a one-frame-or-shorter seam between receipts
whose source times meet. The correction and receipt update share one Undo and survive save/reopen.
Manual/imported captions and tracks with different controls are never silently merged. A real
overlap or ambiguous ownership rejects the whole command without changing the project.

The move rejects locked source tracks, captions inside Stacks, retimed/reversed/linked/grouped
clips, transitions, source mismatches and ambiguous cross-group receipt ownership atomically.
Unstack any caption members explicitly before moving them; the command never dissolves user
Stacks. Stale receipt IDs with no surviving clip are ignored. Moving into the dedicated caption
area intentionally places captions above all video output; later video overlays that previously
covered a caption will no longer cover it. The command does not run on project open or through
ordinary playback and has not been applied to the user's original Lecture II project.
