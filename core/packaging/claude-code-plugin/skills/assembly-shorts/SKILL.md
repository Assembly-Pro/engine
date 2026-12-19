---
name: assembly-shorts
description: Make vertical shorts (9:16 social clips for TikTok, Reels, YouTube Shorts) with the Assembly Pro Engine - picking the moment, the hook and the ending, the vertical layout with B-roll and a captions band, the thumbnail frame and the end card. Use together with the assembly-engine skill whenever the request is a short, a reel or clips cut from a longer video.
when_to_use: The user asks for a short, a reel, a TikTok, a vertical clip or several clips cut from a long video.
---

# Shorts with the Assembly Pro Engine

The loop is the assembly-engine skill's (read, plan, one build + storyboard, one check); this adds what a short needs.

## Pick the moment (plan, no calls)
- **One moment per short**: one story, idea or answer that stands on its own; a viewer who saw nothing else must
  follow it. Several angles on one topic = several shorts.
- **Hook in the first 3 s**: start on the line that makes someone stay (a claim, a question, a surprise), never on
  a greeting or mid-thought. The opening words must not depend on what came before.
- **End on a finished sentence** that lands the point; not on "and so...", a question to the co-host or a trailing
  setup. 20-60 s unless asked. Quote the first and last kept words in your plan; check them in the storyboard text after the build.

## Build (one `build.txt`)
```text
cut from=@ep.mp4 keep=[{"from":"Nobody tells you","to":"before you start."},{"from":"So I tried it.","to":"never went back."}] size=1080x1920 fps=29.97 name=Short as=cut
cutout item=@ep.mp4 at=31.8 subject=person out=/abs/pages/host.png
page /abs/pages/layout.html at=0 for=41.3 slots={"camera":{"cut":"cut","focus":[[5.7,9.7,0.42,0.4]]},"broll":[{"media":"/abs/broll/a.mp4","at":"quote:the first week","for":4},{"media":"/abs/broll/photo.jpg","at":"quote:my studio","for":4}]}
page /abs/pages/thumb.html at=0 for=0.0334
sound dialogue=A1
check fix=true
notes "Short: hook 0-3.9, B-roll on quotes, thumbnail frame 0, end card at 38.7"
```
Several from one video: `cut from=@ep.mp4 shorts=[{"from":"first words","to":"last words"},{"from":921.8,"to":968.2}]
as=sh` (each filled, framed on the talker, captioned), then pages per short with `on=@Short 2`.
One more for a set: only the new pick + `replace=false review={"at":[180],"length":240}` (others and review kept).

## The vertical layout page (one per short)
```html
<html><body style="margin:0;width:1080px;height:1920px;background:#000">
<div id="stage" style="position:absolute;inset:0">
 <video data-slot="broll" style="position:absolute;left:0;top:0;width:1080px;height:690px;object-fit:cover"></video>
 <div data-captions="camera" data-words="3" data-lines="1" style="position:absolute;top:690px;width:1080px;height:96px;
  background:#1d1d1f;font:700 46px 'Inter';color:#fff;-webkit-text-stroke:6px #000;text-align:center"></div>
 <video data-slot="camera" data-focus="face" style="position:absolute;top:786px;width:1080px;height:1134px;object-fit:cover"></video>
 <div id="lt" style="position:absolute;left:60px;top:830px;font:700 44px 'Inter';color:#fff">Maya Chen</div>
</div><div id="card" style="position:absolute;left:0;top:1920px;width:1080px;height:1920px">...</div>
<script>const PUSH=38.7, k=t=>Math.max(0,Math.min(1,t)), e=x=>x<.5?2*x*x:1-(2-2*x)**2/2;
function renderAt(t){ lt.style.opacity=k(Math.min((t-1)/.25,(4-t)/.25));      // lower third 1-4 s
  const y=-1920*e(k((t-PUSH)/.55)); stage.style.transform=card.style.transform=`translateY(${y}px)` }</script></body></html>
```
- Camera: `data-focus="face"` crops on the biggest face; `"focus":[[from,to,x,y]]` (page seconds, picture fractions)
  picks the talker when it picks someone else. B-roll pieces at `"quote:words"` follow the cut; `"to":"quote:words:end"`
  ends on words; `from` = in-point; a photo holds about 4 s. Without B-roll: one camera box filling the frame.
- Keep text out of the bottom ~360 px and top ~220 px (app buttons). `.active` in the captions CSS = the
  spoken word. End card: `#card` below the frame pushed up in `renderAt`; layout `for=` = cut length + the hold.

## Thumbnail (frame 0, one frame)
`cutout ... subject=person` (`foreground` + `keep=[n]` adds what they hold) returns `box` [x,y,w,h] (shares). Place
the PNG with CSS, no image editing: height H/h for a subject H px tall, `left` = X - x*width, `top` = 1920 - (y+h)*
height (feet on the bottom edge). Page: a still or colour backdrop + the cut-out `<img>` + 2-5 words of title text,
`page /abs/pages/thumb.html at=0 for=0.0334`.

Shorter: `cut shorter=N on=@Short` (a menu of clean cuts; at the floor, tell the user).
