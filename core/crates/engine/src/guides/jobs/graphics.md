# Job: an edit with designed graphics (trailer, promo, recap, explainer over footage)

Footage cut to a story, its sound levelled once, captions, and titles/cards designed as pages over the picture.
One shell script rebuilds it all; every later fix is one edit plus that script.
```text
file.newSequence name=Trailer width=1920 height=1080 fps=30 as=seq
add /abs/pad.mp4 /abs/control-room.mp4 /abs/score.wav
timeline.place item=@pad.mp4 track=V1 seconds=0 sourceInSeconds=12.5 durationSeconds=4 audio=false fit=fill
timeline.place item=@control-room.mp4 audioTrack=A1 seconds=4 sourceInSeconds=45.9 durationSeconds=8.9 video=false
timeline.place item=@score.wav audioTrack=A2 seconds=0 video=false
sound dialogue=A1 music=A2 duck=<dB>
notes "what you built, where the key moments are"
```
- **Sound, once**: `sound` types each track, levels every clip and ducks the music under speech in ONE line (the
  duck depth is your call, usually 11-16 dB; left out = only as far as speech needs); its reply is the measured report (LUFS, true peak per track and mix).
  Change the line and rebuild; never measure clips one by one.
- **Footage in a layout** (split screen, picture in picture, B-roll panel): ONE page with `<video data-slot="camera">`
  boxes (CSS places them; `data-focus="face"` crops on the face) and a `data-captions="camera"` region styled by your
  CSS (`.active` = the spoken word): `page /abs/layout.html slots={"camera":"cut","broll":[{"media":"@b.mp4","at":"quote:the new studio","for":3}]}`.
  `{"cut":"cut","focus":[[from,to,x,y]]}` picks the talker; framing by part: key it to `assembly.slots.camera` ({src, media, speaker} under the slot now), never timeline seconds: it follows every re-cut by itself; lower thirds, dips, an end-card push = `renderAt(t)`.
  Slots become ordinary editable clips with Motion/Crop keys; no hand placement or keys by editor action.
- **Green/blue screen** (`source:` says so): `effects.apply master=@clip.mp4 effect=chroma_key` keys it clean and transparent in one line; your backdrop goes under it.
- **Montage on the beat**: `exec media.beats path=/abs/score.wav every=4 minShot=1.5` (tempo, bar starts, `cuts`).
- **Captions**: `captions style={...}` in your look; misheard words: `captions fix={"heard":"right"}`.

**Titles and cards: design each fresh as a page for this video** (type, colour, size, motion from its footage and
tone; a trailer: huge cinematic type). One HTML page per graphic at the frame size. Start every design SAFE, so the
first check passes: text at least 10% in from every edge (192 px left/right and 108 px top/bottom at 1920x1080),
and a shaded backdrop under the text (a dark gradient or box) so it reads over bright sky. `html` and `body`
declare `background:transparent` (else the page's white covers the footage). Keep text off the speaker: the face
under the page comes in as CSS `var(--face-left|top|right|bottom)` px (`--front-*`: a mic in front; `window.assembly`),
and `add` says where each file's face and clear bands are (`source:`). Time comes from `renderAt(t)`:
```html
<html style="background:transparent"><body style="margin:0;width:1920px;height:1080px;background:transparent">
<div id="shade" style="position:absolute;inset:0;background:radial-gradient(ellipse 1100px 420px at 50% 50%,#000b,#0000)"></div>
<h1 id="card" style="position:absolute;left:192px;right:192px;top:445px;margin:0;text-align:center;letter-spacing:.12em;
  font:400 190px/190px 'Bebas Neue';color:#f3eee4;text-shadow:0 8px 48px #000c">NIGHTFALL</h1>
<script>
function renderAt(t) {  // backdrop and title fade in while the title rises and settles; fade out at the end
  const k = Math.min(t / 0.9, 1), e = 1 - (1 - k) ** 3, o = Math.max(0, Math.min(k, (3 - t) / 0.4, 1));
  shade['style'].opacity = o;
  Object.assign(card['style'], { opacity: o, transform: `translateY(${24 * (1 - e)}px) scale(${1.08 - 0.08 * e})` });
}
</script></body></html>
```
The rebuild script (the build, then each page placed over the picture at its time):
```sh
A=assembly; P=/abs/trailer.assembly
$A --save-as $P run build.txt | tail -1
$A --project $P --save page /abs/titles/open/index.html at=0 for=3 | tail -1
$A --project $P --save page /abs/titles/end/index.html at=54 for=6 | tail -1
```
Placing the same page again replaces it in place. Fonts: bundled families (`exec fonts.list`: Bebas Neue, Anton,
Oswald, Playfair Display, Inter...) and installed ones by name ("SF Pro", "SF Pro Rounded") draw in the engine.
**Review once at the end**: `look storyboard at=1.5,30,56` (every shot as text + the stills you choose), fix the
pages, rerun the script, then ONE `check`: per graphic ONE combined fix ("move the text 40 px in and add a 60% dark
backdrop"); text still fading or sliding in is not a finding. Made in another tool (Blender, Remotion...)? Render a
video (ProRes 4444 keeps alpha) or image, `add` and `timeline.place` it; code formats: docs/replay-formats.md.
