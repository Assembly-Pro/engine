# Editing: start here

Shorter: `exec guide` lists job pages (`guide.editing {topic}`), each enough for one whole job.
Write the whole job as ONE `run` script (one `{"id","params","as"?}` per line), check it, build once, then revise
the saved project with small scripts. Keep the scripts next to the project (build.jsonl, fix1.jsonl...).

```sh
assembly exec footage.log '{"paths":["/abs/footage/"],"transcripts":"/abs/transcripts/"}'  # many/messy clips: read this first
assembly run --check build.jsonl                                      # every problem at once; runs nothing
assembly --save-as /abs/edit.assembly run build.jsonl                   # first build
assembly --project /abs/edit.assembly exec project.summary              # a revision starts here
assembly --project /abs/edit.assembly --save run fix1.jsonl             # every later change, same project
```
- `footage.log {paths | items, transcripts?: file | folder}`: one text log per clip (who speaks when, dead air,
  what is said) plus `retakes` (lines said twice, best take marked `*`) in media seconds. Plan from it, not from stills.
- `"as":"imp"` names a line's result; later lines use `"$imp.items[0]"` (`[-1]` = last), `"$cut.sequence"`.
  `"@take3.mov"` = the project item with that name. So a script never needs a read to learn ids.
- `run --check` lists every bad line with a corrected `fix`. At run time a failing line stops the run and nothing is
  saved (`--continue` runs past it). Paths absolute. Times are seconds unless a param says ticks.
- Transcripts load as they are (Deepgram, Whisper, `{sentences}`, SRT, VTT): `transcript.import {item, path}`, or
  `{folder}` (each file matched to the clip with the same name). No transcript: `media.transcribe {item}` (built in;
  never install a speech-to-text tool).
- Selection commands (`edit.rippleDelete`, `clip.enable`, `clip.audioGain`...) take `clips: [id]`.
- Check = `qc.review {times?, target?: seconds}`: one text reply (what is on screen at each time, must-fix
  `issues` with `[id]`, a count of optional polish, `verdict`). Then `qc.fix {}` makes every `[id]` fix in one undo
  step and re-checks ("fixed 3, 0 left; no still needed"). Open an image only for a frame `look` names:
  `render --seconds S --max 640`.
- Revisions (a new session): read `<p>.assembly.md` first (project note) and skip help/commands; search once, then
  act. Ids: `project.summary {}` (edit lists, graphic ids, captions, `revise`: calls for THIS project). Patch by name/text in one
  fix script; a timing note while the build script is in context: edit and re-run it. Common notes are ONE call each (one undo; reply = what changed; times: seconds, `"marker:<ref>"`,
  `"quote:<words>"`): `sequence.tighten {target | by}` (`relay`: ask user), `sequence.rippleDelete {from: "quote:..", to: "quote:.."}`,
  `sequence.move {from, to, at: "start"}`, `sequence.speed {from, to, factor}`, `style.set {target: captions |
  lowerThirds | titles | all, size: "+30%", position: "up", accent}`, `text.replace {find, with}`, `multicam.setLayout
  {from, to, layout: "sideBySide"}` (table: topic `revise`); a new card: design it as code, `replay --at` (recipe F). "Where they say X": `transcript.search {query}` (`src`/`srcEnd`, `clip`; cut-out
  moments under `footage`; phrasings: `query: ["..", ".."]`). Re-cut: `sequence.editList {}` -> change rows -> `sequence.applyEditList {list}`. Same
  stills again: `file.exportStills {again: true}`. Last line: `project.notes.set {text, append: true}`.

## Recipes
**A. Talking head -> tight cut, the whole job in one script:**
```text
{"id":"file.import","params":{"paths":["/abs/interview.mp4"]},"as":"imp"}
{"id":"transcript.import","params":{"item":"$imp.items[0]","path":"/abs/interview.json"}}
{"id":"sequence.fromTranscript","params":{"item":"$imp.items[0]","name":"Tight","removePauses":true,"removeFillers":true},"as":"cut"}
{"id":"qc.fix","params":{}}
{"id":"project.notes.set","params":{"text":"Tight: pauses shortened by class, clean fillers cut from interview.mp4"}}
```
Story cut: the same `sequence.fromTranscript` with `keep: ["a quoted line", {from: "first words", to: "last
words"}, [312.0, 498.5]]` (source seconds; word-snapped; its reply says what each range says). In an open
sequence: `sequence.cutList {remove | keep: [{from, to}], fillers, pauses}` (word indices from `transcript.read`).

**B. Several takes, or many clips of one process -> a short video, ONE call:** `footage.roughCut {paths:
["/abs/takes/"], transcripts: "/abs/tx/", aspect: "9:16", target: 50}` (a new filled sequence: best take of each
line, repeats/cut-off lines dropped, opening first, closing last, pauses and fillers cut). Review its reply, not
stills: one line per segment (`#3 0:09.1-0:14.0 item 12 take3.mov@1.4-6.2 "first ... last" take 3/5`), the dropped
takes with why, `broll` (no-speech clips: put them on V2). Swap a take: `sequence.editList`, change that row's item
and in, `sequence.applyEditList`. Then finish (recipes E, F): captions, a hook title, an end card; a how-to also
gets a label per step/ingredient. Hand-picked ranges: recipe A's `keep` with `{item: "@take3.mov", from, to}`.

**C. Interview, one camera per person -> finished episode:** one script: `file.import` [program mix, cam A, cam B]
`as: "imp"`, `transcript.import {item: "$imp.items[0]", path}` (speaker-labelled), then `episode.make {program:
"$imp.items[0]", cameras: ["$imp.items[1]", "$imp.items[2]"]}`: syncs, cuts to whoever talks, removes pauses and
fillers. Then design the intro, chapter titles, lower thirds (names, roles given) and end card (recipe F).
One camera: `episode.make {program}`. By hand: `clip.createMulticam`, `multicam.autoSwitch`, `sequence.cutList`.

**D. Long video -> finished 9:16 shorts:** `shorts.make {item, picks: [{from: "first words", to: "last words"}],
layout?: {reviewTimeline: {gap: 2}}}`: one sequence per pick, filled and following the subject, phrase captions with
a key word; reply per short: sequence, first/last words, findings. Then each short's hook (big, top third) and end
card, designed as code (recipe F). Any vertical cut made another way: `social.finish {sequence, safeZone: "tiktok"}`
(captions clear of the app UI). One range by hand: `sequence.makeShort {item, start, end, focus: [x, y]}`. A nested 16:9 sequence on 9:16: Motion scale 177.8 (`fit` is for footage only).

**E. Captions (built in, finished):** `transcript.createCaptions {}` (landscape: Clean Bold, bold white, thin
outline, soft shadow; 9:16: Vertical Bold, key word in colour, clear of app buttons; busy footage: `preset:
"clean:boxed"`; more: `captions.presets`). `captions.add` starts in the same look: keep it. Later: `captions.emphasize {phrase}`, `captions.position {at: "upper"}`, `captions.applyPreset
{track: "C1", preset}`, `captions.replace {find, with}`.

**F. Titles, cards, lower thirds, hooks, end cards: design each fresh as code** for this video (type, colour,
layout, motion from its footage and tone; never a stock look): one HTML page each at the frame size, then `assembly
--project /abs/p.assembly --save replay titles/open/index.html --seconds 3 --at 4` (native layers above the picture;
a shell call, not a `run` line). Fix: edit the code, `replay` again. Example: `exec guide graphics`.

**Finish (every job, last lines of the build script):** what the request implies, in its own words: a title or
hook in the first seconds; a lower third the first time each named person speaks (8 s) and again after a chapter
title; chapter titles when it has chapters; captions on social video; an end card / call to action over the last
5 s. Keep the defaults (size, place): they are sized to read. Then `qc.fix {}`; fix by hand what it leaves.
**After each revision note:** `qc.review {times: [the seconds it touched]}` must show the change (the new size,
clip, words or graphic); a `note` "no_visible_change" = not done.

**G. Several sequences on one sheet:** `file.exportStills {times, sequences: ["$s1.sequence", ...], stills: false,
dir}` (one row each); `dir` must be inside the project folder or the working folder.

**Hand cut** with razor and ripple delete when no transcript helps: `guide.editing {topic: "handcut"}`.

## Other commands you may need
`timeline.placeMany {clips: [{item, seconds, track?, sourceInSeconds?, durationSeconds?}]}` · `timeline.trim {clip,
edge: in|out, mode: regular|ripple, deltaFrames}` · `timeline.move {moves: [{clip, track, time: ticks}]}` ·
`clip.enable {clips}` (turn off instead of deleting) · `clip.audioGain {clips, mode: adjust|set, db}` ·
`sequence.applyVideoTransition {clip, effect: "Cross Dissolve", frames, edge}` · `markers.add {seconds, name?}` ·
`clip.sceneEditDetection {clips, wait: true}` (shots in one long clip) · `edit.undo {}`.
Clip ids change after a cut: read again. `effects.setParam` takes effect and param names in any case ("Crop",
"left"); `clip.inspect {clip}` lists a clip's effects. Anything else:
`command.list {area: "timeline", query: "words", compact: true}`. Custom graphics: write them as code and `replay` them (docs/replay.md); page sound comes as audio clips.
Never export a video file unless the user asks; stills are fine.

## In Chat
- `do <id>` with `target.clips` acts on those clips without selecting them first.
- Look with `look timeline` (`assistant.timelineOutline`) and `look frame` (`assistant.frameGrab {time}`), not the
  file export: in Chat it leaves the app and always asks the user.
- Ripple delete, lift and extract also always ask the user in Chat. To take a piece out without asking, razor it
  and turn it off with `clip.enable` (target.clips), or ask before removing.
- Revision notes (`project_state.revisions`): answer each with a proposal (id, summary, commands), or
  a question when vague, or "cannot" when it needs new pixels; the user confirms and closes notes.
