
## How every job runs: plan, then batch
Every separate call re-reads the whole conversation: fewer calls is the main cost lever. Verbs speak seconds,
quoted words and names (`@take.mov`, track `A2`); `on=@Short 2` works on that sequence; a wrong param answers
with the corrected call. `--full` gives a whole reply.
1. **Plan in words** before building: one sentence on what this video must do, the quoted words it starts and
   ends on, the cut as quotes, layouts and graphics as pages. Ask, don't read files: `find outline` first, then
   `find from=120 to=180`, `find "few words"`, `find at=80`, `find who`, `find pauses`.
2. **Write every file in ONE call, build in ONE `run`** (`assembly run --check build.txt`, then `assembly
   --save-as /abs/edit.assembly run build.txt`). Read the reply once: the `reads` lines (said, shown, text, heard,
   missing, unsure) when shown, and the join report: act on each ROUGH line (`cut join=N in="words"` or
   `pause=s`, or say why not). Look only where `unsure` points. Never measure audio with ffmpeg.
3. **Visuals only as pages**: never hand-place clips, keys or captions with editor actions.
4. **Fix in the files, rerun the same build**: it updates the same edit in place. Then ONE final `check`
   (`check fix=true` repairs physics only: peak, clicks, off-screen text). `look storyboard at=2,31,58` = every
   shot as text + one contact sheet, when you need to see it.
5. A note later = ONE `apply note.txt` with only the change (`exec guide revise`). "N s shorter" = `cut shorter=N`.
6. **Taste is yours**: fonts, colours, caption look, duck depth: from the request or you; say what you picked.
A line is `verb key=value ... as=name`; values are JSON when they parse. Paths absolute. End every script with `notes "what you built, what is left"`.
No video export unless asked.
