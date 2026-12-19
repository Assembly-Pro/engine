# Job: one camera per person (podcast, panel, interview) -> a finished episode

ONE call syncs the cameras, cuts to whoever talks and removes pauses and fillers:
```text
add /abs/mix.wav transcript=/abs/mix.json
add /abs/camA.mp4 /abs/camB.mp4
cut from=@mix.wav cameras=["@camA.mp4","@camB.mp4"] as=ep
notes "Episode: switched cut"
```
- The transcript must be speaker-labelled (Deepgram utterances, Whisper with speakers); `find who` lists who talks
  when and how much.
- Every join sits in measured quiet, crossfaded; the reply's join report says which are ROUGH (`why N`).
  Tighter or looser = `cut` again with `pauses=0.6`.
- **Finish**: every name, role, chapter and closing line the request gives, as pages placed with `page`: a lower
  third at each speaker's first words (`at="quote:first words"`), chapter cards at their quotes, the end card
  after the last word (`exec guide graphics`).
- Both cameras for a stretch: `exec multicam.setLayout from=0 to=60 layout=sideBySide` (`pip`; `single camera=2`),
  or a layout page with slots.
- A note later: `exec guide revise`.
