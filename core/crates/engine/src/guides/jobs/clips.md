# Job: arrange footage: many clips or takes (steps, retakes, a day of travel) -> one story

ONE call builds the rough cut from a folder of takes or clips (phone takes, a recipe):
```text
cut takes=["/abs/footage/"] transcripts=/abs/tx/ aspect=16:9 target=50 as=cut
notes "Rough cut from the takes"
```
File sizes, lengths, audio: `assembly probe /abs/footage/`. It imports every clip, keeps the best take of each line
(repeats and cut-off lines dropped), opening first, closing last, cuts pauses and fillers and fills the frame.
Its reply is one line per segment (`#3 0:09.1-0:14.0 item 12 take3.mov@1.4-6.2 "first ... last" take 3/5`),
`dropped` (with why) and `broll` (clips with no speech, photos: not placed).
- What each clip holds, as text first: `find shots item=@take3.mov`, `find outline`.
- Your own picks instead (`from`/`to` take quoted words; `start`/`end` take seconds): `cut keep=[{"item":"@take1.mov","from":"first words","to":"last words"},{"item":
  "@take3.mov","start":2.1,"end":9.8}] size=1080x1920` (after `add /abs/footage/ transcript=/abs/tx/`).
- B-roll from its `broll` list: slot pieces in a layout page (`{"media":"@broll2.mov","at":"quote:words","for":3}`,
  `exec guide graphics`), never placed clip by clip.
- Steady, sharp takes, no cut mid-action: `exec media.motion item=@take3.mov`, `exec media.quality item=@take3.mov`.
- **Finish**: captions in your look (`exec guide looks`); a hook, a label per step or price, an end card: pages.
- Speed up a long silent step: `exec sequence.speed from=.. to=.. factor=4`. A music bed: `timeline.place
  item=@music.wav audioTrack=A2 seconds=0 video=false`, then `sound dialogue=A1 music=A2 duck=<dB>`. A note later: `exec guide revise`.
