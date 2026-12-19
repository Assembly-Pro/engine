# Agents: reads, checks, catalogs and the CLI

Behind [agents.md](agents.md) (start there). Moved out of agents.md on 2026-11-21 so the first read stays short.
MCP server modes and tools: [agents-mcp.md](agents-mcp.md).

## Editing from a transcript (talking heads, interviews, phone takes)

Cut by text, not by hand-placed clips: load the transcript file as is, build the cut in one call, and revise
through one small edit list. Five to eight calls for a first cut; one read and one write per note. Every parameter: [transcripts.md](transcripts.md).

```sh
cli="assembly --project p.assembly --save --compact"
$cli exec file.import '{"paths":["/abs/interview.mp4"]}'                       # -> items [1]
$cli exec transcript.import '{"item":1,"path":"interview.json"}'              # Deepgram/Whisper JSON, SRT, VTT
$cli exec transcript.read '{"item":1,"start":0,"end":300}'                     # the words, in media seconds
$cli exec sequence.fromTranscript '{"item":1,"name":"Cut","removePauses":1.0,"removeFillers":true,
  "keep":[{"from":"welcome to the show","to":"let us begin"},[312.0,498.5],"and that is why it matters"]}'
$cli exec transcript.createCaptions '{"preset":"subtitle"}'
$cli exec sequence.editList '{}'          # tracks: {"V1": [[start, end, item, in, clipId, "A1"], ...]}
$cli exec sequence.applyEditList '{"list":{"tracks":{"V1":[[0,41.2,1,12.3,17,"A1"],[41.2,60,1,330.1,null,"A1"]]}}}'
$cli exec qc.review '{"times":[5,30,55],"sheet":true}'
```

- `file.import` takes stills as clips (5 s by default): PNG, JPEG, GIF (animated = a movie), WebP, TIFF, BMP, TGA,
  OpenEXR (float, HDR kept), AVIF, SVG, PDF / AI / EPS (first page), PSD / PSB (flattened), HEIC / HEIF, JPEG XL.
  SVG and PDF stay sharp scaled up to a UHD frame. Folder imports skip PDFs; name a PDF to import it. 16-bit PNG /
  TIFF / PSD and 10-bit AVIF keep their depth (no banding under strong grades); transparency is kept (HEIC: macOS
  only). `probe` reads every one of these.
- Many clips with one transcript each (phone takes): `file.import` them all, then `transcript.import {"folder":
  "transcripts/"}` matches `take3.json` to `take3.mov`. Ranges from several takes: put `item` on each range,
  `{"item":4,"from":"first line","to":"last line"}`, or `items: [4, 7, 9]` for whole takes in order.
- Shorts in one call: `shorts.make {item, picks: [{from: "first words", to: "last words"}]}` (one filled, captioned
  9:16 sequence per pick; `report` = one line per short); then design each hook and end card as code and `replay`
  them ([below](#titles-and-cards-are-code)). Any vertical cut: `social.finish {sequence, safeZone}`. One range by hand:
  `sequence.makeShort {item, start, end, focus}`; a whole cut: `sequence.reframe {aspect: "9:16"}` (a copy).
- The edit list is the source of truth for a revision the next day: read it once, change rows, write it back.
  `sequence.cutList` stays the tool for removing words from a cut in place (ripples captions with it).

### Common revision notes: one call each

Each is one undo step, keeps captions, graphics, music and markers in sync, replies with exactly what changed (so
nothing needs reading again) and fails with a message when nothing matched. Times anywhere: seconds,
`"marker:<ref>"` or `"quote:<words>"` (the first place those words are said; `:end` for after them).

| Note | Call |
|---|---|
| "N seconds shorter" / "fit to N s" / "this part to N s" | `sequence.tighten {target \| by, from?, to?, protect?: ["quote"]}`: pauses (and tails of shots without speech) only, measured after the clean-cut snap; nothing said is cut. If the target is past that clean floor the reply says so (`cleanFloor`, `relay`) and lists `options` (repeated lines, whole stretches) with real seconds and one `apply` call each: relay them to the user and let them choose; never apply one silently |
| "remove the part where..." | `sequence.rippleDelete {quote}` or `{from: "quote:first words", to: "quote:last words"}` |
| "open on X" / "move this earlier" | `sequence.move {from, to \| quote, at: "start" \| "end" \| seconds \| "before:<quote>"}` |
| "go faster through X" | `sequence.speed {from, to, factor: 2}` (everything after moves up) |
| "bigger" / "move them up" / "accent colour" | `style.set {target: captions \| lowerThirds \| titles \| graphics \| all, size: "+30%" \| px, position: up \| down \| top \| bottom \| safe \| 0.7, accent: "#hex", from?: "#hex"}`; reports before/after boxes |
| "fix the spelling of W" | `text.replace {find, with, in?: all \| captions \| graphics \| transcript}` |
| "add a card at the start / before X" | make room (`sequence.editList` -> rows later by the card's length -> `sequence.applyEditList`), then design the card as code and `replay` it `--at` that time |
| "both cameras for the first minute" | `multicam.setLayout {from, to, layout: sideBySide \| pip \| single, camera?}` |

### Interviews: one camera per person

The switched, tightened episode is one call: `episode.make {program: 1, cameras: [2, 3]}` (the steps below;
`report` lists what was done); then the intro, lower thirds, chapter cards and end card, designed as code and placed
with `replay` ([below](#titles-and-cards-are-code)). Step by step, an interview with one camera per person is a few calls, never hand-placed switches: import, attach the
transcript, sync the cameras, cut to whoever talks (side by side when they go back and forth fast). Pauses
and fillers then come out of every camera together:

```sh
assembly --save-as p.assembly import program.mp4 host-cam.mp4 guest-cam.mp4   # new project; items 1, 2, 3
assembly --project p.assembly --save exec transcript.set '{"item":1,"path":"transcript.json"}'
assembly --project p.assembly --save exec clip.createMulticam '{"items":[1,2,3],"method":"audio","audio":"camera1"}'
assembly --project p.assembly --save exec multicam.autoSwitch '{"minShot":2,"sideBySide":{"when":"quickExchange"}}'
assembly --project p.assembly --save exec sequence.cutList '{"pauses":{"minSeconds":0.8,"keepSeconds":0.2},"fillers":true}'
```

- `transcript.set {item, path}` (or `file`) reads the file as `transcript.import` does.
- `clip.createMulticam` syncs by audio against camera 1 (the first item); `audio: "camera1"` plays only its sound
  (put the recording with the finished mix first). The reply gives each clip's offset and whether it is `reliable`.
- `multicam.autoSwitch {sequence?, by?: "transcript"|"audio", speakers?: {"0": 2, "1": "guest"}, minShot?: 2,
  sideBySide?: {when: "quickExchange"|"never", layout: "split"|"pip"}, audio?: "all"|camera, name?}` makes a new,
  ordinary sequence (made active): each camera on its own track, cut at every speaker change, the speaking camera's
  clip enabled and the others disabled (show another camera there by enabling its clip). Without `speakers`, each
  speaker is matched to the camera whose own microphone is loudest while they talk; the reply says which
  (`speakers`), plus `switches`, `sideBySide` and `percent` per camera. `by: "audio"` needs no transcript: the
  loudest microphone wins (`speakers` values pick the cameras that take part; by default all but a camera 1
  that holds the only sound).

### Titles and cards are code

There are no built-in title looks. Titles, title cards, lower thirds, hooks and end cards are designed fresh for
each video: type, colour, size, layout and motion chosen from its footage, brand and tone (a trailer: huge cinematic
type; a tutorial: clean labels). Write one small page per graphic at the frame size (`html` and `body` declared
`background: transparent`, else the page's white covers the footage). Start every design safe so the first
`qc.review` passes: text at least 10% in from each edge (192 px left/right, 108 px top/bottom at 1920x1080) and a
shaded backdrop (a dark gradient or box) under it. Place it with `replay`: it comes in as native, editable
layers on a free track above the picture, one shell call per graphic (not a `run` line). To change one, edit its
code and `replay` it again (it replaces the clip in place). Bundled families (`fonts.list`: Bebas Neue, Anton,
Oswald, Playfair Display, Inter...) draw the same in the page and the engine.

```html
<html style="background:transparent"><body style="margin:0;width:1920px;height:1080px;background:transparent">
<div id="shade" style="position:absolute;inset:0;background:radial-gradient(ellipse 1100px 420px at 50% 50%,#000b,#0000)"></div>
<h1 id="card" style="position:absolute;left:192px;right:192px;top:445px;margin:0;text-align:center;letter-spacing:.12em;
  font:400 190px/190px 'Bebas Neue';color:#f3eee4;text-shadow:0 8px 48px #000c">NIGHTFALL</h1>
<script>
function renderAt(t) {  // backdrop and title fade in while the title rises and settles; fade out at the end
  const k = Math.min(t / 0.9, 1), e = 1 - (1 - k) ** 3, o = Math.max(0, Math.min(k, (3 - t) / 0.4, 1));
  shade['style'].opacity = o;
  Object.assign(card['style'], { opacity: o, transform: `translateY(${24 * (1 - e)}px) scale(${1.08 - 0.08 * e})` });
}
</script></body></html>
```

```sh
assembly --project /abs/p.assembly --save replay titles/open/index.html --seconds 3 --at 4
```

`qc.review` reports each graphic as ONE line with ONE combined fix (how many px to move in, how dark a backdrop);
frames where text is still fading or sliding in are not findings. Whole workflow: `assembly exec guide graphics`.

### Sound levels: one call

`audio.levels {tracks: {"A1": "dialogue", "A2": "music"}, dialogue: -16, music: -24, duck: 8}` types each track,
matches every clip to its target loudness and ducks music under the dialogue; the reply is the per-track loudness
report (LUFS, true peak) plus the mix. Without `tracks` it only reports. Set levels once in the build script.

### Positions and sizes are pixels

`effects.setParam {clip, effect: "motion", param: "position", value: [1440, 540]}`: Motion position is pixels of
the sequence frame (centre of 1920x1080 = [960, 540]); anchor is pixels of the clip's own frame; scale is percent
(100 = original size); rotation is degrees. Mask points, centres and sizes are pixels of the clip's frame.

### Captions and framing: built in

`transcript.createCaptions {}` (and `captions.add` on a new track) starts in a finished look for the frame:
landscape = Clean Bold (bold white Inter, thin outline, soft shadow, no box; `preset: "clean:boxed"` on busy
footage, `"clean:highlight"` lights the spoken word), 9:16 = `vertical` (big bold outlined phrases of up to 5 words
on two lines, one key word in colour, clear of the app's bars). Keep it rather than restyling by hand. An `export`
burns the sequence's captions in unless you pass `burnCaptions: false` or a sidecar.
`timeline.place {..., fit?}` fills a vertical frame with landscape footage by default (`fit`: fill | follow | fit | none).
`qc.sequence` reports small or fragment captions, black bars on a vertical frame (clip scale, or bands in the picture
itself) and a named speaker with no lower third.

## Reads and checks

**Compact reads** (opt-in; the default answers keep their shape for the panels and old scripts). They
are many times smaller, so read with them first (`compact` must be a boolean; `"true"` is an error):
- `sequence.inspect {compact: true, captions?: true, from?, to?}` (MCP `sequence_inspect {compact: true}`):
  times in seconds, tracks `V3..V1, A1..` with clips `{id, name, start, end, in, item, source?, off?, speed?,
  fx?}`, `gaps`, transitions, only effect params that differ from their defaults or are keyed (a look most
  clips of a track share is the track's `fx`; a clip's own `fx` overrides it, `[]` = none), markers, caption
  tracks with counts (`captions: true` adds `[id, start, end, text]`). `from` / `to` (seconds) keep what
  overlaps that span, for long timelines.
- `clip.inspect {clip}`: one clip in seconds (track, start/end/in, source, speed, link) with its effects by
  `index`, `effect` id and `name`, changed params only. `effects.inspect {clip, effect?}`: every param id
  and value of the clip's effects (or one). `effects.setParam` / `toggleAnimation` take an effect's index,
  id or display name and a param's id or label, any case; a miss lists what the clip has plus a call to copy.
- `podcast.graphic.inspect {item, compact: true, compPath?, layer?}` (`layer`: id or name): a graphic's compositions (root and
  nested, each once) with layers `{id, name, kind, in, out, text?, position, anim?}`. No serialized composition.

Looking costs tokens; check with text first (engine commands, journal-free reads, nothing changes):

- `footage.log {paths | items, transcripts?: "t.json" | "folder/", detail?: "short"|"full"}` → before planning an edit, one text log of the footage: per clip duration, size, audio level, who speaks when, dead air, shot changes, and lines said twice with the best take marked `*` (`describe footage.log`; transcripts.md).
- `footage.roughCut {paths | items, transcripts, target?, aspect?, keep?: "bestTakes"|"all", order?: "story"|"source", finish?}` → a new rough-cut sequence from many takes in one call: best take per line, repeats and cut-off lines dropped, opening first and closing last, pauses/fillers cut, frame filled; reply = one line per kept segment and per dropped take, b-roll clips (no speech) listed, findings (`describe footage.roughCut`; transcripts.md).
- `qc.review {times?: [s] (6 spread moments), target?: seconds, sheet?: true | "/abs/review.png", cell?: px (320), from?, to?, loudness?}`
  → the check step in one text reply: `frames` (as qc.sequence `times`), `issues` (every qc.sequence finding,
  plus: letterboxed pictures (by geometry, and bars inside the footage itself, from the pixels), captions in 1-2 word fragments or tiny, graphics text problems,
  duration off `target`), `finish` (advisory: `no_hook_title` / `no_end_card` on a 9:16 short,
  `no_lower_third` for named speakers or a long piece with no graphics, `no_visible_change` when the edit
  changed since the last qc.review but the picture at those times did not), then `verdict`: `ok` or
  `N issue(s)`. `sheet` writes ONE contact sheet (cells 320 px on the long side, at most 1280 px wide,
  labelled with times), not shown. Look at it only when an issue needs eyes, or once at the end.
- `qc.sequence {from?, to?, times?, shortClipFrames?, silenceSeconds?}` → `{findings: [...]}` (+ `frames`: one text line per `times` entry, see the CLI section), one line each (`track/clip @seconds: problem; fix`):
  black program frames, gaps with no video, overlapping clips on a track, audio clipping (0 dBFS)
  and 2 s+ silences in the mix (ranges over 20 min skip the audio: pass `from`/`to`), captions on
  screen at the same time, cuts inside a transcribed word (with the times before and after the word).
- `file.exportStills {times?: [s], markers?: true|"name", sequences?: [ids], size? (480), cell? (320), sheet? (true), stills? (true; false = the sheet only), inline?, name?, dir?, pattern?}`
  renders many program stills (at `size`, written, not shown) and one small contact sheet (cells `cell` px on
  the long side, at most 1280 px wide, labelled with times; row by row, in time order) in one call and
  returns paths only. Files go to `<project folder>/Stills` (the project must be saved), or to `dir`
  (relative to the project folder or absolute, made if missing; from the CLI a relative `dir` is from the
  shell's working folder; only inside an approved folder: the project folder, Settings > Project & Media,
  or the CLI's working folder and the system temp folder) named by `pattern`
  (`"t{s:05.1f}.png"` gives `t001.5.png`; `{s}` seconds, `{i}` number, `{seq}` sequence row, `{name}`);
  the playhead does not move. `sequences` renders the same times of each listed sequence
  (up to 16; 64 stills in all) on one sheet, one row per sequence: three shorts are one look. Every still fits the first sequence's frame at `size`, centred, so mixed 16:9 and 9:16 rows stay the same height. Look at the sheet, not each
  still. `inline: true` writes nothing and returns the sheet as one PNG (`image: {media_type,
  data}`, at most 1568 px wide): the in-app Chat sends it to the AI as an image.

## Catalogs

**Start here: the guide.** Before the full catalog, read the short guide: `command_run` `guide.editing` (editing
footage: the job pages and recipes). It has the commands that cover most work with their param shapes, units,
gotchas, one worked example and the still check. The catalog takes `{area?, query?, compact?}`: `area` keeps one
id prefix (`timeline`), `query` (alias `filter`) keeps rows whose id, label or params contain every word, and
`compact` drops everything but id and params. A filter of the wrong type, or one that matches nothing, is an error
that lists the areas (never a silent full list). Deprecated commands still run but are not listed
(`crates/engine/src/deprecated.rs`; `describe <id>` names what to use instead).

## 2b. Command-line interface

Every command is also one shell call away. Options go anywhere; output is JSON; exit status is 0 on
success, 1 when a command fails and 2 on a usage error. `assembly help` prints the reference.

```sh
assembly commands razor                     # find ids (add --json for machine output)
assembly describe timeline.razor            # one command: menu, shortcut, params, enabled now
assembly --demo inspect sequence            # project / sequence as JSON
assembly --project p.assembly --save exec timeline.razor seconds=3.5
assembly --project p.assembly exec effects.apply '{"effect":"Gaussian Blur"}'
assembly --project p.assembly --save import a.mov b.wav
assembly --project p.assembly export out.mp4  # format from the extension; waits for the job
assembly --project p.assembly export out --preset "YouTube 1080p Full HD" --start 0 --end 10
assembly export --list-presets prores       # built-in + user presets (--data-dir for another library)
assembly --project p.assembly exec export.queue.add preset="Apple ProRes 422 HQ" path=renders/ start=true wait=true
echo '{"id":"file.newBin","params":{"name":"Selects"}}' | assembly --project p.assembly --save run -
assembly --bridge 127.0.0.1:9876 exec window.workspace.color   # the running app
```

`key=value` values are parsed as JSON when they can be (`3.5`, `true`, `[1,2]`), otherwise taken as
strings; dotted keys nest (`color.r=1`). `--save` writes back to `--project`; `--save-as path`
writes elsewhere. Relative paths (`--project`, and `path` / `dir` / `paths` of `file.*` and `captions.*`
commands) are from the shell's working folder.
**Brief output is the CLI default** (`--full` turns it off, `--pretty` indents): one-line JSON, compact reads
(`sequence.inspect`, `captions.list`, `podcast.graphic.inspect`/`.command`, also inside `run`), no selection echoes,
`fonts.list` bundled fonts only (`system=true` adds the system scan), and per command no field an answer repeats or
nobody acts on (`apps/assembly/src/brief.rs`: cut commands' `snap` reasons (`leftIn`, `rangeEdges` and `rough` stay; `sequence.rippleDelete` keeps `snap` in its line even when long), `file.exportStills`' `stills`/`size`
repeated in `files`, `qc.review` frames naming a repeated source file once under `sources`, `episode.make`
findings already in its report); an `apply` line leads with a check's verdict;
check an edit with `qc.review {times: [..], sheet: true}` (one line per time: clips, source time, boxes, bars, captions
in the 9:16 UI zone, black; every issue; a verdict) and open its one small sheet only if needed.
`render --seconds S --max 640` peeks at one frame cheaply (long side 640 px).

### A whole build or revision in one `run`

`run <script.jsonl | ->` takes one `{"id","params","as"?}` per line and does the whole job in one
call: a line names its result with `"as"`, later lines use it, so no call waits for ids.

```jsonl
{"id":"file.import","params":{"paths":["media/take1.mov","media/take3.mov"]},"as":"imp"}
{"id":"file.newSequence","params":{"name":"Vertical","width":1080,"height":1920,"fps":30},"as":"seq"}
{"id":"timeline.placeMany","params":{"clips":[{"item":"@take3.mov","seconds":0,"sourceInSeconds":12,"durationSeconds":4},{"item":"$imp.items[0]","seconds":4,"sourceInSeconds":2,"durationSeconds":5}]},"as":"cuts"}
{"id":"transcript.createCaptions","params":{"preset":"social","maxWords":4}}
{"id":"timeline.razor","params":{"clip":"$cuts.clips[0][0]","seconds":2}}
{"id":"file.exportStills","params":{"times":[1,6],"dir":"/abs/path/stills"}}
```

- `"$name"` is the named line's whole result; `"$name.key"`, `"$name.list[0]"`, `"$name.list[-1]"`
  (last) walk into it. Only a whole string value is a reference, and the value keeps its type (an id
  stays a number). `timeline.placeMany` gives `clips` as `[video, audio]` pairs, so its first video
  clip is `$cuts.clips[0][0]`. Paths written before the project is saved must be absolute.
- `"@take3.mov"` is the id of the project item with that name (exact, then any case, then without the
  extension). When no item has that name the text stays as written, so `"@handle"` in a title is safe.
- `"$$x"` and `"@@x"` are the literal strings `"$x"` and `"@x"`.
- **Checked before anything runs.** Every line is parsed and checked (command ids, params against the
  command's params doc, every `$name` defined by an earlier line). When any line is wrong, all problems
  are listed at once, each with its line and a `fix` (a corrected line, or the params the command
  takes), nothing runs and the project is unchanged (exit 2). `run --check` only checks, and also
  lists warnings (unknown keys with "did you mean").
- **Output**: one short line per command: `{"line","id","ok":true,"as","result"}` where an edit's
  result keeps its ids and small fields (larger fields are named under `more`; `--full` prints every
  result in full; a build's kept story always shows: `sequence.fromTranscript` `ranges`, `footage.roughCut`
  `segments` + `broll`) and a query (`sequence.inspect`, `captions.list`...) prints in full. A failure prints
  the error, the params as sent (references filled in) and `expected` (the command's params). The last
  line is `{"done","ran","of","failed":[lines],"saved"}`.
- **Failures**: the run stops at the first failed line and, with `--save`/`--save-as`, does not save:
  the project file stays as it was. `--continue` (or `--keep-going`) runs past failed lines (a line
  that uses a failed line's name is skipped and reported), then saves what succeeded.
