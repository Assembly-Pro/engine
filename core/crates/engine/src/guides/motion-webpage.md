# Web page to composition

Rebuild what an HTML page shows as editable layers, in one `podcast.graphic.fromSpec {spec}` (comp spec:
`podcast.graphic.toSpec` shows the format). Keep the page's numbers: pixels, colors, seconds. No page loader.

- `body` background: the bottom layer, `{"solid": {"color": "#0d1117", "size": [W, H]}}`.
- DOM text (titles, captions, labels): text layers. `"anchor": "center"` (or top, bottom, left, right,
  top-left...) puts the anchor on that point of the text box, so `position` is where a flex-centred box's
  centre is: no baseline guessing. CSS weights go in `style` as numbers (`"800"`); `"justify": "center"`.
- CSS animations and transitions: keys. A key's third entry is the CSS timing function of the segment it
  starts: `cubic-bezier(.2,.8,.2,1)`, `ease-in`, `ease-out`, `ease-in-out`, `linear` (y outside 0..1
  overshoots). CSS `ease` is `cubic-bezier(.25,.1,.25,1)` here: plain `"ease"` is Easy Ease. Delays are key
  times; `translateY` is `position` keys. Commands: `prop.animate {ease: "cubic-bezier(...)"}`.
- Inline SVG: shape layers. A path takes the `d` string (`{"path": {"path": "M40 220 C80 40 ..."}}`, one
  subpath per path item; `shape.newPath {d}` makes one path per subpath), then `stroke` (`"cap": "round"`),
  `fill`, `trim` (a dashoffset line draw is Trim Paths end keys).
- SVG animated by CSS or SMIL (`<animateMotion>` too): or keep the SVG whole in a code layer,
  `export function render(f, ctx) { return ctx.svgAt(SVG, ctx.time); }`.
- `<script>`: three.js goes in a scene layer (`compose3d.addSceneLayer {code}`, the module as is); Canvas 2D
  in a code layer (`code.guide`). Text the page draws over the canvas stays text layers above it.
  `location.search` is empty and every clock is the clip's time.

```json
{"root": "Page", "comps": {"Page": {"size": [640, 360], "fps": 30, "duration": 3, "layers": [
 {"name": "Title", "text": {"text": "Hello", "font": "Helvetica Neue", "style": "800", "size": 56, "fill": "#ffffff", "justify": "center"},
  "anchor": "center", "opacity": {"keys": [[0.2, 0, "cubic-bezier(.2,.8,.2,1)"], [1, 100]]},
  "position": {"keys": [[0.2, [320, 204], "cubic-bezier(.2,.8,.2,1)"], [1, [320, 180]]]}},
 {"name": "Line", "shape": [{"path": {"path": "M40 300 C200 240 440 360 600 300"}}, {"stroke": {"color": "#58a6ff", "width": 6, "cap": "round"}}]},
 {"name": "Background", "solid": {"color": "#0d1117", "size": [640, 360]}}]}}}
```
