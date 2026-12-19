# 2D code effects (V1 item 2, 2026-11-15)

A **code effect** is a 2D code layer in a motion graphic (`compose3d.addCodeLayer`, see
[compose-3d.md](compose-3d.md) "code-layer-2d" and `crates/script-engine/CLIP-CONTRACT.md` "2D
code"). It is the escape hatch for what the motion graphics tools can't express: particles with
custom rules, physics, glitch, big data visuals, audio-reactive visuals, math animations. It is not
editable like layers: the user changes it by asking Chat. Only the controls the script declares are
sliders (keyframeable) in Properties.

## The engine-first rule, enforced

- **Required reason.** the motion engine `layer.newCode` (so `compose3d.addCodeLayer` and
  `podcast.graphic.command` batches alike) refuses a code layer without `why`: at least 12
  characters saying what the layers, animators and effects can't do. It is stored on the layer
  (`CodeLayer.why`, omitted when empty, so files from before load unchanged), returned in the
  inspect `code` row and shown in Properties as "Why code". Comp specs (`podcast.graphic.fromSpec`, EC
  `comp_spec::from_spec`) apply the same rule: a code layer without `why` takes the reason of the
  edited graphic's layer running the same script (so a spec written back without `why` keeps it,
  and a layer from before the rule is rebuilt as it was); a script the graphic doesn't have, or
  any code layer in a brand-new graphic (`fromSpec` without `item`), needs `why`.
  `code.setCode` on a code layer requires `why` again and replaces the stored one (a rewrite may
  be a different effect).
- **Guide.** `code.guide` (`crates/engine/src/guides/code.md`, about 4.1 KB) is the AI's guide:
  a table of which effects to try first for each kind of effect (CC Particle World, CC Ball Action,
  Displacement Map, Audio Spectrum, expressions, ...), when code is right, the steps (example ->
  `scene3d.check` -> `compose3d.addCodeLayer` with `why` -> `code.setControl` / `code.setCode`),
  the script rules and speed tips. `guide.motion` and `scene3d.guide` point to it.
  `tests/command_guides.rs` keeps it under 10 KB and fails when it names a command that doesn't
  exist (or that motion graphics batches don't allow).

## Example effects (`crates/script-engine/clips/effects/`)

`code.guide {"template": name}` returns `{name, about, why, code}`. Each is original work, draws
on Canvas 2D, declares its controls and is deterministic (a frame is a function of the frame
number and the controls).

| Name | What it draws | Why code (its sample `why`) |
|---|---|---|
| `particles` | a swarm that flies together and settles into a word | particles that land on the shape of a word |
| `physics` | balls that fall, bounce and knock into each other | balls that collide with each other |
| `glitch` | a title torn into slices with red/blue split and scanlines, in bursts | per-slice tears and color split that change every few frames |
| `data-series` | hundreds of values as a growing line with a moving value | hundreds of values from one text control |
| `audio-rings` | rings of bars that jump with `level` | a custom response to the loudness |
| `epicycles` | a Fourier series of circles drawing a heart | circle sizes and speeds computed from a shape |

## Audio input: `code.audioToControl`

A script can't hear the audio. `code.audioToControl {item, layer, compPath?, control, clips?}` keys
a number control from the loudness of the audio clips under the graphic on the active sequence (or
the given `clips`): one key per layer frame, the loudest frame = the control's max, 36 dB below it
or quieter = its min, a fixed 0.85 per-frame release so it doesn't flicker. One Undo. Refused:
non-number or non-keyframeable controls, controls not loaded yet, a graphic not on the sequence,
no audio, silence, more than 20 minutes. By default only audio the user hears counts: clips on
tracks that are on and not muted (only soloed tracks when any is). A graphic placed twice is keyed
from its first placement.

## Failure cards

A failing frame of a code layer (or a 3D clip) is an opaque red card: the title ("Code layer failed
at 0:12"), the script's error, and now a plain line for the user by kind of error: "The code has a
bug at this moment. Ask Chat to fix it." / "took too long to draw this frame" / "uses something that
isn't allowed here" (the lint's forbidden APIs, storage and blocked imports) / "could not start" (other load errors: no
`render()`, bad control defaults, a setup throw) / "The code engine stopped. It restarts on its own" / "These
settings can't be drawn". Chat reads the exact error from the layer's `code.failure`.

## Cost and quality check (measured 2026-11-15, M-series Mac, warm helper)

`cargo test -p assembly-engine --lib code_effects -- --ignored --nocapture` (median of 15 frames at
1920x1080; code effects = the helper's frame; tools route = a whole Program frame).

| Route | Tokens to write it | ms per 1080p frame |
|---|---|---|
| particles (code) | ~740 (2,951 bytes) | 10.3 |
| physics (code) | ~890 (3,545 bytes) | 8.0 |
| glitch (code) | ~910 (3,626 bytes) | 39.8 (228.5 before slice-only copies) |
| data-series (code) | ~850 (3,413 bytes) | 8.4 (65.6 with a `shadowBlur` glow) |
| audio-rings (code) | ~550 (2,187 bytes) | 8.4 |
| epicycles (code) | ~750 (2,985 bytes) | 7.2 |
| Tools: solid + CC Particle World (2 layer commands) | ~45 (174 bytes) | 9.9 (empty graphic: 6.7) |

What it means:
- Writing a code effect costs about 15-20x the tokens of the tools route for the same kind of
  picture (~750 vs ~45 tokens), plus a `scene3d.check` round trip, and every later change is a
  rewrite instead of one property command. That is why the rule is tools first and the guide lists
  the effects to try.
- Render speed is not the reason to avoid code: most examples draw a 1080p frame in 7-10 ms, about
  what a built-in particle effect adds. Slow scripts come from a few calls (`shadowBlur`, full-frame
  copies); the guide names them.
- Quality: code wins only where the tools can't express the idea (the "why" column). For effects
  the tools have, they match the show's look, stay editable layer by layer and cost less.
  Look-vs-look (stills at 1 s, 320x180: set `APPA_CODE_EFFECT_STILLS` and run the measurement test):
  `tools-cc-particle-world-1.png` (a default CC Particle World fountain of streaks) next to
  `particles-1.png` (a seeded dot cloud the script shapes). The built-in effect covers generic sparks,
  rain and bursts; only a shape it has no setting for (a word, a logo, data) needs the script.

## Tests

- The motion engine: `commands::compose3d::code::tests::new_code_adds_a_comp_sized_code_layer_with_one_undo`
  (refuses missing or token `why`), `tests::code_layer_round_trips` (why round-trips; older files
  load), `comp_spec::tests::code_layers_round_trip`.
- Assembly Pro Engine engine: `compose3d::code_effects::tests` (guide teaches tools first and every example's
  `why` passes; real helper: every example draws, animates and gives the same pixels from a fresh
  helper; audio keys a control: loud under the tone, min after it, one key per frame, bad calls,
  undo), `compose3d::code_layer::tests` (addCodeLayer refuses no `why`; inspect shows it),
  `tests/command_guides.rs` (code.guide short and names real commands).
- Assembly Pro Engine render: `scene3d::tests::failure_text_is_short_and_timed` (hint line drawn; hint by kind).
- UI: `panels::graphics::tests::code_controls_write_code_commands` (Why code row).
- Stills of every example: set `APPA_CODE_EFFECT_STILLS=<folder>` when running the real-helper test.
