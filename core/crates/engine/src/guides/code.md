# 2D code effects: read before writing code

A code effect is a 2D code layer in a motion graphic: a script draws the layer every frame (Canvas 2D or SVG).
It is the escape hatch for what the motion graphics tools can't express. It is not editable like other layers:
the user changes it by asking you, and only the controls the script declares are sliders in Properties.

## The rule: tools first, code last
Code costs more tokens, renders slower, and the user can't edit it layer by layer. Before writing code, check
the tools. Write code only when they can't do the job, and say why in `why` (required; it is shown to the user).

| You want | Try first (`podcast.graphic.command`) | Code only when |
|---|---|---|
| Particles, sparks, rain, snow | `effect.apply` "CC Particle World", "CC Particle Systems II", "Particle Playground", "CC Rainfall", "CC Snowfall", "CC Star Burst" | particles follow custom rules: form a word or logo, flock, follow data |
| Bounces, breaking apart | "CC Ball Action", "Shatter", "CC Mr. Mercury"; keyframes + easing; `wiggle()` expressions | objects collide with each other, springs, chains, piles |
| Glitch, distortion | "Displacement Map", "Turbulent Displace", "Wave Warp", "Mosaic", "Venetian Blinds", "CC Color Offset", "Echo" | torn slices with per-slice color split that changes every few frames |
| Charts, data | text + shape layers, `prop.animate` with `stagger`, shape repeaters | hundreds of values or more, maps, networks, computed layouts |
| Audio-reactive | "Audio Spectrum", "Audio Waveform" effects | a custom response to the level (rings, particles, shapes that react) |
| Math animations | shape paths + expressions (`prop.setExpression`) | curves from thousands of points, Fourier series, fractals, fields |

Text, lower thirds, titles, logos, cards, kinetic type, simple charts, fades and slides are never code.

## Steps
1. Start from an example: `code.guide {"template": "<name>"}` returns its `code` and a sample `why`.
   Change it to the brief; keep its controls for the values the user may want to change (color, text, speed).
2. Test it: `scene3d.check {"code": "..."}` renders a few frames and returns the first error. Fix until `ok`.
3. Add it: `compose3d.addCodeLayer {"item": graphic, "code": "...", "why": "...", "name": "..."}` (one Undo).
   `why` says what the tools can't do here, in a few plain words ("particles that land on the word HELLO").
4. Change it later: a value its controls declare: `code.setControl {item, layer, name, value}` or
   `code.keyframe {item, layer, control, frame, value}`; anything else: rewrite the script, check it, then
   `code.setCode {item, layer, code, why}` (`why` again: what this version does that the tools can't).
5. Audio-reactive: declare a number control (e.g. `level`, 0..1) and key it from the sound under the graphic:
   `code.audioToControl {item, layer, control: "level"}` (one key per frame, loudest moment = the control's max).

## Writing the script (full contract: CLIP-CONTRACT.md "2D code")
- `export const controls = {...}`, optional `setup(ctx)`, required `render(frame, ctx)`; draw with
  `ctx.canvas.getContext('2d')` or return SVG markup.
- A frame is a function of the frame number and the controls: compute from `frame` or ctx.time; no `x += v`.
  Simulations: simulate the whole clip once per set of control values (fixed steps) and look frames up.
- `Math.random()` is seeded per frame; for things that must stay put (a particle's start), use your own seeded
  generator, as the examples do.
- Each frame starts blank and transparent; the layer is the comp's size (ctx.width, ctx.height).
- No network, no storage. The layer has no assets folder.
- Speed: the examples draw a 1080p frame in 7-40 ms. `shadowBlur` and whole-frame `drawImage` copies are the slow
  calls (a glow via `shadowBlur` cost 57 ms a frame; a radial gradient disc costs nothing); copy only the rows you need.

## When it fails
The layer shows a red card: "Code layer failed at 0:12", the error, and a plain line for the user ("Ask Chat
to fix it"). `podcast.graphic.inspect {item, layer}` shows the layer's failure under `code`; fix the script, check it,
`code.setCode`.
