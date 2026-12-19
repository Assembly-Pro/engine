# Job: a voice-over or script with timings -> picture and graphics on its beats

```text
file.newSequence name=Explainer width=1920 height=1080 fps=30
add /abs/voiceover.wav /abs/broll1.mp4 /abs/broll2.mp4
timeline.place item=@voiceover.wav seconds=0 video=false
markers.fromTimings path=/abs/timings.json
timeline.place item=@broll1.mp4 at=marker:c1 until=marker:c2 audio=false fit=fill
timeline.place item=@broll2.mp4 at=marker:c2 until=marker:c3 audio=false fit=fill
notes "Explainer: VO on A1, b-roll per chapter"
```
- Lengths of the voice-over and B-roll: `assembly probe /abs/folder`.
- `markers.fromTimings` reads sentences/segments with times (or SRT/VTT) and makes chapter markers `c1, c2...`
  and sentence markers `s1, s2...`; place anything on them: `at=marker:s4` (`offset=0.5`), `until=marker:s6`.
- **Finish**: a title card per chapter, a lower third when a named person appears, captions for social, an end
  card: pages placed with `page` at the chapter's time (`exec guide graphics`).
- Cut B-roll on a music bed's beat: `exec media.beats path=/abs/music.wav every=4 minShot=1.5` (bar starts, `cuts`).
- Sound: `sound dialogue=A1 music=A2 duck=<dB>` (the depth is your call). N s shorter: `cut shorter=N`.
- Captions from the narration's own transcript: `add /abs/voiceover.wav transcript=/abs/vo.json`, then `captions`.
