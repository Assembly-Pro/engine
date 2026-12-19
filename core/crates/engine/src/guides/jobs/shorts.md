# Job: 9:16 shorts (one chosen moment, or several from a long video)

**Call 1** (inputs + text): `assembly --save-as /abs/p.assembly add /abs/ep.mp4 transcript=auto`, then
`find from=0 to=101 item=@ep.mp4`, `find who`, `find shots item=@ep.mp4` in the same call. Several shorts: `find outline item=@ep.mp4`, `find "few words"`.

**Plan, no calls**: the story as quoted ranges (hook first; the last kept words end a sentence), who is on camera
when (shot changes), each B-roll piece on its words, the graphics and their times, the caption fixes.

**Call 2 writes every file** (one heredoc call): `/abs/pages/layout.html` (the frame: `<video data-slot>` boxes,
the `data-captions` band, lower thirds, dip and end-card push in `renderAt(t)`; format and example in the skill
page / docs/page-layout.md), `/abs/pages/thumb.html`, and the build:
```text
cut from=@ep.mp4 keep=[{"from":"Nobody tells you","to":"before you start."},{"from":"So I tried it.","to":"never went back."}] size=1080x1920 fps=29.97 name=Short as=cut
cutout item=@ep.mp4 at=31.8 subject=person out=/abs/pages/host.png
page /abs/pages/layout.html at=0 for=41.3 slots={"camera":{"cut":"cut","focus":[[5.7,9.7,0.42,0.4]]},"broll":[{"media":"/abs/broll/a.mp4","at":"quote:the first week","for":4},{"media":"/abs/broll/photo.jpg","at":"quote:my studio","for":4}]}
captions fix={"Maya Chan":"Maya Chen"}
page /abs/pages/thumb.html at=0 for=0.0334
sound dialogue=A1
check fix=true
notes "Short: hook 0-3.9, layout page, B-roll on quotes, thumbnail frame 0, end card push at 38.7"
```
**Call 3**: `run --check build.txt`, `assembly --project /abs/p.assembly --save run build.txt`, then `look
storyboard at=1,12,30,40` in the same call; open the one contact sheet. Act on ROUGH joins (`cut join=N in="words"`) and what the sheet shows by editing the files; rerun
once. Done: `check`, `notes`.
- Camera: `data-focus="face"` crops on the biggest face; `"focus":[[from,to,x,y]]` (page seconds, picture
  fractions) picks the talker where it picks someone else. Zoom out = a bigger box moved by `renderAt`.
- B-roll: slot pieces at `"quote:words"` follow the cut; `"to":"quote:words:end"` ends on words; `from` = in-point.
  A photo holds about 4 s; framed pages (a web page, a product page) are just media in the slot.
- Captions: the band's CSS is the look (`.active` = spoken word); the engine times every word. Misheard names and
  brands: `captions fix={"heard":"right"}` (survives re-cuts). Never `captions.setText`/import an SRT.
- End card: a `#card` element below the frame and `translateY` on the stage and the card in `renderAt`; `for=` on
  the layout page = cut length + the hold. Lower thirds and a dip: opacity in `renderAt`, or their own page `at=
  "quote:words"`.
- Thumbnail (frame 0, one frame): the cut-out PNG placed with its `box` in CSS + the title text, nothing edited
  with image tools.
- Many shorts in one call: `cut from=@ep.mp4 shorts=[{"from":"first words","to":"last words"},{"from":921.8,
  "to":968.2}] as=sh` (filled, framed on the talker, captioned; `captions=false`, `aspect="4:5"`, `title=`; all on
  one timeline: `layout={"reviewTimeline":{"starts":[0,60,120],"length":180}}`); then the pages per short with
  `on=@Short 2`.
- One short to N s: `cut shorter=N on=@Short` (a menu of clean cuts). A note later: `exec guide revise`.
