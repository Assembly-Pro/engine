# Layout pages: footage layouts as code (`page.place`)

A split screen, a B-roll panel over the camera, picture-in-picture, a caption band, an end-card push: write it as
ONE HTML page at the frame size, the way you would for a browser, with named **footage slots**. The engine turns it
into an ordinary, editable sequence: the footage becomes normal clips with Motion / Crop keys, the page's drawing
becomes native graphic layers, and the caption region becomes a real caption track. Nothing of the footage is ever
drawn into an image.

```html
<!doctype html><html><head><style>
html, body { margin: 0; background: #000 }
#top  { position: absolute; left: 0; top: 0;     width: 1080px; height: 690px;  object-fit: cover }
#band { position: absolute; left: 0; top: 690px; width: 1080px; height: 96px; background: #3FCF8E;
        font: 700 46px "SF Pro Rounded"; color: #fff; -webkit-text-stroke: 8px #000; text-align: center }
#band .active { color: #FFE14D }
#cam  { position: absolute; left: 0; top: 786px; width: 1080px; height: 1134px; object-fit: cover }
</style></head><body><div id="frame">
  <video id="top" data-slot="broll"></video>
  <div id="band" data-captions="camera" data-words="3" data-lines="1"></div>
  <video id="cam" data-slot="camera" data-focus="face"></video>
  <div class="lower-third">Drew DeMora</div>
</div>
<script>function renderAt(t) { /* move anything, slots included: an end-card push, a slot that grows */ }</script>
</body></html>
```

```
page.place {page: "layout.html", slots: {
  "camera": "cut",
  "broll": [{"media": "@sample-channel.mp4", "at": "quote:any car", "for": 3.2},
            {"media": "/abs/sample-still-01.jpg", "at": 12.4, "for": 4}]
}}
```

## The page

- **Size**: the sequence's frame (`seconds` defaults to the rest of the sequence after `at`).
- **`data-slot="<name>"`** on a `<video>` (any element works): a footage box. Its box on every frame (position,
  size, `transform`, `opacity`, `border-radius`, an `overflow: hidden` parent) becomes the clip's Motion
  (position / scale / anchor / rotation), Opacity, Crop and a rounded mask, keyed only where it moves.
  `object-fit` is honoured: `cover` (fill, crop the rest), `contain` (the CSS default for video: whole picture),
  `fill`, `none`, `scale-down`; `object-position` places the picture.
- **`data-focus="face"`**: `cover` crops around the biggest face (Apple Vision on a Mac), followed through the clip
  (the framing holds still until the face clearly moves, e.g. at a shot change). Elsewhere: centred.
- **`data-captions="<slot>"`** on any element: the caption region. A caption track named `<page id> captions` is
  made from the sequence's transcript and styled from the region's CSS: `font-family`, `font-size`, `font-weight`,
  `font-style`, `color`, `-webkit-text-stroke` (half its width shows outside the letters, as in a browser),
  the first `text-shadow`, `text-transform: uppercase`, `letter-spacing`, `text-align`. The spoken word is
  `.active` inside the region (`#band .active { color: ... }`; a `font-weight`, `font-size` or `background` there
  styles it too). `data-words` = most words per caption, `data-lines` = most lines. The captions are centred on the
  region and kept inside its sides. There is no built-in caption look: the page decides.
- **Everything else** (text, shapes, images, SVG) becomes native graphic layers as `replay` makes them
  (docs/replay.md), split by stacking order into graphics under the slots (`<id> · under`), between them and over
  them (`<id> · over`), so the frame, rules and panels sit where the page puts them.
- **Fonts**: installed fonts work by name, including Apple's own ("SF Pro", "SF Pro Rounded", "SF Mono",
  "SF Compact"); every weight is drawn from the font's own design. `fonts.list` / `fonts.used` say which file.

## The slot map

| value | plays |
|---|---|
| `"cut"` | the sequence's own cut: the clips of its first video track with footage, framed in place (they move onto the slot's track, their sound stays) |
| `"@name"` or a path | one media item for the whole page (`{"media": .., "from": s}` for an in-point) |
| `[{media, at, for \| to, from?, focus?}]` | pieces one after another: `at` / `to` in seconds from the page start or `"quote:<words>"` (`:end` for the end of the words); `from` = media in-point (seconds); `focus` = `"face"`, `"center"` or `[x, y]` (picture fractions) |

`"camera": {"cut": "cut", "focus": [[from_s, to_s, x, y], ...]}` sets the focus point by hand for stretches of the cut.
Times are page seconds; `x`, `y` are picture fractions; a stretch applies to every clip of the cut it overlaps. Use
it when `face` picks a listener in a wide shot.

**What plays under a slot** (a `"cut"` slot): the page gets `window.assembly.slots.<slot>` = `{src, media, speaker}` at
the frame being drawn (source seconds, the media's name, the speaker the transcript gives or null; null between
clips). A layout keyed to it (`assembly.slots.camera.src >= 87.8` = the close-up of that part, or a close-up on
whoever speaks) is right for any cut, and such a page is laid again by itself after a change to the cut under it
(`run` / `apply` / a building verb say `layout `<id>` re-laid for the new cut`); a page that ran to the cut's end
still does. A page keyed to timeline seconds is never re-laid by itself.

## Everything visual in the page (no hand placement)

Lower thirds, a dip to white, an end-card push and the caption look belong in the page (or in their own pages placed
at `"quote:<words>"`), animated by `renderAt(t)`; never by placing clips or setting keys with editor actions. An
end-card push: a card element below the frame and the same `translateY` on the stage and the card; make the page's
`seconds` the cut plus the hold. A first-frame thumbnail is its own page placed for one frame (`for=0.0334` at
29.97 fps), with a `cutout` PNG positioned from the reply's `box`. Misheard caption words: `captions fix=
{"heard":"right"}` (kept when the page or the cut is made again).

## What the engine guarantees (physics) and says

- The spoken word must show: a `.active` colour too close to the other words, or to the colour behind the region,
  is made lighter or darker (same hue) just enough, and the reply's `physics` says from what to what.
- Captions stay clear of faces and inside the platform safe zone: a region over a face (in the placed program) or
  outside the safe zone is moved to the nearest clear height, and `physics` says so. Move the region in the page to
  choose another place.
- A caption track has one place: if the region moves (an end-card push), the captions keep their place and
  `physics` says from which frame.

## Refused (nothing is drawn over footage)

A `filter` other than `blur()` on a slot (blur becomes Gaussian Blur), an SVG / URL filter, a `clip-path` or mask on
a slot, CSS 3D or a skew on a slot: `page.place` places nothing and names each one.

## Running it again

The page, its slot map and where it was placed are stored on the sequence (`assembly.page.<id>`); every clip,
graphic and caption track it made is listed in `assembly.pageLayout.clips` (other tools, such as `check fix`, treat
those as intentional layout: `page_layout::page_of_clip`). `page.place` with the same page id replaces what it
made in one undo step. A clip or graphic changed by hand since is kept, disabled, and named in `kept`; a clip of the
cut whose framing was changed by hand is left as it is; a caption look changed by hand is kept.
