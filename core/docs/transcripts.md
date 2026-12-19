# Transcripts and text-based editing

The engine's Text panel ▸ **Transcript** tab shows the dialogue of the open sequence as text. Select
words to mark In/Out, then extract or lift them; remove filler words and long pauses in one step;
turn the transcript into captions. Every action is an engine command (`transcript.*`), so the CLI,
the control channel and MCP agents can do the same.

**No transcript? Run `media.transcribe {item}`** (or `{path}`, imported first; no params = every
media item with audio and no transcript). It runs NVIDIA Parakeet TDT 0.6B v3 (int8, CC-BY-4.0) on
the CPU, with no Python and no setup: the first run downloads the model and ONNX Runtime once (about
680 MB, into `<data dir>/models`, each file checked against a pinned SHA-256; `download: false` fails
instead), later runs are offline. Words keep fillers (um, uh) as spoken, with start and end times and
sentence punctuation, and attach to the item like `transcript.import` (one undo step). Long files are
read in 98 s windows that overlap by 4 s, so memory stays bounded. Agents use this and never install a
speech-to-text tool. Transcripts from elsewhere (Deepgram, Whisper, SRT, VTT) still import with
`transcript.import`. (The older built-in Whisper speech-to-text, removed 2026-11-14, is on the tag
`archive/builtin-stt-20261114`.)

## Model

- A **transcript** belongs to a media item (`Project::transcripts`, saved in the `.assembly` since
  schema v9). It lists **words** with media-time bounds (`Tick`s), an optional speaker index and a
  confidence, plus the speaker names and the language. Because the times are media time, the
  transcript stays valid however the clip is trimmed, moved, sped up or reused.
- The **sequence transcript** is derived, never stored (`assembly_edit::transcript::sequence_words`):
  audio tracks are read top first; a word is heard through the first enabled clip whose range
  covers the word's midpoint (duplicates of the same dialogue on lower tracks read once); disabled,
  reversed and frame-hold clips contribute nothing.
- Speaker names come from the clip transcripts, so renaming "Speaker 1" in every transcript renames
  it across the sequence.

## Commands

| Command | What it does |
|---|---|
| `transcript.read` | Compact transcript for agents, **one shape for both sources**: paragraphs `{i, sp, s, e, text}` where `i` is the first word's index (word `i + k` is token `k` of `text`), `sp` an index into `speakers`, `s`/`e` seconds; `t` (each word's start, `times`, off in the CLI's brief mode) or `words: true` (`words: [[text, start, end]]`). A paragraph ends at a speaker change, a pause (`paragraphGapSeconds`, 1.5 s), or a sentence end after 15 s (30 s at most). **Without `item`: the open sequence** in timeline seconds (a timeline of nested shorts reads their words). **With `item`/`items`/`footage` (true = every media transcript, or an id): media items in media (source) seconds**, whatever sequence is open; `item` adds `item` and `time`, several come back as `items`. Window with `from`/`to` (word indices) or `start`/`end` (seconds), or several at once with `ranges: [[start, end], ...]` (merged, each word once); page with `maxWords` (default 5000) and `next` (a word index). Seconds and ids must be numbers (a string is an error, not a whole-transcript read). A timeline window with no words adds `empty`: why, and the `item=` call for source seconds. An item without a transcript is an error that names `transcript.import`. |
| `footage.log` | **A compact text log of footage to plan an edit from**, before any timeline work: `{items?: [id], paths?: [files or folders] (imported first), transcripts?: "t.json" (every clip) \| "folder/" (`<clip name>.json` each) \| {"take3.mov": "t3.json"}, detail?: "short" \| "full", minGap? (2 s), shots?: bool}`. Without `transcripts` an item's attached transcript is used. Reads Deepgram JSON (`words`, or `results.channels`), `sentences[].tokens[]`, Whisper `segments`, or the `transcript.set` shape. Returns `{log: [lines], clips, seconds}`: per clip a header (duration, size, orientation, fps, mean audio level), speech share per speaker, the audio level while each speaker talks (on one mic per person, the loud speaker is that mic's person), dead air (no speech for `minGap`+, `silent` when the audio is quiet too; without a transcript, silent stretches), what is said (`short`: blocks of about max(30 s, duration / 40) with speakers and their first words; `full`: every speaker turn in full; a transcript shared by several clips is printed once), and with `shots: true` shot changes (pictures compared twice a second: it decodes the video, about 3-8x faster than real time, so it is off by default). Then `retakes`: lines said more than once, within a clip (2 min apart at most) or across clips, as `x2 "text": #1@0:01.4-0:04.5 \| *#2@0:00.3-0:03.6`, `*` = best take (complete, fewest fillers, latest). All local; nothing is written; no faces. Times are media seconds, ready for `sequence.makeShort`, `timeline.place` `sourceInSeconds` or `sequence.cutList`. |
| `footage.roughCut` | **Many takes (or many clips of one process) -> one reviewable rough cut, one call**: `{items? \| paths?, transcripts? (as footage.log), target?: seconds, aspect?: "9:16" \| "16:9" \| "1:1" \| "4:5" \| "4:3", keep?: "bestTakes" (default) \| "all", order?: "story" (default) \| "source", removePauses?: seconds (0.7) \| false, removeFillers?: true, name?, finish?: true (also captions)}`. Lines are sentences (short lead-ins like "Alright. So" join the line they start). Clips that open alike and say mostly the same things are takes of one passage: the complete one with the fewest flubs wins, a later take on a tie; then each line said twice keeps its best take (complete, 90% of the longest, fewest fillers, later). A clip's last line cut off mid-sentence goes, and the cut ends on a finished line. `story` order: a clip with an opening cue ("today", "welcome"...) first, one with a closing cue ("wrap up", "let me know", "thanks for watching"...) last, else where the passage was first said. `target`: each clip loses lines from its end first, longest clip first (its opening line stays, the closing clip keeps its last line), then whole middle clips go, the least informative per second first (rarer words count more). Reply: `segments` (`#n start-end item id name@in-out "first words ... last words" take k/n`), `dropped` (with the reason: `take 1/3 of #2, cut off`, `said again in #4`, `cut off`, `over target`), `broll` (clips with no speech and photos, not placed), `findings` (qc), `next` (finishing calls). Swap a take: `sequence.editList`, then `sequence.applyEditList` with that row's item and in set to the other take (keep the clip id: its effects stay, it takes the new item's name, and a filled clip is filled again when the take's frame size differs). |
| `transcript.set` | **Import a transcript** (JSON: `language`, `source` (e.g. `deepgram-nova-3`; default `imported`), `speakers`, `words` with `text`/`start`/`end` in media ticks and `speaker`); it is sorted and made well formed. Also `path` (alias `file`): a transcript file in any shape `transcript.import` reads. One undo step. A transcript on one camera of a multi-camera source drives `multicam.autoSwitch` (cut to whoever talks). |
| `transcript.import` | **Load transcript files as they are**, one Undo: `{item, path}`, `{item, transcript}` (JSON), `{files: [{item, path}]}`, or `{folder}` (every `.json`/`.srt`/`.vtt` matched to the media item with the same file name stem; `unmatched` names up to 10 of the rest, `unmatchedCount` counts them). Reads Deepgram (`words` with `word`/`punctuated_word`, the raw `results.channels` response, or only `utterances`), Whisper (`segments`, with or without `words`), per-clip `{sentences: [{tokens: [{text, start, end}]}]}`, the native shape (integer ticks, or seconds), SRT and WebVTT (cue words spread over the cue). Times are media seconds. Two `files` for the same item (parts of one recording) merge into one transcript (time order, speakers matched by name, a word both have kept once). One item's reply: `words`, `span` (first/last word, media seconds), `speakers`, `read` (the outline/search/read calls for it). `transcript.set` takes the same `path` and shapes. |
| `transcript.delete` | Remove transcripts. |
| `transcript.inspect` | The sequence transcript: words (index, text, sequence times, speaker, clip), paragraphs, speakers, the word at the playhead. |
| `transcript.search` | Matches of a phrase (`query`; case and punctuation ignored; the last word may be a prefix), or without `query` the speaker turns, limited to `speaker` (name or index into `speakers`) and a window (`start`/`end` seconds or `from`/`to` words). Each match: `from`/`to` (word indices; pass the match to `sequence.cutList` as is), `start`/`end` (ticks), `s`/`e` (seconds), `sp`, and a snippet `text` of `context` words (default 6) either side starting at word `c`, the match in `[brackets]` (a turn shows its first `2 × context` words). Each match also says where it is in the footage: `src` (source seconds), `m` (media item), `clip` (the clip it is heard through). `footage: true` (automatic when the sequence has no match) also searches every media transcript in the project: `footage: [{m, src, srcEnd, text, timeline, clips}]`, `timeline` = the seconds on the open sequence that show that moment (empty = cut out or never placed). `limit` (default 20) caps the list; `total` and `more` count the rest. Needs at least one of `query`, `speaker` or a window. |
| `transcript.outline` | The sequence transcript in blocks of about `seconds` (default 60; paragraphs are never split), one line each: `i`/`to` (word indices), `s`/`e` (seconds), `sp` (speakers), `kw` (the block's four most distinctive words of 4+ letters, tf-idf across blocks, common words left out) and `text` (the first `head` words, default 12). Computed locally, no AI. A window (`start`/`end`, `from`/`to`) limits it; `item` outlines a media transcript in source seconds. About 1/9 of `transcript.read {times: false}` for an hour (8.5 KB vs 79 KB on the 60:00 bench fixture). |
| `transcript.select` | Mark In/Out around words `from..=to` (frame-snapped outward) and move the playhead there. |
| `transcript.extract` / `transcript.lift` | Extract (ripple) or lift the words' frames on the targeted tracks. |
| `transcript.renameSpeaker` | Rename a speaker by name (every transcript) or by index in one `item`. |
| `transcript.removeFillers` | Ripple-delete filler words (`fillers`, default um/uh/erm/…; phrases such as "you know" allowed). `dryRun: true` lists the cuts (seconds and words, first 50) and changes nothing. |
| `transcript.removePauses` | Ripple-delete pauses longer than `minSeconds`, keeping `keepSeconds` of air on both sides. `dryRun` as above. |
| `sequence.cutList` | A whole cut list in one command and one Undo: `remove` ranges, `keep` ranges (everything else goes: a paper edit), `fillers` (true or a list), `pauses` (true or `{minSeconds, keepSeconds}`). A range is `{from, to}` (word indices, frames snapped outward) or `{start, end}` (seconds, nearest frames, or narration marker refs such as `"marker:s12"`; see `sequence.rippleDelete` in [comp-spec.md](comp-spec.md#placing-on-narration)). A rippled cut moves the sequence markers after it too. All ranges are resolved against the sequence before any cut, so indices from one `transcript.read` stay valid. `ripple: false` lifts (leaves gaps); Replies with `count`, `removedSeconds` and `durationBefore`/`durationAfter`; `dryRun` changes nothing and adds the cuts (seconds and words, first 50). Works without a transcript for time ranges. Ranges past the end are clamped to it; `remove`/`keep` that are not non-empty lists, and unknown parameters, are errors. |
| `sequence.fromTranscript` | **A new sequence cut from the transcript**, one Undo: `keep` ranges in order, each `[start, end]` (source seconds), `"quoted text"`, `{from: "text", to: "text"}`, or `{item, start?, end?}` (without times: the whole clip from its first word to its last, plus `pad`); `item` is the default clip, a range's own `item` picks another (several takes). No `keep`: the whole `item`, or `items: [ids]` whole clips in order. Text is found at or after the previous pick of the same clip and padded by `pad` (0.1 s, never into the next word); any edge inside a word moves out to the word. Then `removePauses` (seconds, or true = 1 s; `keepSeconds` 0.15 of air) and `removeFillers` (true or a list) as in `sequence.cutList`. The sequence takes the first clip's settings, its frame rate rounded to the nearest standard one (phones report rates such as 30.303; `width`/`height`/`fps` override), and opens. Replies `{sequence, duration, clips, cuts?, removedSeconds?, ranges: [[item, in, out, text]]}`. |
| `sequence.editList` | The timeline as a small list (`sequence?`, default the open one): `{sequence, name, fps, size, duration, tracks: {"V1": [[start, end, item, in, clipId, "A1"?, {speed?, off?, fx?}?]], "A2": [...]}, items: {id: name}, captions?: [[track, count]]}` in seconds. A video row with `"A1"` also stands for its linked audio clip on A1 (same times), so a talking-head cut is one row per clip. |
| `sequence.applyEditList` | Write that shape back, one Undo: `{list}` (only the tracks in `list.tracks` change). Each listed track becomes exactly its rows: a row with a clip id moves and trims that clip (effects, name and links stay), a row with `null` places the item, clips left out are removed; `"A1"` rebuilds the linked audio there too (other clips on A1 stay). Captions over the lowest listed video track follow the words they show: they move, trim or drop with their clips (`captionsMoved` counts them); markers do not move. Replies `{kept, added, duration, captionsMoved, findings}` (`qc.sequence`). A row that keeps its clip id but names another item swaps the take: the clip takes that item's name, and a clip that filled the frame is filled again when the new picture is another size. |
| `timeline.placeMany` | Many `timeline.place` entries (`clips`, 1–500) placed all or none, as one Undo; an error names the failing entry (`clips[i]`). `timeline.place` also takes `sourceInSeconds` / `durationSeconds`. |
| `transcript.createCaptions` | Lay the words out as captions on a caption track; made again after an edit, a track of the same `name` is replaced in place, keeping its look as changed by hand when the same `preset` (or none) is asked again (another preset gives that preset's look), and its hand corrections (`captions.replace` and `captions.setText` are remembered and re-applied; `replace: false` adds a new track) (`maxChars`, `lines`, `minSeconds`, `maxSeconds`, `gapFrames`). Each caption is one page carrying its words' timing. `highlight: true` draws the spoken word bold, live at playback time (track style `highlightColor`, the text colour when none is given); `highlight: "#rrggbb"` also colours it (a bad colour is an error). Exports give one cue per page. `preset`: `subtitle` (default look), `karaoke` (no box, outline, yellow highlight, 32 characters), `social` (big capitals, one 16-character line, green highlight); presets other than `subtitle` highlight unless `highlight: false`. `style` takes `captions.setStyle` fields over the preset. `cuts` (default true): a page ends at a shot change on the speaker's picture (other media or camera angle); jump cuts inside one shot and through edits do not break pages. |
| `sequence.makeShort` | One short from a source range in one call and one Undo: a new 1080-wide `aspect` sequence (`9:16` default, `4:5`, `1:1`; `fps` 30) with `item` from `start` to `end` (source seconds; an edge inside a transcript word moves out to that word's edge, with a `Cut:` finding) on V1/A1, scaled to just fill the frame (`scale` % overrides) and moved so `focus` (`[x, y]` source pixels, the speaker's face) sits in the middle as far as the picture allows; `focus: "auto"` adds Reframe instead (follows the subject; `scale` is then ignored). Without `focus` the frame stays centred: makeShort does not find the face itself. Then `captions` (`social` default, `karaoke`, `subtitle`, `false`; `highlight`, `style` as in `transcript.createCaptions`; skipped with a finding when the item has no transcript; the last caption ends with the clip, so no black tail). Replies `{sequence, clip, captions, text, findings}`: `text` is what is said, `findings` one line each for the reframe (focus clamped, black edges), 9:16 captions under the apps' buttons (closer than 15% to the bottom or 10% to the top), then `qc.sequence`. `hook` (text) adds the editor Chat's one-step title over the first 4 s at the top of the frame (`look`: Clean / Boxed / Serif / `auto`); agents leave it out and design the hook as code (`replay`, [agents-reference.md](agents-reference.md#titles-and-cards-are-code)). The new sequence opens. Several shorts on one timeline: `into: <sequence id>` lays the short out on that sequence (its size wins over `aspect`) at `at` seconds (default: its end), once per short. |

## Captions in one call

- **Making them**: `sequence.makeShort` and `shorts.make` caption every short from the transcript in the same call:
  `captions` is any `captions.presets` id (`vertical` default; `karaoke`, `pill-pop:yellow`...; `false` = none), so
  word highlight and key words come with the preset; `style` / `captionStyle` take `captions.setStyle` fields or any
  look field (`active`, `key`, `weight`, `y`...; the same goes for `transcript.createCaptions` `style`), and
  `highlight` lights the spoken word. `shorts.make layout={reviewTimeline}` also gives the review timeline its own
  caption track ("Shorts captions", the shorts' captions at each nest). No caption file export, shift or import and no
  flat rebuild is needed.
- **Changing them**: one call on the track, no caption ids: `captions.emphasize` (word indexes from `transcript.read`
  or a phrase), `captions.applyPreset`, `captions.setLook`, `captions.position` (named spots inside the platform's
  safe zone). On the review timeline's "Shorts captions" track they change every short and the copy follows
  ([captions.md](captions.md#editing)).
- **Cuts**: captions follow every cut command, snap and `sequence.applyEditList` (and so a CLI `apply` note): they
  move, trim or drop with the words they show.

## Clean cut points (snap)

Every command that makes cuts snaps them to clean points by default: `sequence.rippleDelete`,
`edit.rippleDelete`, `sequence.tighten`, `sequence.move`, `transcript.extract`, `transcript.removePauses`,
`transcript.removeFillers`, `sequence.cutList`, `sequence.fromTranscript`, `footage.roughCut`,
`episode.make`, `sequence.applyEditList`, `sequence.reorderRanges` and `timeline.trim`. A cut on the spoken track (clips whose media file has a
transcript) moves into the quiet after the last kept word's tail and before the next kept word's
onset, keeping breaths and laughs whole and never landing inside a word; the heard pause becomes
that speaker's natural pause; a filler or noise fused to the speech on both sides (no quiet to cut
in) is put back. Every track ripples by the same amounts (camera angles stay in sync), what follows
a gap stays where it is, and captions follow their words. Only the cuts the command made move, in
the same Undo step; the reply says so in `snap: {cuts, moved, why, duration}`. `"snap": false` on
any of these commands keeps the exact cut points. `sequence.snapCuts {sequence?}` snaps every cut
of a sequence, including ones that were already there.

Where no quiet sits near a transcript word edge (a built-in transcript's edges can run ~0.2 s late or early on
joined words), the snap reads the sound around the cut (10 ms levels from the file, a few hundred ms) and cuts in
the deepest dip between the two words: at its end for an in, at its start for an out. A join still left with no gap
in the sound on one side gets its air from the other side and is listed in `snap.rough: {at: [timeline s], why}`
(kept in brief replies, also for `sequence.rippleDelete`), so the agent can move that cut to a pause.
`sequence.rippleDelete` joins get the same 2-frame crossfade as the builders' joins, and its `removed_s` /
`duration_s` count the snap's moves. `qc.review` / `qc.sequence` also measure every join in the sound: a cut whose
kept 20 ms and dropped 30 ms both sound with no 10 dB dip is a finding ("runs into sound"), whatever the transcript
says.

**Physics guard (2026-12-03).** After the snap, every new join (the builders' planned joins too) is measured in the
sound. An edge still inside sound moves, in whole frames and at most 0.4 s, to the nearest point that measures clean,
but only when what the move adds or drops is no transcript word other than an um/uh (a word's middle decides) and no
clip is left shorter than 0.15 s. With no such point the join is rough: a word runs into a word, and which words to
keep is a craft call.

**Join report.** Every cut command's reply carries `joins: {n, ok, rough, lines}`: one line per ROUGH, "set by you",
unmeasured or uncrossfaded join (`cut.report full=true` lists every join), e.g.
`join 3 @17.40 "...enough crude oil." | "it wasn't an"  ROUGH: "it" starts at full voice, no gap  options: (a)
in="and it wasn't" (+0.23 s, clean) (b) keep as is (audible) -> cut.why join=3`. `cut.why` gives the levels around a
join and every edge tried; `cut.join {join, in?: "words", out?: "words", pause?}` sets it in words. A join set that
way is marked "set by you" (sequence metadata `assembly.cut.setByYou`) and no later snap, `sequence.tighten`,
`cut.shorter` or `qc.fix` moves it; it keeps a crossfade. `cut.shorter {by|target}` offers "N seconds shorter" as a
menu of clean candidates (pauses, um/uh, repeated lines, stretches, sentences), each measured by cutting, snapping and
putting it back, with running totals, the closest pick and an honest floor; `pick` cuts the chosen ones.

**Crossfades.** Transitions move with their edit points after any command that moves clips (speed, insert, ripple,
trim, applyEditList). The mixer plays an audio transition as a real crossfade (each side through its media handles)
and skips one that is off its join, so a stranded transition never silences the sound under it. `qc.physics`
measures every listed crossfade in the mix (listed must mean heard) and names stranded ones; `qc.physics fix=true`
removes those and crossfades their joins again.

The audio analysis behind it is basic and local (no model, no tokens): word timings from the
transcript plus a 10 ms level, the level above 4 kHz and a voicing check. It is made when a
transcript is attached (`transcript.import` / `transcript.set` reply `audioAnalysis`) or on first
use, and cached per file in the media cache (`Audio Analysis/<file>.<key>.audio.json`; the key
changes with the file and its transcript): `{version, tier, source, duration, levels, speakers:
{id: {pause_med, pause_p90}}, words: [[start, end, text, speaker, safe_in, safe_out, joined_next]],
events: [[laugh|breath|filler|stutter, start, end]], quiet: [[start, end]]}` in media seconds.

## Limits

- Track items that refer to a subclip are looked up by the subclip's id, so a transcript made for
  the parent media is not shown through subclip clips yet.
- The sequence transcript does not reach through a multicam clip (its item is a sequence): cut the
  program audio by transcript first (`sequence.fromTranscript`), then add the camera angles.
- Snapping moves cuts between clips only: the first in and last out of a run (and a single-clip
  `sequence.makeShort`) are not snapped. Clips with a speed other than 100% are left alone.
