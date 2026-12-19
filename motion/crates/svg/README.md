# assembly-motion-svg

SVG import for Assembly Pro Engine: `.svg` files import as footage (rasterised at any scale, so
Continuously Rasterize stays sharp) and Layer ▸ Create ▸ Create Shapes from Vector Layer turns
them into editable shape layers.

Implemented from the W3C **Scalable Vector Graphics (SVG) 1.1 (Second Edition)** recommendation
(16 August 2011) and the **SVG 2** candidate recommendation (4 October 2018) for the parts listed
here, plus **CSS Color Module Level 3** for colour keywords and functions:

- document: `svg` (width/height, `viewBox`, `preserveAspectRatio`), nested `svg`, `g`, `defs`,
  `use` (x/y, `href` / `xlink:href`), `symbol` (through `use`), `title`/`desc`/`metadata` ignored;
- shapes: `path` (all path data commands incl. elliptical arcs), `rect` (rx/ry), `circle`,
  `ellipse`, `line`, `polyline`, `polygon`;
- `transform` lists (matrix, translate, scale, rotate with centre, skewX, skewY);
- painting: `fill`, `fill-rule`, `fill-opacity`, `stroke`, `stroke-width`, `stroke-linecap`,
  `stroke-linejoin`, `stroke-miterlimit`, `stroke-dasharray`, `stroke-dashoffset`,
  `stroke-opacity`, `opacity`, `display`, `visibility`, `color`/`currentColor`;
- `linearGradient` and `radialGradient` (with `fx`/`fy` focal point), `gradientUnits`,
  `gradientTransform`, `spreadMethod`, `href` inheritance of stops and attributes;
- styling through presentation attributes, the `style` attribute and `<style>` sheets with
  type, class, id and universal selectors (simple selectors and selector lists); CSS custom
  properties (`var(--x, fallback)`, declared anywhere, not scoped per element);
- `text` and `tspan` (x/y/dx/dy, `font` shorthand, `font-family`/`-size`/`-weight`/`-style`,
  `text-anchor`, approximate `dominant-baseline`) drawn as glyph outlines through
  `assembly-motion-text`; each line (a chunk from one absolute `x`) is also a `Node::Text` (its runs, font,
  size, solid fill/stroke, anchor point) that converters can keep as editable text, unless it uses what a
  text layer cannot show the same way (listed in `Doc::outlined`); generic families map to the bundled Inter / Noto Serif / JetBrains Mono,
  named ones to installed fonts (else Inter). No `textPath`, `letter-spacing` or per-glyph x lists;
- `use` expansion is capped at 200 000 elements (a fan-out bomb is an error, not a hang).

Not supported (ignored): images, filters, clip paths, masks, patterns, markers, animation.
XML parsing uses `roxmltree` (MIT/Apache-2.0). Test fixtures are original work (see
`tests/fixtures/*.attribution`).
