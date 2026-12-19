# Job: change a saved project from notes

Next day: read `/abs/edit.assembly.md` first (notes, working calls, outputs, timeline). Then act.
A note = ONE call, `assembly --project /abs/edit.assembly apply note1.txt`, with only the change:
```text
cut remove="quote:and that is basically the whole story"
```
It saves only if every line works (else nothing, with the fix), re-renders changed stills and prints length, words
removed / added and only NEW problems: that reply is the proof. A big change (a new direction): `version save
name="..."` first, then change the new version; small fixes are not versions.
A re-cut under a layout page: the same `page` lines after the `cut` line in that note (or rerun the
whole build: it updates the same edit in place).

| note | call |
|---|---|
| N s shorter / fit N s | `cut shorter=10` or `target=30`: a menu of clean cuts (seconds, words); pick by id |
| cut the part where... | `cut remove=[{"from":"quote:first words","to":"quote:last words"}]` |
| that join sounds rough | `why 7`, then `cut join=7 in="and it wasn't"` or `pause=0.5` |
| open on X / move it | `exec sequence.move from="quote:.." to="quote:.." at=start` |
| captions bigger / up / colour | `captions style={"size":72,"y":0.7,"highlightColor":"#hex"}` (re-made in place) |
| music too loud | `sound dialogue=A1 music=A2 duck=<dB>` (deeper) |
| a title, card or layout | edit its page, `page` again (replaces it in place) |
| hold a title / room before | `cut gap=1 at=0` |
| a misheard caption word | `captions fix={"Teh":"The"}` |
| one clip's edge | `cut clip=@cam edge=out by=-0.4` |

"The part where they say X": `find "X"` (cut seconds `s`/`e`, source `src`; cut out = `footage`). What is at 1:20:
`find at=80`. The whole edit as text: `look storyboard`.
