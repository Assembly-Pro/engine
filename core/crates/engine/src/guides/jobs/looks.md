# Job: captions, titles, lower thirds, end cards

**Captions in one call** (words and timing from the open cut; needs a transcript). The engine finds the faces,
places the captions clear of them inside the safe zone (page by page where a shot needs it; a size you set is kept)
and checks every page as drawn. The look is yours: take it from the request (brand colours, fonts), else choose
one that fits the footage and say what you picked. A whole clip, captioned (`run` it with `--save-as`):
```text
add /abs/clip.mp4 transcript=/abs/clip-transcript.json
cut from=@clip.mp4 as=cut
captions maxWords=4 style={"font":"Inter","weight":800,"size":64,"color":"#ffffff","highlightColor":"#ffd400","outline":4} highlight=true
```
- `style` takes `font`, `size`, `weight`, `color`, `highlightColor` (the spoken word), `background`/`backgroundColor`,
  `outline`/`outlineColor`, `shadow`, `uppercase`, `anchor`, `margin`, `y`, `active` (`{"bg":{"color":"#7c3aed",
  "radius":0.3}}`), `key` (one key word per caption: `{"color":"#ffd400","scale":1.2}`). Fonts: bundled families
  (`exec fonts.list`) draw the same everywhere.
- Options: `maxWords`, `lines=1|2`, `highlight=true|"#hex"`, `safe={"top":220,"bottom":360,"left":60,"right":120}`
  (pixels kept clear; default every app's zone on 9:16), `name=` (another track).
- The reply's `placed` is the check: `onFace` and `outsideSafe` (pages; 0 = done), `fixes` (what it moved). The
  highlight must read against the other words and the box must stay off faces: `check` measures both.
- Misheard words (names, brands, places): `captions fix={"Maya Chan":"Maya Chen","lake tahoe":"Lake Tahoe"}`: kept through every
  re-cut and re-make. The engine times the words: never retime, split or retype captions by hand.
- Change the look later: `captions style={...}` again (re-made in place, fixes kept). In a layout page the look
  is the `data-captions` region's CSS instead (`exec guide graphics`).
- Shorts made by `cut shorts=[..]` come captioned; `captions=false` there to caption them yourself.

**Titles, cards, lower thirds, hooks, end cards: no built-in looks.** Design every one fresh as an HTML page for
this video and place it with `page` (`exec guide graphics`: a safe-by-default example and the check).
