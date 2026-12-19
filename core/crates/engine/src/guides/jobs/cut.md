# Job: cut speech (a talk, tutorial, podcast, vlog) -> a tight cut or a story cut

```text
add /abs/talk.mp4 transcript=/abs/talk.json
cut from=@talk.mp4 pauses=true fillers=true name=Tight as=cut
notes "Tight: pauses shortened by class, clean fillers removed"
```
- Plan from the text: `find outline`, `find "price" "what it costs"` (phrasings), `find from=120 to=180`, `find who`,
  `find pauses`. No transcript: `transcript=auto` on `add` (local).
- Story cut: `keep=[...]` in order: `"a quoted line"`, `{"from":"first words","to":"last words"}` or `[312.0,
  498.5]` (source seconds). Several sources: `{"item":"@b.mp4","from":"..","to":".."}` and `size=1920x1080 fps=30`.
- Every join is snapped to a quiet point and crossfaded. Tighter or looser = run `cut` again with `pauses=0.6`.
  Stutters and fillers left are fused to a word: cutting them chops it.
- Faster through a slow stretch (a demo, a silent step): `sequence.speed from=.. to=.. factor=4` after the cut.
- Captions: `captions style={...}` in your look (`exec guide looks`). Titles, lower thirds at a person's first
  words, chapter cards, an end card: pages (`exec guide graphics`), whatever the request implies. An opening
  title goes OVER the first seconds (`page /abs/title.html at=0 for=3`); room before it: `cut gap=1 at=0`.
- Sound: `sound dialogue=A1` (+ `music=A2 duck=<dB>`) in the build; `loudness=-16` sets the online level.
- Bad stretches (soft, shaky, dark), noise floor, hum: `exec media.quality item=@talk.mp4`.
- Deliverables: `look at=.. size=1080 dir=/abs/out/stills` (stills), cut list: `exec file.exportStills ...
  cutlist=/abs/out`.
