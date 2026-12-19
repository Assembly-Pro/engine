---
name: assembly-engine
description: Edit video with the Assembly Pro Engine, the agent-native video engine. Use for any request to cut, edit, caption, reframe, shorten, revise or check video footage (talks, tutorials, podcasts, interviews, phone clips, montages, promos), or to add titles, lower thirds, charts, end cards, motion graphics or 3D to a video, or to make a video with no footage (a launch film, an explainer, an animated title). Graphics can come from any tool (Remotion, HyperFrames, three.js, Blender, matplotlib...) as a video, image, 3D model or page. It makes editable `.assembly` project files.
when_to_use: The user has footage or a project file and asks to make, cut, caption, shorten, revise or check a video, a title card, a lower third or a motion graphic, or to put a graphic or 3D render made with another tool into a video. For a short (9:16 social clip) also load the assembly-shorts skill.
---

# Assembly Pro Engine

The `assembly` command: a headless video editor. Absolute paths; times in seconds or quoted words. **Every tool call re-reads this
whole conversation: fewer calls is the main cost lever.** This page is enough: no `describe`, `commands` or `--help`. Fails? `assembly doctor`.

## The loop (6-10 calls)
1. **Read, one call**: `assembly --save-as /abs/p.assembly add /abs/footage/ transcript=auto` and, in the same call,
   `find outline` (sections, times, speakers). Then zoom only where you need words: `find from=120 to=180`,
   `find "few words"`. Never print or read whole transcripts.
2. **Plan in words, no calls**: one sentence on what this video must do; the quoted words it starts and ends on;
   the cut as quoted ranges; what is on screen when; each graphic (a page, or a render from your tool).
3. **Write every file in one call** (pages + `build.txt`). End `build.txt` with `sound ... loudness=-16` (online
   level; nothing ships too quiet) unless the user asked for another level.
4. **Build and verify in ONE call**: `assembly --project /abs/p.assembly --save run build.txt && assembly --project
   /abs/p.assembly look storyboard at=<hook>,<middle>,<last 3 s>` (every shot as text: time, words, on screen,
   captions, levels + one contact sheet). From that one reply, check:
   - **said**: the first and last kept words match your plan; the last shot ends on a finished sentence.
   - **shown / text**: every planned title, lower third (one at each named person's first words), caption and
     page appears in its shot; no shot is empty, no caption gap while someone speaks.
   - **heard**: loudness near -16 LUFS, peak under -1 dBTP, music under speech.
   - **joins**: each ROUGH line in the join report: `why N`, then `cut join=N in="words"` or `pause=0.4` (a re-cut finds it by its words).
   Look at a still only where one of these is unclear (`look at=31`), and at each rough join's time.
5. **Fix in the files and rerun the same build**: it updates the same edit in place (`new=true` on `cut` for another). Then ONE
   `check loudness=online`. Unsure about the ending? `find from=<length-15> to=<length>` before the check. Done: `export /abs/out/<name>.mp4`.
6. A note later = ONE `assembly --project /abs/p.assembly apply note.txt` with only the change. End with `notes "..."`.
   Next day (new session): read only `/abs/p.assembly.md` first: what is on screen, the file and call that made each part.

## No footage (a launch film, explainer, animated title): 2-4 calls
Pick the route first. **Pages** (text, shapes, SVG, charts, UI, canvas) become editable layers. Canvas drawing is
fast (~18k `fillRect` ~0.1 s/frame; pixel art: draw small, scale up with `image-rendering: pixelated`), but page JS
runs in an interpreter: a full-frame per-pixel loop is ~1-2 s/frame and a changing canvas = one PNG per frame. So
**heavy drawing** (per-pixel light, full-frame grain or blur, particles, hundreds of sprites) = **rendered frames**: numpy/PIL in Python (~0.1 s
per 1080p frame) piped to a video, `python3 draw.py s1 | ffmpeg -y -f rawvideo -pix_fmt rgb24 -s 1920x1080 -r 30 -i -
-c:v libx264 -crf 16 -pix_fmt yuv420p /abs/art/s1.mp4`, then in `build.txt` `add /abs/art/s1.mp4` +
`timeline.place item=@s1.mp4 track=V1 seconds=0`. Python only for that, never probed (`python3 -c`): on a Mac only if
`assembly doctor` shows a python version (`not found` = no developer tools; `python3` would pop an install dialog). Flat pixels, not layers; keep words that should stay editable as
transparent pages on V2. Check the look on a few PNGs your script writes (no engine call) before rendering every frame.
1. **Write every file in one call**: one HTML page per scene at the frame size (opaque background; motion in
   `function renderAt(t)`, t = seconds into that page) or your frame renderer, a score if wanted (a WAV you make), and
   `build.txt`: `file.newSequence name="Film" width=1920 height=1080 fps=30`, then `page /abs/pages/s1.html at=0 for=4`
   per scene (or the rendered clips), then `add /abs/score.wav`, `timeline.place item=@score.wav audioTrack=A1 seconds=0
   video=false`, `sound music=A1 loudness=-16` (a voice-over: `sound dialogue=A1 loudness=-16`).
2. **Build, export and stills in ONE call**: `assembly --save-as /abs/p.assembly run build.txt && assembly --project
   /abs/p.assembly export /abs/out/film.mp4 && assembly --project /abs/p.assembly exec file.exportStills 'times=[2,6.5]'
   size=1920 sheet=false dir=/abs/out/stills 'pattern=scene{i}.png'`. Look at the stills; a change = edit the pages,
   rerun the same call (it rebuilds, and replaces its own film and stills); never delete `captures/` or previews first (unchanged pages are reused).

## Tasks (`build.txt` lines: `verb key=value ... as=name`, JSON values)
- **Cut speech**: `cut from=@talk.mp4 keep=[{"from":"Here's the trick","to":"saves an hour."},"A quoted line",
  [312.0,320.5]] pauses=true fillers=true name=Edit as=cut`. More sources: `{"item":"@b.mp4","from":..,"to":..}` +
  `size=1920x1080`. Camera per person: `cut from=@mix.wav cameras=["@a.mp4","@b.mp4"]`. Takes: `cut
  takes=["/abs/takes/"] target=60`. A ROUGH join: `cut join=N in="words"` or `pause=0.4` (`why N`).
- **Arrange footage** (B-roll, montage, split screen): ONE layout page with `<video data-slot="name">` boxes, then
  `page /abs/layout.html at=0 for=60 slots={"camera":"cut","broll":[{"media":"@hike.mp4","at":"quote:the summit",
  "for":3}]}`. On the beat: `exec media.beats path=/abs/music.wav every=4 minShot=1.5`.
- **Add visuals** (titles, lower thirds, charts, end cards, 3D): any tool that fits (Remotion, HyperFrames, three.js,
  matplotlib, yours). Cheapest: an HTML page at the frame size, transparent `html`/`body`, text 10% in from the edges over
  a shaded backdrop, motion in `function renderAt(t)`: `page /abs/pages/lt-maya.html at="quote:I'm Maya" for=4` (again =
  replaced; `to="quote:words:end"`: quotes follow re-cuts). A render (video incl. transparent ProRes, image; alpha kept): `add` it, `timeline.place item=@x.mov track=V2 at=12`.
- **Sound**: `sound dialogue=A1 music=A2 duck=<dB> fade=1 loudness=-16` (levels every clip, ducks, sets loudness).
- **Captions**: `captions style={"font":"Inter","size":64,"weight":800,"color":"#fff","highlightColor":"#ffd400"}
  maxWords=4`; `captions fix={"Maya Chan":"Maya Chen"}`. In a layout page: a `data-captions="camera"` region's CSS.
  A caption line should not end on a dangling short word ("in the", "to"): lower `maxWords` if the storyboard shows it.
- **Check**: `check fix=true` (physics only); `look storyboard at=2,30,58` = shots as text + one contact sheet.
- **Revise**: `cut shorter=10`/`target=30` (a menu), `cut remove="quote:words"`; a new direction: `version save` first.

Also: `cutout item=@src at=s subject=person out=/abs/x.png`, `find at=80|who=true|shots=true`, `on=@Name`, `look sources` (one timestamped sheet of all footage; `item=@clip from= to=` for one). An
unusual job: one page, `assembly exec guide <cut|interview|clips|narration|graphics|looks|revise>`. Plug-ins: `plugins.md`.

## Rules
- Taste is yours (fonts, colours, caption look, duck depth): from the request, else your choice; say what you picked.
- Real 3D (Blender, Cinema 4D): render it and import. Web 3D: a page; a model file: `exec scene3d.import path=/abs/m.glb place=true`.
- When the edit is done, export it (skip only if the user says not to); no PIL/ffmpeg on the engine's outputs, no hand-placed keys or captions. No transcript? `transcript=auto`; never install speech-to-text.
