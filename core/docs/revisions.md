# Revisions: comments on the preview

Assembly Pro V1 review loop, solo (no client links or other reviewers yet). Version 2 (2026-11-15) rebuilt the UI on
the primitives of the frame-accurate review tools: a comment column, a comment bar, drawings tied to frames, status
ticks on the scrubber, threads. Design background: the Assembly Pro app repository's
`revisions-research-20261114/` notes (DECISION-MEMO.md, review-tools.md).
Code: `crates/project/src/revision.rs` (model), `crates/engine/src/revisions.rs` (commands),
`crates/ui-egui/src/panels/revisions.rs` (column, bar, drawing, ticks, threads, Compare, Fix with AI).

> **Since 2026-11-24 comments show in Review mode only.** While editing, the Program monitor has no comment bar,
> comment column, drawings or ticks, and R, C and Enter keep their editing meaning; the **Review** button in the
> Program monitor's controls row starts a review (see "Review mode" below). The always-on layout described in this
> section (the comment column, Post, Attach, Fix with AI in a thread, per-comment Compare) is not on screen in the
> app; its code and tests remain behind `revisions::State::edit_comments` (`shown`). `review.toggle`, `review.tool`
> and `review.focusBar` answer "Press Review on the Program monitor first" outside Review.

## What the user does

1. **Comment column**, right of the Program picture, always there and collapsible (Hide / the strip's chevron;
   remembered in the app settings, `commentsCollapsed`). Header: open count and the Open / Done / All tabs with
   counts. Each row: a done box, a status dot (blue open, yellow change proposed, green done or applied), the time or
   range, what it points at ("Caption “Helo world”", a clip name, "The frame"), the words and a thumbnail. Click =
   jump there and open the thread; hover = its drawing on the picture. **Fix with AI** sits on every open row. The
   column docks beside the picture (about 40% of the Program panel, 150-320 points); the comment bar and the
   transport keep the panel's full width under both. Hidden, it folds to a strip with the open count. In a Program
   panel under 560 points (the default Edit layout on a laptop screen) it starts as that strip, lying over the
   picture's right edge so the picture keeps its size; opening it (the strip, Sequence > Comments, or picking a
   comment's tick) docks it beside the picture.
2. **Comment bar**, under the picture: the time chip (the frame the comment is pinned to; with In and Out set around
   the playhead it covers that range; drag the chip to stretch a range; click it to jump there), the tools Pen,
   Arrow, Box, Circle, Pin and Move, the field "Leave a comment...", Attach and Post. Focusing the field, typing or
   picking a tool pauses playback and pins the comment to the current frame. **Enter** posts (one undo step) and
   leaves the field ready for the next one; **Esc** drops it. Attach opens a second row: links, image paths or
   copy (one per line, so copy keeps its commas), how far the comment reaches (This frame, This shot, This scene,
   Whole video, Every one like it; the app's suggestion is marked and used until another is picked) and "Love
   this" (praise: kept with the video, never a to-do).
3. **Drawing.** A mark outlines and names what is under it (a caption, a clip, a graphic clip); the bar shows that
   name, and clicking it picks another. When two things fit alike, a quick picker asks which ("The frame" is always
   a choice). A rough pen loop snaps to a clean circle or box, a hooked line to an arrow; an underline stays as
   drawn. With the field focused, a click on the picture drops a pin and names what is under it. **Move** drags a
   ghost of the object to where it should go: the drag is the note ("Move this here"). A comment's drawing shows
   only on its own frame or range (open ones, plus the selected one) and while its row is hovered.
4. **Ticks.** Every comment is a status-coloured tick (or range bar) on the Program scrubber and on the timeline
   ruler; hover shows the words, a click selects the comment and opens the column. The timeline stays where it is:
   there is no separate Revisions view.
5. **Thread.** The open comment shows its references, replies ("You: ..."), a reply field (Enter sends) and its
   actions: Reply, Compare, Delete (Fix with AI is on the row). The done box closes it in one click; only the user closes comments, and a
   done one reopens the same way.
6. **Fix with AI** (per open comment) asks Chat for the change. Chat answers inside the thread as a card: one plain
   sentence and the real frame before and after (rendered from an isolated copy: never the model's own picture) with
   Confirm / Change / Skip; or one question ("Assembly Pro asks: ..."): replying to it asks again with the reply; or
   "Can't do that: ..." with why. Change opens the comment's words to edit, then "Save and fix" asks again (Cancel
   keeps the answer). **Fix all open** in the column footer sends every open, unanswered comment one after another
   (Stop drops the rest). Confirming a card lands the change by itself once no other proposed change waits for a
   look and nothing is still being fixed: every confirmed change goes in as one new version of the edit, one undo
   step (a single fix lands on its Confirm; a Fix all batch on the last card's). **Apply N as a new version** in the
   footer stays for confirmed changes held back by a card still waiting. Without an AI connection Fix with AI says so in the thread with a button to Settings > AI. The
   request runs in the Chat page (it may log it; nothing needs doing there). Chat comes forward in its own group, or
   beside the Project panel when it is not docked or shares the Program monitor's tab group (it never takes the
   monitor's place); only when Project also sits with Program does the request wait until Chat is shown.
7. **Compare** (on a comment written on an older version, or with a proposed change): before and after over the
   picture area, side by side or as a wipe (drag to move it): the version the comment was written on beside the
   open one, both at the comment's frame, or now beside the proposed change. Esc or Close ends it.
8. **Apply** (engine): the open sequence is copied as the next version (clip and caption ids stay the same, so
   every note keeps its object), the changes run on the copy, the notes are marked "Applied in vN" in both
   versions, and the new version opens in the same tab. It sits right after the old one in its bin and keeps its
   episode record. A graphic the changes touch becomes the new version's own copy. Editing a note's words, object
   or mark after Chat answered sends it back to open and drops that answer. Open notes (and their threads) come
   along into the new version.
9. **Transcript.** In the Text panel's Transcript, select words and press the pen ("Note on selected text"): the
   bar opens on the first word's frame as a range covering the words, with the words quoted.

## Keys

Settings > Keyboard lists them as Program keys (Sequence > Comments in the menus). They apply while the pointer is
over the Program picture, the comment bar or the column. R works there whatever is selected or picked (a clip, a
graphic layer, Rate Stretch, a camera tool); the other keys stand down while the picture is in editing use (a clip or
graphic layer selected, or an editing tool other than Selection picked), and no comment key applies while text or a
Pen path is being typed or placed on the picture. Elsewhere R, C and Enter keep their editing meaning (Rate
Stretch, Razor, Render). A
comment tool picked over a 3D graphic takes the picture from the camera tools until Esc (the camera tool stays
picked).

| key | does |
|---|---|
| R | comment tools on (Pen) or off |
| C, Enter | write a comment (focus the bar, pause, pin the frame) |
| Shift+N / Shift+P | next / previous comment in the column |
| Alt+D | done (or reopen) on the selected comment |
| Esc | close Compare, then drop the comment being written and put the tools away |

Frame stepping, play and loop keys are not taken.

## Commands (engine)

| id | who | what |
|---|---|---|
| `revision.add` | user | a note: start, duration, text, reach, target {kind clip/caption, id}, mark {shape pen/arrow/circle/box/pin/move, points 0..1}, refs, keep; records the sequence it was written on |
| `revision.set` / `revision.remove` / `revision.close {done}` | user | edit, delete, Done / reopen |
| `revision.reply {id, text}` | user | a reply in the note's thread |
| `revision.list {open?}` | read | notes with their reach range and plain words |
| `revision.objects {time?, area?}` | read | what is under the pen, best fit first, `sure` or ask |
| `revision.reaches {id}` | read | every reach with its range, words and the suggested one |
| `revision.preview {id}` | read | PNG before/after at the note |
| `revision.propose {id, summary, commands}` / `{id, question}` / `{id, cannot}` | Chat | its answer; commands pass the assistant risk gate (small/big edits only) and a dry run |
| `revision.confirm` / `revision.skip` | user | the card's Confirm / Skip (Skip sends the note back to open) |
| `revision.apply {ids?, all?}` | user | land confirmed (or with `all`, every shown) change as one new version |

Chat reads the open notes in `project_state.revisions` (with `asked`, its last question, and `replies`).

Chat and notes (2026-11-26, `crates/ui-egui/src/workflows_preview/assistant_notes.rs`): the open notes numbered in the
Review panel's order (`revisions::chat_rows`) answer "what notes are left?" as chat buttons (`notes.show`) and "go to
note 3" (`note.go`, playhead + reach band). "Apply note 3" records Chat's answer (`note.answer` -> `revision.propose`)
and shows Chat's before/after card (`revision.preview`); its Apply is `note.apply` -> `revision.apply {ids, all}` in one
Chat turn, its Cancel `note.skip` -> `revision.skip`; both only with `confirmed` (the user's click). With `easy`, an
answer that is not exactly one small command is refused. Review mode is unchanged.

UI (`ui.menu.invoke`): `review.toggle {on?}`, `review.tool {tool}`, `review.focusBar`, `review.next`,
`review.previous`, `review.markDone {id?}`, `review.show {on?}` (the column), `review.filter {filter: open|done|all}`,
`review.select {id}`, `review.noteText {from, to}` (transcript word indexes), `review.save`, `review.discard`,
`review.send {id?}` (Fix with AI; no id = Fix all open), `review.stop`, `review.reply {id?, text}`,
`review.compare {id?, wipe?}`, `review.compareClose`, `review.inspect`.

Automation ids: `comments.text`, `comments.time`, `comments.tool.<pen|arrow|box|circle|pin|move>`, `comments.target`,
`comments.attach`, `comments.post`, `comments.refs`, `comments.reach` + `comments.reach.<frame|shot|scene|video|likeThis>`,
`comments.keep`, `comments.collapse`, `comments.expand`, `comments.filter.<open|done|all>`, `comments.fixAll`,
`comments.fixStop`, `comments.apply`, `comments.settings`,
`comments.row.<id>[.done|.thumb|.before|.after|.confirm|.change|.changeText|.resend|.changeCancel|.skip|.replyText|.reply|.fix|.compare|.delete|.settings]`,
`review.picture` (while drawing), `review.pick.<i>` / `review.pick.frame`, `program.note.<id>`, `timeline.note.<id>`,
`compare.picture`, `compare.side`, `compare.wipe`, `compare.close`, `text.transcript.note`.

## Review mode (2026-11-20)

The **Review** button in the Program monitor's controls row (after the zoom; Edit mode) starts a review round of the open sequence (`review.start`; the round is
the sequence's version number, else 1) and switches to the **Review** workspace: Transcript (Text panel) | Program
with the review tools under it (Pen, Arrow, Circle, Box, Pin, Sketch, "Type a note at m:ss (Enter). Or just talk.")
| the **Review panel** (a web page, `crates/ui-egui/src/review_panel/`) | a compact timeline. The comment column steps
aside there; drawings, what is under the pen, ticks (notes blue, AI flags amber) and Compare stay. The header shows
REVIEWING ROUND n, the voice chip, Cancel (back to the workspace it started from; the take stops, its WAV is kept,
no notes are made) and Done reviewing (ends the session, keeps every note; the panel becomes the quiz, below).

Leaving a note (2026-11-24, after the frame-accurate review tools): while a review is under way the picture is always
the note surface. A click pins, a drag draws with the pen (or the picked tool) and Esc or unpicking a tool never
turns that off (`tool_in_use`). Starting a note pauses playback; Enter saves it and, when playback was running,
plays on (`State::resume`, `post`). A drawing left on one frame is saved as its own note when the next one is drawn
on another frame (`set_mark`).

Voice (`review.voice.*`, engine `review_voice.rs`): the chip in the header reads "Record voice"; a click starts a take for the reviewed sequence
(it no longer starts by itself, 2026-11-24; the note field says "Or just talk." only while recording). The chip then shows
REC m:ss with the mic level (a click pauses / resumes), or the mic problem (`error.code` noMic, permission, input,
silent: "Mic is silent: check macOS microphone permission"); without a Deepgram key a link "Voice: add a Deepgram key
in Settings > AI" follows it (the take is still recorded). Done stops the take and transcribes it at once
(`review.voice.notes`); the panel says "Transcribing your commentary..." and the quiz waits until the notes are in.
Each piece becomes a Voice note of the round at the moment the playhead showed when it was said; what was said near
a drawn note joins that note's words (`merges`; the note keeps its source) (`review::apply_voice`, one undo step,
"Add Voice Notes"). Only the session's own takes make notes, once: a take whose notes landed, or whose review was
cancelled, is settled (`<take>.applied` / `<take>.discarded` beside the WAV). A review's take whose notes never landed
(quit while transcribing, no key at Done) is found again by `review.voice.pending` once a key is set, and its notes
are made then. Done, Cancel and the engine's `review.done` / `review.cancel` from a key, a menu or the control channel
end the review the same way; Done waits while a sketch board is open; the open sequence stays the reviewed one while a
review runs, and a round cannot be opened until it ends.

Notes grew optional fields: `source` (voice, typed, sketch, transcript, ai), `author`, `attachments`
(`{kind: sketch|image|frame, path, board: whiteboard|canvas|storyboard|motion, frames?}`) and `round` (set while a
round is under way). Sequences grew `flags` (`ReviewFlag`: `id, at, on?, kind, check, reason, state: open|fix|ok`),
what an AI check found before the user watched; the words are stored data from the step that checked.

| Command | Who | What |
|---|---|---|
| `review.start` / `review.done` / `review.cancel` / `review.state` | user / read | the session: `{active, round, startedAt, sequence, finished, notes, flags, voice}` |
| `review.flags.list` | read | flags with `seconds`, `onLabel`, `targetGone` and the object's `bounds` at the flag |
| `review.flags.add {at, on?, kind, check, reason?}` | check step / tests | one flag (`at` in ticks, or seconds as a fraction) |
| `review.flags.set {id, state}` | user | Needs a fix (`fix`) / Fine as is (`ok`) / `open` (`fixed` is set by a round) |
| `review.checks.run {sequence?, ai?}` | user (Run checks again) | the checks below; AI pass on a worker when a key is set |
| `review.checks.poll` | app | adds the AI pass's flags once its answer is back (`{applied, pending}`) |
| `review.checks.state {sequence?}` | read | `{version, lastRun, needsRun, aiPending}` |

**Checks** (`crates/engine/src/review_checks.rs`). `review.start` runs them by itself once per version (the run is
recorded in the sequence item's `appa.checks` metadata). Name: caption and graphic words close to a known name (the
show from `<project>.appa-show.json`, transcript and caption speakers, proper words of the sequence name). Image: a
still or a picture inside a graphic whose `sources.json` record (next to the file, or up to two folders above) names a
third party, with no credit on screen while it shows, or whose `usage` limits it ("internal test only"); without a
record, a still whose file name names a stock or wiki site. Number: quantities on graphics (2,000,000+, $40, 23%) with
no source line on screen and no `source` item field; a line that only credits an on-screen picture is not a source.
Optional AI pass (one request, through the same AI connection as the plan: the signed-in Claude Code / Codex, or an
API key; `Session.checks_ai`, set by the app; else an Anthropic key): claims about named companies or people, and cuts whose removed
words matter, picked from lists the module builds; it answers with ids and verbatim quotes. Flags carry a stable
`key` (reruns update instead of duplicating; open flags no longer found are removed; fix/ok flags and hand-added
flags are never touched) and the `facts` their `reason` is rendered from by fixed templates.

UI (`ui.menu.invoke`): `reviewPanel.start`, `reviewPanel.done`, `reviewPanel.cancel`, `reviewPanel.leave` (Back to
editing), `reviewPanel.voice {on?}`, `reviewPanel.sketch`, `reviewPanel.sketchLayout {aspect?, expanded?}`, `reviewPanel.select {kind: flag|note, id}`,
`reviewPanel.flag {id, state}`, `reviewPanel.hook {paragraph}` (transcript "Make this the hook"),
`reviewPanel.inspect`. Automation ids: `program.review`, `header.review.rec|cancel|done|back`, `review.panel`,
`review.sketch`, `program.flag.<id>`, `timeline.flag.<id>`, `text.transcript.paragraph.<i>.hook`.

The page talks to its host through one adapter (`window.ReviewHostAdapter`, else the app's IPC), so a browser host
(the Autopilot console) can run the same files. The sketch boards (`review_panel/boards/`) are their own module:
`ReviewBoards.open({kind, at, target, grabFrame, onAttach, sequence, aspect, expanded, onLayout})`.

Sketch boards (product decision 2026-11-28): the Whiteboard, Storyboard frames and Motion board keys take the open sequence's
shape (9:16 for a vertical short, 16:9 for a horizontal one); the board's shape menu offers Sequence (the default),
16:9, 9:16, 1:1 and 4:5 (the Canvas stays infinite). A board opens exactly over the Program panel, never over another
panel; Expand puts it over the whole editor area (under the header, above the status bar) and Shrink brings it back.
The shape and the size are remembered in the app settings (`sketchAspect`, `sketchExpanded`). A small board uses a
compact toolbar (the boards as a menu, no hints). Grab frame fits the Program frame into the board without
distortion (it fills a board of the sequence's shape). Sketch no longer adds a Review tab: the page loads for the board.

### The quiz: the plan for the next round

After Done reviewing the Review panel asks the AI once for the plan (`crates/ui-egui/src/review_quiz.rs`,
`review_panel/quiz.js`; engine `review_plan.rs`, model `assembly_project::review_plan`). One structured request per
round (`review.plan.request`: the round's notes with what they point at and its current properties, the flags with
their states, the timeline outline around them, the rules, and the commands a plan may use) goes out with the user's
AI connection (Settings > AI: the signed-in Claude Code / Codex, or an API key; without one the quiz says "Connect AI
in Settings > AI to make the plan"). `review.plan.set` reads the JSON reply into items: **Will do** (checked by
default), **Pick one** (3 options, each rendered as a real preview from a copy), **Questions** (options plus "Or say
it in your own words"), **Big change** (rough cut vs full redo with token estimates); flags marked Fine as is are
**Kept as is**. Every command is checked by the Chat risk gate and dry-run on a copy; one that fails stays visible
with why and cannot run. Commands act on ids, never on a selection: every target in the request carries `acts_on` (the
exact command shapes for its ids), and a command whose `clips` / `clip` / `captions` / `caption` falls back to the
selection is refused without them. Flags whose fix follows from their facts are the app's, not the model's
(`app_handles` in the request): an uncredited picture whose source record has a credit line (`attribution`, else
`author`) gets that line as a caption on a "Credits" caption track while it shows (`captions.add {trackName}`; Will do
when marked Needs a fix, else a question "Add the credit / Fine as is"); without one, "Add a credit / Replace the photo
/ Fine as is"; a picture limited by its record, "Replace the photo / Fine as is"; an unsourced number, a question that
takes the source in words. Answering "Fine as is" to a flag's question sets the flag to Fine as is (ok) on the reviewed
version and the new one. The plan is kept on the sequence per round (`Sequence.plans`), so reopening the quiz does
not ask again. When anything fails the check, the quiz asks ONCE more (`review.plan.retryRequest` / `review.plan.retry`)
with only the failing items and options, their exact errors (an ambiguous property path lists its candidates) and the
objects' current properties; a fix that passes replaces the failing command, what still fails stays visible with its
reason, answers given meanwhile stay, and the follow-up's tokens count in the estimate. A big change's "full redo"
without commands is not retried (it shows "cannot run"; it needs its own run). A big change answered Rough cut only (or Full redo, with
a linked workflow) runs its own structural request while the round runs (`review_bigchange.rs`) and lands as **its own
version** beside the fixes: the fixes make round N+1 as usual; the big change is applied to a copy of round N+1, saved
as "<edit> vN+2 (restructure: rough cut)" with `appa.versionParent` = N+1 and its own `appa.reviewChanges` (kind big;
material left out stays at the end, disabled). The header offers "Open round N+1" and "Open restructure"; the round
screen compares the restructure with the fix version. Labels the app can write from data are templated (a caption fix reads `Caption: "old" to "new"`,
"You said: ...", the counts and summary); the AI phrases the rest of an item.

Previews move: an option's card cycles 5 frames across the first 1.2 s of its object (its in-point, where an
entrance plays), and picking an option loops the same frames on the Program monitor (rendered one per UI frame from an
isolated copy, cached until the project changes) with "Previewing: <option>" until Close or the playhead moves; the
live sequence never changes. "None of these" selects the object (exactly that clip, so Effect Controls shows it, or its
caption) and, in Review, brings Effect Controls forward in the left column beside the Transcript, never over the
Program monitor; the plan changes nothing for it. A flag whose fix a round applied becomes `fixed` (with `fixed_in`)
on the new version: the next review shows it under KEPT AS IS ("Fixed in round N") and a plan item for it alone is
dropped. **Approve** (enabled when nothing
is left) makes the next version in the background (`PlanRun`: an isolated copy, one item per frame, ids allocated
far ahead) while the user goes back to editing; the header shows "Round N: <step>", then "Round N is ready: n
changes" with **Open round N** (the round screen on the new version: `review_round::open`; times in `appa.reviewChanges` are the new version's ticks). The merge brings in what the round added and changes
an existing object only if the user has not changed it meanwhile. The new version records its changes
(`Sequence.changes`: `{note_ids, flag_ids, at, label, version, outcome: changed|failed|byHand|answered, detail}`);
changed notes are Applied in vN; an answer in words becomes a reply on its note for the next plan. The new version's
metadata also carries `appa.reviewChanges` (for the round screen): a JSON array of `{at, end, label, note_ids,
item_id, kind: do|pick|ask|big, choice, from_version}` (ticks; plus `flag_ids`, `outcome`, `detail`), beside
`appa.versionParent`.

When the same kind of option is picked for the same topic in 3 reviews, the quiz offers "Make it a rule?" with its
reach (This video only / <kind> in this project / All in this project). Rules are visible project settings
(`Project.review_rules`, listed in the quiz under YOUR RULES) and go into every plan request. Workflows have no link
to a project yet, so rules live in the project file, not on a workflow step.

| Command | Who | What |
|---|---|---|
| `review.plan.request` | read | the round's one AI request `{round, cached, prompt}` |
| `review.plan.set {reply}` | app | the AI's reply (text or `{items}`) into the round's plan, commands checked |
| `review.plan.retryRequest` / `review.plan.retry {reply?, error?, cost?}` | app | the one follow-up for what failed the check, merged back |
| `review.plan.get` | read | the plan with `counts`, `cost` (K tokens), `kept`, `ruleOffer`, `rules`, `summary` |
| `review.plan.answer {item, on?, choice?, text?, byHand?}` | user | one answer (answers share one undo step) |
| `review.plan.preview {item, option?, width?, height?, frames?}` | read | the frame, or `frames` frames across the entrance (`images`, `times`), with the change, from a copy (PNG) |
| `review.plan.approve` | user | the next version at once (the app runs it step by step instead) |
| `review.plan.changes` | read | what the round that made the open version changed |
| `review.rules.add {topic, choice, reach, tag?, objectKind?}` / `.remove {id}` / `.decline {topic}` / `.list` | user / read | rules |

UI: `reviewQuiz.make {again?}`, `reviewQuiz.answer {item, ...}`, `reviewQuiz.preview {item, option?}`,
`reviewQuiz.byHand {item}`, `reviewQuiz.approve`, `reviewQuiz.openRound`, `reviewQuiz.rule {reach}`,
`reviewQuiz.ruleSkip`, `reviewQuiz.settings`, `reviewQuiz.inspect`. Automation ids: `review.quiz.previewing`,
`review.quiz.previewClose`, `header.review.round`, `header.review.ready`, `header.review.openRound`,
`header.review.later`.

## Data and compatibility

Notes live on the sequence (`Sequence.notes`), saved with the project; an empty list is not written, so projects
without notes save byte-for-byte as before and old files load with none. A note's `replies` and `written_on` are
optional; V1 notes load without them and show in the column like any other. The pin is saved as the V1 "text"
shape ("pin" is read too).

## Not in V1 (from the memo's "leave for later")

Client review links and other reviewers; spotting notes that disagree; an automatic "was this fixed?" check;
notes that track a moving object; onion skin for motion notes; picking a single layer inside a graphic (the pen
names the graphic clip); a note's pin moving with its object when a later change moves it (the note follows the
object by id, its pin stays at the written time); attaching an image by file pick or drop (type or paste its path);
praise detected from the words; looping playback over a selected range comment (In/Out loop still works).
